//! Android's vibrations from the HAL's socket to the shell's motor.

#![allow(clippy::unwrap_used, reason = "tests")]

use std::env;
use std::os::fd::OwnedFd;
use std::path::Path;
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::{Duration, Instant};

use deckard_bridge::vibrator;
use deckard_core::vibration::Step;
use rustix::net::{
    AddressFamily, SendFlags, SocketAddrUnix, SocketFlags, SocketType, connect, send, socket_with,
};
use zbus::Connection;

const WAIT: Duration = Duration::from_secs(5);

fn uid() -> u32 {
    rustix::process::getuid().as_raw()
}

fn hal(path: &Path) -> OwnedFd {
    let (unix, packets) = (AddressFamily::UNIX, SocketType::SEQPACKET);
    let socket = socket_with(unix, packets, SocketFlags::CLOEXEC, None).unwrap();
    let address = SocketAddrUnix::new(path).unwrap();
    let start = Instant::now();
    while let Err(error) = connect(&socket, &address) {
        assert!(start.elapsed() < WAIT, "{error}");
        thread::sleep(Duration::from_millis(10));
    }
    socket
}

fn say(socket: &OwnedFd, message: &str) {
    send(socket, message.as_bytes(), SendFlags::NOSIGNAL).unwrap();
}

fn serve(path: &Path, peer: u32) -> Receiver<Vec<Step>> {
    let (sender, played) = channel();
    let path = path.to_owned();
    thread::spawn(move || {
        vibrator::serve(&path, peer, &move |steps: &[Step]| {
            let _ = sender.send(steps.to_vec());
        })
    });
    played
}

#[test]
fn plays_what_the_hal_asks_and_stops_when_it_goes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vibrator.sock");
    let played = serve(&path, uid());

    let socket = hal(&path);
    say(&socket, "play 20:255 100:0 20:255");
    let steps = [(20, 255), (100, 0), (20, 255)].map(|(ms, strength)| Step { ms, strength });
    assert_eq!(played.recv_timeout(WAIT).unwrap(), steps);
    say(&socket, "rumble");
    say(&socket, "stop");
    assert_eq!(played.recv_timeout(WAIT).unwrap(), []);

    // Android stops in the middle of a vibration, and starts again.
    say(&socket, "play 60000:200");
    assert_eq!(played.recv_timeout(WAIT).unwrap().len(), 1);
    drop(socket);
    assert_eq!(played.recv_timeout(WAIT).unwrap(), []);
    let socket = hal(&path);
    say(&socket, "play 5:1");
    assert_eq!(played.recv_timeout(WAIT).unwrap().len(), 1);
}

#[test]
fn refuses_anyone_but_the_hal() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vibrator.sock");
    let played = serve(&path, uid() + 1);
    let socket = hal(&path);
    let _ = send(&socket, b"play 20:255", SendFlags::NOSIGNAL);
    assert!(played.recv_timeout(Duration::from_millis(300)).is_err());
}

struct Haptic(std::sync::mpsc::Sender<Vec<(u16, u8)>>);

#[zbus::interface(name = "org.marathonos.Shell.Haptic1")]
impl Haptic {
    fn play(&self, steps: Vec<(u16, u8)>) {
        self.0.send(steps).unwrap();
    }
}

#[test]
fn the_shell_gets_every_step_in_order() {
    if env::var_os("DECKARD_BRIDGE_PRIVATE_BUS").is_none() {
        return;
    }
    let (sender, played) = channel();
    let shell = zbus::block_on(Connection::session()).unwrap();
    zbus::block_on(
        shell
            .object_server()
            .at("/org/marathonos/Shell/Haptic", Haptic(sender)),
    )
    .unwrap();
    zbus::block_on(shell.request_name("org.marathonos.Shell")).unwrap();
    let play = vibrator::motor(zbus::block_on(Connection::session()).unwrap());
    play(&[
        Step {
            ms: 20,
            strength: 9,
        },
        Step { ms: 7, strength: 0 },
    ]);
    play(&[]);
    assert_eq!(played.recv_timeout(WAIT).unwrap(), [(20, 9), (7, 0)]);
    assert_eq!(played.recv_timeout(WAIT).unwrap(), []);
}
