//! Android's Material You system colours from the Shell's highlight: the 65
//! shades, and the roles that apps have read by name since Android 14.

use std::fmt::Write;

use palette::convert::IntoColorUnclamped;
use palette::white_point::D65;
use palette::{Lch, LinSrgb, Srgb};

use crate::Error;

const SHADES: [u16; 13] = [0, 10, 50, 100, 200, 300, 400, 500, 600, 700, 800, 900, 1000];

/// An sRGB colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color(pub [u8; 3]);

impl Color {
    /// Parses `#rrggbb` or `#aarrggbb`, dropping the alpha.
    ///
    /// # Errors
    /// `value` is neither.
    pub fn parse(value: &str) -> Result<Self, Error> {
        let bytes = value
            .strip_prefix('#')
            .and_then(|hex| hex::decode(hex).ok());
        match bytes.as_deref() {
            Some(&[red, green, blue] | &[_, red, green, blue]) => Ok(Self([red, green, blue])),
            _ => Err(Error::InvalidColor),
        }
    }

    /// `#rrggbb`.
    #[must_use]
    pub fn hex(self) -> String {
        format!("#{}", hex::encode(self.0))
    }
}

/// The Shell's theme colours that stand in for some generated shades.
#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub elevation1: Color,
    pub elevation2: Color,
    pub elevation3: Color,
    pub elevation4: Color,
    pub elevation5: Color,
    pub background: Color,
    pub text_on_accent: Color,
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            elevation1: Color([0x0a, 0x0a, 0x0b]),
            elevation2: Color([0x12, 0x12, 0x13]),
            elevation3: Color([0x1c, 0x1c, 0x1d]),
            elevation4: Color([0x28, 0x28, 0x29]),
            elevation5: Color([0x35, 0x35, 0x36]),
            background: Color([4, 4, 4]),
            text_on_accent: Color([0, 0, 0]),
        }
    }
}

fn to_lch(color: Color) -> (f64, f64) {
    let lch: Lch<D65, f64> = Srgb::from(color.0).into_format().into_color_unclamped();
    (lch.chroma, lch.hue.into_positive_degrees())
}

/// Gamma-encoded sRGB, with every channel at or below zero linear as -1.
fn to_rgb(lightness: f64, chroma: f64, hue: f64) -> [f64; 3] {
    let linear: LinSrgb<f64> = Lch::<D65, f64>::new(lightness, chroma, hue).into_color_unclamped();
    let encoded: [f64; 3] = Srgb::from_linear(linear).into();
    let linear: [f64; 3] = linear.into();
    [0, 1, 2].map(|index| {
        if linear[index] > 0.0 {
            encoded[index]
        } else {
            -1.0
        }
    })
}

fn in_gamut(channels: [f64; 3]) -> bool {
    channels
        .into_iter()
        .all(|channel| (-1e-4..=1.0 + 1e-4).contains(&channel))
}

fn tone(lightness: f64, chroma: f64, hue: f64) -> Color {
    let mut low = 0.0;
    let mut high = chroma;
    if in_gamut(to_rgb(lightness, high, hue)) {
        low = high;
    } else {
        for _ in 0..30 {
            let middle = (low + high) / 2.0;
            if in_gamut(to_rgb(lightness, middle, hue)) {
                low = middle;
            } else {
                high = middle;
            }
        }
    }
    Color(
        to_rgb(lightness, low, hue)
            .map(|channel| (channel.clamp(0.0, 1.0) * 255.0).round_ties_even() as u8),
    )
}

/// The `system_*` colours, named as Android's resources are.
#[must_use]
pub fn generate(highlight: Color, theme: Theme) -> Vec<(String, Color)> {
    let (chroma, hue) = to_lch(highlight);
    let (_, grey_hue) = to_lch(theme.elevation3);
    let ramp = |chroma, hue| SHADES.map(|shade| tone(100.0 - f64::from(shade) / 10.0, chroma, hue));
    let mut accent = ramp(chroma, hue);
    let secondary = ramp(16.0, hue);
    let mut neutral = ramp(1.5, grey_hue);
    let mut neutral_secondary = ramp(4.0, hue);
    accent[3] = highlight;
    accent[4] = highlight;
    accent[10] = theme.text_on_accent;
    neutral[3] = Color([255; 3]);
    neutral[9] = theme.elevation5;
    neutral[10] = theme.elevation3;
    neutral[11] = theme.background;
    neutral_secondary[4] = Color([0x9b; 3]);
    neutral_secondary[9] = theme.elevation4;
    neutral_secondary[10] = theme.elevation2;
    neutral_secondary[11] = theme.elevation1;
    let mut output = Vec::with_capacity(65);
    for (name, ramp) in [
        ("accent1", accent),
        ("accent2", secondary),
        ("accent3", accent),
        ("neutral1", neutral),
        ("neutral2", neutral_secondary),
    ] {
        let shades = SHADES.into_iter().zip(ramp);
        for (shade, color) in shades {
            output.push((format!("system_{name}_{shade}"), color));
        }
    }
    output
}

/// The `system_*` roles apps read since Android 14 (`system_primary_dark`),
/// which Android otherwise fills from its own wallpaper: Material 3's tones
/// of the same ramps, on the Shell's surfaces in the dark.
#[must_use]
pub fn roles(highlight: Color, theme: Theme) -> Vec<(String, Color)> {
    let (chroma, hue) = to_lch(highlight);
    let (_, grey_hue) = to_lch(theme.elevation3);
    let accent = |lightness| tone(lightness, chroma, hue);
    let secondary = |lightness| tone(lightness, 16.0, hue);
    let neutral = |lightness| tone(lightness, 1.5, grey_hue);
    let variant = |lightness| tone(lightness, 4.0, hue);
    let (white, black) = (Color([255; 3]), Color([0; 3]));
    let mut output = Vec::new();
    let mut pair = |name: &str, dark, light| {
        output.push((format!("system_{name}_dark"), dark));
        output.push((format!("system_{name}_light"), light));
    };
    type Ramp<'a> = &'a dyn Fn(f64) -> Color;
    let ramps: [(&str, Ramp, Color); 3] = [
        ("primary", &accent, highlight),
        ("secondary", &secondary, secondary(80.0)),
        ("tertiary", &accent, highlight),
    ];
    for (name, ramp, dark) in &ramps {
        pair(name, *dark, ramp(40.0));
        pair(&format!("on_{name}"), theme.text_on_accent, white);
        pair(&format!("{name}_container"), ramp(30.0), ramp(90.0));
        pair(&format!("on_{name}_container"), ramp(90.0), ramp(10.0));
        pair(&format!("palette_key_color_{name}"), ramp(50.0), ramp(50.0));
    }
    pair("inverse_primary", accent(40.0), highlight);
    pair("surface_tint", highlight, accent(40.0));
    pair("control_activated", accent(30.0), accent(90.0));
    pair("background", theme.background, neutral(98.0));
    pair("on_background", white, neutral(10.0));
    pair("surface", theme.background, neutral(98.0));
    pair("on_surface", white, neutral(10.0));
    pair("surface_dim", theme.background, neutral(87.0));
    pair("surface_bright", theme.elevation5, neutral(98.0));
    pair("surface_container_lowest", black, white);
    pair("surface_container_low", theme.elevation1, neutral(96.0));
    pair("surface_container", theme.elevation2, neutral(94.0));
    pair("surface_container_high", theme.elevation3, neutral(92.0));
    pair("surface_container_highest", theme.elevation4, neutral(90.0));
    pair("surface_variant", theme.elevation5, variant(90.0));
    pair("on_surface_variant", variant(80.0), variant(30.0));
    pair("outline", variant(60.0), variant(50.0));
    pair("outline_variant", variant(30.0), variant(80.0));
    pair("inverse_surface", neutral(90.0), neutral(20.0));
    pair("inverse_on_surface", neutral(20.0), neutral(95.0));
    for (name, ramp, _) in &ramps {
        for (role, color) in [
            (format!("{name}_fixed"), ramp(90.0)),
            (format!("{name}_fixed_dim"), ramp(80.0)),
            (format!("on_{name}_fixed"), ramp(10.0)),
            (format!("on_{name}_fixed_variant"), ramp(30.0)),
        ] {
            output.push((format!("system_{role}"), color));
        }
    }
    output
}

/// The colours as DeckardSystem's runtime palette file: `name #ffrrggbb`
/// per line.
#[must_use]
pub fn runtime_file(highlight: Color, theme: Theme) -> String {
    let mut file = String::new();
    let colors = generate(highlight, theme);
    for (name, color) in colors.into_iter().chain(roles(highlight, theme)) {
        let _ = writeln!(file, "{name} #ff{}", hex::encode(color.0));
    }
    file
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    reason = "tests compare the checked-in reference palette"
)]
mod tests {
    use super::*;

    #[test]
    fn all_65_colors_match_the_existing_boot_overlay() {
        let xml = include_str!(
            "../../../image/vendor_deckard/overlay/DeckardPalette/res/values/colors.xml"
        );
        let colors = generate(Color([0x7d, 0xf0, 0xd4]), Theme::default());
        assert_eq!(colors.len(), 65);
        for (name, color) in colors {
            assert!(
                xml.contains(&format!("<color name=\"{name}\">{}</color>", color.hex())),
                "{name}: {}",
                color.hex()
            );
        }
    }

    #[test]
    fn accent_and_neutral_roles_remain_pinned() {
        let highlight = Color([255, 0x6b, 0x9d]);
        let colors = generate(highlight, Theme::default());
        let value = |name| colors.iter().find(|(key, _)| key == name).unwrap().1;
        assert_eq!(value("system_accent1_100"), highlight);
        assert_eq!(value("system_accent3_200"), highlight);
        assert_eq!(value("system_neutral1_900"), Color([4; 3]));
        assert_eq!(value("system_accent1_800"), Color([0; 3]));
        assert_ne!(value("system_accent1_500"), highlight);
        assert!(runtime_file(highlight, Theme::default()).lines().count() > 65);
    }

    /// WCAG's relative luminance.
    fn luminance(color: Color) -> f64 {
        let linear: LinSrgb<f64> = Srgb::from(color.0).into_format::<f64>().into_linear();
        0.2126 * linear.red + 0.7152 * linear.green + 0.0722 * linear.blue
    }

    #[test]
    fn the_roles_follow_the_highlight_and_read_on_their_surfaces() {
        for highlight in [[0xa9, 0xc8, 0xf5], [0x7d, 0xf0, 0xd4], [255, 0x6b, 0x9d]] {
            let roles = roles(Color(highlight), Theme::default());
            let role = |name: &str| {
                let name = format!("system_{name}");
                roles.iter().find(|(key, _)| *key == name).unwrap().1
            };
            assert_eq!(role("primary_dark"), Color(highlight));
            assert_eq!(role("surface_dark"), Theme::default().background);
            for scheme in ["dark", "light"] {
                for (text, surface) in [
                    ("on_primary", "primary"),
                    ("on_secondary", "secondary"),
                    ("on_primary_container", "primary_container"),
                    ("on_secondary_container", "secondary_container"),
                    ("on_surface", "surface_container_highest"),
                    ("on_surface_variant", "surface_container_highest"),
                    ("primary", "surface"),
                    ("inverse_on_surface", "inverse_surface"),
                ] {
                    let shade = |name: &str| luminance(role(&format!("{name}_{scheme}"))) + 0.05;
                    let (text, surface) = (shade(text), shade(surface));
                    let contrast = text.max(surface) / text.min(surface);
                    assert!(contrast >= 4.5, "{highlight:?} {scheme}: {contrast:.1}");
                }
            }
            let mut names: Vec<_> = roles.iter().map(|(name, _)| name).collect();
            names.sort_unstable();
            names.dedup();
            assert_eq!(names.len(), roles.len());
        }
    }

    #[test]
    fn color_parser_handles_argb_without_accepting_malformed_input() {
        assert_eq!(Color::parse("#ff7DF0D4"), Ok(Color([0x7d, 0xf0, 0xd4])));
        for invalid in ["7df0d4", "#abc", "#zz0000", "#😀00"] {
            assert!(Color::parse(invalid).is_err());
        }
    }
}
