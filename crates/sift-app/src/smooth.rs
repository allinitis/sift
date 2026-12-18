//! Scrolling that glides: a wheel notch eases to its place instead of
//! jumping, keys scroll smoothly to what they pick, and running into either
//! end stretches the list a little and springs back.
//!
//! gpui scrolls lists itself as wheel events bubble; a catcher painted
//! over the list takes them first (in the capture phase) and moves the
//! list's offset by hand.

use crate::anim::motion_scale;
use gpui::{
    canvas, point, px, Bounds, DispatchPhase, EntityId, IntoElement, Pixels, ScrollDelta, ScrollWheelEvent, Styled,
    UniformListScrollHandle,
};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

/// Called with a zoom factor on Ctrl/⌘ + wheel.
pub type Zoom = Rc<dyn Fn(f32, &mut gpui::App)>;

/// The most a list stretches past its end.
const STRETCH: f32 = 110.0;

#[derive(Default)]
struct State {
    /// Where the list is gliding to (an offset: 0 at the top, negative below).
    target: Option<f32>,
    /// How far past an end it's stretched, and how fast that's changing.
    over: f32,
    over_v: f32,
    last: Option<Instant>,
    bounds: Bounds<Pixels>,
}

#[derive(Clone, Default)]
pub struct Scroller {
    pub handle: UniformListScrollHandle,
    s: Rc<RefCell<State>>,
}

impl Scroller {
    pub fn new() -> Scroller {
        Scroller { handle: UniformListScrollHandle::new(), s: Rc::default() }
    }

    fn offset(&self) -> f32 {
        f32::from(self.handle.0.borrow().base_handle.offset().y)
    }

    fn max(&self) -> f32 {
        f32::from(self.handle.0.borrow().base_handle.max_offset().height)
    }

    fn set(&self, y: f32) {
        let h = self.handle.0.borrow();
        let x = h.base_handle.offset().x;
        h.base_handle.set_offset(point(x, px(y)));
    }

    /// How far the list is stretched: move it down by this much.
    pub fn stretch(&self) -> f32 {
        self.s.borrow().over
    }

    /// Back to the top at once (a new folder).
    pub fn to_top(&self) {
        let mut s = self.s.borrow_mut();
        s.target = None;
        s.over = 0.0;
        s.over_v = 0.0;
        drop(s);
        self.set(0.0);
    }

    /// Glide so the row at `y` (`h` tall) is in view, moving as little as
    /// it can.
    pub fn reveal(&self, y: f32, h: f32) {
        let view = f32::from(self.s.borrow().bounds.size.height);
        if view <= 0.0 {
            return;
        }
        let cur = self.s.borrow().target.unwrap_or(self.offset());
        let top = -cur;
        let margin = (h * 1.5).min(view / 3.0);
        let want = if y < top + margin {
            y - margin
        } else if y + h > top + view - margin {
            y + h + margin - view
        } else {
            return;
        };
        let to = (-want).clamp(-self.max(), 0.0);
        if motion_scale() == 0.0 {
            self.set(to);
        } else {
            self.s.borrow_mut().target = Some(to);
        }
    }

    /// Lay this over the list (first, absolutely), inside the element the
    /// list is in. `view` is notified while anything moves.
    pub fn catcher(&self, view: EntityId) -> impl IntoElement {
        self.catcher_zoom(view, None)
    }

    /// The same, and Ctrl/⌘ + wheel calls `zoom` with a factor instead of
    /// scrolling.
    pub fn catcher_zoom(&self, view: EntityId, zoom: Option<Zoom>) -> impl IntoElement {
        let (me, me2) = (self.clone(), self.clone());
        canvas(
            move |b, window, _| {
                me.s.borrow_mut().bounds = b;
                if me.step() {
                    window.request_animation_frame();
                }
            },
            move |b, _, window, _| {
                let me = me2.clone();
                let zoom = zoom.clone();
                window.on_mouse_event(move |ev: &ScrollWheelEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture || !b.contains(&ev.position) {
                        return;
                    }
                    if let Some(z) = &zoom
                        && ev.modifiers.secondary()
                    {
                        let dy = match ev.delta {
                            ScrollDelta::Pixels(d) => f32::from(d.y) / 120.0,
                            ScrollDelta::Lines(l) => l.y,
                        };
                        z(1.12f32.powf(dy), cx);
                        cx.stop_propagation();
                        return;
                    }
                    if !me.wheel(ev, window.line_height()) {
                        return; // sideways: for whatever's around the list
                    }
                    cx.stop_propagation();
                    cx.notify(view);
                });
            },
        )
        .absolute()
        .size_full()
    }

    /// Take a wheel event. False if it's sideways (left alone).
    fn wheel(&self, ev: &ScrollWheelEvent, line: Pixels) -> bool {
        let (dx, dy) = match ev.delta {
            ScrollDelta::Pixels(d) => (f32::from(d.x), f32::from(d.y)),
            ScrollDelta::Lines(l) => (l.x, l.y),
        };
        if dx.abs() > dy.abs() {
            return false;
        }
        self.wheel_y(ev, line);
        true
    }

    fn wheel_y(&self, ev: &ScrollWheelEvent, line: Pixels) {
        let still = motion_scale() == 0.0;
        let max = self.max();
        let cur = self.offset();
        let mut s = self.s.borrow_mut();
        match ev.delta {
            // A touchpad: already smooth; follow it, stretching at the ends.
            ScrollDelta::Pixels(d) => {
                let dy = f32::from(d.y);
                s.target = None;
                if s.over != 0.0 && (s.over > 0.0) != (dy > 0.0) {
                    // Pushing back against the stretch takes it in first.
                    s.over = (s.over + dy * 0.5).clamp(if s.over > 0.0 { 0.0 } else { -STRETCH }, if s.over > 0.0 { STRETCH } else { 0.0 });
                    return;
                }
                let to = cur + dy;
                let clamped = to.clamp(-max, 0.0);
                drop(s);
                self.set(clamped);
                let mut s = self.s.borrow_mut();
                if !still && to != clamped {
                    let past = to - clamped;
                    // Rubber band: the further, the stiffer.
                    s.over = (s.over + past * 0.4 * (1.0 - s.over.abs() / STRETCH)).clamp(-STRETCH, STRETCH);
                    s.over_v = 0.0;
                }
            }
            // A mouse wheel: notches; glide each one.
            ScrollDelta::Lines(l) => {
                let dy = l.y * f32::from(line) * 3.0;
                let base = s.target.unwrap_or(cur);
                let to = base + dy;
                let clamped = to.clamp(-max, 0.0);
                if still {
                    drop(s);
                    self.set(clamped);
                    return;
                }
                s.target = Some(clamped);
                if to != clamped && (base == clamped || (to - clamped).abs() > 1.0) {
                    // Ran into the end: a little kick that springs back.
                    s.over_v += (to - clamped).signum() * 260.0 * (1.0 - s.over.abs() / STRETCH);
                }
            }
        }
    }

    /// Move on one frame. True while something's still moving.
    fn step(&self) -> bool {
        let now = Instant::now();
        let mut s = self.s.borrow_mut();
        let dt = s.last.map(|l| now.duration_since(l).as_secs_f32()).unwrap_or(0.0).min(0.05);
        s.last = Some(now);
        let mut moving = false;
        if let Some(to) = s.target {
            let cur = self.offset();
            let k = 1.0 - (-dt * 14.0).exp();
            let next = cur + (to - cur) * k;
            if (to - next).abs() < 0.5 {
                s.target = None;
                drop(s);
                self.set(to);
                s = self.s.borrow_mut();
            } else {
                drop(s);
                self.set(next);
                s = self.s.borrow_mut();
                moving = true;
            }
        }
        if s.over != 0.0 || s.over_v != 0.0 {
            // A spring, a little bouncy.
            let (k, c) = (170.0, 17.0);
            let a = -k * s.over - c * s.over_v;
            s.over_v += a * dt;
            s.over = (s.over + s.over_v * dt).clamp(-STRETCH, STRETCH);
            if s.over.abs() < 0.3 && s.over_v.abs() < 4.0 {
                s.over = 0.0;
                s.over_v = 0.0;
            } else {
                moving = true;
            }
        }
        moving
    }
}
