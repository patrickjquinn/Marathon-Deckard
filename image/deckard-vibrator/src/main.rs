//! Android's vibrator HAL: `android.hardware.vibrator.IVibrator/default`,
//! played by the host (`deckard-bridge`'s `vibrator.rs`). A static binary
//! over rsbinder, so it needs no Android build. `system_server` waits for
//! it without end, so it registers first and never waits for the host.

mod hal;
mod host;

use std::env;
use std::thread;
use std::time::Duration;

use rsbinder::{Binder, Interface, Parcel, ProcessState, SIBinder, Stability, StatusCode};

use hal::{INTERFACE, Vibrator};
use host::Host;

const NAME: &str = "android.hardware.vibrator.IVibrator/default";
const SERVICE_MANAGER: &str = "android.os.IServiceManager";
/// The strict-mode policy, no work source, and `SYST`.
const HEADER: [i32; 3] = [0x40 << 16, -1, 0x5359_5354];
/// Android 16's `IServiceManager.addService`.
const ADD_SERVICE: u32 = 5;
const DUMP_FLAG_PRIORITY_DEFAULT: i32 = 8;
const RETRY: Duration = Duration::from_millis(100);

type Error = Box<dyn std::error::Error>;

fn add_service(service: &SIBinder) -> Result<(), Error> {
    let manager = ProcessState::as_self().context_object()?;
    let proxy = manager.as_proxy().ok_or("no service manager")?;
    let mut data = Parcel::new();
    for word in HEADER {
        data.write(&word)?;
    }
    data.write(SERVICE_MANAGER)?;
    data.write(NAME)?;
    data.write(service)?;
    data.write(&false)?;
    data.write(&DUMP_FLAG_PRIORITY_DEFAULT)?;
    let mut reply = proxy
        .submit_transact(ADD_SERVICE, &data, 0)?
        .ok_or(StatusCode::UnexpectedNull)?;
    match reply.read::<i32>()? {
        0 => Ok(()),
        exception => Err(format!("exception {exception}").into()),
    }
}

/// `[BINDER SOCKET]`, for the tests.
fn main() -> Result<(), Error> {
    let mut args = env::args().skip(1);
    let device = args.next().unwrap_or_else(|| "/dev/binder".into());
    let socket = args
        .next()
        .unwrap_or_else(|| "/data/deckard/vibrator.sock".into());
    ProcessState::init(&device, 1).map_err(|error| error.to_string())?;
    let vibrator = Vibrator::new(Host::new(socket.into()));
    let service = Binder::new_with_stability(vibrator, Stability::Vintf).as_binder();
    ProcessState::start_thread_pool();
    while let Err(error) = add_service(&service) {
        eprintln!("{INTERFACE}: not registered yet: {error}");
        thread::sleep(RETRY);
    }
    ProcessState::join_thread_pool()?;
    Ok(())
}
