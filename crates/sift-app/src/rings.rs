//! The rings chart (a sunburst): the folder in focus is the hole in the
//! middle, its contents the first ring, theirs the next, and so on.
//!
//! Zooming is a change of view: angles go through `a + b·angle` and rings
//! are shifted by `shift`, both eased back to (0, 1, 0), so the folder you
//! click grows out of its own place.

use gpui::{point, px, Bounds, Hsla, PathBuilder, Pixels, Window};
use sift_core::tree::flags;
use sift_core::{NodeId, Tree};
use std::f32::consts::{FRAC_PI_2, TAU};

pub const RINGS: usize = 6;
const MIN_SPAN: f32 = 0.004;

#[derive(Clone, Copy, Debug)]
pub struct Seg {
    pub id: NodeId,
    /// 1 = the first ring.
    pub depth: u8,
    pub a0: f32,
    pub a1: f32,
    pub hue: f32,
}

pub fn layout(t: &Tree, focus: NodeId) -> Vec<Seg> {
    let mut out = Vec::new();
    rec(t, focus, 0.0, TAU, 1, 0.0, &mut out);
    out
}

fn rec(t: &Tree, id: NodeId, a0: f32, a1: f32, depth: u8, parent_hue: f32, out: &mut Vec<Seg>) {
    if depth as usize > RINGS {
        return;
    }
    let total = t.node(id).size() as f64;
    if total <= 0.0 {
        return;
    }
    let span = (a1 - a0) as f64;
    let mut a = a0 as f64;
    for c in t.children(id) {
        let n = t.node(c);
        // Children are sorted by raw size: once one is too thin, so are the rest.
        if (n.allocated as f64 / total * span) < MIN_SPAN as f64 {
            break;
        }
        if n.has(flags::REMOVED) {
            continue;
        }
        let s = n.size() as f64 / total * span;
        if s <= 0.0 {
            continue;
        }
        let (b0, b1) = (a as f32, (a + s) as f32);
        let mid = (b0 + b1) / 2.0;
        let hue = if depth == 1 { mid / TAU } else { parent_hue + (mid - (a0 + a1) / 2.0) / TAU * 0.3 };
        out.push(Seg { id: c, depth, a0: b0, a1: b1, hue });
        if n.is_dir() {
            rec(t, c, b0, b1, depth + 1, hue, out);
        }
        a += s;
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Geo {
    pub cx: f32,
    pub cy: f32,
    pub hole: f32,
    pub ring: f32,
}

impl Geo {
    /// Rings as thick as the levels there are to show allow: a shallow
    /// folder fills the space too (never fewer than three rings' worth).
    pub fn new(b: Bounds<Pixels>, segs: &[Seg]) -> Geo {
        let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
        let r = (w.min(h) / 2.0 - 14.0).max(40.0);
        let hole = r * 0.2;
        let levels = segs.iter().map(|s| s.depth as usize).max().unwrap_or(RINGS).clamp(3, RINGS);
        Geo { cx: f32::from(b.origin.x) + w / 2.0, cy: f32::from(b.origin.y) + h / 2.0, hole, ring: (r - hole) / levels as f32 }
    }

    pub fn radii(&self, depth_pos: f32) -> (f32, f32) {
        let r0 = self.hole + (depth_pos - 1.0) * self.ring + 1.0;
        (r0, r0 + self.ring - 1.5)
    }
}

/// The zoom transition's view (identity: a 0, b 1, shift 0).
#[derive(Clone, Copy, Debug)]
pub struct View {
    pub a: f32,
    pub b: f32,
    pub shift: f32,
}

impl View {
    pub const IDENTITY: View = View { a: 0.0, b: 1.0, shift: 0.0 };

    pub fn lerp(self, to: View, t: f32) -> View {
        use crate::anim::lerp;
        // Scale eases in log space, so zooms feel even.
        let b = (lerp(self.b.ln(), to.b.ln(), t)).exp();
        View { a: lerp(self.a, to.a, t), b, shift: lerp(self.shift, to.shift, t) }
    }
}

fn arc_path(g: &Geo, s0: f32, s1: f32, r0: f32, r1: f32) -> Option<gpui::Path<Pixels>> {
    let steps = (((s1 - s0) * r1 / 5.0).ceil() as usize).clamp(1, 160);
    let mut p = PathBuilder::fill();
    let at = |a: f32, r: f32| point(px(g.cx + r * (a - FRAC_PI_2).cos()), px(g.cy + r * (a - FRAC_PI_2).sin()));
    p.move_to(at(s0, r1));
    for i in 1..=steps {
        p.line_to(at(s0 + (s1 - s0) * i as f32 / steps as f32, r1));
    }
    for i in (0..=steps).rev() {
        p.line_to(at(s0 + (s1 - s0) * i as f32 / steps as f32, r0));
    }
    p.close();
    p.build().ok()
}

fn ring_outline(g: &Geo, s0: f32, s1: f32, r0: f32, r1: f32, width: f32) -> Option<gpui::Path<Pixels>> {
    let steps = (((s1 - s0) * r1 / 5.0).ceil() as usize).clamp(1, 160);
    let mut p = PathBuilder::stroke(px(width));
    let at = |a: f32, r: f32| point(px(g.cx + r * (a - FRAC_PI_2).cos()), px(g.cy + r * (a - FRAC_PI_2).sin()));
    p.move_to(at(s0, r1));
    for i in 1..=steps {
        p.line_to(at(s0 + (s1 - s0) * i as f32 / steps as f32, r1));
    }
    for i in (0..=steps).rev() {
        p.line_to(at(s0 + (s1 - s0) * i as f32 / steps as f32, r0));
    }
    p.line_to(at(s0, r1));
    p.build().ok()
}

/// Screen angles of a segment under a view, clipped to one turn.
fn screen(seg: &Seg, v: View) -> Option<(f32, f32)> {
    let s0 = (v.a + v.b * seg.a0).max(0.0);
    let s1 = (v.a + v.b * seg.a1).min(TAU);
    (s1 > s0).then_some((s0, s1))
}

pub fn paint(window: &mut Window, g: &Geo, segs: &[Seg], colors: &[Hsla], v: View, fade: f32, hover: Option<NodeId>) {
    let mut hovered = None;
    for (seg, &c) in segs.iter().zip(colors) {
        let pos = seg.depth as f32 + v.shift;
        if pos < 0.98 || pos > RINGS as f32 + 0.02 {
            continue;
        }
        let Some((mut s0, mut s1)) = screen(seg, v) else { continue };
        let (r0, r1) = g.radii(pos);
        // A hairline gap between neighbours.
        let gap = 0.7 / r1;
        if s1 - s0 > 3.0 * gap {
            s0 += gap / 2.0;
            s1 -= gap / 2.0;
        } else if (s1 - s0) * r1 < 0.6 {
            continue;
        }
        let mut c = c;
        // Rings arriving from outside fade in.
        if v.shift != 0.0 {
            c.a *= fade;
        }
        if Some(seg.id) == hover {
            c.l = (c.l + 0.12).min(0.85);
            hovered = Some((s0, s1, r0, r1));
        }
        if let Some(p) = arc_path(g, s0, s1, r0, r1) {
            window.paint_path(p, c);
        }
    }
    if let Some((s0, s1, r0, r1)) = hovered
        && let Some(p) = ring_outline(g, s0, s1, r0, r1, 1.6)
    {
        window.paint_path(p, gpui::hsla(0.0, 0.0, 1.0, 0.9));
    }
}

pub enum Hit {
    Center,
    Seg(NodeId),
}

pub fn hit(g: &Geo, segs: &[Seg], x: f32, y: f32) -> Option<Hit> {
    let (dx, dy) = (x - g.cx, y - g.cy);
    let r = (dx * dx + dy * dy).sqrt();
    if r < g.hole {
        return Some(Hit::Center);
    }
    let depth = ((r - g.hole) / g.ring).floor() as usize + 1;
    if depth > RINGS {
        return None;
    }
    let a = (dy.atan2(dx) + FRAC_PI_2).rem_euclid(TAU);
    segs.iter().find(|s| s.depth as usize == depth && s.a0 <= a && a < s.a1).map(|s| Hit::Seg(s.id))
}

/// Where names fit, as (index into `segs`, centre x, centre y, width).
/// A label is level text, so on the sides of the rings it gets the ring's
/// thickness, not the arc's length; labels that would overlap are dropped,
/// the biggest segments first.
pub fn label_spots(g: &Geo, segs: &[Seg], scale: f32) -> Vec<(usize, f32, f32, f32)> {
    let text_h = 15.0 * scale;
    let mut cands: Vec<(f32, usize, f32, f32, f32)> = segs
        .iter()
        .enumerate()
        .filter(|(_, s)| s.depth <= 3 && g.ring >= text_h + 4.0)
        .filter_map(|(i, s)| {
            let (r0, r1) = g.radii(s.depth as f32);
            let rm = (r0 + r1) / 2.0;
            let thick = r1 - r0;
            // Level text fits best where the ring runs level (top and
            // bottom): try spots along the segment, keep the widest.
            let mut best: Option<(f32, f32, f32)> = None; // (w, h, angle)
            for k in 0..=16 {
                let t = s.a0 + (s.a1 - s.a0) * k as f32 / 16.0;
                let a = t - FRAC_PI_2;
                let (sa, ca) = (a.sin().abs().max(1e-3), a.cos().abs().max(1e-3));
                let room = (t - s.a0).min(s.a1 - t) * rm; // arc to the nearer edge
                let w = (thick / ca).min(2.0 * room / sa) - 8.0;
                let h = (thick / sa).min(2.0 * room / ca);
                if h >= text_h && best.is_none_or(|b| w > b.0) {
                    best = Some((w, h, a));
                }
            }
            let (w, _, a) = best?;
            if w < 40.0 * scale {
                return None;
            }
            let w = w.min(150.0 * scale);
            Some(((s.a1 - s.a0) * rm * thick, i, g.cx + rm * a.cos(), g.cy + rm * a.sin(), w))
        })
        .collect();
    cands.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut placed: Vec<(f32, f32, f32, f32)> = Vec::new();
    let mut out = Vec::new();
    for (_, i, x, y, w) in cands {
        let r = (x - w / 2.0, y - text_h / 2.0, w, text_h);
        if placed.iter().any(|p| r.0 < p.0 + p.2 && p.0 < r.0 + r.2 && r.1 < p.1 + p.3 && p.1 < r.1 + r.3) {
            continue;
        }
        placed.push(r);
        out.push((i, x, y, w));
        if out.len() >= 40 {
            break;
        }
    }
    out
}

/// `name` cut to fit `w` pixels of 11.5 px text (times `scale`), with an
/// ellipsis; None when too little would be left to recognise.
pub fn fit_name(name: &str, w: f32, scale: f32) -> Option<String> {
    let per = 6.6 * scale;
    let fits = (w / per).floor() as usize;
    let n = name.chars().count();
    if n <= fits {
        return Some(name.to_string());
    }
    if fits < 5 {
        return None;
    }
    Some(name.chars().take(fits - 1).collect::<String>() + "…")
}
