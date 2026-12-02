use std::io;
use std::path::Path;

use crate::files;

/// The `busctl` arguments that start Reef, or thaw it: the shell freezes a
/// backgrounded Reef, which then answers no call.
#[must_use]
pub fn wake_arguments() -> Vec<String> {
    [
        "--user",
        "call",
        "org.marathonos.Shell",
        "/org/marathonos/Shell/Navigation",
        "org.marathonos.Shell.Navigation1",
        "StartAppInBackground",
        "s",
        "shipwright-reef",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

/// The `busctl` arguments that ask Reef to show its install page for the
/// APK at `path`.
///
/// # Errors
/// The path is not a regular `.apk` file or is not UTF-8.
pub fn arguments(path: &Path) -> io::Result<Vec<String>> {
    let path = path.canonicalize()?;
    if !path.is_file()
        || !path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("apk"))
    {
        return Err(files::invalid("expected a regular .apk file"));
    }
    let path = path
        .to_str()
        .ok_or_else(|| files::invalid("APK path is not UTF-8"))?;
    let payload = serde_json::to_string(&serde_json::json!({"path": path}))?;
    Ok([
        "--user",
        "call",
        "org.marathonos.reef",
        "/org/shipwright/Keel/Actions",
        "org.shipwright.Keel.Actions",
        "Invoke",
        "ssa{sv}",
        "reef.open_apk",
        &payload,
        "0",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect())
}
