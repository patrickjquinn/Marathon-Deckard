//! Host scheduling for the Android runtime. These are shares under contention,
//! not CPU or bandwidth caps; Android keeps its own per-thread priorities.
//! In front, the container's uclamp.min lets Android's top-app profile boost
//! the app on screen as much as the shell boosts its own front app; behind,
//! it caps every Android boost at 0.

use std::fs;
use std::io;
use std::path::Path;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum Profile {
    Foreground,
    #[default]
    Background,
    Normal,
}

impl Profile {
    pub(crate) fn parse(name: &str) -> Option<Self> {
        match name {
            "foreground" => Some(Self::Foreground),
            "background" => Some(Self::Background),
            "normal" => Some(Self::Normal),
            _ => None,
        }
    }

    pub(crate) fn apply(self, group: &Path) -> io::Result<()> {
        // The stopped runtime has no payload cgroup. The manager retains the
        // profile and reapplies it after a start or hardware-driven reboot.
        if !group.is_dir() {
            return Ok(());
        }
        let (cpu, io) = match self {
            Self::Foreground => (200, 200),
            Self::Background => (50, 25),
            Self::Normal => (100, 100),
        };
        if group.join("cpu.weight").exists() {
            fs::write(group.join("cpu.weight"), cpu.to_string())?;
        }
        if group.join("cpu.uclamp.min").exists() {
            let boost = match self {
                Self::Foreground => front_boost(&cpu_capacities()),
                Self::Background | Self::Normal => 0,
            };
            fs::write(group.join("cpu.uclamp.min"), boost.to_string())?;
        }
        // BFQ has its own controller file. io.weight belongs to iocost and
        // is absent on the phone's BFQ-only kernel.
        let bfq = group.join("io.bfq.weight");
        if bfq.exists() {
            fs::write(bfq, format!("default {io}"))?;
        } else if group.join("io.weight").exists() {
            fs::write(group.join("io.weight"), format!("default {io}"))?;
        }
        Ok(())
    }
}

pub(crate) fn cpu_capacities() -> Vec<u32> {
    fs::read_dir("/sys/devices/system/cpu")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|cpu| fs::read_to_string(cpu.path().join("cpu_capacity")).ok())
        .filter_map(|c| c.trim().parse().ok())
        .collect()
}

/// The shell's foreground boost, in percent (marathon-shell-native's
/// cgroup.rs): above the little cores' capacity, or EAS keeps the app on them.
pub(crate) fn front_boost(capacities: &[u32]) -> u32 {
    match (capacities.iter().min(), capacities.iter().max()) {
        (Some(&little), Some(&big)) if little < big => (little * 100 / 1024 + 10).min(100),
        _ => 30,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn foreground_boost_and_background_restore_work_without_uclamp() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        fs::write(dir.path().join("cpu.weight"), "50")?;
        fs::write(dir.path().join("io.bfq.weight"), "default 25")?;
        Profile::Foreground.apply(dir.path())?;
        assert_eq!(fs::read_to_string(dir.path().join("cpu.weight"))?, "200");
        assert_eq!(
            fs::read_to_string(dir.path().join("io.bfq.weight"))?,
            "default 200"
        );
        Profile::Background.apply(dir.path())?;
        assert_eq!(fs::read_to_string(dir.path().join("cpu.weight"))?, "50");
        assert_eq!(
            fs::read_to_string(dir.path().join("io.bfq.weight"))?,
            "default 25"
        );
        assert!(!dir.path().join("cpu.uclamp.min").exists());
        Ok(())
    }

    #[test]
    fn foreground_opens_uclamp_and_background_caps_it() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        fs::write(dir.path().join("cpu.uclamp.min"), "0.00")?;
        Profile::Foreground.apply(dir.path())?;
        assert_eq!(
            fs::read_to_string(dir.path().join("cpu.uclamp.min"))?,
            front_boost(&cpu_capacities()).to_string()
        );
        Profile::Background.apply(dir.path())?;
        assert_eq!(fs::read_to_string(dir.path().join("cpu.uclamp.min"))?, "0");
        Ok(())
    }

    #[test]
    fn boost_clears_the_little_cores() {
        assert_eq!(front_boost(&[288, 288, 1024, 1024]), 38);
        assert_eq!(front_boost(&[525, 1024]), 61);
        assert_eq!(front_boost(&[1024, 1024]), 30);
        assert_eq!(front_boost(&[]), 30);
    }

    #[test]
    fn normal_restores_default_shares_and_optional_io_is_not_created() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        fs::write(dir.path().join("cpu.weight"), "200")?;
        Profile::Normal.apply(dir.path())?;
        assert_eq!(fs::read_to_string(dir.path().join("cpu.weight"))?, "100");
        assert!(!dir.path().join("io.bfq.weight").exists());
        assert!(!dir.path().join("io.weight").exists());
        assert_eq!(Profile::parse("realtime"), None);
        Ok(())
    }
}
