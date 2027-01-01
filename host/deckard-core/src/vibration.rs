//! What the vibrator HAL (`image/deckard-vibrator`) asks the host to play, one
//! `SOCK_SEQPACKET` datagram each: `play MS:STRENGTH …` or `stop`.

use std::fmt::Write as _;
use std::time::Duration;

/// On the host; `/data/deckard/vibrator.sock` in Android.
pub const SOCKET: &str = "deckard/vibrator.sock";
/// The longest datagram.
pub const MAX_BYTES: usize = 256;
/// The longest a step lasts. Android turns a vibration off itself; this is
/// for an Android that died or froze in the middle of one.
pub const MAX_MS: u16 = 60_000;

const MAX_STEPS: usize = 16;

/// `ms` at `strength`, 0 (a pause) to 255.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Step {
    pub ms: u16,
    pub strength: u8,
}

/// Steps to play now, in place of what is playing. None stop it.
#[must_use]
pub fn format(steps: &[Step]) -> String {
    if steps.is_empty() {
        return "stop".into();
    }
    let mut text = String::from("play");
    for step in steps {
        let _ = write!(text, " {}:{}", step.ms, step.strength);
    }
    text
}

/// The steps of a whole, valid message.
#[must_use]
pub fn parse(message: &[u8]) -> Option<Vec<Step>> {
    let text = str::from_utf8(message).ok()?;
    if text == "stop" {
        return Some(Vec::new());
    }
    let steps: Vec<Step> = text
        .strip_prefix("play ")?
        .split(' ')
        .map(|step| {
            let (ms, strength) = step.split_once(':')?;
            let ms = ms.parse().ok().filter(|ms| (1..=MAX_MS).contains(ms))?;
            let strength = strength.parse().ok()?;
            Some(Step { ms, strength })
        })
        .collect::<Option<_>>()?;
    (steps.len() <= MAX_STEPS).then_some(steps)
}

/// How long `steps` play.
#[must_use]
pub fn duration(steps: &[Step]) -> Duration {
    Duration::from_millis(steps.iter().map(|step| u64::from(step.ms)).sum())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_round_trip() {
        let steps = [(20, 255), (100, 0), (20, 128)].map(|(ms, strength)| Step { ms, strength });
        assert_eq!(format(&steps), "play 20:255 100:0 20:128");
        assert_eq!(parse(format(&steps).as_bytes()), Some(steps.to_vec()));
        assert_eq!(parse(format(&[]).as_bytes()), Some(Vec::new()));
        assert_eq!(duration(&steps), Duration::from_millis(140));
    }

    #[test]
    fn anything_else_is_refused() {
        for bad in [
            "",
            "play",
            "play ",
            "play 20",
            "play 0:255",
            "play 20:256",
            "play 60001:1",
            "play -1:1",
            "play 20:255 ",
            "stop now",
        ] {
            assert_eq!(parse(bad.as_bytes()), None, "{bad:?}");
        }
        assert_eq!(parse(b"play \xff"), None);
        let many = format(&[Step { ms: 1, strength: 1 }; MAX_STEPS + 1]);
        assert_eq!(parse(many.as_bytes()), None);
    }
}
