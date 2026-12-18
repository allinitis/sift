//! Colours and type. Dark, slightly blue, with one violet accent.

use gpui::{hsla, Hsla};

pub const FONT: &str = "Inter";

const H: f32 = 228.0 / 360.0;

pub fn bg() -> Hsla {
    hsla(H, 0.18, 0.075, 1.0)
}
pub fn panel() -> Hsla {
    hsla(H, 0.16, 0.105, 1.0)
}
pub fn raised() -> Hsla {
    hsla(H, 0.15, 0.15, 1.0)
}
pub fn hover() -> Hsla {
    hsla(H, 0.18, 0.19, 1.0)
}
pub fn line() -> Hsla {
    hsla(H, 0.14, 0.2, 1.0)
}
pub fn text() -> Hsla {
    hsla(0.0, 0.0, 0.93, 1.0)
}
pub fn muted() -> Hsla {
    hsla(H, 0.1, 0.64, 1.0)
}
pub fn faint() -> Hsla {
    hsla(H, 0.08, 0.43, 1.0)
}
pub fn accent() -> Hsla {
    hsla(262.0 / 360.0, 0.85, 0.7, 1.0)
}
pub fn accent_dim() -> Hsla {
    hsla(262.0 / 360.0, 0.5, 0.3, 1.0)
}
pub fn danger() -> Hsla {
    hsla(2.0 / 360.0, 0.78, 0.6, 1.0)
}
pub fn grow() -> Hsla {
    hsla(28.0 / 360.0, 0.9, 0.62, 1.0)
}
pub fn shrink() -> Hsla {
    hsla(150.0 / 360.0, 0.6, 0.55, 1.0)
}

/// Junk safety: safe green, likely amber, review violet.
pub fn safety(s: sift_core::junk::Safety) -> Hsla {
    use sift_core::junk::Safety::*;
    match s {
        Safe => hsla(145.0 / 360.0, 0.62, 0.52, 1.0),
        Likely => hsla(38.0 / 360.0, 0.92, 0.58, 1.0),
        Review => hsla(285.0 / 360.0, 0.55, 0.66, 1.0),
    }
}

/// How bright a colour looks (0..1), painted over the background: yellow
/// is far brighter than blue at the same HSL lightness.
pub fn luminance(c: Hsla) -> f32 {
    let lin = |v: f32| if v <= 0.04 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
    let (fg, back) = (c.to_rgb(), bg().to_rgb());
    let mix = |f: f32, b: f32| f * c.a + b * (1.0 - c.a);
    0.2126 * lin(mix(fg.r, back.r)) + 0.7152 * lin(mix(fg.g, back.g)) + 0.0722 * lin(mix(fg.b, back.b))
}

/// Text that reads on `c`: near-black on bright colours, white on dark.
pub fn ink_on(c: Hsla) -> Hsla {
    if luminance(c) > 0.30 { hsla(0.0, 0.0, 0.06, 0.9) } else { hsla(0.0, 0.0, 1.0, 0.95) }
}
