//! The treemap: squarified rectangles, folders framed with a name strip,
//! files as softly shaded tiles. Zooming eases a rectangle out to fill
//! the view (or back into its place).

use gpui::{
    fill, linear_color_stop, linear_gradient, point, px, size, Bounds, ContentMask, Hsla, Pixels, Window,
};
use sift_core::tree::flags;
use sift_core::{NodeId, Tree};

pub const HEADER: f32 = 16.0;

#[derive(Clone, Copy, Debug)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Cell {
    pub id: NodeId,
    pub r: Rect,
    pub depth: u8,
    pub hue: f32,
    /// A folder drawn as a frame around its contents.
    pub frame: bool,
    pub header: bool,
}

const MAX_CELLS: usize = 9000;

pub fn layout(t: &Tree, focus: NodeId, area: Rect, max_depth: u8) -> Vec<Cell> {
    let mut out = Vec::new();
    place(t, focus, area, 1, 0.0, max_depth, &mut out);
    out
}

fn place(t: &Tree, id: NodeId, area: Rect, depth: u8, parent_hue: f32, max_depth: u8, out: &mut Vec<Cell>) {
    let total = t.node(id).size() as f64;
    if total <= 0.0 || area.w < 2.0 || area.h < 2.0 {
        return;
    }
    let px_per_byte = (area.w as f64 * area.h as f64) / total;
    let mut items: Vec<(NodeId, f64)> = Vec::new();
    for c in t.children(id) {
        let n = t.node(c);
        if (n.allocated as f64 * px_per_byte) < 5.0 {
            break;
        }
        if n.has(flags::REMOVED) || n.size() == 0 {
            continue;
        }
        items.push((c, n.size() as f64 * px_per_byte));
    }
    // Space for what's too small to draw stays empty, in proportion.
    let shown: f64 = items.iter().map(|x| x.1).sum();
    let full = area.w as f64 * area.h as f64;
    let area = if shown < full * 0.999 && shown > 0.0 {
        // Shrink the area along its long side so the tiles keep true sizes.
        let k = (shown / full) as f32;
        if area.w >= area.h { Rect { w: area.w * k, ..area } } else { Rect { h: area.h * k, ..area } }
    } else {
        area
    };

    let mut cum = 0.0f64;
    for (c, r) in squarify(&items, area) {
        if out.len() >= MAX_CELLS {
            return;
        }
        let sz = t.node(c).size() as f64;
        let mid = ((cum + sz / 2.0) / total) as f32;
        cum += sz;
        let hue = if depth == 1 { mid } else { parent_hue + (mid - 0.5) * 0.09 };
        let n = t.node(c);
        let can_open = n.is_dir() && n.child_count > 0 && depth < max_depth && r.w >= 34.0 && r.h >= 28.0;
        let header = can_open && r.h >= 44.0 && r.w >= 56.0;
        out.push(Cell { id: c, r, depth, hue, frame: can_open, header });
        if can_open {
            let top = if header { HEADER } else { 2.0 };
            let inner = Rect { x: r.x + 2.0, y: r.y + top, w: r.w - 4.0, h: r.h - top - 2.0 };
            place(t, c, inner, depth + 1, hue, max_depth, out);
        }
    }
}

/// Bruls, Huizing & van Wijk's squarified layout. Items are sorted
/// largest first; their values are areas in square pixels.
fn squarify(items: &[(NodeId, f64)], area: Rect) -> Vec<(NodeId, Rect)> {
    let mut out = Vec::with_capacity(items.len());
    let (mut x, mut y, mut w, mut h) = (area.x as f64, area.y as f64, area.w as f64, area.h as f64);
    let mut i = 0;
    let worst = |row: &[(NodeId, f64)], short: f64| {
        let s: f64 = row.iter().map(|r| r.1).sum();
        let (mx, mn) = row.iter().fold((0f64, f64::MAX), |(a, b), r| (a.max(r.1), b.min(r.1)));
        (short * short * mx / (s * s)).max(s * s / (short * short * mn))
    };
    while i < items.len() {
        let short = w.min(h).max(1e-6);
        let mut j = i + 1;
        while j < items.len() && worst(&items[i..=j], short) <= worst(&items[i..j], short) {
            j += 1;
        }
        let row = &items[i..j];
        let s: f64 = row.iter().map(|r| r.1).sum();
        if w >= h {
            let cw = (s / h).min(w);
            let mut yy = y;
            for &(id, a) in row {
                let ih = a / cw.max(1e-6);
                out.push((id, Rect { x: x as f32, y: yy as f32, w: cw as f32, h: ih as f32 }));
                yy += ih;
            }
            x += cw;
            w -= cw;
        } else {
            let rh = (s / w).min(h);
            let mut xx = x;
            for &(id, a) in row {
                let iw = a / rh.max(1e-6);
                out.push((id, Rect { x: xx as f32, y: y as f32, w: iw as f32, h: rh as f32 }));
                xx += iw;
            }
            y += rh;
            h -= rh;
        }
        i = j;
    }
    out
}

/// A zoom: maps the layout's rectangles from `from` to `to` space.
#[derive(Clone, Copy, Debug)]
pub struct Xform {
    pub sx: f32,
    pub sy: f32,
    pub tx: f32,
    pub ty: f32,
}

impl Xform {
    pub const IDENTITY: Xform = Xform { sx: 1.0, sy: 1.0, tx: 0.0, ty: 0.0 };

    /// The transform that puts `full` exactly onto `r`.
    pub fn onto(full: Rect, r: Rect) -> Xform {
        let sx = r.w / full.w.max(1.0);
        let sy = r.h / full.h.max(1.0);
        Xform { sx, sy, tx: r.x - full.x * sx, ty: r.y - full.y * sy }
    }

    pub fn apply(&self, r: Rect) -> Rect {
        Rect { x: r.x * self.sx + self.tx, y: r.y * self.sy + self.ty, w: r.w * self.sx, h: r.h * self.sy }
    }

    pub fn lerp(self, to: Xform, t: f32) -> Xform {
        use crate::anim::lerp;
        Xform {
            sx: lerp(self.sx, to.sx, t),
            sy: lerp(self.sy, to.sy, t),
            tx: lerp(self.tx, to.tx, t),
            ty: lerp(self.ty, to.ty, t),
        }
    }
}

fn bounds(r: Rect) -> Bounds<Pixels> {
    Bounds::new(point(px(r.x), px(r.y)), size(px(r.w.max(0.0)), px(r.h.max(0.0))))
}

pub fn paint(
    window: &mut Window,
    clip: Rect,
    cells: &[Cell],
    colors: &[Hsla],
    x: Xform,
    hover: Option<NodeId>,
    neutral_frames: bool,
) {
    window.with_content_mask(Some(ContentMask { bounds: bounds(clip) }), |window| {
        let mut hovered = None;
        for (cell, &c) in cells.iter().zip(colors) {
            let r = x.apply(cell.r);
            if r.w < 0.8 || r.h < 0.8 {
                continue;
            }
            let radius = if r.w > 12.0 && r.h > 12.0 { 3.0 } else { 0.0 };
            if cell.frame {
                let mut frame = c;
                if neutral_frames {
                    frame = gpui::hsla(228.0 / 360.0, 0.12, 0.17 + 0.02 * cell.depth as f32, c.a.max(0.5));
                } else {
                    frame.l *= 0.42;
                    frame.s *= 0.7;
                }
                window.paint_quad(fill(bounds(r), frame).corner_radii(px(radius)));
            } else {
                let inset = if r.w > 3.0 && r.h > 3.0 { 0.5 } else { 0.0 };
                let rr = Rect { x: r.x + inset, y: r.y + inset, w: r.w - 2.0 * inset, h: r.h - 2.0 * inset };
                let mut light = c;
                light.l = (c.l + 0.13).min(0.9);
                let mut dark = c;
                dark.l = (c.l - 0.13).max(0.08);
                window.paint_quad(
                    fill(bounds(rr), linear_gradient(135.0, linear_color_stop(light, 0.0), linear_color_stop(dark, 1.0)))
                        .corner_radii(px(radius)),
                );
            }
            if Some(cell.id) == hover {
                hovered = Some((r, radius));
            }
        }
        if let Some((r, radius)) = hovered {
            window.paint_quad(
                fill(bounds(r), gpui::hsla(0.0, 0.0, 1.0, 0.1))
                    .corner_radii(px(radius))
                    .border_widths(px(1.5))
                    .border_color(gpui::hsla(0.0, 0.0, 1.0, 0.9)),
            );
        }
    });
}

/// The innermost cell under a point.
pub fn hit(cells: &[Cell], x: f32, y: f32) -> Option<NodeId> {
    cells.iter().rev().find(|c| c.r.contains(x, y)).map(|c| c.id)
}

/// Cells big enough to carry a name, with their index.
pub fn label_cells(cells: &[Cell], scale: f32) -> impl Iterator<Item = (usize, &Cell)> {
    cells
        .iter()
        .enumerate()
        .filter(move |(_, c)| (c.header && c.r.w >= 56.0) || (!c.frame && c.r.w >= 64.0 * scale && c.r.h >= 30.0 * scale))
        .take(160)
}
