//! The per-session Android property file, from the initialized base file.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use deckard_host_tools::{files, prop};

use crate::Result;

const MAX_BASE_BYTES: u64 = 1024 * 1024;
const SESSION_KEYS: &[&str] = &[
    prop!("host.user"),
    prop!("host.uid"),
    prop!("host.gid"),
    prop!("host_data_path"),
    prop!("background_start"),
    prop!("xdg_runtime_dir"),
    prop!("pulse_runtime_path"),
    prop!("wayland_display"),
    prop!("stub_sensors_hal"),
    "ro.sf.lcd_density",
];
/// The image's fingerprint, with `{brand}` and `{device}` for the phone's.
const FINGERPRINT_TEMPLATE: &str = prop!("build.fingerprint");
const FINGERPRINTS: &[&str] = &[
    "ro.build.fingerprint",
    "ro.system.build.fingerprint",
    "ro.system_ext.build.fingerprint",
    "ro.vendor.build.fingerprint",
    "ro.odm.build.fingerprint",
];

/// The maker, board and SoC from the device tree's first and last
/// `compatible` entries, such as `jolla,jp2601` and `mediatek,mt6858`.
#[derive(Debug, PartialEq, Eq)]
pub struct Identity {
    pub maker: String,
    pub device: String,
    pub soc_maker: String,
    pub soc: String,
}

impl Identity {
    /// # Errors
    /// None: a missing or unusual device tree gives `None`.
    #[must_use]
    pub fn from_device_tree(root: &Path) -> Option<Self> {
        let compatible = fs::read(root.join("compatible")).ok()?;
        let entries: Vec<&[u8]> = compatible
            .split(|byte| *byte == 0)
            .filter(|entry| !entry.is_empty())
            .collect();
        let pair = |entry: &&[u8]| {
            let text = std::str::from_utf8(entry).ok()?;
            let (maker, part) = text.split_once(',')?;
            let plain = |value: &str| {
                !value.is_empty()
                    && value.len() <= 64
                    && value.bytes().all(|byte| {
                        byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')
                    })
            };
            (plain(maker) && plain(part)).then(|| (maker.to_owned(), part.to_owned()))
        };
        let (maker, device) = pair(entries.first()?)?;
        let (soc_maker, soc) = pair(entries.last()?)?;
        (entries.len() > 1).then_some(Self {
            maker,
            device,
            soc_maker,
            soc,
        })
    }

    fn properties(&self) -> Vec<(&'static str, String)> {
        let maker = display_name(&self.maker);
        vec![
            ("ro.product.deckard.brand", maker.clone()),
            ("ro.product.deckard.manufacturer", maker),
            ("ro.product.deckard.device", self.device.clone()),
            ("ro.product.board", self.device.clone()),
            ("ro.build.product", self.device.clone()),
            ("ro.board.platform", self.soc.clone()),
            ("ro.soc.manufacturer", display_name(&self.soc_maker)),
            ("ro.soc.model", self.soc.to_ascii_uppercase()),
        ]
    }
}

/// A device-tree vendor prefix as the maker writes its name.
fn display_name(prefix: &str) -> String {
    match prefix {
        "brcm" => "Broadcom".into(),
        "mediatek" => "MediaTek".into(),
        "pine64" => "PINE64".into(),
        "qcom" => "Qualcomm".into(),
        "raspberrypi" => "Raspberry Pi".into(),
        _ => {
            let mut chars = prefix.chars();
            chars.next().map_or_else(String::new, |first| {
                first.to_ascii_uppercase().to_string() + chars.as_str()
            })
        }
    }
}

fn value<'a>(fields: &'a HashMap<String, String>, key: &str) -> Result<&'a str> {
    let value = fields
        .get(key)
        .ok_or(format!("missing session field: {key}"))?;
    if value.is_empty() || value.len() > 4096 || value.chars().any(char::is_control) {
        return Err(format!("invalid session property: {key}").into());
    }
    Ok(value)
}

/// `base` without the session keys, then the session's values.
///
/// # Errors
/// The base file or a session field is invalid.
pub fn render(
    base: &str,
    fields: &HashMap<String, String>,
    sensors_available: bool,
    identity: Option<&Identity>,
) -> Result<String> {
    let base_ok = !base.is_empty() && base.len() as u64 <= MAX_BASE_BYTES && !base.contains('\0');
    crate::ensure(base_ok, "invalid base property file")?;
    let uid = value(fields, "user_id")?;
    let gid = value(fields, "group_id")?;
    crate::ensure(uid.parse::<u32>().is_ok(), "invalid user ID")?;
    crate::ensure(gid.parse::<u32>().is_ok(), "invalid group ID")?;
    let user = value(fields, "user_name")?;
    let plain = user
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'));
    crate::ensure(user.len() <= 64 && plain, "invalid user name")?;
    let data = value(fields, "deckard_data")?;
    crate::ensure(data.starts_with('/'), "Android data path must be absolute")?;
    let background = value(fields, "background_start")?;
    crate::ensure(
        matches!(background, "true" | "false"),
        "invalid background_start",
    )?;
    let density: u16 = value(fields, "lcd_density")?
        .parse()
        .map_err(|_| "invalid LCD density")?;
    crate::ensure(density <= 1000, "LCD density is out of range")?;

    let mut result = String::new();
    let mut template = None;
    let mut keys = Vec::new();
    for line in base.lines() {
        crate::ensure(!line.contains('\r'), "invalid base property line")?;
        let (key, value) = line.split_once('=').unwrap_or((line, ""));
        if key == FINGERPRINT_TEMPLATE {
            template = Some(value);
        }
        keys.push(key);
        let session = SESSION_KEYS.contains(&key) && (key != "ro.sf.lcd_density" || density != 0);
        if key != FINGERPRINT_TEMPLATE && !session {
            result.push_str(line);
            result.push('\n');
        }
    }
    let identity_properties = identity.map(Identity::properties).unwrap_or_default();
    for (key, value) in &identity_properties {
        if !keys.contains(key) {
            let _ = writeln!(result, "{key}={value}");
        }
    }
    if let Some(template) = template {
        let named = |key: &str| {
            let base = base
                .lines()
                .find_map(|line| line.strip_prefix(key)?.strip_prefix('='));
            let found = identity_properties.iter().find(|(name, _)| *name == key);
            base.map(str::to_owned)
                .or_else(|| found.map(|(_, value)| value.clone()))
        };
        let brand = named("ro.product.deckard.brand").unwrap_or_else(|| "deckard".into());
        let device = named("ro.product.deckard.device").unwrap_or_else(|| "deckard".into());
        let brand = brand.replace(' ', "");
        let fingerprint = template
            .replace("{brand}", &brand)
            .replace("{device}", &device);
        if !fingerprint.contains(['{', '}', ' ']) {
            for key in FINGERPRINTS.iter().filter(|key| !keys.contains(key)) {
                let _ = writeln!(result, "{key}={fingerprint}");
            }
        }
    }
    for (key, entry) in [
        (prop!("host.user"), user),
        (prop!("host.uid"), uid),
        (prop!("host.gid"), gid),
        (prop!("host_data_path"), data),
        (prop!("background_start"), background),
        (prop!("xdg_runtime_dir"), "/run/xdg"),
        (prop!("pulse_runtime_path"), "/run/xdg/pulse"),
        (prop!("wayland_display"), "wayland-0"),
    ] {
        let _ = writeln!(result, "{key}={entry}");
    }
    if !sensors_available {
        let _ = writeln!(result, "{}=1", prop!("stub_sensors_hal"));
    }
    if density != 0 {
        let _ = writeln!(result, "ro.sf.lcd_density={density}");
    }
    Ok(result)
}

fn owned(path: &Path, message: &str) -> Result<fs::Metadata> {
    let metadata = fs::symlink_metadata(path)?;
    let mine = metadata.uid() == rustix::process::geteuid().as_raw();
    crate::ensure(mine && !metadata.is_symlink(), message)?;
    Ok(metadata)
}

/// Writes `deckard.prop` for the session of `uid`.
///
/// # Errors
/// The base file or work directory is untrusted, the session does not
/// belong to `uid`, or the file cannot be written.
pub fn write(work: &Path, fields: &HashMap<String, String>, uid: u32) -> Result<()> {
    let base_path = work.join("deckard_base.prop");
    let untrusted = "untrusted base property file";
    let base = owned(&base_path, untrusted)?;
    crate::ensure(base.is_file() && base.len() <= MAX_BASE_BYTES, untrusted)?;
    crate::ensure(
        value(fields, "user_id")? == uid.to_string(),
        "session UID does not match property UID",
    )?;
    let base = fs::read_to_string(&base_path)?;
    let sensors = Path::new("/usr/bin/waydroid-sensord").exists();
    let identity = Identity::from_device_tree(Path::new("/proc/device-tree"));
    let properties = render(&base, fields, sensors, identity.as_ref())?;
    let untrusted = "untrusted Android work directory";
    let directory = owned(work, untrusted)?;
    crate::ensure(
        directory.is_dir() && directory.mode() & 0o022 == 0,
        untrusted,
    )?;
    Ok(files::replace(
        &work.join("deckard.prop"),
        properties.as_bytes(),
        0o644,
    )?)
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appends_session_properties_without_duplicate_density() -> Result<()> {
        let fields = HashMap::from([
            ("user_id".into(), "1000".into()),
            ("group_id".into(), "1000".into()),
            ("user_name".into(), "user".into()),
            ("deckard_data".into(), "/home/user/data".into()),
            ("background_start".into(), "true".into()),
            ("lcd_density".into(), "254".into()),
        ]);
        let result = render(
            "ro.hardware.egl=mesa\nro.sf.lcd_density=200\n",
            &fields,
            false,
            None,
        )?;
        assert!(result.contains("ro.hardware.egl=mesa\n"));
        assert!(result.contains("deckard.host_data_path=/home/user/data\n"));
        assert_eq!(result.matches("ro.sf.lcd_density=").count(), 1);
        assert!(result.contains("deckard.stub_sensors_hal=1\n"));
        Ok(())
    }

    #[test]
    fn rejects_property_injection() {
        let fields = HashMap::from([
            ("user_id".into(), "1000".into()),
            ("group_id".into(), "1000".into()),
            ("user_name".into(), "user\nro.adb.secure=0".into()),
            ("deckard_data".into(), "/home/user/data".into()),
            ("background_start".into(), "true".into()),
            ("lcd_density".into(), "254".into()),
        ]);
        assert!(render("ro.adb.secure=1\n", &fields, false, None).is_err());
    }

    #[test]
    fn zero_density_keeps_image_default() -> Result<()> {
        let fields = HashMap::from([
            ("user_id".into(), "1000".into()),
            ("group_id".into(), "1000".into()),
            ("user_name".into(), "user".into()),
            ("deckard_data".into(), "/home/user/data".into()),
            ("background_start".into(), "true".into()),
            ("lcd_density".into(), "0".into()),
        ]);
        let result = render("ro.sf.lcd_density=254\n", &fields, false, None)?;
        assert_eq!(result.matches("ro.sf.lcd_density=254").count(), 1);
        Ok(())
    }

    #[test]
    fn names_the_phone_from_its_device_tree() -> Result<()> {
        let root = tempfile::tempdir()?;
        fs::write(
            root.path().join("compatible"),
            b"jolla,jp2601\0mediatek,mt6858\0",
        )?;
        let identity = Identity::from_device_tree(root.path()).ok_or("no identity")?;
        let fields = HashMap::from([
            ("user_id".into(), "1000".into()),
            ("group_id".into(), "1000".into()),
            ("user_name".into(), "user".into()),
            ("deckard_data".into(), "/home/user/data".into()),
            ("background_start".into(), "true".into()),
            ("lcd_density".into(), "0".into()),
        ]);
        let base = "deckard.build.fingerprint={brand}/lineage_x/{device}:16/BP4A/1:userdebug/test-keys\n\
                    ro.product.deckard.model=Jolla Phone (JP2601)\n";
        let result = render(base, &fields, true, Some(&identity))?;
        for line in [
            "ro.product.deckard.brand=Jolla\n",
            "ro.product.deckard.manufacturer=Jolla\n",
            "ro.product.deckard.device=jp2601\n",
            "ro.product.board=jp2601\n",
            "ro.board.platform=mt6858\n",
            "ro.soc.manufacturer=MediaTek\n",
            "ro.soc.model=MT6858\n",
            "ro.build.fingerprint=Jolla/lineage_x/jp2601:16/BP4A/1:userdebug/test-keys\n",
            "ro.vendor.build.fingerprint=Jolla/lineage_x/jp2601:16/BP4A/1:userdebug/test-keys\n",
        ] {
            assert!(result.contains(line), "{line:?} missing from {result}");
        }
        assert!(!result.contains("deckard.build.fingerprint="));
        Ok(())
    }

    #[test]
    fn keeps_the_image_name_without_a_device_tree() -> Result<()> {
        let root = tempfile::tempdir()?;
        assert!(Identity::from_device_tree(root.path()).is_none());
        fs::write(root.path().join("compatible"), b"linux,dummy-virt\0")?;
        assert!(Identity::from_device_tree(root.path()).is_none());
        Ok(())
    }
}
