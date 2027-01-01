//! The HAL as Android sees it: registered with a service manager and called
//! over a real Binder device, with the host's end of its socket read here.
//! Needs a binderfs of its own (`DECKARD_BINDERFS`) and, where SELinux
//! decides who is a Binder device's context manager, its leave; it skips
//! without the variable. docs/vibrator.md runs it in a virtual machine.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]

use std::env;
use std::io::Write;
use std::os::fd::OwnedFd;
use std::path::Path;
use std::process::{Child, Command};
use std::sync::mpsc::{Sender, channel};
use std::time::Duration;

use deckard_core::vibration::{self, Step};
use rsbinder::{
    Binder, Interface, Parcel, ProcessState, Remotable, SIBinder, Stability, StatusCode,
};
use rustix::net::{
    AddressFamily, RecvFlags, SocketAddrUnix, SocketFlags, SocketType, accept, bind, listen, recv,
    socket_with, sockopt,
};

const VIBRATOR: &str = "android.hardware.vibrator.IVibrator";
const WAIT: Duration = Duration::from_secs(5);

struct Manager(Sender<(String, SIBinder)>);

impl Remotable for Manager {
    fn descriptor() -> &'static str {
        "android.os.IServiceManager"
    }

    fn on_transact(
        &self,
        code: u32,
        request: &mut Parcel,
        reply: &mut Parcel,
    ) -> rsbinder::Result<()> {
        if code != 5 {
            return Err(StatusCode::UnknownTransaction);
        }
        let added = (request.read()?, request.read()?);
        self.0.send(added).unwrap();
        reply.write(&0i32)
    }

    fn on_dump(&self, _: &mut dyn Write, _: &[String]) -> rsbinder::Result<()> {
        Ok(())
    }
}

struct Hal(Child);

impl Drop for Hal {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn host(path: &Path) -> OwnedFd {
    let (unix, packets) = (AddressFamily::UNIX, SocketType::SEQPACKET);
    let listener = socket_with(unix, packets, SocketFlags::CLOEXEC, None).unwrap();
    bind(&listener, &SocketAddrUnix::new(path).unwrap()).unwrap();
    listen(&listener, 4).unwrap();
    listener
}

fn played(socket: &OwnedFd) -> Vec<Step> {
    let mut buffer = [0; vibration::MAX_BYTES];
    sockopt::set_socket_timeout(socket, sockopt::Timeout::Recv, Some(WAIT)).unwrap();
    let (_, length) = recv(socket, &mut buffer, RecvFlags::empty()).unwrap();
    vibration::parse(&buffer[..length]).expect("a valid message")
}

/// The reply, after its exception code.
fn call(vibrator: &SIBinder, code: u32, write: impl FnOnce(&mut Parcel)) -> (i32, Option<Parcel>) {
    let mut data = Parcel::new();
    for word in [0i32, -1, 0x5359_5354] {
        data.write(&word).unwrap();
    }
    data.write(VIBRATOR).unwrap();
    write(&mut data);
    let proxy = vibrator.as_proxy().unwrap();
    let mut reply = proxy.submit_transact(code, &data, 0).unwrap().unwrap();
    (reply.read().unwrap(), Some(reply))
}

fn int(vibrator: &SIBinder, code: u32) -> i32 {
    let (exception, reply) = call(vibrator, code, |_| {});
    assert_eq!(exception, 0);
    reply.unwrap().read().unwrap()
}

fn on(vibrator: &SIBinder, ms: i32) -> i32 {
    let write = |data: &mut Parcel| {
        data.write(&ms).unwrap();
        data.write(&None::<SIBinder>).unwrap();
    };
    call(vibrator, 3, write).0
}

#[test]
fn android_finds_it_and_the_host_plays_it() {
    let Some(binderfs) = env::var_os("DECKARD_BINDERFS") else {
        return;
    };
    let device = Path::new(&binderfs).join("binder");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vibrator.sock");

    let state = ProcessState::init(device.to_str().unwrap(), 1).unwrap();
    let (sender, added) = channel();
    state
        .become_context_manager(Binder::new(Manager(sender)).as_binder())
        .unwrap();
    ProcessState::start_thread_pool();
    let hal = Command::new(env!("CARGO_BIN_EXE_deckard-vibrator"))
        .args([&device, &path])
        .spawn()
        .unwrap();
    let _hal = Hal(hal);

    // Registered, as a VINTF-stable binder, with no host anywhere.
    let (name, vibrator) = added.recv_timeout(WAIT).expect("registered");
    assert_eq!(name, "android.hardware.vibrator.IVibrator/default");
    assert_eq!(vibrator.stability(), Stability::Vintf);
    assert_eq!(int(&vibrator, 0x00ff_ffff), 3);
    let (_, hash) = call(&vibrator, 0x00ff_fffe, |_| {});
    let hash: String = hash.unwrap().read().unwrap();
    assert_eq!(hash, "720a16b521507c378f14c516749ae178a60dfc44");
    assert_eq!(int(&vibrator, 1), 4);
    assert_eq!(on(&vibrator, 100), 0);

    let listener = host(&path);
    assert_eq!(on(&vibrator, 40), 0);
    let socket = accept(&listener).unwrap();
    let first = played(&socket);
    assert!(
        matches!(
            first[..],
            [Step {
                ms: 1..=40,
                strength: 255
            }]
        ),
        "{first:?}"
    );

    // The strength changes what is still playing, and the next one.
    assert_eq!(on(&vibrator, 5000), 0);
    assert_eq!(played(&socket).len(), 1);
    let amplitude = |value: f32| call(&vibrator, 6, |data| data.write(&value).unwrap()).0;
    assert_eq!(amplitude(0.5), 0);
    let softer = played(&socket);
    assert!(
        matches!(
            softer[..],
            [Step {
                ms: 4000..=5000,
                strength: 128
            }]
        ),
        "{softer:?}"
    );
    assert_eq!(call(&vibrator, 2, |_| {}).0, 0);
    assert_eq!(played(&socket), []);
    // Again with nothing playing: the host hears nothing (the double click
    // below is next), as its own vibration may be.
    assert_eq!(call(&vibrator, 2, |_| {}).0, 0);
    for refused in [0.0, 1.5, f32::NAN] {
        assert_eq!(amplitude(refused), -3);
    }
    assert_eq!(on(&vibrator, 0), -3);

    // A double click at medium strength; then effects it doesn't have.
    let perform = |effect: i32, strength: i32| {
        call(&vibrator, 4, |data| {
            data.write(&effect).unwrap();
            data.write(&strength).unwrap();
            data.write(&None::<SIBinder>).unwrap();
        })
    };
    let (exception, reply) = perform(1, 1);
    assert_eq!((exception, reply.unwrap().read::<i32>().unwrap()), (0, 140));
    let expected = [(20, 192), (100, 0), (20, 192)].map(|(ms, strength)| Step { ms, strength });
    assert_eq!(played(&socket), expected);
    assert_eq!(perform(6, 1).0, -7);
    let (_, effects) = call(&vibrator, 5, |_| {});
    let effects: Vec<i32> = effects.unwrap().read().unwrap();
    assert_eq!(effects, [0, 1, 2, 3, 4, 5, 21]);
    // Compositions, always-on effects and the rest.
    for code in [7, 8, 12, 14, 16, 24, 30] {
        assert_eq!(call(&vibrator, code, |_| {}).0, -7, "{code}");
    }

    // The host restarts: the next vibration reaches the new one.
    drop((socket, listener));
    std::fs::remove_file(&path).unwrap();
    assert_eq!(on(&vibrator, 30), 0);
    let listener = host(&path);
    assert_eq!(on(&vibrator, 30), 0);
    let again = played(&accept(&listener).unwrap());
    assert!(
        matches!(
            again[..],
            [Step {
                ms: 1..=30,
                strength: 128
            }]
        ),
        "{again:?}"
    );
}
