//! The effects an adjustment layer holds (ADR-028).

use animation_core::Rgba;
use serde::{Deserialize, Serialize};

/// How a [`Param`]'s value is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    /// A fraction, shown as a percentage.
    Percent,
    /// Canvas units.
    Pixels,
    /// Degrees.
    Degrees,
}

/// One number of an effect with its allowed range, so the editor, the file
/// checks and the sliders agree on it.
#[derive(Debug)]
pub struct Param<'a> {
    /// Name shown in the UI.
    pub label: &'static str,
    /// The value.
    pub value: &'a mut f32,
    /// Smallest allowed value.
    pub min: f32,
    /// Largest allowed value.
    pub max: f32,
    /// How the value is shown.
    pub unit: Unit,
}

impl<'a> Param<'a> {
    fn new(label: &'static str, value: &'a mut f32, min: f32, max: f32, unit: Unit) -> Self {
        Self {
            label,
            value,
            min,
            max,
            unit,
        }
    }

    /// Whether the value is in its range (NaN is not).
    pub fn is_valid(&self) -> bool {
        (self.min..=self.max).contains(self.value)
    }
}

/// Whether every channel of `color` is in `0.0..=1.0`.
fn valid_color(color: Rgba) -> bool {
    color.to_array().iter().all(|c| (0.0..=1.0).contains(c))
}

/// Largest blur radius, in canvas units.
pub const MAX_RADIUS: f32 = 250.0;

/// What an [`Effect`] does to the picture below its adjustment layer.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum EffectKind {
    /// Softens the picture.
    GaussianBlur {
        /// How far the blur reaches, in canvas units.
        radius: f32,
    },
    /// Makes the picture lighter or darker, and its contrast stronger or weaker.
    BrightnessContrast {
        /// `-1.0..=1.0`, 0 changes nothing.
        brightness: f32,
        /// `-1.0..=1.0`, 0 changes nothing.
        contrast: f32,
    },
    /// Shifts the hue and changes saturation and lightness.
    HueSaturation {
        /// Degrees, `-180.0..=180.0`.
        hue: f32,
        /// `-1.0..=1.0`; -1 is greyscale.
        saturation: f32,
        /// `-1.0..=1.0`; -1 is black, 1 white.
        lightness: f32,
    },
    /// Mixes the picture toward one colour.
    Tint {
        /// The colour (its alpha is not used).
        color: Rgba,
        /// `0.0..=1.0`; 1 replaces every colour.
        amount: f32,
    },
    /// Makes bright areas glow.
    Bloom {
        /// Only colours brighter than this glow, `0.0..=1.0`.
        threshold: f32,
        /// How far the glow reaches, in canvas units.
        radius: f32,
        /// How strong the glow is, `0.0..=2.0`.
        intensity: f32,
    },
}

impl EffectKind {
    /// Every effect with its starting values, in menu order.
    pub const ALL: [Self; 5] = [
        Self::GaussianBlur { radius: 10.0 },
        Self::BrightnessContrast {
            brightness: 0.0,
            contrast: 0.0,
        },
        Self::HueSaturation {
            hue: 0.0,
            saturation: 0.0,
            lightness: 0.0,
        },
        Self::Tint {
            color: Rgba::rgb(0.95, 0.4, 0.0),
            amount: 0.25,
        },
        Self::Bloom {
            threshold: 0.6,
            radius: 30.0,
            intensity: 0.75,
        },
    ];

    /// Name shown in the UI.
    pub fn label(&self) -> &'static str {
        match self {
            Self::GaussianBlur { .. } => "Gaussian Blur",
            Self::BrightnessContrast { .. } => "Brightness / Contrast",
            Self::HueSaturation { .. } => "Hue / Saturation",
            Self::Tint { .. } => "Colour Tint",
            Self::Bloom { .. } => "Bloom",
        }
    }

    /// The effect's numbers.
    pub fn params(&mut self) -> Vec<Param<'_>> {
        use Unit::{Degrees, Percent, Pixels};
        match self {
            Self::GaussianBlur { radius } => {
                vec![Param::new("Radius", radius, 0.0, MAX_RADIUS, Pixels)]
            }
            Self::BrightnessContrast {
                brightness,
                contrast,
            } => vec![
                Param::new("Brightness", brightness, -1.0, 1.0, Percent),
                Param::new("Contrast", contrast, -1.0, 1.0, Percent),
            ],
            Self::HueSaturation {
                hue,
                saturation,
                lightness,
            } => vec![
                Param::new("Hue", hue, -180.0, 180.0, Degrees),
                Param::new("Saturation", saturation, -1.0, 1.0, Percent),
                Param::new("Lightness", lightness, -1.0, 1.0, Percent),
            ],
            Self::Tint { amount, .. } => vec![Param::new("Amount", amount, 0.0, 1.0, Percent)],
            Self::Bloom {
                threshold,
                radius,
                intensity,
            } => vec![
                Param::new("Threshold", threshold, 0.0, 1.0, Percent),
                Param::new("Radius", radius, 0.0, MAX_RADIUS, Pixels),
                Param::new("Intensity", intensity, 0.0, 2.0, Percent),
            ],
        }
    }

    /// The effect's colour, if it has one.
    pub fn color_mut(&mut self) -> Option<&mut Rgba> {
        match self {
            Self::Tint { color, .. } => Some(color),
            _ => None,
        }
    }

    /// Whether every value is in its range.
    pub fn is_valid(mut self) -> bool {
        self.params().iter().all(Param::is_valid)
            && self.color_mut().is_none_or(|c| valid_color(*c))
    }
}

/// One entry of an adjustment layer's effect list.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Effect {
    /// Switched-off effects keep their settings but do nothing.
    pub enabled: bool,
    /// What it does.
    pub kind: EffectKind,
}

impl Effect {
    /// A switched-on effect.
    pub fn new(kind: EffectKind) -> Self {
        Self {
            enabled: true,
            kind,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starting_values_are_valid_and_bad_ones_are_not() {
        for mut kind in EffectKind::ALL {
            assert!(kind.is_valid(), "{kind:?}");
            for i in 0..kind.params().len() {
                for bad in [f32::NAN, 1e6, -1e6] {
                    let mut broken = kind;
                    *broken.params()[i].value = bad;
                    assert!(!broken.is_valid(), "{broken:?}");
                }
            }
        }
        assert!(
            !EffectKind::Tint {
                color: Rgba::rgb(2.0, 0.0, 0.0),
                amount: 0.5
            }
            .is_valid()
        );
    }
}
