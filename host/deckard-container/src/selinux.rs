//! Marathon's combined SELinux policy: Android's policy, with the host
//! (everything in the `kernel` domain) unconfined. It is loaded here, just
//! before Android starts, and enforces unless `deckard.cfg` says otherwise
//! (`selinux = permissive` or `off`). Nothing loads one at boot, so a bad
//! policy can't stop the phone from booting.

use std::fs;
use std::path::{Path, PathBuf};

use crate::Result;

/// `deckard.cfg`'s `selinux`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    Off,
    /// The policy is loaded and SELinux logs what it would deny.
    Permissive,
    /// The policy is loaded and SELinux denies what it doesn't allow.
    #[default]
    Enforcing,
}

impl Mode {
    /// # Errors
    /// The value is not `off`, `permissive` or `enforcing`.
    pub fn from_config(value: Option<&str>) -> Result<Self> {
        match value {
            None | Some("enforcing") => Ok(Self::Enforcing),
            Some("permissive") => Ok(Self::Permissive),
            Some("off") => Ok(Self::Off),
            Some(other) => Err(format!("invalid selinux mode: {other}").into()),
        }
    }
}

/// Where the kernel's SELinux files and the policy are.
pub struct Paths {
    pub lsm: PathBuf,
    pub selinuxfs: PathBuf,
    pub policy: PathBuf,
}

impl Paths {
    #[must_use]
    pub fn production() -> Self {
        Self {
            lsm: "/sys/kernel/security/lsm".into(),
            selinuxfs: "/sys/fs/selinux".into(),
            policy: "/usr/share/deckard/sepolicy".into(),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Off,
    /// The kernel doesn't run SELinux.
    NotInKernel,
    Loaded,
    /// A policy was already loaded (an earlier start); only the mode is set.
    AlreadyLoaded,
}

/// A loaded policy fills selinuxfs's `class` directory.
#[must_use]
pub fn loaded(selinuxfs: &Path) -> bool {
    fs::read_dir(selinuxfs.join("class")).is_ok_and(|mut entries| entries.next().is_some())
}

fn mount_selinuxfs(selinuxfs: &Path) -> Result<()> {
    use rustix::mount::{MountFlags, mount};
    let flags = MountFlags::NOSUID | MountFlags::NOEXEC;
    mount(
        "selinuxfs",
        selinuxfs,
        "selinuxfs",
        flags,
        None::<&std::ffi::CStr>,
    )?;
    Ok(())
}

/// Loads the policy for `mode`, then sets SELinux's mode.
///
/// # Errors
/// selinuxfs can't be mounted, or the policy is missing or rejected.
pub fn apply(mode: Mode, paths: &Paths) -> Result<Outcome> {
    if mode == Mode::Off {
        return Ok(Outcome::Off);
    }
    let lsm = fs::read_to_string(&paths.lsm).unwrap_or_default();
    if !lsm.trim().split(',').any(|name| name == "selinux") {
        return Ok(Outcome::NotInKernel);
    }
    if !paths.selinuxfs.join("enforce").exists() {
        mount_selinuxfs(&paths.selinuxfs)?;
    }
    let outcome = if loaded(&paths.selinuxfs) {
        Outcome::AlreadyLoaded
    } else {
        let policy = fs::read(&paths.policy)?;
        crate::ensure(!policy.is_empty(), "empty SELinux policy")?;
        fs::write(paths.selinuxfs.join("load"), policy)?;
        Outcome::Loaded
    };
    let enforce = if mode == Mode::Enforcing { "1" } else { "0" };
    fs::write(paths.selinuxfs.join("enforce"), enforce)?;
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(lsm: &str) -> Result<(tempfile::TempDir, Paths)> {
        let root = tempfile::tempdir()?;
        let paths = Paths {
            lsm: root.path().join("lsm"),
            selinuxfs: root.path().join("selinux"),
            policy: root.path().join("sepolicy"),
        };
        fs::write(&paths.lsm, lsm)?;
        fs::create_dir(&paths.selinuxfs)?;
        fs::write(paths.selinuxfs.join("enforce"), b"0")?;
        fs::write(&paths.policy, b"policy")?;
        Ok((root, paths))
    }

    #[test]
    fn enforces_by_default_and_unknown_modes_are_rejected() -> Result<()> {
        assert_eq!(Mode::from_config(None)?, Mode::Enforcing);
        assert_eq!(Mode::from_config(Some("permissive"))?, Mode::Permissive);
        assert_eq!(Mode::from_config(Some("enforcing"))?, Mode::Enforcing);
        assert_eq!(Mode::from_config(Some("off"))?, Mode::Off);
        assert!(Mode::from_config(Some("disabled")).is_err());
        let (_root, paths) = fixture("capability,landlock,selinux,bpf")?;
        assert_eq!(apply(Mode::Off, &paths)?, Outcome::Off);
        assert!(!paths.selinuxfs.join("load").exists());
        Ok(())
    }

    #[test]
    fn skips_a_kernel_without_selinux() -> Result<()> {
        let (_root, paths) = fixture("capability,landlock,yama,bpf")?;
        assert_eq!(apply(Mode::Permissive, &paths)?, Outcome::NotInKernel);
        assert!(!paths.selinuxfs.join("load").exists());
        Ok(())
    }

    #[test]
    fn loads_once_and_sets_the_mode() -> Result<()> {
        let (_root, paths) = fixture("capability,landlock,selinux,bpf\n")?;
        fs::write(paths.selinuxfs.join("enforce"), b"1")?;
        assert_eq!(apply(Mode::Permissive, &paths)?, Outcome::Loaded);
        assert_eq!(fs::read(paths.selinuxfs.join("load"))?, b"policy");
        assert_eq!(fs::read(paths.selinuxfs.join("enforce"))?, b"0");
        fs::create_dir_all(paths.selinuxfs.join("class/file"))?;
        fs::remove_file(paths.selinuxfs.join("load"))?;
        assert_eq!(apply(Mode::Permissive, &paths)?, Outcome::AlreadyLoaded);
        assert!(!paths.selinuxfs.join("load").exists());
        assert_eq!(apply(Mode::Enforcing, &paths)?, Outcome::AlreadyLoaded);
        assert_eq!(fs::read(paths.selinuxfs.join("enforce"))?, b"1");
        Ok(())
    }
}
