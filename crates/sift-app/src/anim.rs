//! A small tween for zooming: eased from 0 to 1 over a fixed time.

use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug)]
pub struct Tween {
    start: Instant,
    dur: Duration,
}

impl Tween {
    pub fn new(ms: u64) -> Tween {
        let ms = if reduced_motion() { 1 } else { ms };
        // SIFT_SLOW=1: eight times slower, for looking at a zoom closely.
        let ms = if std::env::var_os("SIFT_SLOW").is_some() { ms * 8 } else { ms };
        Tween { start: Instant::now(), dur: Duration::from_millis(ms) }
    }

    /// 0..=1, eased out (fast start, gentle landing).
    pub fn t(&self) -> f32 {
        let x = (self.start.elapsed().as_secs_f32() / self.dur.as_secs_f32()).clamp(0.0, 1.0);
        1.0 - (1.0 - x).powi(4)
    }

    pub fn done(&self) -> bool {
        self.start.elapsed() >= self.dur
    }
}

pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// "Still" in the look menu (or SIFT_MOTION=reduced) turns animation off.
pub fn reduced_motion() -> bool {
    crate::theme::look().motion == 2
}

/// "Calm" shortens and softens; "Still" stops.
pub fn motion_scale() -> f32 {
    match crate::theme::look().motion {
        0 => 1.0,
        1 => 0.6,
        _ => 0.0,
    }
}

/// Bring an element in: it fades up and slides `dx`, `dy` pixels into
/// place. Plays again whenever `key` changes (a new folder, a new tab).
pub fn enter<E>(el: E, key: impl Into<gpui::ElementId>, dx: f32, dy: f32) -> gpui::AnyElement
where
    E: gpui::IntoElement + gpui::Styled + 'static,
{
    use gpui::{px, Animation, AnimationExt, IntoElement};
    let m = motion_scale();
    if m == 0.0 {
        return el.into_any_element();
    }
    let ms = if m < 1.0 { 200 } else { 300 };
    let (dx, dy) = (dx * m, dy * m);
    el.with_animation(key, Animation::new(Duration::from_millis(ms)).with_easing(gpui::ease_out_quint()), move |e, t| {
        e.opacity(0.15 + 0.85 * t).relative().left(px(dx * (1.0 - t))).top(px(dy * (1.0 - t)))
    })
    .into_any_element()
}
