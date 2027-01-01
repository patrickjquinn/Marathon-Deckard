//! `IVibrator` version 3, by its transaction codes: on and off at a strength,
//! and the common effects. The rest is unsupported, which Android plays
//! around: it times `on` itself, and builds compositions from waveforms.

use std::io::Write;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use deckard_core::vibration::{self, MAX_MS, Step};
use rsbinder::{ExceptionCode, Parcel, Remotable, SIBinder, Status, StatusCode};

use crate::host::Host;

pub const INTERFACE: &str = "android.hardware.vibrator.IVibrator";
pub const VERSION: i32 = 3;
/// Of the frozen version 3, as in `android.hardware.vibrator-V3-ndk.so`.
pub const HASH: &str = "720a16b521507c378f14c516749ae178a60dfc44";
pub const CAP_AMPLITUDE_CONTROL: i32 = 1 << 2;

pub mod code {
    pub const GET_CAPABILITIES: u32 = 1;
    pub const OFF: u32 = 2;
    pub const ON: u32 = 3;
    pub const PERFORM: u32 = 4;
    pub const GET_SUPPORTED_EFFECTS: u32 = 5;
    pub const SET_AMPLITUDE: u32 = 6;
    /// `composePwleV2`, the last of version 3.
    pub const LAST: u32 = 30;
    pub const GET_INTERFACE_HASH: u32 = 0x00ff_fffe;
    pub const GET_INTERFACE_VERSION: u32 = 0x00ff_ffff;
}

/// `Effect`s, as (ms, percent of the strength asked for). Lengths are in
/// line with the shell's own light, medium and heavy (10, 25 and 50 ms).
const EFFECTS: [(i32, &[(u16, u16)]); 7] = [
    (0, &[(20, 100)]),                      // CLICK
    (1, &[(20, 100), (100, 0), (20, 100)]), // DOUBLE_CLICK
    (2, &[(10, 100)]),                      // TICK
    (3, &[(50, 100)]),                      // THUD
    (4, &[(15, 100)]),                      // POP
    (5, &[(35, 100)]),                      // HEAVY_CLICK
    (21, &[(10, 60)]),                      // TEXTURE_TICK
];

/// The steps of an `Effect` at an `EffectStrength` (LIGHT, MEDIUM, STRONG).
fn effect(effect: i32, strength: i32) -> Option<Vec<Step>> {
    let full: u16 = match strength {
        0 => 128,
        1 => 192,
        2 => 255,
        _ => return None,
    };
    let (_, steps) = EFFECTS.iter().find(|(id, _)| *id == effect)?;
    let step = |&(ms, percent): &(u16, u16)| Step {
        ms,
        strength: u8::try_from(full * percent / 100).unwrap_or(u8::MAX),
    };
    Some(steps.iter().map(step).collect())
}

struct State {
    host: Host,
    /// What `on` plays at; Android sets it just after.
    strength: u8,
    /// When the last `on` ends.
    until: Option<Instant>,
    /// When the host's motor is Marathon's again.
    busy: Instant,
}

pub struct Vibrator(Mutex<State>);

type Reply = Result<(), ExceptionCode>;

impl Vibrator {
    pub fn new(host: Host) -> Self {
        Self(Mutex::new(State {
            host,
            strength: u8::MAX,
            until: None,
            busy: Instant::now(),
        }))
    }

    fn with<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        f(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn off(&self) {
        self.with(|state| {
            state.until = None;
            // Android says so after every vibration; Marathon's own may play.
            if Instant::now() < state.busy {
                state.play(&[]);
            }
        });
    }

    fn on(&self, ms: i32) -> Reply {
        let ms = u64::try_from(ms)
            .ok()
            .filter(|ms| *ms > 0)
            .ok_or(ExceptionCode::IllegalArgument)?;
        self.with(|state| {
            state.until = Some(Instant::now() + Duration::from_millis(ms));
            state.play_on();
        });
        Ok(())
    }

    /// Returns how long the effect plays, in ms.
    fn perform(&self, id: i32, strength: i32) -> Result<i32, ExceptionCode> {
        let steps = effect(id, strength).ok_or(ExceptionCode::UnsupportedOperation)?;
        self.with(|state| {
            state.until = None;
            state.play(&steps);
        });
        Ok(i32::try_from(vibration::duration(&steps).as_millis()).unwrap_or(i32::MAX))
    }

    fn set_amplitude(&self, amplitude: f32) -> Reply {
        if !(amplitude > 0.0 && amplitude <= 1.0) {
            return Err(ExceptionCode::IllegalArgument);
        }
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "between 1 and 255"
        )]
        let strength = (amplitude * 255.0).round().max(1.0) as u8;
        self.with(|state| {
            if state.strength != strength {
                state.strength = strength;
                state.play_on();
            }
        });
        Ok(())
    }
}

impl State {
    fn play(&mut self, steps: &[Step]) {
        self.busy = Instant::now() + vibration::duration(steps);
        self.host.play(steps);
    }

    /// What is left of the last `on`.
    fn play_on(&mut self) {
        let Some(left) = self
            .until
            .and_then(|until| until.checked_duration_since(Instant::now()))
        else {
            return;
        };
        let ms = u16::try_from(left.as_millis().max(1)).map_or(MAX_MS, |ms| ms.min(MAX_MS));
        let strength = self.strength;
        self.play(&[Step { ms, strength }]);
    }
}

/// Callbacks are for HALs that time vibrations themselves.
fn no_callback(request: &mut Parcel) -> rsbinder::Result<Reply> {
    let callback: Option<SIBinder> = request.read()?;
    Ok(callback.map_or(Ok(()), |_| Err(ExceptionCode::UnsupportedOperation)))
}

fn answer<T>(
    reply: &mut Parcel,
    result: Result<T, ExceptionCode>,
    write: impl FnOnce(&mut Parcel, T) -> rsbinder::Result<()>,
) -> rsbinder::Result<()> {
    match result {
        Ok(value) => {
            reply.write(&0i32)?;
            write(reply, value)
        }
        Err(exception) => reply.write(&Status::from(exception)),
    }
}

impl Remotable for Vibrator {
    fn descriptor() -> &'static str {
        INTERFACE
    }

    fn on_transact(
        &self,
        code: u32,
        request: &mut Parcel,
        reply: &mut Parcel,
    ) -> rsbinder::Result<()> {
        let nothing = |_: &mut Parcel, ()| Ok(());
        match code {
            code::GET_CAPABILITIES => answer(reply, Ok(CAP_AMPLITUDE_CONTROL), |r, v| r.write(&v)),
            code::OFF => {
                self.off();
                answer(reply, Ok(()), nothing)
            }
            code::ON => {
                let ms = request.read()?;
                let played = no_callback(request)?.and_then(|()| self.on(ms));
                answer(reply, played, nothing)
            }
            code::PERFORM => {
                let (effect, strength) = (request.read()?, request.read()?);
                let played = no_callback(request)?.and_then(|()| self.perform(effect, strength));
                answer(reply, played, |r, ms| r.write(&ms))
            }
            code::GET_SUPPORTED_EFFECTS => {
                answer(reply, Ok(EFFECTS.map(|(id, _)| id)), |r, ids| {
                    r.write(&i32::try_from(ids.len()).unwrap_or_default())?;
                    ids.iter().try_for_each(|id| r.write(id))
                })
            }
            code::SET_AMPLITUDE => {
                let amplitude = request.read()?;
                answer(reply, self.set_amplitude(amplitude), nothing)
            }
            code::GET_INTERFACE_VERSION => answer(reply, Ok(VERSION), |r, v| r.write(&v)),
            code::GET_INTERFACE_HASH => answer(reply, Ok(HASH), |r, v| r.write(v)),
            _ if (1..=code::LAST).contains(&code) => {
                reply.write(&Status::from(ExceptionCode::UnsupportedOperation))
            }
            _ => Err(StatusCode::UnknownTransaction),
        }
    }

    fn on_dump(&self, _writer: &mut dyn Write, _args: &[String]) -> rsbinder::Result<()> {
        Ok(())
    }
}
