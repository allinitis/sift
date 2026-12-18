//! Playing a video in the preview: ffmpeg decodes pictures at the size
//! they're shown, straight into gpui's BGRA, into a short queue; the sound
//! (through `audio::Player`) is the clock, and the picture shown is the
//! latest one due. A video without sound runs on the wall clock.

use std::collections::VecDeque;
use std::io::Read;
use std::path::Path;
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::audio;
use crate::media::Pic;

/// Pictures decoded ahead (each about 1.5 MB at preview size).
const AHEAD: usize = 12;

struct Frames {
    queue: Mutex<VecDeque<(f64, Vec<u8>)>>,
    ended: AtomicBool,
    stop: AtomicBool,
}

pub struct Video {
    frames: Arc<Frames>,
    child: Child,
    sound: Option<audio::Player>,
    started: Instant,
    from: f64,
    pub w: u32,
    pub h: u32,
    last: f64,
}

impl Video {
    /// Start at `from` seconds, pictures `w`×`h` (even numbers), `fps` at most.
    pub fn start(path: &Path, from: f64, w: u32, h: u32, fps: f64, has_sound: bool) -> Result<Video, String> {
        let (w, h) = (w.max(2) & !1, h.max(2) & !1);
        let vf = format!("scale={w}:{h}:flags=bilinear,fps={fps}");
        let mut child = crate::media::tool("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-ss", &format!("{from:.3}"), "-i"])
            .arg(path)
            .args(["-an", "-vf", &vf, "-f", "rawvideo", "-pix_fmt", "bgra", "pipe:1"])
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|_| crate::media::no_ffmpeg_hint().to_string())?;
        let mut out = child.stdout.take().ok_or("no output")?;
        let frames = Arc::new(Frames { queue: Mutex::new(VecDeque::new()), ended: AtomicBool::new(false), stop: AtomicBool::new(false) });
        {
            let frames = frames.clone();
            let size = (w * h * 4) as usize;
            std::thread::spawn(move || {
                let mut i = 0u64;
                while !frames.stop.load(Relaxed) {
                    if frames.queue.lock().unwrap().len() >= AHEAD {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                        continue;
                    }
                    let mut buf = vec![0u8; size];
                    if out.read_exact(&mut buf).is_err() {
                        break;
                    }
                    frames.queue.lock().unwrap().push_back((from + i as f64 / fps, buf));
                    i += 1;
                }
                frames.ended.store(true, Relaxed);
            });
        }
        // SIFT_MUTE: no sound (tests), the pictures run on the wall clock.
        let has_sound = has_sound && std::env::var_os("SIFT_MUTE").is_none();
        let sound = if has_sound { audio::Player::start(path, from).ok() } else { None };
        Ok(Video { frames, child, sound, started: Instant::now(), from, w, h, last: -1.0 })
    }

    /// Seconds into the file.
    pub fn position(&self) -> f64 {
        match &self.sound {
            Some(s) => s.position(),
            None => self.from + self.started.elapsed().as_secs_f64(),
        }
    }

    pub fn finished(&self) -> bool {
        self.frames.ended.load(Relaxed)
            && self.frames.queue.lock().unwrap().is_empty()
            && self.sound.as_ref().is_none_or(|s| s.finished())
    }

    /// The picture due now, if it's a new one.
    pub fn frame(&mut self) -> Option<Pic> {
        let now = self.position();
        let mut q = self.frames.queue.lock().unwrap();
        let mut due = None;
        while q.front().is_some_and(|(t, _)| *t <= now) {
            due = q.pop_front();
        }
        drop(q);
        let (t, bgra) = due?;
        if t <= self.last {
            return None;
        }
        self.last = t;
        let img = image::RgbaImage::from_raw(self.w, self.h, bgra)?;
        Some(Arc::new(gpui::RenderImage::new(vec![image::Frame::new(img)])))
    }
}

impl Drop for Video {
    fn drop(&mut self) {
        self.frames.stop.store(true, Relaxed);
        self.child.kill().ok();
        self.child.wait().ok();
    }
}
