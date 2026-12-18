//! The file browser: the folder in focus as a list or a grid of
//! thumbnails, straight from the scan (no disk reads to list), with a
//! preview of the selected item: pictures, video stills you can scrub,
//! sound with a waveform you can play, the start of text files, and what
//! fills a folder.

use super::*;
use crate::audio;
use crate::video;
use crate::media::{self, Media, Pic};
use gpui::{img, ImageSource, ObjectFit, ScrollStrategy};
use std::collections::{HashMap, VecDeque};

/// Thumbnails held at once (about 256 KB each).
const KEEP_THUMBS: usize = 700;
/// Thumbnails made at once.
const THUMB_JOBS: usize = 4;
const THUMB: u32 = 256;
const LIST_ROW: f32 = 36.0;
const TILE_W: f32 = 156.0;
const TILE_H: f32 = 176.0;
const PREVIEW_W: f32 = 420.0;
const STRIP: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(super) enum Sort {
    #[default]
    Size,
    Name,
    Date,
    Kind,
}

pub(super) enum Thumb {
    Loading,
    Ready(Pic),
    Failed,
}

pub(super) enum Pv {
    Loading,
    Image { pic: Pic, w: u32, h: u32 },
    Video { info: media::Info, poster: Option<Pic>, strip: Vec<Option<Pic>> },
    Audio { info: media::Info, peaks: Vec<f32> },
    Text { lines: Vec<String>, more: bool },
    Note(String),
}

pub(super) enum Play {
    Sound(audio::Player),
    Video(video::Video),
}

pub(super) struct Playing {
    id: NodeId,
    play: Play,
    duration: f64,
    /// The video picture showing now.
    frame: Option<Pic>,
}

impl Playing {
    fn position(&self) -> f64 {
        match &self.play {
            Play::Sound(p) => p.position(),
            Play::Video(v) => v.position(),
        }
    }

    fn finished(&self) -> bool {
        match &self.play {
            Play::Sound(p) => p.finished(),
            Play::Video(v) => v.finished(),
        }
    }
}

pub(super) struct Files {
    pub sort: Sort,
    pub grid: bool,
    list: Rc<Vec<NodeId>>,
    key: Option<(NodeId, Sort, u64, u64)>,
    scroll: UniformListScrollHandle,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    /// The list's width, worked out from the window's each frame.
    list_w: f32,
    /// Where the waveform was drawn, for clicks on it.
    wave: Rc<Cell<Bounds<Pixels>>>,
    thumbs: HashMap<NodeId, Thumb>,
    order: VecDeque<NodeId>,
    queue: Vec<NodeId>,
    busy: usize,
    /// Images let go of, freed from the GPU a moment later (freeing one at
    /// once can pull it from under an upload in flight: gpui panics).
    graveyard: Vec<(Pic, Instant)>,
    preview: Option<(NodeId, Pv)>,
    scrub: Option<usize>,
    playing: Option<Playing>,
    /// Bumped on each change of tree, so late thumbnails are dropped.
    epoch: u64,
}

impl Default for Files {
    fn default() -> Self {
        Files {
            sort: Sort::Size,
            grid: false,
            list: Rc::new(Vec::new()),
            key: None,
            scroll: UniformListScrollHandle::new(),
            bounds: Rc::new(Cell::new(Bounds::default())),
            list_w: 800.0,
            wave: Rc::new(Cell::new(Bounds::default())),
            thumbs: HashMap::new(),
            order: VecDeque::new(),
            queue: Vec::new(),
            busy: 0,
            graveyard: Vec::new(),
            preview: None,
            scrub: None,
            playing: None,
            epoch: 0,
        }
    }
}

impl Files {
    /// A new tree: node ids mean other things now.
    pub fn reset(&mut self) {
        let now = Instant::now();
        for (_, t) in self.thumbs.drain() {
            if let Thumb::Ready(p) = t {
                self.graveyard.push((p, now));
            }
        }
        if let Some((_, pv)) = self.preview.take() {
            self.bury_preview(pv);
        }
        self.order.clear();
        self.queue.clear();
        self.key = None;
        self.playing = None;
        self.scrub = None;
        self.epoch += 1;
    }

    fn bury_preview(&mut self, pv: Pv) {
        let now = Instant::now();
        match pv {
            Pv::Image { pic, .. } => self.graveyard.push((pic, now)),
            Pv::Video { poster, strip, .. } => {
                self.graveyard.extend(poster.into_iter().chain(strip.into_iter().flatten()).map(|p| (p, now)))
            }
            _ => {}
        }
    }

    pub fn playing_id(&self) -> Option<NodeId> {
        self.playing.as_ref().map(|p| p.id)
    }

    fn thumb(&self, id: NodeId) -> Option<&Pic> {
        match self.thumbs.get(&id) {
            Some(Thumb::Ready(p)) => Some(p),
            _ => None,
        }
    }
}

fn media_of(t: &Tree, id: NodeId) -> Media {
    if t.node(id).is_dir() {
        return Media::Other;
    }
    t.extension(id).map(|e| media::media_of(&e)).unwrap_or(Media::Other)
}

/// A file's type as a short tag: "JPG", "MP4".
fn tag(t: &Tree, id: NodeId) -> String {
    t.extension(id).map(|e| e.to_uppercase().chars().take(4).collect()).unwrap_or_default()
}

impl Sift {
    // ── state ───────────────────────────────────────────────────────────

    /// The folder's contents, sorted (cached until something changes).
    pub(super) fn file_list(&mut self) -> Rc<Vec<NodeId>> {
        let key = (self.at, self.files.sort, self.version, self.tree_edits);
        if self.files.key == Some(key) {
            return self.files.list.clone();
        }
        let t = self.tree.clone().unwrap();
        let mut v: Vec<NodeId> = t.children(self.at).filter(|&c| !t.node(c).has(flags::REMOVED)).collect();
        match self.files.sort {
            Sort::Size => {} // already biggest first
            Sort::Name => v.sort_by_cached_key(|&c| (!t.node(c).is_dir(), t.name_lossy(c).to_lowercase())),
            Sort::Date => v.sort_by_key(|&c| std::cmp::Reverse(t.node(c).mtime)),
            Sort::Kind => v.sort_by_cached_key(|&c| (!t.node(c).is_dir(), t.extension(c).unwrap_or_default().to_lowercase(), std::cmp::Reverse(t.node(c).size()))),
        }
        self.files.list = Rc::new(v);
        self.files.key = Some(key);
        self.files.list.clone()
    }

    fn cols(&self) -> usize {
        if !self.files.grid {
            return 1;
        }
        ((self.files.list_w - 16.0) / TILE_W).floor().max(1.0) as usize
    }

    /// Select an item in the browser and start its preview.
    pub(super) fn pick(&mut self, id: NodeId, cx: &mut Context<Self>) {
        self.selected = Some(id);
        let list = self.file_list();
        if let Some(i) = list.iter().position(|&x| x == id) {
            self.files.scroll.scroll_to_item(i / self.cols(), ScrollStrategy::Center);
        }
        self.load_preview(id, cx);
        cx.notify();
    }

    fn open_item(&mut self, id: NodeId, cx: &mut Context<Self>) {
        let t = self.tree.clone().unwrap();
        if t.node(id).is_dir() {
            self.go(id, cx);
            let first = self.file_list().first().copied();
            if let Some(f) = first {
                self.pick(f, cx);
            }
        } else {
            cx.open_with_system(&t.path(id));
        }
    }

    /// Arrow keys, Enter and Space while the browser shows. True if used.
    pub(super) fn files_key(&mut self, ks: &gpui::Keystroke, cx: &mut Context<Self>) -> bool {
        if ks.modifiers.alt || ks.modifiers.platform || ks.modifiers.control {
            return false;
        }
        let list = self.file_list();
        if list.is_empty() {
            return false;
        }
        let cols = self.cols() as isize;
        let cur = self.selected.and_then(|s| list.iter().position(|&x| x == s));
        let step: isize = match ks.key.as_str() {
            "down" => cols,
            "up" => -cols,
            "right" if self.files.grid => 1,
            "left" if self.files.grid => -1,
            "pagedown" => cols * 10,
            "pageup" => -cols * 10,
            "home" => -(list.len() as isize),
            "end" => list.len() as isize,
            "enter" => {
                if let Some(i) = cur {
                    self.open_item(list[i], cx);
                }
                return true;
            }
            "space" => {
                if let Some(i) = cur {
                    self.toggle_play(list[i], None, cx);
                }
                return true;
            }
            _ => return false,
        };
        let next = match cur {
            None => 0,
            Some(i) => (i as isize + step).clamp(0, list.len() as isize - 1) as usize,
        };
        self.pick(list[next], cx);
        true
    }

    // ── thumbnails ──────────────────────────────────────────────────────

    fn want_thumb(&mut self, id: NodeId, cx: &mut Context<Self>) {
        if self.files.thumbs.contains_key(&id) {
            return;
        }
        let t = self.tree();
        let m = media_of(t, id);
        if !(m == Media::Image || (m == Media::Video && media::have_ffmpeg())) {
            return;
        }
        self.files.thumbs.insert(id, Thumb::Loading);
        self.files.queue.push(id);
        // Long scrolls: forget the oldest asks, they're off screen.
        if self.files.queue.len() > 120 {
            for old in self.files.queue.drain(..40).collect::<Vec<_>>() {
                self.files.thumbs.remove(&old);
            }
        }
        self.pump_thumbs(cx);
    }

    fn pump_thumbs(&mut self, cx: &mut Context<Self>) {
        while self.files.busy < THUMB_JOBS {
            // Newest first: what's on screen now.
            let Some(id) = self.files.queue.pop() else { return };
            let t = self.tree.clone().unwrap();
            let path = t.path(id);
            let m = media_of(&t, id);
            let epoch = self.files.epoch;
            self.files.busy += 1;
            cx.spawn(async move |this, cx| {
                let pic = cx
                    .background_executor()
                    .spawn(async move {
                        match m {
                            Media::Image => media::picture(&path, THUMB).ok().map(|x| x.0),
                            _ => media::still(&path, 3.0, THUMB).or_else(|| media::still(&path, 0.0, THUMB)),
                        }
                    })
                    .await;
                this.update(cx, |s, cx| {
                    if s.files.epoch != epoch {
                        return;
                    }
                    s.files.busy -= 1;
                    match pic {
                        Some(p) => {
                            s.files.thumbs.insert(id, Thumb::Ready(p));
                            s.files.order.push_back(id);
                            while s.files.order.len() > KEEP_THUMBS {
                                let old = s.files.order.pop_front().unwrap();
                                if let Some(Thumb::Ready(p)) = s.files.thumbs.remove(&old) {
                                    s.files.graveyard.push((p, Instant::now()));
                                }
                            }
                        }
                        None => {
                            s.files.thumbs.insert(id, Thumb::Failed);
                        }
                    }
                    s.pump_thumbs(cx);
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    /// Free images let go of a second ago.
    fn bury(&mut self, window: &mut Window) {
        let now = Instant::now();
        let (old, keep): (Vec<_>, Vec<_>) =
            self.files.graveyard.drain(..).partition(|(_, at)| now.duration_since(*at) > Duration::from_secs(1));
        self.files.graveyard = keep;
        for (p, _) in old {
            window.drop_image(p).ok();
        }
    }

    // ── preview ─────────────────────────────────────────────────────────

    /// The file whose preview is on screen: the browser's selection, or
    /// a file picked in a chart (shown beside it).
    pub(super) fn shown_file(&self) -> Option<NodeId> {
        let t = self.tree.as_ref()?;
        let s = self.selected?;
        (!t.node(s).is_dir() && t.node(s).parent == self.at).then_some(s)
    }

    pub(super) fn stop_playing(&mut self) {
        if let Some(p) = self.files.playing.take()
            && let Some(f) = p.frame
        {
            self.files.graveyard.push((f, Instant::now()));
        }
    }

    pub(super) fn load_preview(&mut self, id: NodeId, cx: &mut Context<Self>) {
        if self.files.preview.as_ref().is_some_and(|(p, _)| *p == id) {
            return;
        }
        if let Some((_, old)) = self.files.preview.take() {
            self.files.bury_preview(old);
        }
        if self.files.playing.as_ref().is_some_and(|p| p.id != id) {
            self.stop_playing();
        }
        self.files.scrub = None;
        let t = self.tree.clone().unwrap();
        let n = t.node(id);
        if n.is_dir() {
            return; // drawn from the tree
        }
        let path = t.path(id);
        let m = media_of(&t, id);
        let small = n.apparent < 4_000_000;
        if matches!(m, Media::Video | Media::Audio) && !media::have_ffmpeg() {
            self.files.preview = Some((id, Pv::Note(media::no_ffmpeg_hint().into())));
            return;
        }
        if m == Media::Other && !small {
            return; // facts only
        }
        self.files.preview = Some((id, Pv::Loading));
        let epoch = self.files.epoch;
        let set = move |this: &gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp, pv: Pv| {
            this.update(cx, |s, cx| {
                if s.files.epoch == epoch && s.files.preview.as_ref().is_some_and(|(p, _)| *p == id) {
                    if let Some((_, old)) = s.files.preview.replace((id, pv)) {
                        s.files.bury_preview(old);
                    }
                    cx.notify();
                }
            })
            .ok();
        };
        cx.spawn(async move |this, cx| {
            let bg = cx.background_executor().clone();
            match m {
                Media::Image => {
                    let p = path.clone();
                    let pv = bg.spawn(async move { media::picture(&p, 1600) }).await;
                    set(&this, cx, match pv {
                        Ok((pic, w, h)) => Pv::Image { pic, w, h },
                        Err(e) => Pv::Note(format!("Can't show this picture: {e}")),
                    });
                }
                Media::Video => {
                    let p = path.clone();
                    let (info, poster) = bg
                        .spawn(async move {
                            let info = media::probe(&p).unwrap_or_default();
                            let at = (info.duration * 0.1).min(8.0);
                            (info, media::still(&p, at, 900))
                        })
                        .await;
                    let dur = info.duration;
                    set(&this, cx, Pv::Video { info: info.clone(), poster: poster.clone(), strip: Vec::new() });
                    if dur > 0.0 {
                        let p = path.clone();
                        let strip = bg.spawn(async move { media::filmstrip(&p, dur, STRIP, 480) }).await;
                        set(&this, cx, Pv::Video { info, poster, strip });
                    }
                }
                Media::Audio => {
                    let p = path.clone();
                    let (info, peaks) = bg.spawn(async move { (media::probe(&p).unwrap_or_default(), media::waveform(&p, 700)) }).await;
                    set(&this, cx, match peaks {
                        Some(peaks) => Pv::Audio { info, peaks },
                        None => Pv::Note("Can't read this sound.".into()),
                    });
                }
                _ => {
                    let p = path.clone();
                    let text = bg.spawn(async move { media::text(&p, 600) }).await;
                    set(&this, cx, match text {
                        Some((lines, more)) => Pv::Text { lines, more },
                        None => Pv::Note(String::new()),
                    });
                }
            }
        })
        .detach();
    }

    pub(super) fn start_play_for_test(&mut self, id: NodeId, at: f64, cx: &mut Context<Self>) {
        self.toggle_play(id, Some(at), cx);
    }

    /// Play or stop `id` (from `at` seconds, or the start): sound, or a
    /// video with its sound.
    fn toggle_play(&mut self, id: NodeId, at: Option<f64>, cx: &mut Context<Self>) {
        let t = self.tree.clone().unwrap();
        let m = media_of(&t, id);
        if !matches!(m, Media::Audio | Media::Video) {
            return;
        }
        if self.files.playing.as_ref().is_some_and(|p| p.id == id) && at.is_none() {
            self.stop_playing();
            cx.notify();
            return;
        }
        let (duration, size, sound) = match &self.files.preview {
            Some((p, Pv::Audio { info, .. })) if *p == id => (info.duration, None, true),
            Some((p, Pv::Video { info, poster, .. })) if *p == id => {
                // The poster is turned the way the video plays; its shape wins.
                let (pw, ph) = poster
                    .as_ref()
                    .map(|p| p.size(0))
                    .map(|s| (s.width.0 as f32, s.height.0 as f32))
                    .unwrap_or((info.width.max(16) as f32, info.height.max(9) as f32));
                let w = (PREVIEW_W - 32.0) * 2.0;
                (info.duration, Some((w as u32, (w * ph / pw.max(1.0)) as u32)), info.audio.is_some())
            }
            _ => (0.0, None, m == Media::Audio),
        };
        self.stop_playing();
        let path = t.path(id);
        let from = at.unwrap_or(0.0);
        let started = match (m, size) {
            (Media::Video, Some((w, h))) => video::Video::start(&path, from, w, h, 30.0, sound).map(Play::Video),
            (Media::Video, None) => return, // still loading
            _ => audio::Player::start(&path, from).map(Play::Sound),
        };
        match started {
            Ok(play) => {
                let video = matches!(play, Play::Video(_));
                self.files.playing = Some(Playing { id, play, duration, frame: None });
                // Keep the playhead (and the picture) moving.
                cx.spawn(async move |this, cx| {
                    loop {
                        cx.background_executor().timer(Duration::from_millis(if video { 12 } else { 40 })).await;
                        let go_on = this
                            .update(cx, |s, cx| {
                                let Some(p) = &mut s.files.playing else { return false };
                                if p.id != id {
                                    return false;
                                }
                                if let Play::Video(v) = &mut p.play
                                    && let Some(f) = v.frame()
                                    && let Some(old) = p.frame.replace(f)
                                {
                                    s.files.graveyard.push((old, Instant::now()));
                                }
                                if p.finished() {
                                    s.stop_playing();
                                }
                                cx.notify();
                                s.files.playing.is_some()
                            })
                            .unwrap_or(false);
                        if !go_on {
                            break;
                        }
                    }
                })
                .detach();
            }
            Err(e) => {
                self.toast = Some(Toast { text: format!("Can't play: {e}"), undo: None, at: Instant::now() });
            }
        }
        cx.notify();
    }

    // ── drawing ─────────────────────────────────────────────────────────

    pub(super) fn render_files(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.bury(window);

        let list = self.file_list();
        let n = list.len();
        let has_preview = self.selected.is_some_and(|s| self.tree().node(s).parent == self.at);
        let panel = if self.panel_in_files { PANEL_W } else { 40.0 };
        self.files.list_w = f32::from(window.viewport_size().width) - panel - if has_preview { PREVIEW_W } else { 0.0 };
        let cols = self.cols();
        let grid = self.files.grid;
        let rows = n.div_ceil(cols);
        let bounds = self.files.bounds.clone();
        let tracker = canvas(
            move |b, window, _| {
                if bounds.get() != b {
                    bounds.set(b);
                    window.refresh();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();

        let sort_pill = |s: &Self, id: &'static str, label: &'static str, which: Sort| {
            mini(id, label).when(s.files.sort == which, |d| d.bg(theme::raised()).text_color(theme::text())).on_click(cx.listener(
                move |s, _, _, cx| {
                    s.files.sort = which;
                    cx.notify();
                },
            ))
        };
        let toolbar = div()
            .flex_none()
            .h(px(34.0))
            .px(px(12.0))
            .flex()
            .items_center()
            .gap(px(4.0))
            .border_b_1()
            .border_color(theme::line())
            .child(div().text_size(px(11.5)).text_color(theme::faint()).mr(px(4.0)).child("Sort"))
            .child(sort_pill(self, "sort-size", "Size", Sort::Size))
            .child(sort_pill(self, "sort-name", "Name", Sort::Name))
            .child(sort_pill(self, "sort-date", "Date", Sort::Date))
            .child(sort_pill(self, "sort-kind", "Type", Sort::Kind))
            .child(div().flex_1())
            .child(div().text_size(px(11.5)).text_color(theme::faint()).mr(px(8.0)).child(format!("{} items", count(n as u64))))
            .child(mini("view-list", "List").when(!grid, |d| d.bg(theme::raised()).text_color(theme::text())).on_click(cx.listener(|s, _, _, cx| {
                s.files.grid = false;
                cx.notify();
            })))
            .child(mini("view-grid", "Grid").when(grid, |d| d.bg(theme::raised()).text_color(theme::text())).on_click(cx.listener(|s, _, _, cx| {
                s.files.grid = true;
                cx.notify();
            })));

        let body = uniform_list(
            "files",
            rows,
            cx.processor(move |s: &mut Self, range: Range<usize>, _window, cx| {
                let list = s.file_list();
                let mut out = Vec::new();
                for r in range {
                    if grid {
                        let items: Vec<NodeId> = list.iter().skip(r * cols).take(cols).copied().collect();
                        for &id in &items {
                            s.want_thumb(id, cx);
                        }
                        out.push(
                            div()
                                .w_full()
                                .h(px(TILE_H))
                                .px(px(8.0))
                                .flex()
                                .children(items.into_iter().map(|id| s.render_tile(id, cx)))
                                .into_any_element(),
                        );
                    } else if let Some(&id) = list.get(r) {
                        s.want_thumb(id, cx);
                        out.push(s.render_file_row(id, cx));
                    }
                }
                out
            }),
        )
        .track_scroll(self.files.scroll.clone())
        .size_full();

        let preview = self.selected.filter(|&s| self.tree().node(s).parent == self.at).map(|id| self.render_preview(id, cx));
        div()
            .id("files")
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .child(toolbar)
                    .child(div().flex_1().min_h(px(0.0)).relative().child(tracker).child(body).when(n == 0, |d| {
                        d.child(div().absolute().size_full().flex().items_center().justify_center().text_color(theme::faint()).child("Empty"))
                    })),
            )
            .children(preview)
    }

    /// A small square: the thumbnail, or a tag in the kind's colour.
    fn badge(&self, id: NodeId, size: f32) -> AnyElement {
        let t = self.tree();
        if let Some(p) = self.files.thumb(id) {
            return div()
                .flex_none()
                .size(px(size))
                .rounded(px(4.0))
                .overflow_hidden()
                .child(img(ImageSource::Render(p.clone())).size_full().object_fit(ObjectFit::Cover))
                .into_any_element();
        }
        let n = t.node(id);
        if n.is_dir() {
            let c = self
                .a
                .kinds
                .as_ref()
                .and_then(|k| k.get(id as usize))
                .filter(|(c, sh)| *sh >= 100 && *c != Category::Other)
                .map(|(c, _)| colors::category_color(*c))
                .unwrap_or(theme::accent());
            // A folder: a tab and a body.
            return div()
                .size(px(size))
                .flex()
                .flex_col()
                .justify_center()
                .child(div().ml(px(size * 0.08)).w(px(size * 0.38)).h(px(size * 0.12)).rounded_t(px(2.0)).bg(Hsla { a: 0.75, ..c }))
                .child(div().w_full().h(px(size * 0.62)).rounded(px(size * 0.08)).bg(Hsla { a: 0.9, ..c }))
                .into_any_element();
        }
        let c = colors::category_color(kinds::of(t, id));
        div()
            .size(px(size))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(size * 0.14))
            .bg(Hsla { a: 0.2, ..c })
            .border_1()
            .border_color(Hsla { a: 0.5, ..c })
            .text_size(px((size * 0.27).clamp(8.0, 22.0)))
            .font_weight(FontWeight::BOLD)
            .text_color(c)
            .child(tag(t, id))
            .into_any_element()
    }

    fn render_file_row(&mut self, id: NodeId, cx: &mut Context<Self>) -> AnyElement {
        let t = self.tree.clone().unwrap();
        let n = t.node(id);
        let whole = t.node(self.at).size().max(1);
        let sel = self.selected == Some(id);
        let playing = self.files.playing.as_ref().is_some_and(|p| p.id == id);
        let room = self.files.list_w;
        div()
            .id(("file", id as usize))
            .w_full()
            .h(px(LIST_ROW))
            .px(px(12.0))
            .flex()
            .items_center()
            .gap(px(10.0))
            .cursor_pointer()
            .when(sel, |d| d.bg(Hsla { a: 0.35, ..theme::accent_dim() }))
            .when(!sel, |d| d.hover(|s| s.bg(theme::raised())))
            .on_click(cx.listener(move |s, ev: &gpui::ClickEvent, _, cx| {
                if ev.click_count() >= 2 {
                    s.open_item(id, cx);
                } else {
                    s.pick(id, cx);
                }
            }))
            .child(self.badge(id, 26.0))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .when(n.is_dir(), |d| d.font_weight(FontWeight::SEMIBOLD))
                    .when(playing, |d| d.text_color(theme::accent()))
                    .child(format!("{}{}{}", if playing { "▶ " } else { "" }, t.name_lossy(id), if n.is_dir() { "/" } else { "" })),
            )
            .when(room > 620.0, |d| {
                d.child(div().flex_none().w(px(86.0)).text_size(px(11.5)).text_color(theme::faint()).truncate().child(if n.is_dir() {
                    format!("{} items", count(n.items))
                } else {
                    kinds::of(&t, id).name().to_string()
                }))
            })
            .when(room > 480.0, |d| d.child(bar(n.size() as f32 / whole as f32, theme::accent(), 50.0)))
            .child(div().flex_none().w(px(72.0)).flex().justify_end().child(bytes(n.size())))
            .child(div().flex_none().w(px(76.0)).flex().justify_end().text_size(px(11.5)).text_color(theme::faint()).child(age(n.mtime, now())))
            .into_any_element()
    }

    fn render_tile(&mut self, id: NodeId, cx: &mut Context<Self>) -> AnyElement {
        let t = self.tree.clone().unwrap();
        let n = t.node(id);
        let sel = self.selected == Some(id);
        let m = media_of(&t, id);
        let pic = self.files.thumb(id).cloned();
        let art: AnyElement = match pic {
            Some(p) => img(ImageSource::Render(p)).w_full().h_full().object_fit(ObjectFit::Cover).into_any_element(),
            None => div().size_full().flex().items_center().justify_center().child(self.badge(id, 58.0)).into_any_element(),
        };
        div()
            .id(("tile", id as usize))
            .flex_none()
            .w(px(TILE_W - 8.0))
            .h(px(TILE_H - 8.0))
            .m(px(4.0))
            .p(px(5.0))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .rounded(px(9.0))
            .cursor_pointer()
            .when(sel, |d| d.bg(Hsla { a: 0.45, ..theme::accent_dim() }))
            .when(!sel, |d| d.hover(|s| s.bg(theme::raised())))
            .on_click(cx.listener(move |s, ev: &gpui::ClickEvent, _, cx| {
                if ev.click_count() >= 2 {
                    s.open_item(id, cx);
                } else {
                    s.pick(id, cx);
                }
            }))
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(112.0))
                    .rounded(px(6.0))
                    .overflow_hidden()
                    .bg(theme::panel())
                    .child(art)
                    .when(m == Media::Video, |d| {
                        d.child(
                            div()
                                .absolute()
                                .bottom(px(4.0))
                                .right(px(4.0))
                                .px(px(5.0))
                                .rounded(px(3.0))
                                .bg(hsla(0.0, 0.0, 0.0, 0.6))
                                .text_size(px(10.0))
                                .text_color(theme::text())
                                .child("▶"),
                        )
                    }),
            )
            .child(div().text_size(px(11.5)).truncate().when(n.is_dir(), |d| d.font_weight(FontWeight::SEMIBOLD)).child(t.name_lossy(id).into_owned()))
            .child(div().text_size(px(10.5)).text_color(theme::faint()).child(if n.is_dir() {
                format!("{}  ·  {} items", bytes(n.size()), count(n.items))
            } else {
                bytes(n.size())
            }))
            .into_any_element()
    }

    pub(super) fn render_preview(&mut self, id: NodeId, cx: &mut Context<Self>) -> AnyElement {
        let t = self.tree.clone().unwrap();
        let n = t.node(id);
        let path = t.path(id);
        let wide = PREVIEW_W - 32.0;
        let media: Option<AnyElement> = if n.is_dir() {
            Some(self.render_folder_preview(id))
        } else {
            match &self.files.preview {
                Some((p, pv)) if *p == id => match pv {
                    Pv::Loading => Some(
                        div().h(px(160.0)).flex().items_center().justify_center().text_color(theme::faint()).child("Loading…").into_any_element(),
                    ),
                    Pv::Image { pic, w, h } => {
                        let hgt = (wide * *h as f32 / (*w).max(1) as f32).min(420.0);
                        Some(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(6.0))
                                .child(
                                    img(ImageSource::Render(pic.clone()))
                                        .w(px(wide))
                                        .h(px(hgt))
                                        .rounded(px(6.0))
                                        .object_fit(ObjectFit::Contain),
                                )
                                .child(div().text_size(px(11.0)).text_color(theme::faint()).child(format!("{w} × {h} pixels")))
                                .into_any_element(),
                        )
                    }
                    Pv::Video { info, poster, strip } => Some(self.render_video(id, info, poster, strip, wide, cx)),
                    Pv::Audio { info, peaks } => Some(self.render_audio(id, info, peaks, wide, cx)),
                    Pv::Text { lines, more } => Some(
                        div()
                            .id("text-preview")
                            .max_h(px(460.0))
                            .overflow_y_scroll()
                            .p(px(8.0))
                            .rounded(px(6.0))
                            .bg(theme::bg())
                            .font_family("monospace")
                            .text_size(px(11.0))
                            .children(lines.iter().enumerate().map(|(i, l)| {
                                div()
                                    .flex()
                                    .gap(px(8.0))
                                    .child(div().flex_none().w(px(28.0)).flex().justify_end().text_color(theme::faint()).child((i + 1).to_string()))
                                    .child(div().flex_1().min_w(px(0.0)).truncate().text_color(theme::muted()).child(if l.is_empty() { " ".to_string() } else { l.clone() }))
                            }))
                            .when(*more, |d| d.child(div().pt(px(6.0)).text_color(theme::faint()).child("…")))
                            .into_any_element(),
                    ),
                    Pv::Note(s) if !s.is_empty() => Some(div().text_color(theme::faint()).child(s.clone()).into_any_element()),
                    Pv::Note(_) => None,
                },
                _ => None,
            }
        };
        let media = media.unwrap_or_else(|| {
            div().h(px(150.0)).flex().items_center().justify_center().child(self.badge(id, 92.0)).into_any_element()
        });

        let mut facts: Vec<(&str, String)> = vec![("On disk", bytes(n.size()))];
        if !n.is_dir() && n.apparent != n.allocated {
            facts.push(("File data", bytes(n.apparent)));
        }
        if n.is_dir() {
            facts.push(("Items", count(n.items)));
        } else {
            facts.push(("Kind", format!("{}{}", kinds::of(&t, id).name(), t.extension(id).map(|e| format!(" (.{e})")).unwrap_or_default())));
        }
        facts.push(("Modified", age(n.mtime, now())));
        let finding = self.a.junk.iter().flatten().find(|f| f.node == id || t.is_ancestor(f.node, id));
        let read_only = clean::read_only();
        let p1 = path.clone();
        let p2 = path.clone();
        let p3 = path.clone();
        div()
            .id("preview")
            .flex_none()
            .w(px(PREVIEW_W))
            .h_full()
            .overflow_y_scroll()
            .p(px(16.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .bg(theme::panel())
            .border_l_1()
            .border_color(theme::line())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.0))
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .gap(px(8.0))
                            .child(div().flex_1().min_w(px(0.0)).text_size(px(15.0)).font_weight(FontWeight::SEMIBOLD).line_clamp(3).child(t.name_lossy(id).into_owned() + if n.is_dir() { "/" } else { "" }))
                            .child(mini("pv-close", "✕").on_click(cx.listener(|s, _, _, cx| {
                                s.selected = None;
                                cx.notify();
                            }))),
                    )
                    .child(div().text_size(px(11.0)).text_color(theme::faint()).line_clamp(2).child(path.parent().map(|p| p.display().to_string()).unwrap_or_default())),
            )
            .child(media)
            .child(
                div().flex().flex_col().gap(px(4.0)).children(facts.into_iter().map(|(k, v)| {
                    div()
                        .flex()
                        .gap(px(10.0))
                        .child(div().flex_none().w(px(76.0)).text_color(theme::faint()).child(k))
                        .child(div().text_color(theme::text()).child(v))
                })),
            )
            .children(finding.map(|f| {
                div()
                    .p(px(9.0))
                    .rounded(px(6.0))
                    .bg(Hsla { a: 0.12, ..theme::safety(f.safety()) })
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(div().font_weight(FontWeight::SEMIBOLD).text_color(theme::safety(f.safety())).child(format!("{} · {}", f.rule.title, f.safety().name())))
                    .child(div().text_size(px(11.0)).text_color(theme::muted()).child(f.rule.why))
                    .children(f.note().map(|n| div().text_size(px(11.0)).text_color(theme::safety(f.safety())).child(n)))
            }))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(button("pv-open", if n.is_dir() { "Open folder" } else { "Open" }).on_click(cx.listener(move |s, _, _, cx| s.open_item(id, cx))))
                    .child(button("pv-reveal", "Show in file manager").on_click(cx.listener(move |_, _, _, cx| cx.reveal_path(&p1))))
                    .child(button("pv-copy", "Copy path").on_click(cx.listener(move |s, _, _, cx| s.copy(p2.display().to_string(), "path", cx))))
                    .when(!read_only, |d| {
                        d.child(
                            button("pv-trash", "Move to Trash")
                                .hover(|s| s.bg(theme::danger()))
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    let _ = &p3;
                                    s.ask_trash(vec![id], cx)
                                })),
                        )
                    }),
            )
            .into_any_element()
    }

    /// A folder: what fills it, by kind, and its biggest items.
    fn render_folder_preview(&self, id: NodeId) -> AnyElement {
        let t = self.tree();
        let total = t.node(id).size().max(1);
        let mut by: HashMap<Category, u64> = HashMap::new();
        for c in t.children(id) {
            let n = t.node(c);
            if n.has(flags::REMOVED) {
                continue;
            }
            let cat = if n.is_dir() {
                self.a.kinds.as_ref().and_then(|k| k.get(c as usize)).map(|(c, _)| *c).unwrap_or(Category::Other)
            } else {
                kinds::of(t, c)
            };
            *by.entry(cat).or_default() += n.size();
        }
        let mut by: Vec<(Category, u64)> = by.into_iter().filter(|x| x.1 > 0).collect();
        by.sort_by_key(|x| std::cmp::Reverse(x.1));
        let wide = PREVIEW_W - 32.0;
        let biggest: Vec<NodeId> = t.children(id).filter(|&c| !t.node(c).has(flags::REMOVED)).take(6).collect();
        let top = biggest.first().map(|&c| t.node(c).size()).unwrap_or(1).max(1);
        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(div().text_size(px(10.5)).text_color(theme::faint()).child("WHAT FILLS IT"))
            .child(div().w(px(wide)).h(px(12.0)).rounded(px(4.0)).overflow_hidden().flex().children(by.iter().map(|&(c, b)| {
                div().h_full().w(px(wide * b as f32 / total as f32)).bg(colors::category_color(c))
            })))
            .child(div().flex().flex_wrap().gap(px(10.0)).children(by.iter().take(6).map(|&(c, b)| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .text_size(px(11.0))
                    .text_color(theme::muted())
                    .child(swatch(colors::category_color(c)))
                    .child(format!("{} {:.0}%", c.name().to_lowercase(), b as f64 / total as f64 * 100.0))
            })))
            .child(div().mt(px(4.0)).text_size(px(10.5)).text_color(theme::faint()).child("BIGGEST INSIDE"))
            .children(biggest.into_iter().map(|c| {
                let n = t.node(c);
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .text_size(px(11.5))
                    .child(self.badge(c, 18.0))
                    .child(div().flex_1().min_w(px(0.0)).truncate().child(t.name_lossy(c).into_owned() + if n.is_dir() { "/" } else { "" }))
                    .child(bar(n.size() as f32 / top as f32, theme::accent(), 50.0))
                    .child(div().flex_none().w(px(64.0)).flex().justify_end().text_color(theme::muted()).child(bytes(n.size())))
            }))
            .into_any_element()
    }

    fn play_row(&self, id: NodeId, info: &media::Info, cx: &mut Context<Self>) -> Div {
        let playing = self.files.playing.as_ref().filter(|p| p.id == id);
        let pos = playing.map(|p| p.position()).unwrap_or(0.0);
        div()
            .flex()
            .items_center()
            .gap(px(10.0))
            .child(primary("pv-play", if playing.is_some() { "❚❚  Stop" } else { "▶  Play" }).on_click(cx.listener(move |s, _, _, cx| s.toggle_play(id, None, cx))))
            .child(div().text_color(theme::muted()).child(format!("{} / {}", media::clock(pos), media::clock(info.duration))))
    }

    fn render_audio(&self, id: NodeId, info: &media::Info, peaks: &[f32], wide: f32, cx: &mut Context<Self>) -> AnyElement {
        let playing = self.files.playing.as_ref().filter(|p| p.id == id);
        let frac = playing.map(|p| (p.position() / p.duration.max(1e-3)) as f32).unwrap_or(0.0).clamp(0.0, 1.0);
        let peaks: Rc<Vec<f32>> = Rc::new(peaks.to_vec());
        let dur = info.duration;
        let wave_at = self.files.wave.clone();
        let wave = canvas(
            move |b, _, _| wave_at.set(b),
            move |b, _, window, _| {
                let w = f32::from(b.size.width);
                let h = f32::from(b.size.height);
                // Bars 2.5 px wide with gaps, each the loudest of its share.
                let bars = ((w / 4.0) as usize).max(1);
                let per = peaks.len() as f32 / bars as f32;
                let bw = w / bars as f32;
                for i in 0..bars {
                    let lo = (i as f32 * per) as usize;
                    let hi = (((i + 1) as f32 * per) as usize).max(lo + 1).min(peaks.len());
                    let p = peaks.get(lo..hi).map(|s| s.iter().copied().fold(0.0, f32::max)).unwrap_or(0.0);
                    let x = i as f32 * bw;
                    let bh = (p * h * 0.92).max(2.0);
                    let played = (x + bw / 2.0) / w < frac;
                    let c = if played { theme::accent() } else { hsla(228.0 / 360.0, 0.22, 0.6, 0.6) };
                    window.paint_quad(
                        gpui::fill(
                            Bounds::new(gpui::point(b.origin.x + px(x), b.origin.y + px((h - bh) / 2.0)), gpui::size(px(bw * 0.62), px(bh))),
                            c,
                        )
                        .corner_radii(px(bw * 0.31)),
                    );
                }
                if frac > 0.0 {
                    window.paint_quad(gpui::fill(
                        Bounds::new(gpui::point(b.origin.x + px(w * frac - 1.0), b.origin.y), gpui::size(px(2.0), px(h))),
                        theme::text(),
                    ));
                }
            },
        )
        .w(px(wide - 12.0))
        .h(px(96.0));
        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .id("wave")
                    .cursor_pointer()
                    .p(px(6.0))
                    .rounded(px(6.0))
                    .bg(theme::bg())
                    .child(wave)
                    // Click to play from there.
                    .on_mouse_down(MouseButton::Left, cx.listener(move |s, ev: &MouseDownEvent, _, cx| {
                        let b = s.files.wave.get();
                        let f = (f32::from(ev.position.x - b.origin.x) / f32::from(b.size.width).max(1.0)).clamp(0.0, 1.0) as f64;
                        s.toggle_play(id, Some(f * dur), cx);
                    })),
            )
            .child(self.play_row(id, info, cx))
            .child(div().text_size(px(11.0)).text_color(theme::faint()).child(info.describe()))
            .into_any_element()
    }

    fn render_video(&self, id: NodeId, info: &media::Info, poster: &Option<Pic>, strip: &[Option<Pic>], wide: f32, cx: &mut Context<Self>) -> AnyElement {
        let aspect = if info.width > 0 { info.height as f32 / info.width as f32 } else { 9.0 / 16.0 };
        let hgt = (wide * aspect).min(380.0);
        // While its sound plays, the stills follow along.
        let playing = self.files.playing.as_ref().filter(|p| p.id == id);
        let frac = playing.map(|p| (p.position() / info.duration.max(1e-3)) as f32).unwrap_or(0.0).clamp(0.0, 1.0);
        let follow = playing.map(|_| (frac as f64 * strip.len() as f64) as usize);
        let still = self.files.scrub.or(follow).and_then(|i| strip.get(i.min(strip.len().saturating_sub(1))).cloned().flatten());
        // Playing: its own picture; hovering the strip: that still.
        let frame = playing.and_then(|p| p.frame.clone());
        let shown = if self.files.scrub.is_some() { still.or(frame) } else { frame.or(still) }.or_else(|| poster.clone());
        let seek_at = self.files.wave.clone();
        let dur = info.duration;
        let seek = div()
            .id("seek")
            .w(px(wide))
            .h(px(12.0))
            .flex()
            .items_center()
            .cursor_pointer()
            .child(
                canvas(
                    move |b, _, _| seek_at.set(b),
                    move |b, _, window, _| {
                        let w = f32::from(b.size.width);
                        let y = b.origin.y + px(4.0);
                        window.paint_quad(gpui::fill(Bounds::new(gpui::point(b.origin.x, y), gpui::size(px(w), px(4.0))), theme::raised()).corner_radii(px(2.0)));
                        window.paint_quad(gpui::fill(Bounds::new(gpui::point(b.origin.x, y), gpui::size(px(w * frac), px(4.0))), theme::accent()).corner_radii(px(2.0)));
                        if frac > 0.0 {
                            window.paint_quad(
                                gpui::fill(Bounds::new(gpui::point(b.origin.x + px(w * frac - 5.0), b.origin.y + px(1.0)), gpui::size(px(10.0), px(10.0))), theme::text())
                                    .corner_radii(px(5.0)),
                            );
                        }
                    },
                )
                .size_full(),
            )
            .on_mouse_down(MouseButton::Left, cx.listener(move |s, ev: &MouseDownEvent, _, cx| {
                let b = s.files.wave.get();
                let f = (f32::from(ev.position.x - b.origin.x) / f32::from(b.size.width).max(1.0)).clamp(0.0, 1.0) as f64;
                s.toggle_play(id, Some(f * dur), cx);
            }));
        let tile_w = wide / STRIP as f32;
        div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .id("video-picture")
                    .cursor_pointer()
                    .on_click(cx.listener(move |s, _, _, cx| s.toggle_play(id, None, cx)))
                    .child(match shown {
                        Some(p) => img(ImageSource::Render(p)).w(px(wide)).h(px(hgt)).rounded(px(6.0)).object_fit(ObjectFit::Contain).into_any_element(),
                        None => div().w(px(wide)).h(px(hgt)).rounded(px(6.0)).bg(theme::bg()).into_any_element(),
                    }),
            )
            .child(seek)
            .child(
                div()
                    .id("strip")
                    .flex()
                    .h(px(tile_w * aspect.max(0.4)))
                    .rounded(px(4.0))
                    .overflow_hidden()
                    .on_hover(cx.listener(|s, on: &bool, _, cx| {
                        if !*on {
                            s.files.scrub = None;
                            cx.notify();
                        }
                    }))
                    .children(strip.iter().enumerate().map(|(i, p)| {
                        let cur = self.files.scrub.or(follow) == Some(i);
                        div()
                            .id(("still", i))
                            .w(px(tile_w))
                            .h_full()
                            .bg(theme::bg())
                            .when(!cur, |d| d.opacity(0.6))
                            .on_hover(cx.listener(move |s, on: &bool, _, cx| {
                                if *on && s.files.scrub != Some(i) {
                                    s.files.scrub = Some(i);
                                    cx.notify();
                                }
                            }))
                            .on_click(cx.listener(move |s, _, _, cx| {
                                let d = match &s.files.preview {
                                    Some((_, Pv::Video { info, .. })) => info.duration,
                                    _ => 0.0,
                                };
                                s.toggle_play(id, Some(d * i as f64 / STRIP as f64), cx);
                            }))
                            .children(p.clone().map(|p| img(ImageSource::Render(p)).size_full().object_fit(ObjectFit::Cover)))
                    })),
            )
            .when(strip.is_empty() && info.duration > 0.0, |d| d.child(div().text_size(px(11.0)).text_color(theme::faint()).child("Making stills…")))
            .child(self.play_row(id, info, cx))
            .child(div().text_size(px(11.0)).text_color(theme::faint()).child(info.describe()))
            .into_any_element()
    }
}
