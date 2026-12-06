//! Whether Marathon's screen is off, from `<Android data>/deckard/display`,
//! which deckard-bridge writes (`off` while the Shell dozes). Sensors that
//! are not wake-up sensors wait while it is off, as they would on a phone
//! whose processor sleeps: reading them kept the processor out of its
//! deepest idle.

use std::fs;
use std::mem::MaybeUninit;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::thread::{self, Thread};

use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};

static OFF: AtomicBool = AtomicBool::new(false);
static WAITING: Mutex<Vec<Thread>> = Mutex::new(Vec::new());

fn waiting() -> std::sync::MutexGuard<'static, Vec<Thread>> {
    WAITING.lock().unwrap_or_else(PoisonError::into_inner)
}

fn set(off: bool) {
    if OFF.swap(off, Ordering::SeqCst) && !off {
        for thread in waiting().iter() {
            thread.unpark();
        }
    }
}

fn read(display: &Path) -> bool {
    fs::read_to_string(display).is_ok_and(|content| content.trim() == "off")
}

/// Follows `display` from a thread of its own until its folder goes (an
/// Android data reset). Without inotify the screen counts as on.
pub fn follow(display: PathBuf) {
    let Some(folder) = display.parent().map(Path::to_owned) else {
        return;
    };
    thread::spawn(move || {
        let watch = inotify::init(CreateFlags::CLOEXEC).and_then(|fd| {
            let flags = WatchFlags::MOVED_TO | WatchFlags::CLOSE_WRITE | WatchFlags::DELETE;
            inotify::add_watch(&fd, &folder, flags).map(|_| fd)
        });
        let fd = match watch {
            Ok(fd) => fd,
            Err(error) => return eprintln!("deckard-sensors: the screen isn't followed: {error}"),
        };
        set(read(&display));
        let mut buffer = [MaybeUninit::uninit(); 1024];
        let mut reader = inotify::Reader::new(&fd, &mut buffer);
        loop {
            match reader.next() {
                Ok(event) if event.events().contains(ReadFlags::IGNORED) => break,
                Ok(event) if event.file_name().is_some_and(|name| name == c"display") => {
                    set(read(&display));
                }
                Ok(_) | Err(rustix::io::Errno::INTR) => {}
                Err(error) => {
                    eprintln!("deckard-sensors: the screen watch failed: {error}");
                    break;
                }
            }
        }
        set(false);
    });
}

/// Returns once the screen is on or `stop` is set.
pub fn wait_while_off(stop: &AtomicBool) {
    if !OFF.load(Ordering::SeqCst) {
        return;
    }
    let me = thread::current();
    waiting().push(me.clone());
    while OFF.load(Ordering::SeqCst) && !stop.load(Ordering::Relaxed) {
        thread::park();
    }
    waiting().retain(|thread| thread.id() != me.id());
}
