//! What the file browser shows of a file: pictures decoded here (in the
//! background), video stills and sound waveforms through ffmpeg when it's
//! installed, and the start of text files. Everything returns ready-made
//! gpui images, so drawing them costs nothing.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, OnceLock};

use gpui::RenderImage;
use image::{DynamicImage, ImageDecoder, ImageReader};

pub type Pic = Arc<RenderImage>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Media {
    Image,
    Video,
    Audio,
    Text,
    Other,
}

pub fn media_of(ext: &str) -> Media {
    match ext.to_ascii_lowercase().as_str() {
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp" | "tif" | "tiff" | "ico" | "tga" | "qoi" | "heic" | "heif"
        | "avif" | "jfif" => Media::Image,
        "mp4" | "m4v" | "mov" | "mkv" | "webm" | "avi" | "wmv" | "flv" | "mpg" | "mpeg" | "mts" | "m2ts" | "3gp"
        | "ogv" => Media::Video,
        "mp3" | "wav" | "flac" | "ogg" | "oga" | "opus" | "m4a" | "aac" | "wma" | "aif" | "aiff" | "alac" | "mid"
        | "caf" => Media::Audio,
        "txt" | "md" | "markdown" | "rst" | "log" | "csv" | "tsv" | "json" | "jsonl" | "toml" | "yaml" | "yml" | "xml"
        | "ini" | "cfg" | "conf" | "rs" | "py" | "js" | "mjs" | "ts" | "tsx" | "jsx" | "c" | "h" | "cpp" | "hpp"
        | "cc" | "cs" | "java" | "kt" | "go" | "rb" | "php" | "sh" | "bash" | "zsh" | "fish" | "ps1" | "bat" | "html"
        | "htm" | "css" | "scss" | "sql" | "lua" | "swift" | "dart" | "vue" | "svelte" | "gradle" | "properties"
        | "srt" | "vtt" | "tex" | "env" | "lock" | "gitignore" | "dockerfile" | "makefile" | "cmake" | "nix" | "zig" => {
            Media::Text
        }
        _ => Media::Other,
    }
}

// ── ffmpeg ──────────────────────────────────────────────────────────────

/// ffmpeg or ffprobe: beside sift if shipped with it, else from the PATH
/// (and, on macOS, where Homebrew puts it: apps from the Dock don't see
/// the shell's PATH).
pub fn tool(name: &str) -> Command {
    let file = if cfg!(windows) { format!("{name}.exe") } else { name.to_string() };
    let mut path = PathBuf::from(&file);
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        for place in [dir.join(&file), dir.join("../Resources/bin").join(&file)] {
            if place.is_file() {
                path = place;
            }
        }
    }
    #[cfg(target_os = "macos")]
    for dir in ["/opt/homebrew/bin", "/usr/local/bin"] {
        let place = Path::new(dir).join(&file);
        if path.is_relative() && place.is_file() {
            path = place;
        }
    }
    let mut c = Command::new(path);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c.stdin(Stdio::null()).stderr(Stdio::null());
    c
}

pub fn have_ffmpeg() -> bool {
    static OK: OnceLock<bool> = OnceLock::new();
    *OK.get_or_init(|| tool("ffmpeg").arg("-version").stdout(Stdio::null()).status().is_ok_and(|s| s.success()))
}

pub fn no_ffmpeg_hint() -> &'static str {
    if cfg!(target_os = "macos") {
        "Install ffmpeg (brew install ffmpeg) for video and sound previews."
    } else if cfg!(windows) {
        "Install ffmpeg (winget install ffmpeg) for video and sound previews."
    } else {
        "Install ffmpeg (dnf/apt install ffmpeg) for video and sound previews."
    }
}

// ── pictures ────────────────────────────────────────────────────────────

/// gpui wants BGRA.
fn to_pic(img: DynamicImage) -> Pic {
    let mut rgba = img.into_rgba8();
    for p in rgba.pixels_mut() {
        p.0.swap(0, 2);
    }
    Arc::new(RenderImage::new(vec![image::Frame::new(rgba)]))
}

/// A picture file, turned the right way up and made to fit `max` pixels.
/// Returns it with the original's size.
pub fn picture(path: &Path, max: u32) -> Result<(Pic, u32, u32), String> {
    let native = (|| -> Result<(DynamicImage, u32, u32), String> {
        let mut dec = ImageReader::open(path)
            .map_err(|e| e.to_string())?
            .with_guessed_format()
            .map_err(|e| e.to_string())?
            .into_decoder()
            .map_err(|e| e.to_string())?;
        let turn = dec.orientation().ok();
        let mut img = DynamicImage::from_decoder(dec).map_err(|e| e.to_string())?;
        if let Some(t) = turn {
            img.apply_orientation(t);
        }
        let (w, h) = (img.width(), img.height());
        Ok((img, w, h))
    })();
    let (img, w, h) = match native {
        Ok(x) => x,
        // HEIC, AVIF, odd TIFFs: ffmpeg often manages.
        Err(e) if have_ffmpeg() => {
            let img = ffmpeg_still(path, None, max).map_err(|_| e)?;
            let (w, h) = (img.width(), img.height());
            (img, w, h)
        }
        Err(e) => return Err(e),
    };
    let small = if img.width() > max || img.height() > max { img.thumbnail(max, max) } else { img };
    Ok((to_pic(small), w, h))
}

/// One frame (at `at` seconds, or the first) as a picture at most `max`
/// pixels wide or tall.
fn ffmpeg_still(path: &Path, at: Option<f64>, max: u32) -> Result<DynamicImage, String> {
    let mut c = tool("ffmpeg");
    c.args(["-hide_banner", "-loglevel", "error", "-nostdin"]);
    if let Some(t) = at {
        c.args(["-ss", &format!("{t:.3}")]);
    }
    let scale = format!("scale='min({max},iw)':'min({max},ih)':force_original_aspect_ratio=decrease");
    let out = c
        .arg("-i")
        .arg(path)
        .args(["-frames:v", "1", "-vf", &scale, "-f", "image2pipe", "-c:v", "png", "pipe:1"])
        .stdout(Stdio::piped())
        .output()
        .map_err(|e| e.to_string())?;
    if out.stdout.is_empty() {
        return Err("no picture".into());
    }
    image::load_from_memory_with_format(&out.stdout, image::ImageFormat::Png).map_err(|e| e.to_string())
}

// ── video and sound ─────────────────────────────────────────────────────

#[derive(Clone, Debug, Default)]
pub struct Info {
    pub duration: f64,
    pub width: u32,
    pub height: u32,
    pub video: Option<String>,
    pub audio: Option<String>,
    pub rate: u32,
    pub channels: u32,
}

impl Info {
    pub fn describe(&self) -> String {
        let mut parts = vec![clock(self.duration)];
        if self.width > 0 {
            parts.push(format!("{}×{}", self.width, self.height));
        }
        if let Some(v) = &self.video {
            parts.push(v.clone());
        }
        if let Some(a) = &self.audio {
            let ch = match self.channels {
                1 => " mono".to_string(),
                2 => " stereo".to_string(),
                0 => String::new(),
                n => format!(" {n} ch"),
            };
            parts.push(format!("{a}{ch}{}", if self.rate > 0 { format!(" {} kHz", self.rate as f32 / 1000.0) } else { String::new() }));
        }
        parts.join("  ·  ")
    }
}

pub fn clock(s: f64) -> String {
    let s = s.max(0.0) as u64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

pub fn probe(path: &Path) -> Option<Info> {
    let out = tool("ffprobe")
        .args(["-v", "error", "-show_entries", "format=duration:stream=codec_type,codec_name,width,height,sample_rate,channels"])
        .args(["-of", "default=noprint_wrappers=0"])
        .arg(path)
        .stdout(Stdio::piped())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let mut info = Info::default();
    let mut cur: Vec<(String, String)> = Vec::new();
    let flush = |cur: &mut Vec<(String, String)>, info: &mut Info| {
        let get = |k: &str| cur.iter().find(|(a, _)| a == k).map(|(_, b)| b.clone());
        match get("codec_type").as_deref() {
            Some("video") if info.video.is_none() && get("width").is_some() => {
                info.video = get("codec_name");
                info.width = get("width").and_then(|v| v.parse().ok()).unwrap_or(0);
                info.height = get("height").and_then(|v| v.parse().ok()).unwrap_or(0);
            }
            Some("audio") if info.audio.is_none() => {
                info.audio = get("codec_name");
                info.rate = get("sample_rate").and_then(|v| v.parse().ok()).unwrap_or(0);
                info.channels = get("channels").and_then(|v| v.parse().ok()).unwrap_or(0);
            }
            _ => {}
        }
        if let Some(d) = get("duration").and_then(|v| v.parse().ok()) {
            info.duration = d;
        }
        cur.clear();
    };
    for line in text.lines() {
        if line.starts_with("[/") {
            flush(&mut cur, &mut info);
        } else if let Some((k, v)) = line.split_once('=') {
            cur.push((k.to_string(), v.to_string()));
        }
    }
    flush(&mut cur, &mut info);
    // Cover art in a sound file shows up as a one-frame "video".
    if info.video.as_deref().is_some_and(|v| matches!(v, "mjpeg" | "png")) && info.audio.is_some() {
        info.video = None;
        info.width = 0;
        info.height = 0;
    }
    (info.duration > 0.0 || info.video.is_some() || info.audio.is_some()).then_some(info)
}

/// A video's still at `at` seconds.
pub fn still(path: &Path, at: f64, max: u32) -> Option<Pic> {
    ffmpeg_still(path, Some(at), max).ok().map(to_pic)
}

/// `n` stills spread through a video, taken side by side.
pub fn filmstrip(path: &Path, duration: f64, n: usize, max: u32) -> Vec<Option<Pic>> {
    std::thread::scope(|s| {
        let jobs: Vec<_> = (0..n)
            .map(|i| {
                let t = duration * (i as f64 + 0.5) / n as f64;
                s.spawn(move || still(path, t, max))
            })
            .collect();
        jobs.into_iter().map(|j| j.join().ok().flatten()).collect()
    })
}

/// The loudness outline of a sound: `bins` peaks, 0..1.
pub fn waveform(path: &Path, bins: usize) -> Option<Vec<f32>> {
    let mut child = tool("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-i"])
        .arg(path)
        .args(["-vn", "-ac", "1", "-ar", "2000", "-f", "s16le", "pipe:1"])
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    let mut raw = Vec::new();
    child.stdout.take()?.read_to_end(&mut raw).ok()?;
    child.wait().ok();
    let samples: Vec<f32> = raw.as_chunks::<2>().0.iter().map(|b| (i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0).abs()).collect();
    if samples.is_empty() {
        return None;
    }
    let per = samples.len().div_ceil(bins).max(1);
    let mut peaks: Vec<f32> = samples.chunks(per).map(|c| c.iter().copied().fold(0.0, f32::max)).collect();
    let top = peaks.iter().copied().fold(0.0f32, f32::max).max(1e-3);
    for p in &mut peaks {
        *p = (*p / top).sqrt(); // quieter parts stay visible
    }
    Some(peaks)
}

// ── text ────────────────────────────────────────────────────────────────

/// The start of a text file: up to `max_lines`, and whether there's more.
/// None for files that look binary.
pub fn text(path: &Path, max_lines: usize) -> Option<(Vec<String>, bool)> {
    let mut buf = vec![0u8; 96 * 1024];
    let mut f = std::fs::File::open(path).ok()?;
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(_) => return None,
        }
    }
    let more_bytes = n == buf.len();
    buf.truncate(n);
    if buf.iter().take(8192).any(|&b| b == 0) {
        return None;
    }
    let s = String::from_utf8_lossy(&buf);
    let mut lines: Vec<String> = Vec::new();
    for l in s.lines() {
        if lines.len() == max_lines {
            return Some((lines, true));
        }
        let l = l.replace('\t', "    ");
        lines.push(if l.chars().count() > 300 { l.chars().take(300).collect::<String>() + "…" } else { l });
    }
    Some((lines, more_bytes))
}

#[cfg(test)]
mod tests {
    #[test]
    fn pictures_decode_and_shrink() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("x.png");
        image::RgbImage::from_fn(800, 400, |x, _| image::Rgb([(x % 256) as u8, 0, 255])).save(&p).unwrap();
        let (pic, w, h) = super::picture(&p, 200).unwrap();
        assert_eq!((w, h), (800, 400));
        let f = &pic.as_bytes(0).unwrap();
        assert_eq!(f.len(), 200 * 100 * 4);
        // BGRA: blue first.
        assert_eq!(f[0], 255);
    }

    #[test]
    fn text_and_binary() {
        let dir = tempfile::tempdir().unwrap();
        let t = dir.path().join("a.txt");
        std::fs::write(&t, "one\n\ttwo\nthree\n").unwrap();
        let (lines, more) = super::text(&t, 2).unwrap();
        assert_eq!(lines, vec!["one", "    two"]);
        assert!(more);
        let b = dir.path().join("b.bin");
        std::fs::write(&b, [1u8, 0, 2, 3]).unwrap();
        assert!(super::text(&b, 10).is_none());
    }
}

#[cfg(test)]
mod real_files {
    /// SIFT_TEST_VIDEO=… SIFT_TEST_AUDIO=… cargo test -p sift-app -- --ignored real
    #[test]
    #[ignore]
    fn real_video_and_sound() {
        let t = std::time::Instant::now();
        if let Ok(v) = std::env::var("SIFT_TEST_VIDEO") {
            let info = super::probe(v.as_ref()).expect("probe");
            eprintln!("video: {} ({:?})", info.describe(), t.elapsed());
            let strip = super::filmstrip(v.as_ref(), info.duration, 8, 320);
            eprintln!("filmstrip: {}/8 stills in {:?}", strip.iter().flatten().count(), t.elapsed());
            assert!(strip.iter().flatten().count() >= 6);
        }
        let t = std::time::Instant::now();
        if let Ok(a) = std::env::var("SIFT_TEST_AUDIO") {
            let info = super::probe(a.as_ref()).expect("probe");
            let w = super::waveform(a.as_ref(), 600).expect("waveform");
            eprintln!("sound: {}; waveform {} bins in {:?}", info.describe(), w.len(), t.elapsed());
            assert!(w.len() > 100 && w.iter().any(|&p| p > 0.5));
        }
    }
}
