//! Android's torch (CameraManager.setTorchMode) is the phone's flashlight:
//! the shell's `org.marathonos.Shell.Flashlight1`, which the shell's own
//! toggle drives too. Each change, from either side, goes to every HAL
//! connection that watches it, so both show the same state.

use std::io;
use std::os::fd::OwnedFd;
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::thread;
use std::time::Duration;

use futures_lite::StreamExt as _;
use rustix::net::{SendFlags, send};

use crate::wire::{self, Message};

const SHELL: &str = "org.marathonos.Shell";
const PATH: &str = "/org/marathonos/Shell/Flashlight";
const INTERFACE: &str = "org.marathonos.Shell.Flashlight1";
/// How long to wait before asking again after the shell went away.
const RETRY: Duration = Duration::from_secs(5);

#[derive(Default)]
struct State {
    available: bool,
    on: bool,
    shell: Option<zbus::Connection>,
    watchers: Vec<Weak<OwnedFd>>,
}

#[derive(Default)]
pub struct Torch(Mutex<State>);

/// `TORCH_STATE`: whether there is a torch, and whether it is on.
fn state_message(state: &State) -> Message {
    Message::new(wire::TORCH_STATE)
        .u32(u32::from(state.available))
        .u32(u32::from(state.on))
}

impl Torch {
    /// Follows the shell's flashlight on a thread of its own.
    #[must_use]
    pub fn start() -> Arc<Self> {
        let torch = Arc::new(Self::default());
        let follower = Arc::clone(&torch);
        thread::spawn(move || {
            loop {
                if let Err(failure) = zbus::block_on(follower.follow()) {
                    eprintln!("deckard-camera: flashlight: {failure}");
                }
                // Whether there is a torch stays as the shell last said: the
                // HAL reads it once per connection.
                follower.update(|state| {
                    state.shell = None;
                    state.on = false;
                });
                thread::sleep(RETRY);
            }
        });
        torch
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Changes the state and tells the watchers; the closed ones go.
    fn update(&self, change: impl FnOnce(&mut State)) {
        let mut state = self.lock();
        change(&mut state);
        let message = state_message(&state);
        state.watchers.retain(|watcher| {
            watcher.upgrade().is_some_and(|socket| {
                send(
                    &*socket,
                    message.bytes(),
                    SendFlags::NOSIGNAL | SendFlags::DONTWAIT,
                )
                .is_ok()
            })
        });
    }

    async fn follow(&self) -> zbus::Result<()> {
        let shell = zbus::Connection::session().await?;
        let proxy = zbus::Proxy::new(&shell, SHELL, PATH, INTERFACE).await?;
        let mut changes = proxy.receive_signal("TorchChanged").await?;
        let available: bool = proxy.call("IsAvailable", &()).await?;
        let on: bool = proxy.call("IsOn", &()).await?;
        self.update(|state| {
            state.shell = Some(shell.clone());
            state.available = available;
            state.on = on;
        });
        while let Some(signal) = changes.next().await {
            if let Ok((on,)) = signal.body().deserialize::<(bool,)>() {
                self.update(|state| state.on = on);
            }
        }
        Err(zbus::Error::Failure("the shell went away".to_owned()))
    }

    /// Sends the state to `socket` now and on every change.
    ///
    /// # Errors
    /// The socket failed.
    pub fn watch(&self, socket: &Arc<OwnedFd>) -> io::Result<()> {
        let mut state = self.lock();
        send(
            &**socket,
            state_message(&state).bytes(),
            SendFlags::NOSIGNAL,
        )?;
        state.watchers.push(Arc::downgrade(socket));
        Ok(())
    }

    /// Lights or darkens the flashlight; whether the shell did.
    pub fn set(&self, on: bool) -> bool {
        let shell = {
            let state = self.lock();
            state.shell.clone().filter(|_| state.available)
        };
        let Some(shell) = shell else {
            return false;
        };
        let lit = zbus::block_on(async {
            zbus::Proxy::new(&shell, SHELL, PATH, INTERFACE)
                .await?
                .call::<_, _, bool>("SetTorch", &(on,))
                .await
        });
        match lit {
            Ok(lit) => lit == on,
            Err(failure) => {
                eprintln!("deckard-camera: SetTorch: {failure}");
                false
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use rustix::net::{AddressFamily, RecvFlags, SocketFlags, SocketType, recv, socketpair};

    use super::*;

    fn state(socket: &OwnedFd) -> Vec<u8> {
        let mut bytes = [0_u8; 16];
        let (_, len) = recv(socket, &mut bytes[..], RecvFlags::DONTWAIT).unwrap();
        bytes[..len].to_vec()
    }

    #[test]
    fn watchers_hear_each_change_until_they_close() {
        let torch = Torch::default();
        let pair = || {
            let (ours, theirs) = socketpair(
                AddressFamily::UNIX,
                SocketType::SEQPACKET,
                SocketFlags::CLOEXEC,
                None,
            )
            .unwrap();
            (Arc::new(ours), theirs)
        };
        let (kept, hal) = pair();
        let (closed, _gone) = pair();
        torch.watch(&kept).unwrap();
        torch.watch(&closed).unwrap();
        let off = Message::new(wire::TORCH_STATE).u32(0).u32(0);
        assert_eq!(state(&hal), off.bytes());
        drop(closed);
        torch.update(|state| {
            state.available = true;
            state.on = true;
        });
        let on = Message::new(wire::TORCH_STATE).u32(1).u32(1);
        assert_eq!(state(&hal), on.bytes());
        assert_eq!(torch.lock().watchers.len(), 1);
    }

    #[test]
    fn without_the_shell_the_torch_stays_dark() {
        assert!(!Torch::default().set(true));
    }
}
