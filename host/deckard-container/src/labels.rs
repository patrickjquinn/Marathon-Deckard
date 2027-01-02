//! SELinux labels for the files the host puts into Android. The images carry
//! their own; `overlay/`, what Android wrote over the images and the host's
//! `/dev/null` do not.

use std::cell::OnceCell;
use std::fs;
use std::os::fd::OwnedFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::Path;

use regex::Regex;
use rustix::fs::{
    CWD, Gid, Mode, OFlags, Uid, XattrFlags, fchmod, fchown, fsetxattr, lgetxattr, lsetxattr,
    mkdirat, openat,
};
use rustix::io::Errno;

use crate::Result;

const ATTRIBUTE: &str = "security.selinux";
/// Android's `media_rw`, which owns shared storage.
const MEDIA_RW: u32 = 1023;
const FOLDER: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

struct Rule {
    spec: String,
    /// What `spec` starts with before its first regex character.
    stem: String,
    kind: Option<char>,
    label: String,
    regex: OnceCell<Option<Regex>>,
}

impl Rule {
    fn parse(line: &str) -> Option<Self> {
        let mut fields = line.split('#').next()?.split_whitespace();
        let spec = fields.next()?.to_owned();
        let (kind, label) = match (fields.next()?, fields.next()) {
            (kind, Some(label)) => (kind.chars().nth(1), label),
            (label, None) => (None, label),
        };
        let mut stem = String::new();
        let mut chars = spec.chars();
        while let Some(c) = chars.next() {
            match c {
                '\\' => stem.extend(chars.next()),
                '.' | '^' | '$' | '?' | '*' | '+' | '|' | '[' | '(' | '{' => break,
                c => stem.push(c),
            }
        }
        // A quantifier applies to the character before it.
        if let Some(rest) = spec.replace('\\', "").strip_prefix(&stem)
            && rest.starts_with(['?', '*', '{'])
        {
            stem.pop();
        }
        Some(Self {
            spec,
            stem,
            kind,
            label: label.to_owned(),
            regex: OnceCell::new(),
        })
    }

    fn exact(&self) -> bool {
        self.stem == self.spec.replace('\\', "")
    }

    fn matches(&self, path: &str, kind: char) -> bool {
        if self.kind.is_some_and(|wanted| wanted != kind) || !path.starts_with(&self.stem) {
            return false;
        }
        if self.exact() {
            return path == self.stem;
        }
        self.regex
            .get_or_init(|| Regex::new(&format!("^(?:{})$", self.spec)).ok())
            .as_ref()
            .is_some_and(|regex| regex.is_match(path))
    }
}

/// Android's and Marathon's `file_contexts`. As in Android's libselinux, a
/// path without regex characters wins, then the last rule that matches.
pub struct Contexts(Vec<Rule>);

impl Contexts {
    #[must_use]
    pub fn parse(text: &str) -> Self {
        let mut rules: Vec<_> = text.lines().filter_map(Rule::parse).collect();
        rules.reverse();
        rules.sort_by_key(|rule| !rule.exact());
        Self(rules)
    }

    #[must_use]
    pub fn label(&self, path: &str, kind: char) -> Option<&str> {
        self.0
            .iter()
            .find(|rule| rule.matches(path, kind))
            .map(|rule| rule.label.as_str())
            .filter(|label| *label != "<<none>>")
    }
}

fn kind(kind: fs::FileType) -> char {
    if kind.is_dir() {
        'd'
    } else if kind.is_symlink() {
        'l'
    } else if kind.is_char_device() {
        'c'
    } else if kind.is_block_device() {
        'b'
    } else if kind.is_socket() {
        's'
    } else if kind.is_fifo() {
        'p'
    } else {
        '-'
    }
}

/// Sets `path`'s label unless it already has it.
///
/// # Errors
/// The file system keeps no labels, or the policy has no such type.
pub fn set(path: &Path, label: &str) -> Result<()> {
    let value = format!("{label}\0");
    let mut current = [0; 256];
    if lgetxattr(path, ATTRIBUTE, &mut current)
        .is_ok_and(|length| current.get(..length) == Some(value.as_bytes()))
    {
        return Ok(());
    }
    lsetxattr(path, ATTRIBUTE, value.as_bytes(), XattrFlags::empty())
        .map_err(|error| format!("label {} {label}: {error}", path.display()).into())
}

/// Whether `path` exists without a label; SELinux names that one itself.
fn unlabeled(path: &Path) -> bool {
    let mut label = [0; 256];
    path.exists()
        && lgetxattr(path, ATTRIBUTE, &mut label)
            .map_or(true, |_| label.starts_with(b"u:object_r:unlabeled:s0\0"))
}

/// Where apps keep their data: installd labels those for each app.
fn app_home(android: &str) -> bool {
    let mut parts = android.split('/').skip(1);
    match (parts.next(), parts.next()) {
        (Some("data"), Some("data")) => parts.count() > 0,
        (Some("data"), Some("user" | "user_de")) => parts.count() > 1,
        _ => false,
    }
}

/// Labels `tree`, which Android sees at `mount` (empty for `/`), its root
/// last.
///
/// # Errors
/// A file cannot be read or labelled.
pub fn tree(contexts: &Contexts, tree: &Path, mount: &str) -> Result<()> {
    let file_type = fs::symlink_metadata(tree)?.file_type();
    // A whiteout hides an image's file: nothing opens it.
    if file_type.is_char_device() || app_home(mount) {
        return Ok(());
    }
    if file_type.is_dir() {
        for entry in fs::read_dir(tree)? {
            let entry = entry?;
            let name = entry.file_name();
            self::tree(
                contexts,
                &entry.path(),
                &format!("{mount}/{}", name.to_string_lossy()),
            )?;
        }
    }
    let seen = if mount.is_empty() { "/" } else { mount };
    match contexts.label(seen, kind(file_type)) {
        Some(label) => set(tree, label),
        None => Ok(()),
    }
}

/// Opens `name` in `parent`, making it unless it is there. Root does this in
/// a folder the user owns, so it follows no links.
fn folder(parent: &OwnedFd, name: &str, owner: u32, mode: u32, label: &str) -> Result<OwnedFd> {
    let made = match mkdirat(parent, name, Mode::RWXU) {
        Ok(()) => true,
        Err(Errno::EXIST) => false,
        Err(error) => return Err(error.into()),
    };
    let folder = openat(parent, name, FOLDER, Mode::empty())?;
    if made {
        let (uid, gid) = (Uid::from_raw(owner), Gid::from_raw(owner));
        fchown(&folder, Some(uid), Some(gid))?;
        fchmod(&folder, Mode::from_raw_mode(mode))?;
    }
    let label = format!("{label}\0");
    fsetxattr(&folder, ATTRIBUTE, label.as_bytes(), XattrFlags::empty())?;
    Ok(folder)
}

/// Labels what the host gives Android: the overlay, the layers over the
/// images, and the home of Android's user, which Android skips when it
/// labels /data because it takes it for encrypted. Data from before SELinux
/// has no labels at all, and Android opens some of it before it labels it.
/// The folders the host fills on a first start, before Android labels /data,
/// are made here: what goes into them takes their label.
///
/// # Errors
/// As for [`tree`].
pub fn apply(contexts: &Path, work: &Path, data: &Path) -> Result<()> {
    let contexts = Contexts::parse(&fs::read_to_string(contexts)?);
    for (layer, mount) in [
        ("overlay", ""),
        ("overlay_rw/system", ""),
        ("overlay_rw/vendor", "/vendor"),
    ] {
        let layer = work.join(layer);
        if layer.is_dir() {
            tree(&contexts, &layer, mount)?;
        }
    }
    if unlabeled(data) || unlabeled(&data.join("misc/profiles/cur/0")) {
        tree(&contexts, data, "/data")?;
    }
    let owner = fs::metadata(data)?.uid();
    let root = openat(CWD, data, FOLDER, Mode::empty())?;
    folder(
        &root,
        "deckard",
        owner,
        0o755,
        "u:object_r:deckard_data_file:s0",
    )?;
    tree(&contexts, &data.join("deckard"), "/data/deckard")?;
    let media = folder(
        &root,
        "media",
        MEDIA_RW,
        0o770,
        "u:object_r:media_userdir_file:s0",
    )?;
    folder(
        &media,
        "0",
        MEDIA_RW,
        0o770,
        "u:object_r:media_rw_data_file:s0",
    )?;
    let home = data.join("user/0");
    if home.is_dir() {
        set(&home, "u:object_r:system_data_file:s0")?;
    }
    // Commands the host runs in Android hand it to Android's services.
    set(Path::new("/dev/null"), "u:object_r:null_device:s0")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaves_app_data_to_installd() {
        for home in ["/data/data/a.b", "/data/user/0/a.b", "/data/user_de/0/a.b"] {
            assert!(app_home(home), "{home}");
        }
        for other in [
            "",
            "/data",
            "/data/data",
            "/data/user_de/0",
            "/data/misc/keystore",
            "/system/data/data/x",
        ] {
            assert!(!app_home(other), "{other}");
        }
    }

    #[test]
    fn picks_the_rule_android_picks() {
        let contexts = Contexts::parse(
            r"
# comment
/                                   u:object_r:rootfs:s0
/system(/.*)?                       u:object_r:system_file:s0
/system/bin/sh                 --   u:object_r:shell_exec:s0
/(vendor|system/vendor)(/.*)?       u:object_r:vendor_file:s0
/(vendor|system/vendor)/etc(/.*)?   u:object_r:vendor_configs_file:s0
/vendor/lib(64)?/libdrm\.so         u:object_r:same_process_hal_file:s0
/vendor/lib64/hw/gralloc\.minigbm.*\.so u:object_r:same_process_hal_file:s0
/data/misc/skip                     <<none>>
",
        );
        for (path, kind, label) in [
            ("/", 'd', Some("rootfs")),
            ("/system", 'd', Some("system_file")),
            ("/system/bin/sh", '-', Some("shell_exec")),
            ("/system/bin/sh", 'd', Some("system_file")),
            ("/vendor/etc/init/a.rc", '-', Some("vendor_configs_file")),
            (
                "/vendor/lib64/libdrm.so",
                '-',
                Some("same_process_hal_file"),
            ),
            ("/vendor/lib/libdrm.so", '-', Some("same_process_hal_file")),
            ("/vendor/lib64/libdrmx.so", '-', Some("vendor_file")),
            (
                "/vendor/lib64/hw/gralloc.minigbm_gbm_mesa.so",
                '-',
                Some("same_process_hal_file"),
            ),
            ("/data/misc/skip", '-', None),
            ("/odm", 'd', None),
        ] {
            let expected = label.map(|label| format!("u:object_r:{label}:s0"));
            assert_eq!(contexts.label(path, kind), expected.as_deref(), "{path}");
        }
    }
}
