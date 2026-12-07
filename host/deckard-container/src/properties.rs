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

/// The phone's maker, device and SoC as the host knows them: from the device
/// tree's first and last `compatible` entries (`jolla,jp2601` and
/// `mediatek,mt6858`), or from DMI on hosts without one.
#[derive(Debug, PartialEq, Eq)]
pub struct Identity {
    pub maker: String,
    pub device: String,
    /// Only from DMI: Init already takes a device tree's `model`.
    pub model: Option<String>,
    /// The SoC's maker and part, such as `MediaTek` and `mt6858`.
    pub soc: Option<(String, String)>,
}

fn plain(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

impl Identity {
    /// The device tree's identity, else DMI's.
    #[must_use]
    pub fn probe() -> Option<Self> {
        Self::from_device_tree(Path::new("/proc/device-tree"))
            .or_else(|| Self::from_dmi(Path::new("/sys/class/dmi/id")))
    }

    #[must_use]
    pub fn from_device_tree(root: &Path) -> Option<Self> {
        let compatible = fs::read(root.join("compatible")).ok()?;
        let entries: Vec<&[u8]> = compatible
            .split(|byte| *byte == 0)
            .filter(|entry| !entry.is_empty())
            .collect();
        let pair = |entry: &&[u8]| {
            let (maker, part) = std::str::from_utf8(entry).ok()?.split_once(',')?;
            (plain(maker) && plain(part)).then(|| (display_name(maker), part.to_owned()))
        };
        let (maker, device) = pair(entries.first()?)?;
        let soc = pair(entries.last()?)?;
        (entries.len() > 1).then_some(Self {
            maker,
            device,
            model: None,
            soc: Some(soc),
        })
    }

    #[must_use]
    pub fn from_dmi(root: &Path) -> Option<Self> {
        let read = |name: &str| {
            let value = fs::read_to_string(root.join(name)).ok()?;
            let value = value.trim();
            let printable = value.len() <= 64 && !value.chars().any(char::is_control);
            (!value.is_empty() && printable).then(|| value.to_owned())
        };
        let (maker, model) = (read("sys_vendor")?, read("product_name")?);
        let device: String = model
            .to_ascii_lowercase()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        Some(Self {
            maker,
            device,
            model: Some(model),
            soc: None,
        })
    }

    fn properties(&self) -> Vec<(&'static str, String)> {
        let mut properties = vec![
            ("ro.product.deckard.brand", self.maker.clone()),
            ("ro.product.deckard.manufacturer", self.maker.clone()),
            ("ro.product.deckard.device", self.device.clone()),
            ("ro.product.board", self.device.clone()),
            ("ro.build.product", self.device.clone()),
        ];
        if let Some(model) = &self.model {
            properties.push(("ro.product.deckard.model", model.clone()));
        }
        if let Some((maker, part)) = &self.soc {
            properties.push(("ro.board.platform", part.clone()));
            properties.push(("ro.soc.manufacturer", maker.clone()));
            properties.push(("ro.soc.model", part.to_ascii_uppercase()));
        }
        properties
    }
}

/// A device-tree vendor prefix as the maker writes its name.
fn display_name(prefix: &str) -> String {
    match prefix {
        "brcm" => "Broadcom".into(),
        "fsl" | "nxp" => "NXP".into(),
        "mediatek" => "MediaTek".into(),
        "nvidia" => "NVIDIA".into(),
        "pine64" => "PINE64".into(),
        "qcom" => "Qualcomm".into(),
        "raspberrypi" => "Raspberry Pi".into(),
        "ti" => "Texas Instruments".into(),
        _ => {
            let mut chars = prefix.chars();
            chars.next().map_or_else(String::new, |first| {
                first.to_ascii_uppercase().to_string() + chars.as_str()
            })
        }
    }
}

/// The kernel command line Android reads: the boot parameters an Android
/// bootloader would pass, and nothing else of the host's (its root device,
/// image paths and UUIDs stay out of Android). `androidboot.hardware`, the
/// SoC, is what sets `ro.hardware`; no property file can.
#[must_use]
pub fn android_cmdline(host: &str, identity: Option<&Identity>) -> String {
    let mut words: Vec<String> = host
        .split_whitespace()
        .filter(|word| word.starts_with("androidboot."))
        .map(str::to_owned)
        .collect();
    if let Some((_, soc)) = identity.and_then(|identity| identity.soc.as_ref()) {
        words.retain(|word| !word.starts_with("androidboot.hardware="));
        words.push(format!("androidboot.hardware={soc}"));
    }
    let mut line = words.join(" ");
    line.push('\n');
    line
}

/// Writes [`android_cmdline`] for this host to `path`.
///
/// # Errors
/// The host's command line can't be read or the file can't be written.
pub fn write_android_cmdline(path: &Path) -> Result<()> {
    let host = fs::read_to_string("/proc/cmdline")?;
    let line = android_cmdline(&host, Identity::probe().as_ref());
    Ok(files::replace(path, line.as_bytes(), 0o644)?)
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
        let brand: String = brand.chars().filter(char::is_ascii_alphanumeric).collect();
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
    let identity = Identity::probe();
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
    fn names_other_ports_by_their_makers() -> Result<()> {
        let root = tempfile::tempdir()?;
        for (compatible, expected) in [
            (
                &b"purism,librem5r4\0purism,librem5\0fsl,imx8mq\0"[..],
                ("Purism", "librem5r4", "NXP", "imx8mq"),
            ),
            (
                b"pine64,pinephone-1.2\0pine64,pinephone\0allwinner,sun50i-a64\0",
                ("PINE64", "pinephone-1.2", "Allwinner", "sun50i-a64"),
            ),
            (
                b"raspberrypi,5-model-b\0brcm,bcm2712\0",
                ("Raspberry Pi", "5-model-b", "Broadcom", "bcm2712"),
            ),
            (
                b"zinwa,q25\0mediatek,mt8781\0mediatek,mt6789\0",
                ("Zinwa", "q25", "MediaTek", "mt6789"),
            ),
        ] {
            fs::write(root.path().join("compatible"), compatible)?;
            let identity = Identity::from_device_tree(root.path()).ok_or("no identity")?;
            let (maker, device, soc_maker, soc) = expected;
            assert_eq!(
                (identity.maker.as_str(), identity.device.as_str()),
                (maker, device)
            );
            assert_eq!(identity.soc, Some((soc_maker.to_owned(), soc.to_owned())));
        }
        Ok(())
    }

    #[test]
    fn names_a_pc_from_dmi() -> Result<()> {
        let root = tempfile::tempdir()?;
        fs::write(root.path().join("sys_vendor"), "QEMU\n")?;
        fs::write(
            root.path().join("product_name"),
            "Standard PC (Q35 + ICH9, 2009)\n",
        )?;
        let identity = Identity::from_dmi(root.path()).ok_or("no identity")?;
        assert_eq!(identity.maker, "QEMU");
        assert_eq!(identity.device, "standard_pc__q35___ich9__2009_");
        assert_eq!(
            identity.model.as_deref(),
            Some("Standard PC (Q35 + ICH9, 2009)")
        );
        assert_eq!(identity.soc, None);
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

    #[test]
    fn android_sees_only_boot_parameters() {
        let identity = Identity {
            maker: "Jolla".into(),
            device: "jp2601".into(),
            model: None,
            soc: Some(("MediaTek".into(), "mt6858".into())),
        };
        let host = "initrd=\\jp2601-boot\\initramfs pmos_root_uuid=a0195c72 console=tty0\n";
        assert_eq!(
            android_cmdline(host, Some(&identity)),
            "androidboot.hardware=mt6858\n"
        );
        assert_eq!(
            android_cmdline("quiet androidboot.serialno=1 root=/dev/sda", None),
            "androidboot.serialno=1\n"
        );
    }
}
