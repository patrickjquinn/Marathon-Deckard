//! Kills Android's composer HAL when its memory runs away. Android's init
//! restarts it with SurfaceFlinger; a runaway (2-3 GB within minutes on the
//! Jolla) otherwise starved the whole phone. Android's own init cannot cap it:
//! the container has no memory controller of its own.
//!
//! The reclaimer looks each time memory runs short, so the phone never wakes
//! just to look.

use std::fs;
use std::path::Path;

use rustix::process::{Pid, Signal, kill_process};

/// It runs at 30-60 MB, about 200 MB while showing video.
const LIMIT_KB: u64 = 1 << 20;
const COMPOSER: &[u8] = b"/vendor/bin/hw/android.hardware.graphics.composer@2.1-service\0";

/// Kills the composer if it holds more than `LIMIT_KB`.
pub fn check() {
    let Some((pid, rss)) = runaway(Path::new("/proc")) else {
        return;
    };
    let Some(target) = Pid::from_raw(pid) else {
        return;
    };
    // The composer runs as the session's uid, so this works unless Android
    // has its own user namespace (userns = True), where it gets EPERM.
    match kill_process(target, Signal::KILL) {
        Ok(()) => eprintln!(
            "deckard-bridge: composer {pid} held {} MB; killed it",
            rss >> 10
        ),
        Err(error) => eprintln!(
            "deckard-bridge: composer {pid} holds {} MB and could not be killed: {error}",
            rss >> 10
        ),
    }
}

/// The composer under `proc` and its resident kB, if over the limit.
fn runaway(proc: &Path) -> Option<(i32, u64)> {
    let pid = fs::read_dir(proc)
        .ok()?
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse::<i32>().ok())
        .find(|pid| {
            fs::read(proc.join(format!("{pid}/cmdline")))
                .is_ok_and(|cmdline| cmdline.starts_with(COMPOSER))
        })?;
    let status = fs::read_to_string(proc.join(format!("{pid}/status"))).ok()?;
    parse_rss(&status)
        .filter(|rss| *rss > LIMIT_KB)
        .map(|rss| (pid, rss))
}

fn parse_rss(status: &str) -> Option<u64> {
    let line = status.lines().find(|line| line.starts_with("VmRSS:"))?;
    line.split_whitespace().nth(1)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn process(proc: &Path, pid: i32, cmdline: &[u8], rss_kb: u64) -> TestResult {
        let dir = proc.join(pid.to_string());
        fs::create_dir(&dir)?;
        fs::write(dir.join("cmdline"), cmdline)?;
        fs::write(dir.join("status"), format!("VmRSS:\t{rss_kb} kB\n"))?;
        Ok(())
    }

    #[test]
    fn reads_resident_memory_from_status() {
        let status = "Name:\tcomposer\nVmPeak:\t  99 kB\nVmRSS:\t   31800 kB\nThreads:\t13\n";
        assert_eq!(parse_rss(status), Some(31_800));
        assert_eq!(parse_rss("Name:\tkthread\n"), None);
    }

    #[test]
    fn only_the_composer_over_a_gibibyte_runs_away() -> TestResult {
        let proc = tempfile::tempdir()?;
        fs::create_dir(proc.path().join("self"))?;
        process(proc.path(), 7, b"/system/bin/surfaceflinger\0", 4 << 20)?;
        process(proc.path(), 9, COMPOSER, LIMIT_KB)?;
        assert_eq!(runaway(proc.path()), None);

        fs::write(proc.path().join("9/status"), "VmRSS:\t 2097152 kB\n")?;
        assert_eq!(runaway(proc.path()), Some((9, 2 << 20)));
        Ok(())
    }

    #[test]
    fn the_limit_is_a_gibibyte() {
        assert_eq!(LIMIT_KB, 1_048_576);
    }
}
