//! Android's cgroups without pressure accounting. The kernel averages the
//! pressure of every busy cgroup every 2 s, and Android makes one per app and
//! process: on an idle Jolla that was half of the 10 averaging runs a second.
//! The payload's own cgroup keeps it: deckard-bridge's reclaimer triggers on
//! its memory.pressure, which still counts every task under it.
//!
//! A group is quieted only once a process is written to it. Android chowns
//! every file of a group it makes and removes the group if one vanishes
//! meanwhile, as the pressure files do with `cgroup.pressure` at 0.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::mem::MaybeUninit;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::thread;

use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};

const CHILDREN: WatchFlags = WatchFlags::CREATE.union(WatchFlags::ONLYDIR);
const UNTIL_PROCESS: WatchFlags = CHILDREN.union(WatchFlags::MODIFY);

/// Turns pressure off in every cgroup under `group` that holds processes,
/// and in those made later once they do, until `group` goes with the stopped
/// runtime.
pub(crate) fn quiet(group: PathBuf) {
    if !group.is_dir() {
        return;
    }
    match inotify::init(CreateFlags::CLOEXEC) {
        Ok(fd) => {
            thread::spawn(move || run(&fd, &group));
        }
        Err(error) => eprintln!("deckard-containerd: Android's cgroups keep pressure: {error}"),
    }
}

fn run(fd: &OwnedFd, root: &Path) {
    let mut dirs = HashMap::new();
    watch(fd, root, &mut dirs, CHILDREN);
    let mut buffer = [MaybeUninit::uninit(); 4096];
    let mut reader = inotify::Reader::new(fd, &mut buffer);
    loop {
        let event = match reader.next() {
            Ok(event) => event,
            Err(rustix::io::Errno::INTR) => continue,
            Err(error) => return eprintln!("deckard-containerd: cgroup watch failed: {error}"),
        };
        let flags = event.events();
        if flags.contains(ReadFlags::QUEUE_OVERFLOW) {
            watch(fd, root, &mut dirs, CHILDREN);
            continue;
        }
        if flags.contains(ReadFlags::IGNORED) {
            if dirs.remove(&event.wd()).as_deref() == Some(root) {
                return;
            }
            continue;
        }
        let Some(dir) = dirs.get(&event.wd()) else {
            continue;
        };
        let name = event
            .file_name()
            .map(|name| OsStr::from_bytes(name.to_bytes()));
        if flags.contains(ReadFlags::CREATE | ReadFlags::ISDIR) {
            if let Some(name) = name {
                let made = dir.join(name);
                watch(fd, &made, &mut dirs, UNTIL_PROCESS);
            }
        } else if flags.contains(ReadFlags::MODIFY) && name == Some(OsStr::new("cgroup.procs")) {
            let dir = dir.clone();
            quiet_one(fd, &dir);
        }
    }
}

/// Watches `dir` with `flags`, quiets it if it already holds processes, and
/// watches the groups under it until theirs come.
fn watch(fd: &OwnedFd, dir: &Path, dirs: &mut HashMap<i32, PathBuf>, flags: WatchFlags) {
    let Ok(wd) = inotify::add_watch(fd, dir, flags) else {
        return;
    };
    dirs.insert(wd, dir.to_path_buf());
    if flags == UNTIL_PROCESS
        && fs::read_to_string(dir.join("cgroup.procs")).is_ok_and(|procs| !procs.trim().is_empty())
    {
        quiet_one(fd, dir);
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            watch(fd, &entry.path(), dirs, UNTIL_PROCESS);
        }
    }
}

/// Turns pressure off in `dir` and stops watching its writes.
fn quiet_one(fd: &OwnedFd, dir: &Path) {
    let _ = fs::write(dir.join("cgroup.pressure"), "0");
    let _ = inotify::add_watch(fd, dir, CHILDREN);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;
    use std::time::{Duration, Instant};

    fn pressure(dir: &Path) -> Option<String> {
        fs::read_to_string(dir.join("cgroup.pressure")).ok()
    }

    fn wait_for_pressure(dir: &Path) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while pressure(dir).is_none() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn cgroups_lose_pressure_once_they_hold_a_process() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        fs::write(root.path().join("cgroup.pressure"), "1")?;
        let old = root.path().join("uid_10000/pid_1");
        fs::create_dir_all(&old)?;
        fs::write(old.join("cgroup.procs"), "1\n")?;
        quiet(root.path().to_path_buf());
        wait_for_pressure(&old);

        let new = root.path().join("uid_10001/pid_2");
        fs::create_dir_all(&new)?;
        thread::sleep(Duration::from_millis(200));
        assert_eq!(pressure(&new), None, "quieted while Android sets it up");
        fs::write(new.join("cgroup.procs"), "2\n")?;
        wait_for_pressure(&new);

        for dir in [&old, &new] {
            assert_eq!(pressure(dir).as_deref(), Some("0"), "{}", dir.display());
        }
        for dir in ["uid_10000", "uid_10001"] {
            assert_eq!(pressure(&root.path().join(dir)), None, "{dir}");
        }
        assert_eq!(pressure(root.path()).as_deref(), Some("1"));
        Ok(())
    }
}
