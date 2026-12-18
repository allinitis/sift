//! sift: see what fills your disk, and what can go.
// On Windows a released build opens no console window beside its own.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod anim;
mod audio;
mod app;
mod clean;
mod colors;
mod field;
mod loader;
mod media;
mod rings;
mod smooth;
mod theme;
mod treemap;
mod video;

use gpui::{
    px, size, App, AppContext as _, Application, Bounds, TitlebarOptions, WindowBounds, WindowDecorations,
    WindowOptions,
};
use std::path::PathBuf;

fn main() {
    // sift-app [FOLDER | SCAN-FILE]
    let arg = std::env::args_os().nth(1).map(PathBuf::from);
    Application::new().run(move |cx: &mut App| {
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let bounds = Bounds::centered(None, size(px(1320.0), px(840.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("sift".into()),
                    // macOS: our bar sits under the traffic lights.
                    appears_transparent: cfg!(target_os = "macos"),
                    traffic_light_position: None,
                }),
                app_id: Some("sift".into()),
                window_min_size: Some(size(px(900.0), px(560.0))),
                window_decorations: Some(if cfg!(target_os = "linux") {
                    WindowDecorations::Client
                } else {
                    WindowDecorations::Server
                }),
                ..Default::default()
            },
            |window, cx| cx.new(|cx| app::Sift::new(arg, window, cx)),
        )
        .expect("couldn't open the window");
        cx.activate(true);
    })
}

#[cfg(test)]
mod tests {
    use super::{rings, treemap};
    use sift_core::{scan, Progress, ScanOptions, Tree, ROOT};
    use std::f32::consts::TAU;

    fn sample() -> (tempfile::TempDir, Tree) {
        let dir = tempfile::tempdir().unwrap();
        let r = dir.path();
        let files = [("a/x.bin", 600_000), ("a/y.bin", 200_000), ("a/deep/z.bin", 150_000), ("b/w.bin", 300_000), ("c.bin", 100_000)];
        for (p, n) in files {
            let p = r.join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, vec![1u8; n]).unwrap();
        }
        let t = scan(r, &ScanOptions::default(), &Progress::default()).unwrap();
        (dir, t)
    }

    #[test]
    fn rings_nest_and_hit() {
        let (_d, t) = sample();
        let segs = rings::layout(&t, ROOT);
        assert!(!segs.is_empty());
        for s in &segs {
            assert!(s.a0 >= 0.0 && s.a1 <= TAU + 1e-4 && s.a0 < s.a1, "{s:?}");
            // A child sits inside its parent's angle.
            let parent = t.node(s.id).parent;
            if let Some(p) = segs.iter().find(|x| x.id == parent) {
                assert!(s.a0 >= p.a0 - 1e-4 && s.a1 <= p.a1 + 1e-4);
                assert_eq!(s.depth, p.depth + 1);
            }
        }
        // First-ring angles are proportional to size.
        let first: Vec<_> = segs.iter().filter(|s| s.depth == 1).collect();
        let total = t.root().size() as f32;
        for s in &first {
            let want = t.node(s.id).size() as f32 / total * TAU;
            assert!((s.a1 - s.a0 - want).abs() < 1e-3);
        }
        // Clicking the middle of a segment finds it.
        let g = rings::Geo { cx: 500.0, cy: 500.0, hole: 60.0, ring: 50.0 };
        for s in segs.iter().filter(|s| s.depth <= 3) {
            let a = (s.a0 + s.a1) / 2.0 - std::f32::consts::FRAC_PI_2;
            let r = g.hole + (s.depth as f32 - 0.5) * g.ring;
            match rings::hit(&g, &segs, 500.0 + r * a.cos(), 500.0 + r * a.sin()) {
                Some(rings::Hit::Seg(id)) => assert_eq!(id, s.id),
                _ => panic!("missed {s:?}"),
            }
        }
        assert!(matches!(rings::hit(&g, &segs, 505.0, 498.0), Some(rings::Hit::Center)));
    }

    #[test]
    fn treemap_tiles_without_overlap() {
        let (_d, t) = sample();
        let area = treemap::Rect { x: 0.0, y: 0.0, w: 800.0, h: 500.0 };
        let cells = treemap::layout(&t, ROOT, area, 3);
        let top: Vec<_> = cells.iter().filter(|c| c.depth == 1).collect();
        // Top-level tiles stay inside and don't overlap.
        for (i, a) in top.iter().enumerate() {
            assert!(a.r.x >= -0.01 && a.r.y >= -0.01 && a.r.x + a.r.w <= 800.01 && a.r.y + a.r.h <= 500.01, "{a:?}");
            for b in &top[i + 1..] {
                let ox = (a.r.x + a.r.w).min(b.r.x + b.r.w) - a.r.x.max(b.r.x);
                let oy = (a.r.y + a.r.h).min(b.r.y + b.r.h) - a.r.y.max(b.r.y);
                assert!(ox <= 0.01 || oy <= 0.01, "{a:?} overlaps {b:?}");
            }
        }
        // Areas in proportion to size.
        let total = t.root().size() as f32;
        for c in &top {
            let want = t.node(c.id).size() as f32 / total * 800.0 * 500.0;
            assert!((c.r.w * c.r.h - want).abs() / want < 0.02, "{} vs {want}", c.r.w * c.r.h);
        }
        // The innermost hit wins.
        let deep = cells.iter().max_by_key(|c| c.depth).unwrap();
        let (x, y) = (deep.r.x + deep.r.w / 2.0, deep.r.y + deep.r.h / 2.0);
        assert_eq!(treemap::hit(&cells, x, y), Some(deep.id));
    }

    #[test]
    fn zoom_transform_round_trip() {
        let full = treemap::Rect { x: 10.0, y: 20.0, w: 800.0, h: 600.0 };
        let small = treemap::Rect { x: 100.0, y: 150.0, w: 80.0, h: 40.0 };
        let x = treemap::Xform::onto(full, small);
        let r = x.apply(full);
        assert!((r.x - small.x).abs() < 1e-3 && (r.w - small.w).abs() < 1e-3 && (r.h - small.h).abs() < 1e-3);
        let back = treemap::Xform::onto(small, full).apply(small);
        assert!((back.x - full.x).abs() < 1e-3 && (back.y - full.y).abs() < 1e-3);
    }
}

#[cfg(test)]
mod trash_tests {
    /// Uses the real Trash, so it only runs when asked:
    /// cargo test -p sift-app -- --ignored
    #[test]
    #[ignore]
    fn trash_and_put_back() {
        let dir = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        let f = dir.path().join("sift-trash-test.txt");
        std::fs::write(&f, b"hello").unwrap();
        crate::clean::trash(std::slice::from_ref(&f)).unwrap();
        assert!(!f.exists());
        if crate::clean::can_undo() {
            assert_eq!(crate::clean::undo(std::slice::from_ref(&f)).unwrap(), 1);
            assert_eq!(std::fs::read(&f).unwrap(), b"hello");
        }
    }
}
