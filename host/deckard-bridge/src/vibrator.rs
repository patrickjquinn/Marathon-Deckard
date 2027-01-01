//! Android's vibrations on Marathon's motor. Android's vibrator HAL
//! (`image/deckard-vibrator`) sends them over a socket; the shell plays them
//! when its Vibration setting is on, at the device's strength.

use std::fs::{self, Permissions};
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use deckard_core::runtime_state::SHELL_BUS_NAME;
use deckard_core::vibration::{self, MAX_BYTES, Step};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use rustix::net::{
    AddressFamily, RecvFlags, SocketAddrUnix, SocketFlags, SocketType, accept_with, bind, listen,
    recv, socket_with, sockopt,
};
use zbus::message::Flags;
use zbus::{Connection, Message};

const HAPTIC_PATH: &str = "/org/marathonos/Shell/Haptic";
const HAPTIC_INTERFACE: &str = "org.marathonos.Shell.Haptic1";
/// Android's `AID_SYSTEM`, the HAL's UID. The container shares the host's
/// UIDs.
pub const SYSTEM: u32 = 1000;
/// How often the socket's path is checked: an Android data reset removes it.
const CHECK: Duration = Duration::from_secs(5);

/// Plays steps in place of what is playing; none stop it. Never blocks.
pub type Play = dyn Fn(&[Step]) + Send;

/// The shell's motor.
#[must_use]
pub fn motor(bus: Connection) -> Box<Play> {
    Box::new(move |steps| {
        let steps: Vec<(u16, u8)> = steps.iter().map(|step| (step.ms, step.strength)).collect();
        let call = Message::method_call(HAPTIC_PATH, "Play")
            .destination(SHELL_BUS_NAME)
            .interface(HAPTIC_INTERFACE)
            .with_flags(Flags::NO_REPLY_EXPECTED)
            .build(&(steps,));
        let sent = call.and_then(|call| zbus::block_on(bus.send(&call)));
        crate::report("vibration failed", sent);
    })
}

fn identity(path: &Path) -> Option<(u64, u64)> {
    let metadata = fs::symlink_metadata(path).ok()?;
    Some((metadata.dev(), metadata.ino()))
}

fn listen_at(path: &Path) -> io::Result<OwnedFd> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let listener = socket_with(
        AddressFamily::UNIX,
        SocketType::SEQPACKET,
        SocketFlags::CLOEXEC,
        None,
    )?;
    bind(&listener, &SocketAddrUnix::new(path)?)?;
    fs::set_permissions(path, Permissions::from_mode(0o666))?;
    listen(&listener, 4)?;
    Ok(listener)
}

/// Serves the vibrator HAL, UID `peer`, at `path`, one connection at a time, for as long
/// as Android has a place for the socket.
///
/// # Errors
/// The socket could not be made or waited on.
pub fn serve(path: &Path, peer: u32, play: &Play) -> io::Result<()> {
    loop {
        if !path.parent().is_some_and(Path::is_dir) {
            thread::sleep(CHECK);
            continue;
        }
        let listener = listen_at(path)?;
        let ours = identity(path);
        while identity(path) == ours {
            if !readable(&listener, CHECK)? {
                continue;
            }
            let socket = accept_with(&listener, SocketFlags::CLOEXEC)?;
            let uid = sockopt::socket_peercred(&socket)?.uid.as_raw();
            if uid == peer {
                follow(&socket, play);
            } else {
                eprintln!("deckard-bridge: refused UID {uid} as Android's vibrator");
            }
        }
    }
}

fn readable(fd: &OwnedFd, wait: Duration) -> io::Result<bool> {
    let wait = Timespec::try_from(wait).map_err(io::Error::other)?;
    match poll(&mut [PollFd::new(fd, PollFlags::IN)], Some(&wait)) {
        Err(Errno::INTR) => Ok(false),
        ready => Ok(ready? > 0),
    }
}

/// Plays what the HAL sends until it goes. A vibration it leaves behind,
/// because Android stopped, ends with it.
fn follow(socket: &OwnedFd, play: &Play) {
    let mut until = Instant::now();
    let mut buffer = [0; MAX_BYTES];
    loop {
        let message = match recv(socket, &mut buffer, RecvFlags::TRUNC) {
            Err(Errno::INTR) => continue,
            Ok((_, length)) if length > 0 => buffer.get(..length),
            _ => break,
        };
        match message.and_then(vibration::parse) {
            Some(steps) => {
                until = Instant::now() + vibration::duration(&steps);
                play(&steps);
            }
            None => eprintln!("deckard-bridge: invalid vibration from Android"),
        }
    }
    if Instant::now() < until {
        play(&[]);
    }
}
