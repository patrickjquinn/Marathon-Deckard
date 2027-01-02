#![allow(
    clippy::unwrap_used,
    reason = "the fake Shell's lock is never poisoned in this test"
)]

use std::collections::HashMap;
use std::env;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use deckard_bridge::shell_sync;
use deckard_core::runtime_state::SHELL_BUS_NAME;
use zbus::Connection;
use zbus::Variant as Value;
use zbus::interface;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

struct Ambience(Arc<Mutex<String>>);

#[interface(name = "org.marathonos.Shell.Ambience1")]
impl Ambience {
    fn get_ambience(&self) -> HashMap<String, Value<'static>> {
        let highlight = self.0.lock().unwrap().clone();
        let light = highlight == "#ff000000";
        HashMap::from([
            (
                "/desktop/jolla/theme/color_scheme".into(),
                Value::from(if light { "darkonlight" } else { "lightondark" }),
            ),
            (
                "/desktop/jolla/theme/color/highlight".into(),
                Value::from(highlight),
            ),
        ])
    }
}

fn colors(path: &Path) -> HashMap<String, String> {
    let content = fs::read_to_string(path).unwrap_or_default();
    let pairs = content
        .lines()
        .filter_map(|line| line.split_once(' '))
        .map(|(name, color)| (name.to_owned(), color.to_owned()));
    pairs.collect()
}

fn wait_for(what: &str, mut ready: impl FnMut() -> bool) -> TestResult {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !ready() {
        if Instant::now() > deadline {
            return Err(format!("timed out waiting for {what}").into());
        }
        thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

#[test]
fn mirrors_ambience_into_data_deckard() -> TestResult {
    if env::var_os("DECKARD_BRIDGE_PRIVATE_BUS").is_none() {
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let highlight = Arc::new(Mutex::new(String::from("#ff7df0d4")));
    let shell = zbus::block_on(Connection::session())?;
    zbus::block_on(shell.object_server().at(
        "/org/marathonos/Shell/Ambience",
        Ambience(Arc::clone(&highlight)),
    ))?;
    zbus::block_on(shell.request_name(SHELL_BUS_NAME))?;

    let palette = dir.path().join("deckard/palette");
    let bus = zbus::block_on(Connection::session())?;
    let palette_path = palette.clone();
    thread::spawn(move || shell_sync::sync_palette(&bus, &palette_path));
    wait_for("the first palette", || {
        colors(&palette)
            .get("system_accent1_100")
            .map(String::as_str)
            == Some("#ff7df0d4")
    })?;
    assert_eq!(colors(&palette)["system_primary_dark"], "#ff7df0d4");

    *highlight.lock().unwrap() = "#ffff8a3d".into();
    // A burst while GetAmbience is in flight never wedges the bus.
    for _ in 0..64 {
        zbus::block_on(shell.emit_signal(
            None::<&str>,
            "/org/marathonos/Shell/Ambience",
            "org.marathonos.Shell.Ambience1",
            "AmbienceChanged",
            &(HashMap::<String, Value<'static>>::new(),),
        ))?;
    }
    wait_for("the new palette", || {
        colors(&palette)
            .get("system_accent1_100")
            .map(String::as_str)
            == Some("#ffff8a3d")
    })?;
    assert_eq!(colors(&palette)["system_neutral1_900"], "#ff040404");

    let night = dir.path().join("deckard/night");
    let bus = zbus::block_on(Connection::session())?;
    shell_sync::sync_night(&bus, &night)?;
    let reads = |want: &str| fs::read_to_string(&night).is_ok_and(|now| now == want);
    wait_for("dark", || reads("yes\n"))?;
    *highlight.lock().unwrap() = "#ff000000".into();
    zbus::block_on(shell.emit_signal(
        None::<&str>,
        "/org/marathonos/Shell/Ambience",
        "org.marathonos.Shell.Ambience1",
        "AmbienceChanged",
        &(HashMap::<String, Value<'static>>::new(),),
    ))?;
    wait_for("light", || reads("no\n"))?;

    Ok(())
}

#[test]
fn android_display_follows_the_screen_and_the_front_app() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("deckard/display");
    let display = shell_sync::DisplaySync::new(&path, None);
    let read = || fs::read_to_string(&path).unwrap_or_default();
    let mut last = 0;
    let mut woke = || {
        let n = read()
            .strip_prefix("on ")
            .and_then(|n| n.trim_end().parse::<u64>().ok())
            .unwrap_or(0);
        let newer = n > last;
        last = n;
        newer
    };

    display.foreground("");
    assert_eq!(read(), "idle\n");
    display.foreground("deckard.org.example.app");
    assert!(woke());
    display.screen(false);
    assert_eq!(read(), "off\n");
    // The screen is off: a launch does not wake Android.
    display.wake();
    assert_eq!(read(), "off\n");
    display.screen(true);
    assert!(woke());
    // Leaving Android is the composer HAL's to act on.
    display.foreground("settings");
    assert_eq!(read(), "idle\n");
    // A window on its way wakes Android every time.
    display.wake();
    assert!(woke());
    display.wake();
    assert!(woke());
    display.foreground("deckard.not a package");
    assert_eq!(read(), "idle\n");
    Ok(())
}

#[test]
fn android_nfc_hears_the_phones_screen_and_lock() {
    assert_eq!(shell_sync::nfc_screen(false, true), "off-locked");
    assert_eq!(shell_sync::nfc_screen(false, false), "off-unlocked");
    assert_eq!(shell_sync::nfc_screen(true, true), "on-locked");
    assert_eq!(shell_sync::nfc_screen(true, false), "on-unlocked");
}
