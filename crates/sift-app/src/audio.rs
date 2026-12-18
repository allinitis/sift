//! Playing a sound (or a video's sound) inside the browser: ffmpeg decodes
//! to the output device's own rate and channel count, cpal plays it, and
//! the frames played give the position. Adapted from Medipulator's player.

use std::collections::VecDeque;
use std::io::Read;
use std::path::Path;
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};

struct Shared {
    queue: Mutex<VecDeque<f32>>,
    played: AtomicU64,
    ended: AtomicBool,
    stop: AtomicBool,
}

pub struct Player {
    shared: Arc<Shared>,
    _stream: cpal::Stream,
    child: Child,
    rate: u32,
    from: f64,
}

impl Player {
    pub fn start(path: &Path, from: f64) -> Result<Player, String> {
        let device = cpal::default_host().default_output_device().ok_or("no sound output")?;
        let config = device.default_output_config().map_err(|e| e.to_string())?;
        let rate = config.sample_rate();
        let channels = config.channels() as usize;
        let mut child = crate::media::tool("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-ss", &format!("{from:.3}"), "-i"])
            .arg(path)
            .args(["-vn", "-ac", &channels.to_string(), "-ar", &rate.to_string(), "-f", "f32le", "pipe:1"])
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|_| crate::media::no_ffmpeg_hint().to_string())?;
        let mut out = child.stdout.take().ok_or("no output")?;
        let shared = Arc::new(Shared {
            queue: Mutex::new(VecDeque::new()),
            played: AtomicU64::new(0),
            ended: AtomicBool::new(false),
            stop: AtomicBool::new(false),
        });
        {
            let shared = shared.clone();
            let ahead = rate as usize * channels;
            std::thread::spawn(move || {
                let mut buf = vec![0u8; 16 * 1024];
                while !shared.stop.load(Relaxed) {
                    if shared.queue.lock().unwrap().len() > ahead {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                        continue;
                    }
                    match out.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let n = n / 4 * 4;
                            let mut q = shared.queue.lock().unwrap();
                            q.extend(buf[..n].as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])));
                        }
                    }
                }
                shared.ended.store(true, Relaxed);
            });
        }
        let format = config.sample_format();
        let mut cfg: cpal::StreamConfig = config.into();
        let make = |cfg: cpal::StreamConfig| match format {
            SampleFormat::F32 => build::<f32>(&device, cfg, channels, shared.clone()),
            SampleFormat::I16 => build::<i16>(&device, cfg, channels, shared.clone()),
            SampleFormat::I32 => build::<i32>(&device, cfg, channels, shared.clone()),
            other => Err(format!("unsupported sound format {other}")),
        };
        let default = cfg;
        // PipeWire's ALSA default buffer is tiny and underruns: ~20 ms is safe.
        cfg.buffer_size = cpal::BufferSize::Fixed(1024);
        let stream = make(cfg).or_else(|_| make(default))?;
        stream.play().map_err(|e| e.to_string())?;
        Ok(Player { shared, _stream: stream, child, rate, from })
    }

    /// Seconds into the file.
    pub fn position(&self) -> f64 {
        self.from + self.shared.played.load(Relaxed) as f64 / self.rate as f64
    }

    /// Played to the end.
    pub fn finished(&self) -> bool {
        self.shared.ended.load(Relaxed) && self.shared.queue.lock().unwrap().is_empty()
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.shared.stop.store(true, Relaxed);
        self.child.kill().ok();
        self.child.wait().ok();
    }
}

fn build<T>(device: &cpal::Device, cfg: cpal::StreamConfig, channels: usize, shared: Arc<Shared>) -> Result<cpal::Stream, String>
where
    T: SizedSample + FromSample<f32>,
{
    device
        .build_output_stream(
            cfg,
            move |data: &mut [T], _: &_| {
                let mut q = shared.queue.lock().unwrap();
                let mut frames = 0u64;
                for frame in data.chunks_mut(channels) {
                    if q.len() < channels {
                        frame.fill(T::from_sample(0.0));
                        continue;
                    }
                    for s in frame.iter_mut() {
                        *s = T::from_sample(q.pop_front().unwrap_or(0.0));
                    }
                    frames += 1;
                }
                shared.played.fetch_add(frames, Relaxed);
            },
            |err| eprintln!("sift: sound output: {err}"),
            None,
        )
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    /// Plays through whatever ALSA's default is: run it silenced, e.g.
    /// HOME=dir-with-an-.asoundrc-of-pcm.!default-null, with
    /// SIFT_TEST_AUDIO=file.mp3 cargo test -p sift-app -- --ignored plays
    #[test]
    #[ignore]
    fn plays_and_moves_on() {
        let Ok(f) = std::env::var("SIFT_TEST_AUDIO") else { return };
        let p = super::Player::start(f.as_ref(), 10.0).expect("start");
        std::thread::sleep(std::time::Duration::from_millis(800));
        let pos = p.position();
        eprintln!("after 0.8 s: {pos:.2} s");
        assert!(pos > 10.05, "the position moves: {pos}");
    }
}
