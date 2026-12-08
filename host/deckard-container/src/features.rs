//! Android features that need the host's hardware, as permission files in
//! the container's `vendor/etc/host-permissions`, written at each start for
//! the hardware the host has then.
//!
//! Android caches what it parsed of its packages, and with it what a
//! feature-gated manifest entry resolved to (NfcNci is persistent only with
//! `android.hardware.nfc.any`), so a change of the declared features clears
//! that cache.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::Path;

use deckard_host_tools::{files, reset};

use crate::Result;

/// NFC through the kernel's NCI raw device (`/dev/nciN`) and the image's NFC
/// HAL: reader mode, and card emulation by Android apps.
const NFC: (&str, &str) = (
    "android.hardware.nfc.xml",
    r#"<?xml version="1.0" encoding="utf-8"?>
<permissions>
    <feature name="android.hardware.nfc" />
    <feature name="android.hardware.nfc.any" />
    <feature name="android.hardware.nfc.hce" />
</permissions>
"#,
);

/// Below Android's data directory: its parsed-package cache.
const PACKAGE_CACHE: &str = "system/package_cache";

/// Declares in `dir` the features the host's `devices` give, and withdraws
/// the others.
///
/// # Errors
/// A file cannot be written or removed.
pub fn write(dir: &Path, devices: &BTreeSet<String>) -> Result<()> {
    if !dir.is_dir() {
        return Ok(());
    }
    let nfc = devices.iter().any(|device| device.starts_with("/dev/nci"));
    let (name, text) = NFC;
    let path = dir.join(name);
    if nfc {
        fs::write(path, text)?;
        return Ok(());
    }
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

/// The declared features as one text: each file's name and content.
fn declared(dir: &Path) -> Result<String> {
    let mut text = String::new();
    let Some(directory) = files::found(files::open_dir(dir))? else {
        return Ok(text);
    };
    for name in files::children(&directory)? {
        text.push_str(&name.to_string_lossy());
        text.push('\n');
        text.push_str(&fs::read_to_string(dir.join(&name))?);
    }
    Ok(text)
}

/// [`write`], then clears Android's package cache in `data` when the
/// declared features differ from those `<dir>.stamp` records the cache was
/// built with. Nothing on the way to the cache is followed through a link.
///
/// # Errors
/// A file cannot be written, read or removed.
pub fn apply(dir: &Path, devices: &BTreeSet<String>, data: &Path) -> Result<()> {
    write(dir, devices)?;
    let text = declared(dir)?;
    let stamp = dir.with_extension("stamp");
    if files::read_optional(&stamp)? == text {
        return Ok(());
    }
    let data = files::open_dir(data)?;
    if let Some(cache) = files::found(files::open_dir_at(&data, Path::new(PACKAGE_CACHE)))? {
        for name in files::children(&cache)? {
            reset::remove(&cache, &name)?;
        }
        eprintln!(
            "deckard-containerd: the declared features changed: Android's package cache cleared"
        );
    }
    files::replace(&stamp, text.as_bytes(), 0o644)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(dir: &Path) -> Result<usize> {
        Ok(fs::read_dir(dir)?.count())
    }

    #[test]
    fn nfc_is_declared_only_with_an_nci_device() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join(NFC.0);
        let with = BTreeSet::from(["/dev/nci0".to_owned(), "/dev/video0".to_owned()]);
        write(dir.path(), &with)?;
        assert!(fs::read_to_string(&file)?.contains("android.hardware.nfc.hce"));
        write(dir.path(), &BTreeSet::from(["/dev/video0".to_owned()]))?;
        assert!(!file.exists());
        write(dir.path(), &BTreeSet::new())?;
        write(&dir.path().join("missing"), &with)?;
        Ok(())
    }

    #[test]
    fn the_package_cache_goes_only_when_the_features_change() -> Result<()> {
        let work = tempfile::tempdir()?;
        let dir = work.path().join("host-permissions");
        fs::create_dir(&dir)?;
        let data = work.path().join("data");
        let cache = data.join(PACKAGE_CACHE);
        let fill = || -> Result<()> {
            fs::create_dir_all(cache.join("a"))?;
            fs::write(cache.join("a/pkg"), "parsed")?;
            fs::write(cache.join("b"), "parsed")?;
            Ok(())
        };
        let nfc = BTreeSet::from(["/dev/nci0".to_owned()]);
        fill()?;
        apply(&dir, &nfc, &data)?;
        assert_eq!(entries(&cache)?, 0);
        fill()?;
        apply(&dir, &nfc, &data)?;
        assert_eq!(entries(&cache)?, 2);
        apply(&dir, &BTreeSet::new(), &data)?;
        assert_eq!(entries(&cache)?, 0);
        apply(&dir, &nfc, &work.path().join("fresh"))
            .expect_err("a missing data directory is an error");
        Ok(())
    }
}
