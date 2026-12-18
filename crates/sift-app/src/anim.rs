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

/// SIFT_MOTION=reduced turns animation off.
pub fn reduced_motion() -> bool {
    std::env::var("SIFT_MOTION").is_ok_and(|v| v == "reduced")
}
