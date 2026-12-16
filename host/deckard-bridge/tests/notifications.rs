#![allow(clippy::unwrap_used, reason = "test-only bus and payload fixtures")]

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use deckard_bridge::notifications::Notifications;
use deckard_core::messages;
use image::{DynamicImage, ImageFormat};
use serde_json::json;
use zbus::OwnedVariant as OwnedValue;
use zbus::interface;
use zbus::{Connection, connection::Builder};

type TestResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const HUB: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
/// How long an expected event may take: each state save fsyncs twice, which
/// takes seconds on a builder's busy disk.
const EVENT_WAIT: Duration = Duration::from_secs(15);

struct PrivateBus {
    daemon: Child,
    address: String,
    _directory: tempfile::TempDir,
}

impl PrivateBus {
    fn start() -> TestResult<Self> {
        let directory = tempfile::tempdir()?;
        let socket = directory.path().join("bus");
        let mut daemon = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address=1"])
            .arg(format!("--address=unix:path={}", socket.display()))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let stdout = daemon
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("missing daemon stdout"))?;
        let mut address = String::new();
        BufReader::new(stdout).read_line(&mut address)?;
        if address.trim().is_empty() {
            return Err(io::Error::other("dbus-daemon did not publish an address").into());
        }
        Ok(Self {
            daemon,
            address: address.trim().to_owned(),
            _directory: directory,
        })
    }

    fn connection(&self) -> TestResult<Connection> {
        Ok(zbus::block_on(
            Builder::address(self.address.as_str())
                .method_timeout(Duration::from_secs(3))
                .build(),
        )?)
    }
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

#[derive(Clone, Debug)]
struct NotifyCall {
    app_name: String,
    replaces_id: u32,
    app_icon: String,
    summary: String,
    body: String,
    actions: Vec<String>,
    hints: HashMap<String, OwnedValue>,
    timeout: i32,
}

#[derive(Default)]
struct Calls {
    notify: Vec<NotifyCall>,
    close: Vec<u32>,
}

struct FakeHub(Arc<Mutex<Calls>>);

#[interface(name = "org.freedesktop.Notifications")]
impl FakeHub {
    #[zbus(name = "Notify")]
    #[allow(
        clippy::too_many_arguments,
        reason = "freedesktop Notify has eight wire parameters"
    )]
    fn notify(
        &self,
        app_name: String,
        replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedValue>,
        expire_timeout: i32,
    ) -> u32 {
        let mut calls = self.0.lock().unwrap();
        calls.notify.push(NotifyCall {
            app_name,
            replaces_id,
            app_icon,
            summary,
            body,
            actions,
            hints,
            timeout: expire_timeout,
        });
        if replaces_id == 0 {
            40 + calls.notify.len() as u32
        } else {
            replaces_id
        }
    }

    #[zbus(name = "CloseNotification")]
    fn close_notification(&self, id: u32) {
        self.0.lock().unwrap().close.push(id);
    }
}

/// The saved state once it equals `want`, or as it is after `EVENT_WAIT`:
/// the close signal is handled on the bridge's own thread.
fn saved_settles(
    path: &std::path::Path,
    want: &serde_json::Value,
) -> TestResult<serde_json::Value> {
    let deadline = std::time::Instant::now() + EVENT_WAIT;
    loop {
        let saved = serde_json::from_slice(&std::fs::read(path)?)?;
        if &saved == want || std::time::Instant::now() > deadline {
            return Ok(saved);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn post(key: &str, title: &str, auto_cancel: bool) -> messages::Post {
    let message = json!({
        "key": key, "pkg": "org.example.App", "label": "Example",
        "title": title, "text": "<&>\"'", "content": true,
        "reply": {"action": "a1", "label": "Reply", "placeholder": "Type here"},
        "actions": [{"id": "a2", "label": "Archive"}],
        "category": "msg", "urgency": 2, "progress": {"max": 10, "current": 5},
        "autoCancel": auto_cancel,
    });
    messages::post(message.as_object().unwrap()).unwrap()
}

#[test]
fn private_bus_notify_replace_close_and_legacy_state() -> TestResult<()> {
    let bus = PrivateBus::start()?;
    let calls = Arc::new(Mutex::new(Calls::default()));
    let hub = zbus::block_on(
        Builder::address(bus.address.as_str())
            .name(HUB)
            .serve_at(PATH, FakeHub(calls.clone()))
            .build(),
    )?;
    let home = tempfile::tempdir()?;
    let state_path = home.path().join("state/deckard/notifications.json");
    let adapter = Notifications::new(
        bus.connection()?,
        state_path.clone(),
        home.path().join("icons"),
        Arc::new(|_| true),
    )?;

    let first = post("android-key", "First", false);
    adapter.post(&first)?;
    adapter.post(&first)?;
    {
        let calls = calls.lock().unwrap();
        assert_eq!(
            calls.notify.len(),
            1,
            "identical posts should not re-notify"
        );
        let notification = &calls.notify[0];
        assert_eq!(notification.app_name, "Example");
        assert_eq!(notification.replaces_id, 0);
        assert_eq!(notification.app_icon, "");
        assert_eq!(notification.summary, "First");
        assert_eq!(notification.body, "&lt;&amp;&gt;&quot;'");
        assert_eq!(
            notification.actions,
            ["default", "Open", "inline-reply", "Reply", "a2", "Archive"]
        );
        assert_eq!(notification.timeout, -1);
        assert!(notification.hints.contains_key("desktop-entry"));
        assert!(
            notification
                .hints
                .contains_key("x-kde-reply-placeholder-text")
        );
        assert!(notification.hints.contains_key("value"));
    }
    let persisted: serde_json::Value = serde_json::from_slice(&std::fs::read(&state_path)?)?;
    assert_eq!(persisted["android-key"]["id"], 41);
    assert_eq!(persisted["android-key"]["reply"], "a1");

    let restored = Notifications::new(
        bus.connection()?,
        state_path.clone(),
        home.path().join("icons"),
        Arc::new(|_| true),
    )?;
    restored.post(&first)?;
    assert_eq!(
        calls.lock().unwrap().notify.len(),
        1,
        "legacy digest must survive restart"
    );
    restored.post(&post("android-key", "Changed", false))?;
    assert_eq!(calls.lock().unwrap().notify[1].replaces_id, 41);
    restored.handle(
        json!({"t": "remove", "key": "android-key"})
            .as_object()
            .unwrap(),
    )?;
    assert_eq!(calls.lock().unwrap().close, [41]);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&std::fs::read(state_path)?)?,
        json!({})
    );
    drop(hub);
    Ok(())
}

#[test]
fn private_bus_actions_replies_and_dismissal_timing() -> TestResult<()> {
    let bus = PrivateBus::start()?;
    let calls = Arc::new(Mutex::new(Calls::default()));
    let hub = zbus::block_on(
        Builder::address(bus.address.as_str())
            .name(HUB)
            .serve_at(PATH, FakeHub(calls))
            .build(),
    )?;
    let home = tempfile::tempdir()?;
    let (tx, rx) = mpsc::sync_channel(8);
    let adapter = Notifications::new(
        bus.connection()?,
        home.path().join("notifications.json"),
        home.path().join("icons"),
        Arc::new(move |event| tx.try_send(serde_json::Value::Object(event)).is_ok()),
    )?;
    let _listener = adapter.listen()?;
    adapter.post(&post("tap", "Tap", false))?;
    zbus::block_on(hub.emit_signal(
        None::<&str>,
        PATH,
        HUB,
        "NotificationReplied",
        &(41_u32, "Hello"),
    ))?;
    assert_eq!(
        rx.recv_timeout(EVENT_WAIT)?,
        json!({"t": "reply", "key": "tap", "action": "a1", "text": "Hello"})
    );
    // The tap's grace counts from the tap: the close follows it at once so
    // a loaded machine stays well inside it.
    zbus::block_on(hub.emit_signal(
        None::<&str>,
        PATH,
        HUB,
        "ActionInvoked",
        &(41_u32, "default"),
    ))?;
    assert_eq!(
        rx.recv_timeout(EVENT_WAIT)?,
        json!({"t": "invoke", "key": "tap", "action": "default"})
    );
    zbus::block_on(hub.emit_signal(
        None::<&str>,
        PATH,
        HUB,
        "NotificationClosed",
        &(41_u32, 2_u32),
    ))?;
    assert!(
        rx.recv_timeout(Duration::from_millis(750)).is_err(),
        "a tapped non-auto-cancel row must not be dismissed"
    );
    assert_eq!(
        saved_settles(&home.path().join("notifications.json"), &json!({}))?,
        json!({})
    );

    adapter.post(&post("dismiss", "Dismiss", true))?;
    zbus::block_on(hub.emit_signal(
        None::<&str>,
        PATH,
        HUB,
        "NotificationClosed",
        &(42_u32, 2_u32),
    ))?;
    assert_eq!(
        rx.recv_timeout(EVENT_WAIT)?,
        json!({"t": "dismiss", "key": "dismiss"})
    );
    Ok(())
}

#[test]
fn private_bus_image_data_uses_freedesktop_struct_signature() -> TestResult<()> {
    let bus = PrivateBus::start()?;
    let calls = Arc::new(Mutex::new(Calls::default()));
    let _hub = zbus::block_on(
        Builder::address(bus.address.as_str())
            .name(HUB)
            .serve_at(PATH, FakeHub(calls.clone()))
            .build(),
    )?;
    let home = tempfile::tempdir()?;
    let adapter = Notifications::new(
        bus.connection()?,
        home.path().join("notifications.json"),
        home.path().join("icons"),
        Arc::new(|_| true),
    )?;
    let mut png = io::Cursor::new(Vec::new());
    DynamicImage::new_rgba8(2, 3).write_to(&mut png, ImageFormat::Png)?;
    let mut notification = post("image", "Image", false);
    notification.image = png.into_inner();
    adapter.post(&notification)?;
    let calls = calls.lock().unwrap();
    let image_data = &calls.notify[0].hints["image-data"];
    assert_eq!(image_data.value_signature().to_string(), "(iiibiiay)");
    Ok(())
}

struct Rig {
    bus: PrivateBus,
    hub: Connection,
    calls: Arc<Mutex<Calls>>,
    home: tempfile::TempDir,
}

impl Rig {
    fn start() -> TestResult<Self> {
        let bus = PrivateBus::start()?;
        let calls = Arc::new(Mutex::new(Calls::default()));
        let hub = zbus::block_on(
            Builder::address(bus.address.as_str())
                .name(HUB)
                .serve_at(PATH, FakeHub(calls.clone()))
                .build(),
        )?;
        Ok(Self {
            bus,
            hub,
            calls,
            home: tempfile::tempdir()?,
        })
    }

    fn adapter(&self, sent: mpsc::SyncSender<serde_json::Value>) -> TestResult<Notifications> {
        Notifications::new(
            self.bus.connection()?,
            self.home.path().join("notifications.json"),
            self.home.path().join("icons"),
            Arc::new(move |event| sent.try_send(serde_json::Value::Object(event)).is_ok()),
        )
    }

    fn notified(&self) -> usize {
        self.calls.lock().unwrap().notify.len()
    }
}

fn handle(adapter: &Notifications, message: serde_json::Value) -> TestResult<()> {
    adapter.handle(message.as_object().unwrap())
}

/// Gmail on every sync: mail it already showed, posted and cancelled again.
#[test]
fn a_repeat_cancelled_at_once_never_reaches_the_hub() -> TestResult<()> {
    let rig = Rig::start()?;
    let (tx, _rx) = mpsc::sync_channel(8);
    let adapter = rig.adapter(tx)?;
    adapter.post(&post("mail", "Mail", true))?;
    handle(&adapter, json!({"t": "remove", "key": "mail"}))?;
    assert_eq!(rig.calls.lock().unwrap().close, [41]);

    adapter.post(&post("mail", "Mail", true))?;
    handle(&adapter, json!({"t": "remove", "key": "mail"}))?;
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(
        rig.notified(),
        1,
        "a repeat removed within the settle shows nothing"
    );
    assert_eq!(rig.calls.lock().unwrap().close, [41]);
    Ok(())
}

#[test]
fn a_repeat_that_stays_comes_back_quietly_at_its_first_time() -> TestResult<()> {
    let rig = Rig::start()?;
    let (tx, _rx) = mpsc::sync_channel(8);
    let adapter = rig.adapter(tx)?;
    adapter.post(&post("mail", "Mail", true))?;
    handle(&adapter, json!({"t": "remove", "key": "mail"}))?;
    drop(adapter);

    // Across a restart, from what was saved.
    let (tx, _rx) = mpsc::sync_channel(8);
    let adapter = rig.adapter(tx)?;
    adapter.post(&post("mail", "Mail", true))?;
    let deadline = std::time::Instant::now() + EVENT_WAIT;
    while rig.notified() < 2 && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    let calls = rig.calls.lock().unwrap();
    assert_eq!(calls.notify.len(), 2);
    let hints = &calls.notify[1].hints;
    assert_eq!(hints["suppress-sound"], OwnedValue::from(true));
    let seen = i64::try_from(&hints["x-marathon-seen"]).unwrap();
    assert!(seen > 1_700_000_000_000, "first shown at {seen}");
    drop(calls);

    adapter.post(&post("mail", "New mail", true))?;
    let calls = rig.calls.lock().unwrap();
    assert_eq!(calls.notify.len(), 3, "new content shows at once");
    assert_eq!(calls.notify[2].replaces_id, 42);
    assert!(!calls.notify[2].hints.contains_key("x-marathon-seen"));
    Ok(())
}

#[test]
fn a_dismissed_notification_posted_again_unchanged_stays_dismissed() -> TestResult<()> {
    let rig = Rig::start()?;
    let (tx, rx) = mpsc::sync_channel(8);
    let adapter = rig.adapter(tx)?;
    let _listener = adapter.listen()?;
    adapter.post(&post("mail", "Mail", true))?;
    zbus::block_on(rig.hub.emit_signal(
        None::<&str>,
        PATH,
        HUB,
        "NotificationClosed",
        &(41_u32, 2_u32),
    ))?;
    assert_eq!(
        rx.recv_timeout(EVENT_WAIT)?,
        json!({"t": "dismiss", "key": "mail"})
    );
    adapter.post(&post("mail", "Mail", true))?;
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(rig.notified(), 1);

    adapter.post(&post("mail", "Another mail", true))?;
    assert_eq!(rig.notified(), 2, "new content in the same key is news");
    Ok(())
}

/// After Android starts, apps post again only in their own time.
#[test]
fn a_sync_leaves_rows_in_place_for_their_apps_to_post_again() -> TestResult<()> {
    let rig = Rig::start()?;
    let (tx, _rx) = mpsc::sync_channel(8);
    let adapter = rig.adapter(tx)?;
    adapter.post(&post("mail", "Mail", true))?;
    adapter.post(&post("chat", "Chat", false))?;
    handle(&adapter, json!({"t": "sync", "keys": ["chat"]}))?;
    assert!(rig.calls.lock().unwrap().close.is_empty());
    adapter.post(&post("mail", "Mail", true))?;
    assert_eq!(rig.notified(), 2, "the row stays where it was");
    Ok(())
}

/// What Android lists on connecting was posted while the bridge was away.
#[test]
fn what_android_lists_on_connecting_is_restored_quietly() -> TestResult<()> {
    let rig = Rig::start()?;
    let (tx, _rx) = mpsc::sync_channel(8);
    let adapter = rig.adapter(tx)?;
    handle(&adapter, json!({"t": "hello", "v": 1}))?;
    adapter.post(&post("mail", "Mail", true))?;
    handle(&adapter, json!({"t": "sync", "keys": ["mail"]}))?;
    adapter.post(&post("chat", "Chat", false))?;
    let calls = rig.calls.lock().unwrap();
    assert_eq!(calls.notify.len(), 2);
    let restored = &calls.notify[0].hints;
    assert_eq!(restored["suppress-sound"], OwnedValue::from(true));
    assert!(restored.contains_key("x-marathon-seen"));
    let posted = &calls.notify[1].hints;
    assert!(
        !posted.contains_key("x-marathon-seen"),
        "after the sync, a post is news"
    );
    Ok(())
}

/// Gmail after a restart: a summary and dozens of mails in two seconds.
#[test]
fn a_burst_from_one_app_is_announced_once() -> TestResult<()> {
    let rig = Rig::start()?;
    let (tx, _rx) = mpsc::sync_channel(8);
    let adapter = rig.adapter(tx)?;
    for key in ["one", "two", "three"] {
        adapter.post(&post(key, key, true))?;
    }
    let other = json!({"key": "other", "pkg": "org.example.Other", "title": "Other"});
    adapter.post(&messages::post(other.as_object().unwrap()).unwrap())?;
    let calls = rig.calls.lock().unwrap();
    let quiet: Vec<bool> = calls
        .notify
        .iter()
        .map(|call| call.hints.contains_key("x-marathon-seen"))
        .collect();
    assert_eq!(quiet, [false, true, true, false]);
    assert_eq!(
        calls.notify[1].hints["suppress-sound"],
        OwnedValue::from(true)
    );
    Ok(())
}
