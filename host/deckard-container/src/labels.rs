//! SELinux labels for the files the host puts into Android. The images carry
//! their own; `overlay/`, what Android wrote over the images and the host's
//! `/dev/null` do not.

use std::cell::OnceCell;
use std::fs;
use std::os::unix::fs::FileTypeExt;
use std::path::Path;

use regex::Regex;
use rustix::fs::{XattrFlags, lgetxattr, lsetxattr};

use crate::Result;

const ATTRIBUTE: &str = "security.selinux";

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

/// Labels `tree`, which Android sees at `mount` (empty for `/`).
///
/// # Errors
/// A file cannot be read or labelled.
pub fn tree(contexts: &Contexts, tree: &Path, mount: &str) -> Result<()> {
    let mut pending = vec![(tree.to_path_buf(), mount.to_owned())];
    while let Some((path, android)) = pending.pop() {
        let file_type = fs::symlink_metadata(&path)?.file_type();
        // A whiteout hides an image's file: nothing opens it.
        if file_type.is_char_device() {
            continue;
        }
        let seen = if android.is_empty() { "/" } else { &android };
        if let Some(label) = contexts.label(seen, kind(file_type)) {
            set(&path, label)?;
        }
        if file_type.is_dir() {
            for entry in fs::read_dir(&path)? {
                let entry = entry?;
                let name = entry.file_name();
                let name = name.to_str().ok_or("file name is not UTF-8")?;
                pending.push((entry.path(), format!("{android}/{name}")));
            }
        }
    }
    Ok(())
}

/// Labels what the host gives Android: the overlay, the layers over the
/// images, and the home of Android's user, which Android skips when it
/// labels /data because it takes it for encrypted.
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
