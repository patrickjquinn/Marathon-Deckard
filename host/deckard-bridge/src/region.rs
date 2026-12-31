//! The language, country and clock Android writes with: Marathon's language,
//! the country of its time zone, and its 12 or 24-hour clock. Left to
//! itself Android is in the United States.

use std::fs;

use zbus::{Connection, MatchRule};

use crate::shell_sync::{SETTINGS_INTERFACE, SETTINGS_PATH, State, settings};
use deckard_core::runtime_state::SHELL_BUS_NAME;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Region {
    /// A BCP 47 tag, as `en-IE`.
    pub locale: String,
    /// `12` or `24`; empty leaves it to the locale.
    pub hours: String,
}

/// The ISO 3166 code of the country `zone` is in, from tzdata's `zone.tab`.
fn country<'a>(zone: &str, tab: &'a str) -> Option<&'a str> {
    tab.lines()
        .filter(|line| !line.starts_with('#'))
        .find_map(|line| {
            let mut fields = line.split('\t');
            let code = fields.next()?;
            (fields.nth(1)? == zone).then_some(code)
        })
        .filter(|code| code.len() == 2)
}

/// `language` and `hours` as Marathon's settings have them, both empty for
/// its own: English, and a 24-hour clock.
fn region(language: &str, hours: &str, zone: &str, tab: &str) -> Region {
    let tag = if language.is_empty() { "en" } else { language }.replace('_', "-");
    let locale = match country(zone, tab) {
        Some(country) if !tag.contains('-') => format!("{tag}-{country}"),
        _ => tag,
    };
    let hours = match hours {
        "12h" => "12",
        "24h" => "24",
        _ if language.is_empty() => "24",
        _ => "",
    };
    Region {
        locale,
        hours: hours.into(),
    }
}

fn read(state: &State) -> Region {
    let text = |name: &str| {
        let value = state
            .get(name)
            .and_then(|value| <&str>::try_from(value).ok());
        value.unwrap_or_default()
    };
    let tab = fs::read_to_string("/usr/share/zoneinfo/zone.tab").unwrap_or_default();
    region(text("language"), text("timeFormat"), text("timeZone"), &tab)
}

/// Calls `changed` with the region now, and again whenever the language,
/// the clock, the time zone or the Shell's bus owner changes.
///
/// # Errors
/// Returns the D-Bus error that prevented the subscription.
pub fn follow(bus: &Connection, changed: impl Fn(Region) + Send + 'static) -> zbus::Result<()> {
    let mut rules: Vec<(MatchRule<'static>, crate::Relevant)> =
        vec![(crate::owner_changes(SHELL_BUS_NAME)?, crate::gained_owner)];
    for name in ["language", "timeFormat", "timeZone"] {
        let rule = MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .path(SETTINGS_PATH)
            .interface(SETTINGS_INTERFACE)
            .member("PropertyChanged")
            .add_arg(name)
            .build()?;
        rules.push((rule, |_| true));
    }
    let bus = bus.clone();
    crate::follow(&bus.clone(), rules, move || {
        if let Some(state) = settings(&bus) {
            changed(read(&state));
        }
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Region, country, region};

    const TAB: &str = "# comment\nIE\t+5320-00615\tEurope/Dublin\n\
        US\t+404251-0740023\tAmerica/New_York\tEastern (most areas)\n";

    fn of(language: &str, hours: &str, zone: &str) -> (String, String) {
        let Region { locale, hours } = region(language, hours, zone, TAB);
        (locale, hours)
    }

    #[test]
    fn the_country_is_the_time_zones() {
        assert_eq!(country("Europe/Dublin", TAB), Some("IE"));
        assert_eq!(country("America/New_York", TAB), Some("US"));
        assert_eq!(country("UTC", TAB), None);
    }

    #[test]
    fn marathons_own_language_and_clock_are_english_and_24_hours() {
        assert_eq!(of("", "", "Europe/Dublin"), ("en-IE".into(), "24".into()));
        assert_eq!(of("", "12h", "UTC"), ("en".into(), "12".into()));
    }

    #[test]
    fn a_chosen_language_keeps_its_own_country_and_clock() {
        assert_eq!(
            of("pt_BR", "", "Europe/Dublin"),
            ("pt-BR".into(), String::new())
        );
        assert_eq!(
            of("de", "24h", "Europe/Dublin"),
            ("de-IE".into(), "24".into())
        );
    }
}
