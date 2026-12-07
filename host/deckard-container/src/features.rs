//! Android features that need the host's hardware, as permission files in
//! the container's `vendor/etc/host-permissions`, written at each start for
//! the hardware the host has then.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::Path;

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

#[cfg(test)]
mod tests {
    use super::*;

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
}
