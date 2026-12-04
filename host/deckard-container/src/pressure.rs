//! Android's cgroups without pressure accounting. The kernel averages the
//! pressure of every busy cgroup every 2 s, and Android makes one per app and
//! process: on an idle Jolla that was half of the 10 averaging runs a second.
//! lmkd reads the system's pressure, in /proc/pressure, which stays on.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::mem::MaybeUninit;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::thread;

use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};

/// Turns pressure off in `group` and in every cgroup made under it, until
/// `group` goes with the stopped runtime.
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
    watch(fd, root, &mut dirs);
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
            watch(fd, root, &mut dirs);
        } else if flags.contains(ReadFlags::IGNORED) {
            if dirs.remove(&event.wd()).as_deref() == Some(root) {
                return;
            }
        } else if flags.contains(ReadFlags::CREATE | ReadFlags::ISDIR) {
            let made = event.file_name().and_then(|name| {
                let name = OsStr::from_bytes(name.to_bytes());
                Some(dirs.get(&event.wd())?.join(name))
            });
            if let Some(dir) = made {
                watch(fd, &dir, &mut dirs);
            }
        }
    }
}

/// Watches `dir` for new cgroups, then turns pressure off in it and in those
/// already under it.
fn watch(fd: &OwnedFd, dir: &Path, dirs: &mut HashMap<i32, PathBuf>) {
    let Ok(wd) = inotify::add_watch(fd, dir, WatchFlags::CREATE | WatchFlags::ONLYDIR) else {
        return;
    };
    dirs.insert(wd, dir.to_path_buf());
    let _ = fs::write(dir.join("cgroup.pressure"), "0");
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            watch(fd, &entry.path(), dirs);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;
    use std::time::{Duration, Instant};

    fn pressure(dir: &Path) -> Option<String> {
        fs::read_to_string(dir.join("cgroup.pressure")).ok()
    }

    #[test]
    fn cgroups_made_before_and_after_the_start_lose_pressure() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let old = root.path().join("uid_10000/pid_1");
        fs::create_dir_all(&old)?;
        quiet(root.path().to_path_buf());

        let new = root.path().join("uid_10001/pid_2");
        let deadline = Instant::now() + Duration::from_secs(5);
        while pressure(&old).is_none() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        fs::create_dir_all(&new)?;
        while pressure(&new).is_none() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }

        for dir in [root.path(), &old, &new] {
            assert_eq!(pressure(dir).as_deref(), Some("0"), "{}", dir.display());
        }
        Ok(())
    }
}
