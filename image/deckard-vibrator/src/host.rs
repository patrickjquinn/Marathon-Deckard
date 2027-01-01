//! The host's end: `deckard-bridge`, when it is there.

use std::os::fd::OwnedFd;
use std::path::PathBuf;

use deckard_core::vibration::{self, Step};
use rustix::io::Errno;
use rustix::net::{
    AddressFamily, SendFlags, SocketAddrUnix, SocketFlags, SocketType, connect, send, socket_with,
};

pub struct Host {
    path: PathBuf,
    socket: Option<OwnedFd>,
}

impl Host {
    pub fn new(path: PathBuf) -> Self {
        Self { path, socket: None }
    }

    fn connect(&self) -> Result<OwnedFd, Errno> {
        let socket = socket_with(
            AddressFamily::UNIX,
            SocketType::SEQPACKET,
            SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
            None,
        )?;
        connect(&socket, &SocketAddrUnix::new(&self.path)?)?;
        Ok(socket)
    }

    /// Has the host play `steps` in place of what it plays; none stop it.
    /// Without a host they are lost. Never blocks.
    pub fn play(&mut self, steps: &[Step]) {
        let message = vibration::format(steps);
        let flags = SendFlags::NOSIGNAL | SendFlags::DONTWAIT;
        let old = self.socket.take();
        for socket in old.into_iter().map(Ok).chain([()].map(|()| self.connect())) {
            let Ok(socket) = socket else { return };
            match send(&socket, message.as_bytes(), flags) {
                // Full: it is behind, and newer steps replace these anyway.
                Ok(_) | Err(Errno::AGAIN) => {
                    self.socket = Some(socket);
                    return;
                }
                Err(_) => {}
            }
        }
    }
}
