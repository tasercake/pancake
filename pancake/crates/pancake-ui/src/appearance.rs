//! Graphite accent parsing and contrast adjustment.

#[cfg(target_family = "wasm")]
use wasm_bindgen::prelude::wasm_bindgen;

/// A normalized, editable RGB color.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Accent([u8; 3]);

impl Default for Accent {
    fn default() -> Self {
        Self([255; 3])
    }
}

impl Accent {
    /// Parse the exact RGB syntax accepted by the desktop preference.
    /// # Errors
    /// Returns a field diagnostic for invalid syntax.
    pub fn parse(text: &str) -> Result<Self, &'static str> {
        let digits = text
            .trim()
            .strip_prefix('#')
            .filter(|digits| {
                digits.len() == 6 && digits.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
            .ok_or("Enter an accent as #RRGGBB.")?;
        let [_, red, green, blue] = u32::from_str_radix(digits, 16)
            .map_err(|_| "Enter an accent as #RRGGBB.")?
            .to_be_bytes();
        Ok(Self([red, green, blue]))
    }

    /// Display the original choice as canonical hexadecimal.
    #[must_use]
    pub fn hex(self) -> String {
        let [red, green, blue] = self.0;
        format!("#{red:02x}{green:02x}{blue:02x}")
    }

    /// Keep the applied accent legible against the field and choose its ink.
    #[must_use]
    pub fn presentation(self, field: Self, dark: bool) -> ([u8; 3], [u8; 3]) {
        let destination = if dark { 255 } else { 0 };
        let fill = (0_u16..=255)
            .map(|amount| blend(self.0, destination, amount))
            .find(|&color| contrast(color, field.0) >= 4.5_f64)
            .unwrap_or([destination; 3]);
        let white = [255; 3];
        let black = [0; 3];
        let ink = if contrast(fill, black) >= contrast(fill, white) {
            black
        } else {
            white
        };
        (fill, ink)
    }
}

/// Normalize the original accent before committing a preference.
/// # Errors
/// Returns invalid RGB syntax.
#[cfg(target_family = "wasm")]
#[wasm_bindgen]
pub fn accent(text: &str) -> Result<String, &'static str> {
    Accent::parse(text).map(Accent::hex)
}

/// Pack the fill and label ink RGB channels for CSS.
/// # Errors
/// Returns an invalid accent or field color.
#[cfg(target_family = "wasm")]
#[wasm_bindgen]
pub fn accent_colors(text: &str, field: &str, dark: bool) -> Result<Vec<u8>, &'static str> {
    let (fill, ink) = Accent::parse(text)?.presentation(Accent::parse(field)?, dark);
    Ok(fill.into_iter().chain(ink).collect())
}

/// Interpolate integer sRGB channels, preserving the chosen hue in either theme.
fn blend(color: [u8; 3], target: u8, amount: u16) -> [u8; 3] {
    color.map(|channel| {
        let requested = u16::from(channel).saturating_mul(255_u16.saturating_sub(amount));
        let endpoint = u16::from(target).saturating_mul(amount);
        let [_, blended] =
            (requested.saturating_add(endpoint).saturating_add(127) / 255).to_be_bytes();
        blended
    })
}

/// Relative luminance contrast for two sRGB colors.
#[must_use]
pub fn contrast(first: [u8; 3], second: [u8; 3]) -> f64 {
    let (first, second) = (luminance(first), luminance(second));
    (first.max(second) + 0.05) / (first.min(second) + 0.05)
}

/// Convert sRGB to linear light before calculating relative luminance.
fn luminance(color: [u8; 3]) -> f64 {
    let [red, green, blue] = color.map(|channel| {
        let srgb = f64::from(channel) / 255.0_f64;
        if srgb <= 0.040_45_f64 {
            srgb / 12.92_f64
        } else {
            ((srgb + 0.055) / 1.055).powf(2.4)
        }
    });
    red.mul_add(0.2126, green.mul_add(0.7152, blue * 0.0722))
}
