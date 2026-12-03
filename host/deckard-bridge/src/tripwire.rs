//! Kills Android's composer HAL when its memory runs away. Android's init
//! restarts it with SurfaceFlinger; a runaway (2-3 GB within minutes on the
//! Jolla) otherwise starved the whole phone. Android's own init cannot cap it:
//! the container has no memory controller of its own.

use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use rustix::process::{Pid, Signal, kill_process};

/// It runs at 30-60 MB, about 200 MB while showing video.
const LIMIT_KB: u64 = 1 << 20;
const POLL: Duration = Duration::from_secs(2);
/// With Android stopped, how often to look whether it started: a scan of
/// every process each `POLL` kept an idle phone waking.
const IDLE: Duration = Duration::from_secs(30);
const COMPOSER: &[u8] = b"/vendor/bin/hw/android.hardware.graphics.composer@2.1-service\0";

/// Starts watching the composer while Android's cgroup has processes.
pub fn spawn(cgroup: PathBuf) {
    thread::spawn(move || {
        let mut composer = None;
        loop {
            if !running(&cgroup) {
                composer = None;
                thread::sleep(IDLE);
                continue;
            }
            thread::sleep(POLL);
            if !composer.is_some_and(is_composer) {
                composer = find();
            }
            let Some(pid) = composer else { continue };
            if let Some(rss) = rss_kb(pid).filter(|rss| *rss > LIMIT_KB) {
                eprintln!(
                    "deckard-bridge: composer {pid} holds {} MB; killing it",
                    rss >> 10
                );
                if let Some(pid) = Pid::from_raw(pid) {
                    let _ = kill_process(pid, Signal::KILL);
                }
                composer = None;
            }
        }
    });
}

fn running(cgroup: &Path) -> bool {
    fs::read_to_string(cgroup.join("cgroup.events")).is_ok_and(|events| populated(&events))
}

fn populated(events: &str) -> bool {
    events.lines().any(|line| line.trim() == "populated 1")
}

fn is_composer(pid: i32) -> bool {
    fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|cmdline| cmdline.starts_with(COMPOSER))
}

fn find() -> Option<i32> {
    fs::read_dir("/proc")
        .ok()?
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
        .find(|pid| is_composer(*pid))
}

/// Resident memory, kB: VmRSS of /proc/<pid>/status.
fn rss_kb(pid: i32) -> Option<u64> {
    parse_rss(&fs::read_to_string(format!("/proc/{pid}/status")).ok()?)
}

fn parse_rss(status: &str) -> Option<u64> {
    let line = status.lines().find(|line| line.starts_with("VmRSS:"))?;
    line.split_whitespace().nth(1)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_resident_memory_from_status() {
        let status = "Name:\tcomposer\nVmPeak:\t  99 kB\nVmRSS:\t   31800 kB\nThreads:\t13\n";
        assert_eq!(parse_rss(status), Some(31_800));
        assert_eq!(parse_rss("Name:\tkthread\n"), None);
    }

    #[test]
    fn android_runs_while_its_cgroup_is_populated() {
        assert!(populated("populated 1\nfrozen 0\n"));
        assert!(!populated("populated 0\nfrozen 0\n"));
        assert!(!running(Path::new("/nonexistent/lxc.payload.deckard")));
    }

    #[test]
    fn the_limit_is_a_gibibyte() {
        assert_eq!(LIMIT_KB, 1_048_576);
    }
}
