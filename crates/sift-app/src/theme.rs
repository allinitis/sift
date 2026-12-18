//! Colours and type. Dark, tinted, with one accent: both chosen in the
//! look menu and remembered.

use gpui::{hsla, Hsla};
use std::cell::Cell;

pub const FONT: &str = "Inter";

/// Accents: (name, hue, saturation, lightness).
pub const ACCENTS: [(&str, f32, f32, f32); 8] = [
    ("Violet", 262.0, 0.85, 0.70),
    ("Blue", 214.0, 0.90, 0.66),
    ("Teal", 172.0, 0.66, 0.52),
    ("Green", 138.0, 0.55, 0.55),
    ("Amber", 38.0, 0.92, 0.60),
    ("Coral", 10.0, 0.85, 0.66),
    ("Pink", 326.0, 0.80, 0.70),
    ("Silver", 220.0, 0.12, 0.78),
];

/// Backgrounds: (name, hue, saturation scale, lightness shift).
pub const BASES: [(&str, f32, f32, f32); 5] = [
    ("Midnight", 228.0, 1.0, 0.0),
    ("Graphite", 228.0, 0.15, 0.0),
    ("Aubergine", 285.0, 1.1, 0.0),
    ("Forest", 160.0, 0.8, -0.005),
    ("Black", 228.0, 0.3, -0.045),
];

/// Chart palettes for colouring by folder.
pub const PALETTES: [&str; 5] = ["Vivid", "Pastel", "Neon", "Accent", "Sunset"];

/// How much moves.
pub const MOTIONS: [&str; 3] = ["Lively", "Calm", "Still"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Look {
    pub accent: u8,
    pub base: u8,
    pub palette: u8,
    pub motion: u8,
}

thread_local! {
    static LOOK: Cell<Look> = Cell::new(Look::load());
}

pub fn look() -> Look {
    LOOK.with(|l| l.get())
}

pub fn set_look(l: Look) {
    LOOK.with(|c| c.set(l));
    l.save();
}

impl Look {
    fn file() -> Option<std::path::PathBuf> {
        Some(dirs::config_dir()?.join("sift").join("look"))
    }

    fn load() -> Look {
        let mut l = Look::default();
        let mut text = Look::file().and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_default();
        // SIFT_LOOK=accent=2,palette=3: try a look without keeping it.
        if let Ok(v) = std::env::var("SIFT_LOOK") {
            text = v.replace(',', "\n");
        }
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let v: u8 = v.trim().parse().unwrap_or(0);
            match k.trim() {
                "accent" => l.accent = v.min(ACCENTS.len() as u8 - 1),
                "base" => l.base = v.min(BASES.len() as u8 - 1),
                "palette" => l.palette = v.min(PALETTES.len() as u8 - 1),
                "motion" => l.motion = v.min(MOTIONS.len() as u8 - 1),
                _ => {}
            }
        }
        if std::env::var("SIFT_MOTION").is_ok_and(|v| v == "reduced") {
            l.motion = 2;
        }
        l
    }

    fn save(&self) {
        let Some(f) = Look::file() else { return };
        if let Some(d) = f.parent() {
            std::fs::create_dir_all(d).ok();
        }
        std::fs::write(f, format!("accent={}\nbase={}\npalette={}\nmotion={}\n", self.accent, self.base, self.palette, self.motion)).ok();
    }
}

fn base(s: f32, l: f32) -> Hsla {
    let (_, h, ss, dl) = BASES[look().base as usize];
    hsla(h / 360.0, (s * ss).min(1.0), (l + dl).max(0.0), 1.0)
}

pub fn bg() -> Hsla {
    base(0.18, 0.075)
}
pub fn panel() -> Hsla {
    base(0.16, 0.105)
}
pub fn raised() -> Hsla {
    base(0.15, 0.15)
}
pub fn hover() -> Hsla {
    base(0.18, 0.19)
}
pub fn line() -> Hsla {
    base(0.14, 0.2)
}
pub fn text() -> Hsla {
    hsla(0.0, 0.0, 0.93, 1.0)
}
pub fn muted() -> Hsla {
    base(0.1, 0.64)
}
pub fn faint() -> Hsla {
    base(0.08, 0.43)
}
pub fn accent() -> Hsla {
    let (_, h, s, l) = ACCENTS[look().accent as usize];
    hsla(h / 360.0, s, l, 1.0)
}
pub fn accent_dim() -> Hsla {
    let (_, h, s, _) = ACCENTS[look().accent as usize];
    hsla(h / 360.0, s * 0.6, 0.3, 1.0)
}
/// The accent's hue, 0..1.
pub fn accent_hue() -> f32 {
    ACCENTS[look().accent as usize].1 / 360.0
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
