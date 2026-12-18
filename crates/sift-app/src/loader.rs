//! The scanning screen: a vortex. Particles drift in from the edges on a
//! flowing current and spiral into a glowing core; the faster files are
//! found, the thicker the stream; the more bytes, the bigger the core.
//! Painted as soft quads, a few thousand a frame.

use crate::anim::motion_scale;
use crate::theme;
use gpui::{fill, hsla, point, px, size, Bounds, Pixels, Window};
use std::f32::consts::TAU;
use std::time::Instant;

const TRAIL: usize = 7;
/// Seconds between trail points: longer trails, same cost.
const TRAIL_STEP: f32 = 0.035;
const MAX: usize = 2600;

struct P {
    x: f32,
    y: f32,
    vx: f32,
    vy: f32,
    hue: f32,
    size: f32,
    age: f32,
    since: f32,
    trail: [(f32, f32); TRAIL],
}

pub struct Swarm {
    ps: Vec<P>,
    last: Instant,
    t: f32,
    seen: u64,
    /// Items a second, smoothed.
    pub rate: f32,
    pulse: f32,
    rng: u64,
    spin: f32,
}

impl Default for Swarm {
    fn default() -> Self {
        Swarm { ps: Vec::new(), last: Instant::now(), t: 0.0, seen: 0, rate: 0.0, pulse: 0.0, rng: 0x9E37_79B9_7F4A_7C15, spin: 1.0 }
    }
}

impl Swarm {
    fn rand(&mut self) -> f32 {
        // xorshift: plenty for sparkle.
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        (self.rng >> 40) as f32 / (1u64 << 24) as f32
    }

    fn spawn(&mut self, outer: f32, anywhere: bool) {
        let a = self.rand() * TAU;
        let r = if anywhere { outer * (0.25 + 0.75 * self.rand().sqrt()) } else { outer * (0.92 + 0.12 * self.rand()) };
        let (x, y) = (r * a.cos(), r * a.sin());
        let p = P {
            x,
            y,
            vx: 0.0,
            vy: 0.0,
            hue: self.rand(),
            size: 1.3 + 2.4 * self.rand().powi(3),
            age: if anywhere { 1.0 } else { 0.0 },
            since: 0.0,
            trail: [(x, y); TRAIL],
        };
        self.ps.push(p);
    }

    /// A new scan: start over.
    pub fn reset(&mut self) {
        self.ps.clear();
        self.seen = 0;
        self.rate = 0.0;
        self.t = 0.0;
        self.last = Instant::now();
    }

    /// Move everything on and paint it. `items` and `bytes` are the scan's
    /// counts so far.
    pub fn paint(&mut self, b: Bounds<Pixels>, items: u64, bytes: u64, window: &mut Window) {
        let now = Instant::now();
        let speed = motion_scale().max(0.12);
        let dt = now.duration_since(self.last).as_secs_f32().min(0.05) * speed;
        self.last = now;
        self.t += dt;
        let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
        let (cx, cy) = (f32::from(b.origin.x) + w / 2.0, f32::from(b.origin.y) + h * 0.42);
        let outer = (w.max(h) * 0.62).max(200.0);

        // How fast items arrive.
        let fresh = items.saturating_sub(self.seen) as f32;
        self.seen = items;
        if dt > 0.0 {
            let inst = fresh / (dt / speed);
            self.rate += (inst - self.rate) * (1.0 - (-dt * 2.0).exp());
        }
        let busy = ((1.0 + self.rate).ln() / (1.0f32 + 250_000.0).ln()).clamp(0.0, 1.0);
        let gb = bytes as f32 / 1e9;
        let core = 16.0 + 30.0 * ((1.0 + gb).ln() / (1.0f32 + 2000.0).ln()).clamp(0.0, 1.0);

        // Fill up: at first all over, then from the rim.
        let want = (500.0 + (MAX as f32 - 500.0) * busy) as usize;
        let first = self.ps.is_empty();
        let mut n = 0;
        while self.ps.len() < want && (first || n < 40) {
            self.spawn(outer, first);
            n += 1;
        }

        let pull = 22.0 + 60.0 * busy;
        let t = self.t;
        self.spin = 1.0;
        let mut eaten = 0usize;
        let mut respawn = 0usize;
        let mut i = 0;
        while i < self.ps.len() {
            let p = &mut self.ps[i];
            let r = (p.x * p.x + p.y * p.y).sqrt().max(1.0);
            let (ux, uy) = (p.x / r, p.y / r);
            // A drain: swirl that quickens near the middle, and a pull in.
            let swirl = (30_000.0 + 20_000.0 * busy) / (r + 90.0) * self.spin;
            let inward = pull * (0.45 + 0.55 * (r / outer));
            // The current: a slowly changing field of directions.
            let phi = ((p.x * 0.006 + t * 0.35).sin() + (p.y * 0.007 - t * 0.27).cos() + (r * 0.004 - t * 0.5).sin()) * 1.7;
            let flow = 40.0 * (r / outer).min(1.0) + 6.0;
            let tx = -uy * swirl - ux * inward + phi.cos() * flow;
            let ty = ux * swirl - uy * inward + phi.sin() * flow;
            let k = 1.0 - (-dt * 2.6).exp();
            p.vx += (tx - p.vx) * k;
            p.vy += (ty - p.vy) * k;
            p.since += dt;
            if p.since >= TRAIL_STEP {
                p.since = 0.0;
                p.trail.rotate_right(1);
                p.trail[0] = (p.x, p.y);
            }
            p.x += p.vx * dt;
            p.y += p.vy * dt;
            p.age = (p.age + dt * 1.5).min(1.0);
            if r < core * 0.8 {
                eaten += 1;
                self.ps.swap_remove(i);
                respawn += 1;
                continue;
            }
            if r > outer * 1.3 {
                self.ps.swap_remove(i);
                respawn += 1;
                continue;
            }
            i += 1;
        }
        for _ in 0..respawn {
            if self.ps.len() < want {
                self.spawn(outer, false);
            }
        }
        self.pulse = (self.pulse * (-dt * 3.0).exp() + eaten as f32 * 0.02).min(1.0);

        let accent = theme::accent_hue();
        let dot = |window: &mut Window, x: f32, y: f32, d: f32, c: gpui::Hsla| {
            window.paint_quad(fill(Bounds::new(point(px(cx + x - d / 2.0), px(cy + y - d / 2.0)), size(px(d), px(d))), c).corner_radii(px(d / 2.0)));
        };
        // Particles' colour: the accent at the rim, turning cooler inward.
        let hue_at = |near: f32, jitter: f32| (accent - near * 0.3 + jitter * 0.08 - 0.04).rem_euclid(1.0);

        // A soft glow behind it all: many faint layers make a smooth fall-off.
        for k in 0..18 {
            let f = k as f32 / 17.0;
            dot(window, 0.0, 0.0, outer * (0.15 + 1.1 * f), hsla(hue_at(1.0 - f, 0.0), 0.7, 0.5, 0.010));
        }

        for p in &self.ps {
            let r = (p.x * p.x + p.y * p.y).sqrt();
            let near = 1.0 - (r / outer).clamp(0.0, 1.0);
            let hue = hue_at(near, p.hue);
            let fade = p.age * (1.0 - ((r / outer - 0.85) / 0.4).clamp(0.0, 1.0)) * (0.55 + 0.45 * busy);
            let light = 0.58 + 0.3 * near * near;
            // The streak: the trail points and a dot between each pair.
            let mut prev = (p.x, p.y);
            for (j, &(x, y)) in p.trail.iter().enumerate() {
                let f = 1.0 - (j as f32 + 0.5) / TRAIL as f32;
                let d = p.size * (0.35 + 0.65 * f);
                let c = hsla(hue, 0.85, light, 0.42 * f * fade);
                dot(window, (x + prev.0) / 2.0, (y + prev.1) / 2.0, d, c);
                dot(window, x, y, d, c);
                prev = (x, y);
            }
            if p.size > 2.0 {
                dot(window, p.x, p.y, p.size * 5.0, hsla(hue, 0.9, light, 0.06 * fade));
            }
            dot(window, p.x, p.y, p.size * 1.15, hsla(hue, 0.7, (light + 0.12).min(0.95), fade));
        }

        // The core: breathing, brighter as it feeds; a smooth bloom of light.
        let breathe = 1.0 + 0.05 * (t * 2.4).sin() + 0.3 * self.pulse;
        let rc = core * breathe;
        let core_hue = hue_at(1.0, 0.5);
        for k in 0..24 {
            let f = k as f32 / 23.0;
            let d = rc * 2.0 * (1.0 + 5.0 * f * f);
            dot(window, 0.0, 0.0, d, hsla(core_hue, 0.75, 0.62 + 0.3 * (1.0 - f), 0.022 + 0.05 * (1.0 - f).powi(2)));
        }
        dot(window, 0.0, 0.0, rc * 1.5, hsla(core_hue, 0.6, 0.85, 0.5));
        dot(window, 0.0, 0.0, rc * 1.05, hsla(core_hue, 0.25, 0.97, 0.97));
        // Orbits of sparks around it.
        for k in 0..3 {
            let rr = rc * (2.3 + k as f32 * 1.0);
            let n = 22 + k * 10;
            for j in 0..n {
                let a = j as f32 / n as f32 * TAU + t * (1.3 - k as f32 * 0.35) * if k % 2 == 0 { 1.0 } else { -1.0 };
                let tw = 0.5 + 0.5 * (t * 3.0 + j as f32 * 1.7).sin();
                dot(window, rr * a.cos(), rr * a.sin() * 0.9, 1.8, hsla(hue_at(0.8 - 0.2 * k as f32, 0.3), 0.8, 0.78, 0.12 + 0.5 * tw));
            }
        }
    }
}
