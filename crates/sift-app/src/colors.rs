//! What the chart's colours mean: folders (a rainbow by place), age (hot
//! is new, cold is old), kind (video, models, code …) or junk.

use gpui::{hsla, Hsla};
use sift_core::junk::Safety;
use sift_core::kinds::Category;
use sift_core::{NodeId, Tree};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Folders,
    Age,
    Kind,
    Junk,
}

impl Mode {
    pub const ALL: [Mode; 4] = [Mode::Folders, Mode::Age, Mode::Kind, Mode::Junk];
    pub fn name(self) -> &'static str {
        match self {
            Mode::Folders => "Folders",
            Mode::Age => "Age",
            Mode::Kind => "Kind",
            Mode::Junk => "Junk",
        }
    }
}

pub struct JunkInfo {
    /// Junk bytes inside each node.
    pub bytes: Vec<u64>,
    pub safety: HashMap<NodeId, Safety>,
}

/// Search matches and the folders leading to them.
pub struct Highlight {
    pub hits: HashSet<NodeId>,
    pub around: HashSet<NodeId>,
}

pub struct Paint<'a> {
    pub tree: &'a Tree,
    pub now: i64,
    pub kinds: Option<&'a [(Category, u8)]>,
    pub junk: Option<&'a JunkInfo>,
    pub hi: Option<&'a Highlight>,
}

pub fn category_hue(c: Category) -> f32 {
    (match c {
        Category::Video => 275.0,
        Category::Audio => 330.0,
        Category::Image => 130.0,
        Category::Document => 52.0,
        Category::Archive => 25.0,
        Category::DiskImage => 8.0,
        Category::Model => 188.0,
        Category::Code => 215.0,
        Category::Binary => 240.0,
        Category::Data => 165.0,
        Category::Other => 228.0,
    }) / 360.0
}

pub fn category_color(c: Category) -> Hsla {
    let s = if c == Category::Other { 0.08 } else { 0.62 };
    hsla(category_hue(c), s, 0.56, 1.0)
}

/// Age in days → colour: today red-orange, a month yellow, a year teal,
/// ten years deep blue.
pub fn age_color(days: f32) -> Hsla {
    let t = ((1.0 + days.max(0.0)).ln() / (1.0f32 + 3650.0).ln()).clamp(0.0, 1.0);
    hsla(0.02 + t * 0.66, 0.78 - 0.3 * t, 0.57 - 0.14 * t, 1.0)
}

pub fn color(mode: Mode, p: &Paint, id: NodeId, hue: f32, depth: u8) -> Hsla {
    let node = p.tree.node(id);
    let d = depth as f32;
    let mut c = match mode {
        Mode::Folders => folder_color(hue, d, !node.is_dir()),
        Mode::Age => age_color((p.now - node.mtime) as f32 / 86_400.0),
        Mode::Kind => match p.kinds {
            Some(k) => {
                let (cat, share) = k[id as usize];
                let mut c = category_color(cat);
                if node.is_dir() {
                    c.s *= 0.25 + 0.75 * share as f32 / 255.0;
                }
                c
            }
            None => hsla(0.62, 0.05, 0.3, 1.0),
        },
        Mode::Junk => match p.junk {
            Some(j) => {
                if let Some(&s) = j.safety.get(&id) {
                    crate::theme::safety(s)
                } else if p.tree.ancestors(id).any(|a| j.safety.contains_key(&a)) {
                    let mut c = crate::theme::safety(j.safety[&p.tree.ancestors(id).find(|a| j.safety.contains_key(a)).unwrap()]);
                    c.l *= 0.82;
                    c
                } else {
                    let frac = j.bytes[id as usize] as f32 / node.size().max(1) as f32;
                    if frac > 0.0 {
                        hsla(32.0 / 360.0, 0.15 + 0.55 * frac, 0.27 + 0.2 * frac, 1.0)
                    } else {
                        hsla(0.62, 0.07, 0.25 + 0.02 * d, 1.0)
                    }
                }
            }
            None => hsla(0.62, 0.05, 0.3, 1.0),
        },
    };
    if let Some(h) = p.hi {
        if h.hits.contains(&id) {
            c.l = (c.l + 0.06).min(0.8);
        } else if h.around.contains(&id) {
            c.s *= 0.45;
            c.a = 0.6;
        } else {
            c.s *= 0.2;
            c.a = 0.13;
        }
    }
    c
}

/// Colouring by folder, in the palette chosen in the look menu. `hue` is
/// the place around the circle (0..1), `d` the depth.
pub fn folder_color(hue: f32, d: f32, file: bool) -> Hsla {
    folder_color_in(crate::theme::look(), hue, d, file)
}

pub fn folder_color_in(look: crate::theme::Look, hue: f32, d: f32, file: bool) -> Hsla {
    let h = hue.rem_euclid(1.0);
    let s = (0.66 - 0.05 * d - if file { 0.14 } else { 0.0 }).max(0.2);
    let l = (0.5 + 0.035 * d + if file { 0.04 } else { 0.0 }).min(0.74);
    match look.palette {
        // Soft: less colour, more light.
        1 => hsla(h, s * 0.55, (l + 0.12).min(0.8), 1.0),
        // Bright and saturated, a little darker so it glows.
        2 => hsla(h, (s + 0.3).min(1.0), (l + 0.02).min(0.66), 1.0),
        // One colour: the accent, varied a little by place, lighter deeper.
        3 => {
            let a = crate::theme::ACCENTS[look.accent as usize].1 / 360.0;
            hsla((a + (h - 0.5) * 0.12).rem_euclid(1.0), (0.25 + 0.4 * h).min(0.7), (0.36 + 0.06 * d + 0.12 * h).min(0.8), 1.0)
        }
        // Sunset: magenta through orange to gold.
        4 => hsla((0.88 + h * 0.27).rem_euclid(1.0), (s + 0.15).min(0.9), l, 1.0),
        _ => hsla(h, s, l, 1.0),
    }
}
