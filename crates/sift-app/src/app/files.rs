//! The file browser, after Finder: the folder as a list, a grid of
//! thumbnails you can zoom, or columns that open folder by folder; two
//! panes side by side if wanted; and an info panel that previews the
//! selection (pictures, video that plays, sound with a waveform, text,
//! what fills a folder). Everything is listed straight from the scan, so
//! nothing waits on the disk. The info panel and the side panel fold away.

use super::*;
use crate::audio;
use crate::video;
use crate::media::{self, Media, Pic};
use crate::smooth::Scroller;
use gpui::{img, ImageSource, ObjectFit};
use std::collections::{HashMap, HashSet, VecDeque};

/// Memory for thumbnails (decoded, BGRA).
const THUMB_BYTES: usize = 320 << 20;
/// Thumbnails made at once.
const THUMB_JOBS: usize = 4;
const THUMB_SMALL: u32 = 256;
const THUMB_BIG: u32 = 512;
const LIST_ROW: f32 = 36.0;
const COL_ROW: f32 = 30.0;
const COL_W: f32 = 250.0;
pub(super) const TILE_MIN: f32 = 96.0;
pub(super) const TILE_MAX: f32 = 380.0;
const PREVIEW_W: f32 = 420.0;
const STRIP: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub(super) enum Sort {
    #[default]
    Size,
    Name,
    Date,
    Kind,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(super) enum Layout {
    #[default]
    List,
    Grid,
    Columns,
}

#[derive(Default)]
pub(super) struct Thumb {
    pic: Option<Pic>,
    size: u32,
    loading: bool,
    failed: bool,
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

/// One browser pane. The first follows the app's folder and selection
/// (so the charts, crumbs and panel agree with it); the second, in split
/// view, has its own.
pub(super) struct Pane {
    at: NodeId,
    sel: Option<NodeId>,
    pub layout: Layout,
    pub sort: Sort,
    scroll: Scroller,
    columns: Vec<Scroller>,
    /// Columns side to side, and how many were open last frame.
    hscroll: gpui::ScrollHandle,
    chain_len: usize,
    /// Items marked together (Ctrl/⌘-click, Shift-click, Ctrl/⌘ A), and
    /// where a Shift range starts.
    pub marked: HashSet<NodeId>,
    anchor: Option<NodeId>,
    /// The folder last drawn, and which way we went to get here (1 in, −1 out).
    last_at: NodeId,
    dir: f32,
    /// Its width, worked out from the window's each frame.
    width: f32,
}

impl Default for Pane {
    fn default() -> Self {
        Pane {
            at: ROOT,
            sel: None,
            layout: Layout::List,
            sort: Sort::Size,
            scroll: Scroller::new(),
            columns: Vec::new(),
            hscroll: gpui::ScrollHandle::new(),
            chain_len: 0,
            marked: HashSet::new(),
            anchor: None,
            last_at: ROOT,
            dir: 0.0,
            width: 800.0,
        }
    }
}

pub(super) struct Files {
    pub panes: [Pane; 2],
    /// Two panes side by side.
    pub split: bool,
    /// The pane the keys go to, and whose selection the info panel shows.
    pub focus: usize,
    /// The info panel (preview and facts) is open.
    pub info: bool,
    /// Grid tiles' width.
    pub tile: f32,
    /// Sorted contents of folders, until the tree changes.
    lists: HashMap<(NodeId, Sort), Rc<Vec<NodeId>>>,
    lists_key: (u64, u64),
    /// Where the zoom slider, the waveform and the seek bar were drawn.
    slider: Rc<Cell<Bounds<Pixels>>>,
    wave: Rc<Cell<Bounds<Pixels>>>,
    thumbs: HashMap<NodeId, Thumb>,
    order: VecDeque<NodeId>,
    thumb_bytes: usize,
    queue: Vec<(NodeId, u32)>,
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
            panes: [Pane::default(), Pane::default()],
            split: false,
            focus: 0,
            info: true,
            tile: 156.0,
            lists: HashMap::new(),
            lists_key: (0, 0),
            slider: Rc::new(Cell::new(Bounds::default())),
            wave: Rc::new(Cell::new(Bounds::default())),
            thumbs: HashMap::new(),
            order: VecDeque::new(),
            thumb_bytes: 0,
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

fn pic_bytes(p: &Pic) -> usize {
    let s = p.size(0);
    (s.width.0.max(0) as usize) * (s.height.0.max(0) as usize) * 4
}

impl Files {
    /// A new tree: node ids mean other things now.
    pub fn reset(&mut self) {
        let now = Instant::now();
        for (_, t) in self.thumbs.drain() {
            if let Some(p) = t.pic {
                self.graveyard.push((p, now));
            }
        }
        if let Some((_, pv)) = self.preview.take() {
            self.bury_preview(pv);
        }
        self.order.clear();
        self.thumb_bytes = 0;
        self.queue.clear();
        self.busy = 0;
        self.lists.clear();
        self.playing = None;
        self.scrub = None;
        self.panes[1].at = ROOT;
        self.panes[1].sel = None;
        for p in &mut self.panes {
            p.marked.clear();
            p.anchor = None;
        }
        self.focus = 0;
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
        self.thumbs.get(&id).and_then(|t| t.pic.as_ref())
    }

    fn tile_h(&self) -> f32 {
        self.art_h() + 64.0
    }

    fn art_h(&self) -> f32 {
        (self.tile - 18.0) * 0.76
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
    // ── panes ───────────────────────────────────────────────────────────

    /// The folder pane `p` shows.
    pub(super) fn p_at(&self, p: usize) -> NodeId {
        if p == 0 { self.at } else { self.files.panes[1].at }
    }

    /// What's selected in pane `p`.
    pub(super) fn p_sel(&self, p: usize) -> Option<NodeId> {
        if p == 0 { self.selected } else { self.files.panes[1].sel }
    }

    fn set_sel(&mut self, p: usize, id: Option<NodeId>) {
        if p == 0 {
            self.selected = id;
        } else {
            self.files.panes[1].sel = id;
        }
    }

    /// Open a folder in pane `p`.
    fn p_go(&mut self, p: usize, id: NodeId, cx: &mut Context<Self>) {
        if p == 0 {
            self.go(id, cx);
        } else {
            self.files.panes[1].at = id;
            self.files.panes[1].sel = None;
            self.files.panes[1].scroll.to_top();
        }
        cx.notify();
    }

    fn p_up(&mut self, p: usize, cx: &mut Context<Self>) {
        let parent = self.tree().node(self.p_at(p)).parent;
        if parent != sift_core::tree::NO_NODE {
            let from = self.p_at(p);
            self.p_go(p, parent, cx);
            self.set_sel(p, Some(from));
        }
    }

    /// A folder's contents, sorted as pane `p` sorts (cached).
    pub(super) fn list_of(&mut self, folder: NodeId, sort: Sort) -> Rc<Vec<NodeId>> {
        let key = (self.version, self.tree_edits);
        if self.files.lists_key != key || self.files.lists.len() > 64 {
            self.files.lists.clear();
            self.files.lists_key = key;
        }
        if let Some(l) = self.files.lists.get(&(folder, sort)) {
            return l.clone();
        }
        let t = self.tree.clone().unwrap();
        let mut v: Vec<NodeId> = t.children(folder).filter(|&c| !t.node(c).has(flags::REMOVED)).collect();
        match sort {
            Sort::Size => {} // already biggest first
            Sort::Name => v.sort_by_cached_key(|&c| (!t.node(c).is_dir(), t.name_lossy(c).to_lowercase())),
            Sort::Date => v.sort_by_key(|&c| std::cmp::Reverse(t.node(c).mtime)),
            Sort::Kind => v.sort_by_cached_key(|&c| {
                (!t.node(c).is_dir(), t.extension(c).unwrap_or_default().to_lowercase(), std::cmp::Reverse(t.node(c).size()))
            }),
        }
        let v = Rc::new(v);
        self.files.lists.insert((folder, sort), v.clone());
        v
    }

    fn pane_list(&mut self, p: usize) -> Rc<Vec<NodeId>> {
        let (at, sort) = (self.p_at(p), self.files.panes[p].sort);
        self.list_of(at, sort)
    }

    fn cols(&self, p: usize) -> usize {
        if self.files.panes[p].layout != Layout::Grid {
            return 1;
        }
        ((self.files.panes[p].width - 16.0) / self.files.tile).floor().max(1.0) as usize
    }

    /// Columns view: the folders open from the pane's folder down to the
    /// selection, each one a column.
    fn chain(&self, p: usize) -> Vec<NodeId> {
        let t = self.tree();
        let at = self.p_at(p);
        let mut chain = vec![at];
        if let Some(s) = self.p_sel(p)
            && s != at
            && t.is_ancestor(at, s)
        {
            let mut down: Vec<NodeId> = t.ancestors(s).take_while(|&a| a != at).collect();
            down.reverse();
            chain.extend(down);
            if t.node(s).is_dir() {
                chain.push(s);
            }
        }
        chain
    }

    /// Select an item in pane `p` and show it.
    pub(super) fn pick(&mut self, p: usize, id: NodeId, cx: &mut Context<Self>) {
        self.files.focus = p;
        self.set_sel(p, Some(id));
        let t = self.tree.clone().unwrap();
        let parent = t.node(id).parent;
        match self.files.panes[p].layout {
            Layout::Columns => {
                let chain = self.chain(p);
                if let Some(k) = chain.iter().position(|&c| c == parent) {
                    let list = self.list_of(parent, self.files.panes[p].sort);
                    if let (Some(i), Some(h)) = (list.iter().position(|&x| x == id), self.files.panes[p].columns.get(k)) {
                        h.reveal(i as f32 * COL_ROW, COL_ROW);
                    }
                }
            }
            _ => {
                let list = self.pane_list(p);
                if let Some(i) = list.iter().position(|&x| x == id) {
                    let h = if self.files.panes[p].layout == Layout::Grid { self.files.tile_h() } else { LIST_ROW };
                    self.files.panes[p].scroll.reveal((i / self.cols(p)) as f32 * h, h);
                }
            }
        }
        if !t.node(id).is_dir() {
            self.load_preview(id, cx);
        }
        cx.notify();
    }

    fn open_item(&mut self, p: usize, id: NodeId, cx: &mut Context<Self>) {
        let t = self.tree.clone().unwrap();
        if t.node(id).is_dir() {
            if self.files.panes[p].layout == Layout::Columns {
                // Columns open in place: show what's inside.
                let first = self.list_of(id, self.files.panes[p].sort).first().copied();
                self.pick(p, first.unwrap_or(id), cx);
                return;
            }
            self.p_go(p, id, cx);
            let first = self.pane_list(p).first().copied();
            if let Some(f) = first {
                self.pick(p, f, cx);
            }
        } else {
            cx.open_with_system(&t.path(id));
        }
    }

    /// A click on an item: alone, Ctrl/⌘ to mark more, Shift for a range,
    /// twice to open.
    fn click(&mut self, p: usize, id: NodeId, ev: &gpui::ClickEvent, cx: &mut Context<Self>) {
        let m = ev.modifiers();
        if ev.click_count() >= 2 && !m.shift && !m.secondary() {
            self.open_item(p, id, cx);
            return;
        }
        if m.shift {
            self.extend_to(p, id);
        } else if m.secondary() {
            let pane = &mut self.files.panes[p];
            if pane.marked.is_empty()
                && let Some(s) = self.p_sel(p).filter(|&s| s != id && self.tree().node(s).parent == self.tree().node(id).parent)
            {
                self.files.panes[p].marked.insert(s);
            }
            let pane = &mut self.files.panes[p];
            if !pane.marked.remove(&id) {
                pane.marked.insert(id);
            }
            pane.anchor = Some(id);
        } else {
            self.files.panes[p].marked.clear();
            self.files.panes[p].anchor = Some(id);
        }
        self.pick(p, id, cx);
    }

    /// Mark from the anchor to `to` (in the same folder).
    fn extend_to(&mut self, p: usize, to: NodeId) {
        let parent = self.tree().node(to).parent;
        let anchor = self.files.panes[p].anchor.or(self.p_sel(p)).filter(|&a| self.tree().node(a).parent == parent).unwrap_or(to);
        let list = self.list_of(parent, self.files.panes[p].sort);
        let (Some(i), Some(j)) = (list.iter().position(|&x| x == anchor), list.iter().position(|&x| x == to)) else { return };
        let (a, b) = (i.min(j), i.max(j));
        let pane = &mut self.files.panes[p];
        pane.marked = list[a..=b].iter().copied().collect();
        pane.anchor = Some(anchor);
    }

    /// What the browser's actions apply to: the marked items, or the
    /// selection.
    pub(super) fn chosen(&self) -> Vec<NodeId> {
        let p = self.files.focus;
        let t = self.tree();
        let marked: Vec<NodeId> = self.files.panes[p].marked.iter().copied().filter(|&id| !t.node(id).has(flags::REMOVED)).collect();
        if marked.len() > 1 {
            return marked;
        }
        self.p_sel(p).filter(|&s| !t.node(s).has(flags::REMOVED)).into_iter().collect()
    }

    fn marked_count(&self, p: usize) -> usize {
        let t = self.tree();
        self.files.panes[p].marked.iter().filter(|&&id| !t.node(id).has(flags::REMOVED)).count()
    }

    pub(super) fn set_layout(&mut self, layout: Layout, cx: &mut Context<Self>) {
        let p = self.files.focus;
        self.files.panes[p].layout = layout;
        cx.notify();
    }

    pub(super) fn zoom_tiles(&mut self, factor: f32, cx: &mut Context<Self>) {
        self.files.tile = (self.files.tile * factor).clamp(TILE_MIN, TILE_MAX);
        cx.notify();
    }

    pub(super) fn toggle_split(&mut self, cx: &mut Context<Self>) {
        self.files.split = !self.files.split;
        if self.files.split {
            // The second pane starts where the first is.
            self.files.panes[1].at = self.at;
            self.files.panes[1].sel = None;
            self.files.focus = 1;
        } else {
            self.files.focus = 0;
        }
        cx.notify();
    }

    /// Keys while the browser shows. True if used.
    pub(super) fn files_key(&mut self, ks: &gpui::Keystroke, cx: &mut Context<Self>) -> bool {
        let m = &ks.modifiers;
        let cmd = m.control || m.platform;
        // ⌘1/2/3 (Ctrl elsewhere): grid, list, columns, as in Finder.
        if cmd && !m.alt {
            match ks.key.as_str() {
                "1" => self.set_layout(Layout::Grid, cx),
                "2" => self.set_layout(Layout::List, cx),
                "3" => self.set_layout(Layout::Columns, cx),
                "i" => {
                    self.files.info = !self.files.info;
                    cx.notify();
                }
                "a" => {
                    let p = self.files.focus;
                    let list = if self.files.panes[p].layout == Layout::Columns {
                        let parent = self.p_sel(p).map(|s| self.tree().node(s).parent).unwrap_or(self.p_at(p));
                        self.list_of(parent, self.files.panes[p].sort)
                    } else {
                        self.pane_list(p)
                    };
                    self.files.panes[p].marked = list.iter().copied().collect();
                    cx.notify();
                }
                "c" => {
                    let paths: Vec<String> = self.chosen().iter().map(|&id| self.tree().path(id).display().to_string()).collect();
                    if paths.is_empty() {
                        return false;
                    }
                    let what = if paths.len() > 1 { "paths" } else { "path" };
                    self.copy(paths.join("\n"), what, cx);
                }
                "=" | "+" if self.files.panes[self.files.focus].layout == Layout::Grid => self.zoom_tiles(1.15, cx),
                "-" if self.files.panes[self.files.focus].layout == Layout::Grid => self.zoom_tiles(1.0 / 1.15, cx),
                _ => return false,
            }
            return true;
        }
        if m.alt || m.platform || m.control {
            return false;
        }
        let shift = m.shift;
        match ks.key.as_str() {
            "delete" => {
                let ids = self.chosen();
                if ids.is_empty() {
                    return false;
                }
                self.ask_trash(ids, cx);
                return true;
            }
            "escape" if !self.files.panes[self.files.focus].marked.is_empty() => {
                self.files.panes[self.files.focus].marked.clear();
                cx.notify();
                return true;
            }
            "f3" => {
                self.toggle_split(cx);
                return true;
            }
            "tab" if self.files.split => {
                self.files.focus = 1 - self.files.focus;
                cx.notify();
                return true;
            }
            _ => {}
        }
        let p = self.files.focus;
        if self.files.panes[p].layout == Layout::Columns {
            return self.columns_key(p, ks, cx);
        }
        let list = self.pane_list(p);
        if list.is_empty() {
            return false;
        }
        let cols = self.cols(p) as isize;
        let grid = self.files.panes[p].layout == Layout::Grid;
        let cur = self.p_sel(p).and_then(|s| list.iter().position(|&x| x == s));
        let step: isize = match ks.key.as_str() {
            "down" => cols,
            "up" => -cols,
            "right" if grid => 1,
            "left" if grid => -1,
            "pagedown" => cols * 10,
            "pageup" => -cols * 10,
            "home" => -(list.len() as isize),
            "end" => list.len() as isize,
            "enter" => {
                if let Some(i) = cur {
                    self.open_item(p, list[i], cx);
                }
                return true;
            }
            "space" => {
                if let Some(i) = cur {
                    self.files.info = true;
                    self.toggle_play(list[i], None, cx);
                }
                return true;
            }
            "backspace" if p == 1 => {
                self.p_up(1, cx);
                return true;
            }
            _ => return false,
        };
        let next = match cur {
            None => 0,
            Some(i) => (i as isize + step).clamp(0, list.len() as isize - 1) as usize,
        };
        self.mark_move(p, list[next], shift);
        self.pick(p, list[next], cx);
        true
    }

    /// Moving with the keys: Shift stretches the marks, else they go.
    fn mark_move(&mut self, p: usize, to: NodeId, shift: bool) {
        if shift {
            if self.files.panes[p].anchor.is_none() {
                self.files.panes[p].anchor = self.p_sel(p);
            }
            self.extend_to(p, to);
        } else {
            self.files.panes[p].marked.clear();
            self.files.panes[p].anchor = Some(to);
        }
    }

    /// Columns: ↑↓ within a column, → into a folder, ← back out.
    fn columns_key(&mut self, p: usize, ks: &gpui::Keystroke, cx: &mut Context<Self>) -> bool {
        let t = self.tree.clone().unwrap();
        let at = self.p_at(p);
        let sort = self.files.panes[p].sort;
        let Some(sel) = self.p_sel(p).filter(|&s| t.is_ancestor(at, s)) else {
            let first = self.list_of(at, sort).first().copied();
            if let Some(f) = first
                && matches!(ks.key.as_str(), "down" | "right" | "up" | "left")
            {
                self.pick(p, f, cx);
                return true;
            }
            return false;
        };
        let parent = t.node(sel).parent;
        let list = self.list_of(parent, sort);
        let i = list.iter().position(|&x| x == sel).unwrap_or(0) as isize;
        let to = |d: isize| list[(i + d).clamp(0, list.len() as isize - 1) as usize];
        let shift = ks.modifiers.shift;
        match ks.key.as_str() {
            "down" | "up" => {
                let next = to(if ks.key == "down" { 1 } else { -1 });
                self.mark_move(p, next, shift);
                self.pick(p, next, cx);
            }
            "pagedown" => self.pick(p, to(10), cx),
            "pageup" => self.pick(p, to(-10), cx),
            "home" => self.pick(p, to(-(list.len() as isize)), cx),
            "end" => self.pick(p, to(list.len() as isize), cx),
            "right" | "enter" if t.node(sel).is_dir() => {
                let first = self.list_of(sel, sort).first().copied();
                if let Some(f) = first {
                    self.pick(p, f, cx);
                }
            }
            "enter" => cx.open_with_system(&t.path(sel)),
            "left" | "backspace" if parent != at => self.pick(p, parent, cx),
            "space" => {
                self.files.info = true;
                self.toggle_play(sel, None, cx);
            }
            _ => return false,
        }
        true
    }

    // ── thumbnails ──────────────────────────────────────────────────────

    fn want_thumb(&mut self, id: NodeId, need: u32, cx: &mut Context<Self>) {
        let t = self.tree();
        let m = media_of(t, id);
        if !(m == Media::Image || (m == Media::Video && media::have_ffmpeg())) {
            return;
        }
        let e = self.files.thumbs.entry(id).or_default();
        if e.failed || e.loading || (e.pic.is_some() && e.size >= need) {
            return;
        }
        e.loading = true;
        self.files.queue.push((id, need));
        // Long scrolls: forget the oldest asks, they're off screen.
        if self.files.queue.len() > 120 {
            for (old, _) in self.files.queue.drain(..40).collect::<Vec<_>>() {
                if let Some(e) = self.files.thumbs.get_mut(&old) {
                    e.loading = false;
                }
            }
        }
        self.pump_thumbs(cx);
    }

    fn pump_thumbs(&mut self, cx: &mut Context<Self>) {
        while self.files.busy < THUMB_JOBS {
            // Newest first: what's on screen now.
            let Some((id, size)) = self.files.queue.pop() else { return };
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
                            Media::Image => media::picture(&path, size).ok().map(|x| x.0),
                            _ => media::still(&path, 3.0, size).or_else(|| media::still(&path, 0.0, size)),
                        }
                    })
                    .await;
                this.update(cx, |s, cx| {
                    if s.files.epoch != epoch {
                        return;
                    }
                    s.files.busy -= 1;
                    let now = Instant::now();
                    let e = s.files.thumbs.entry(id).or_default();
                    e.loading = false;
                    match pic {
                        Some(p) => {
                            s.files.thumb_bytes += pic_bytes(&p);
                            if let Some(old) = e.pic.replace(p) {
                                s.files.thumb_bytes -= pic_bytes(&old);
                                s.files.graveyard.push((old, now));
                            }
                            e.size = size;
                            s.files.order.retain(|&x| x != id);
                            s.files.order.push_back(id);
                            while s.files.thumb_bytes > THUMB_BYTES {
                                let Some(old) = s.files.order.pop_front() else { break };
                                if let Some(p) = s.files.thumbs.remove(&old).and_then(|t| t.pic) {
                                    s.files.thumb_bytes -= pic_bytes(&p);
                                    s.files.graveyard.push((p, now));
                                }
                            }
                        }
                        None => e.failed = e.pic.is_none(),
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
        if self.chart == Chart::Files {
            // The info panel shows the focused pane's selection.
            let s = self.p_sel(self.files.focus).filter(|_| self.files.info)?;
            return (!t.node(s).is_dir() && t.is_ancestor(self.p_at(self.files.focus), s)).then_some(s);
        }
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
        let t = self.tree.clone().unwrap();
        // The second pane's folder went to the Trash: back to the top.
        let a1 = self.files.panes[1].at;
        if t.node(a1).has(flags::REMOVED) || t.ancestors(a1).any(|a| t.node(a).has(flags::REMOVED)) {
            self.files.panes[1].at = ROOT;
            self.files.panes[1].sel = None;
        }
        let focus = self.files.focus;
        let info_target = self.files.info.then(|| self.p_sel(focus).unwrap_or(self.p_at(focus)));
        let panel = if self.panel_in_files { PANEL_W } else { 40.0 };
        let total = f32::from(window.viewport_size().width) - panel - if info_target.is_some() { PREVIEW_W } else { 0.0 };
        let split = self.files.split;
        let n = if split { 2 } else { 1 };
        for pane in self.files.panes.iter_mut().take(n) {
            pane.width = (total - (n - 1) as f32) / n as f32;
        }
        let first = self.render_pane(0, cx);
        let second = split.then(|| self.render_pane(1, cx));
        let info = if self.files.info && self.marked_count(focus) > 1 {
            Some(self.render_marked(cx))
        } else {
            info_target.map(|id| self.render_preview(id, cx))
        };
        div()
            .id("files")
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .child(first)
            .children(second.map(|s| div().flex().h_full().child(div().w(px(1.0)).h_full().bg(theme::line())).child(s)))
            .children(info)
    }

    fn render_pane(&mut self, p: usize, cx: &mut Context<Self>) -> AnyElement {
        let pane = &self.files.panes[p];
        let (layout, sort, width) = (pane.layout, pane.sort, pane.width);
        let focused = self.files.focus == p;
        let split = self.files.split;
        let at = self.p_at(p);
        let list = self.pane_list(p);
        let n = list.len();

        let slider = (layout == Layout::Grid).then(|| self.render_slider(cx));
        let info_open = self.files.info;
        let pill = |id: String, label: &'static str, on: bool| {
            mini(SharedString::from(id), label).when(on, |d| d.bg(theme::raised()).text_color(theme::text()))
        };
        let sort_pill = |label: &'static str, which: Sort| {
            pill(format!("sort-{p}-{label}"), label, sort == which).on_click(cx.listener(move |s, _, _, cx| {
                s.files.panes[p].sort = which;
                cx.notify();
            }))
        };
        let layout_pill = |label: &'static str, which: Layout| {
            pill(format!("layout-{p}-{label}"), label, layout == which).on_click(cx.listener(move |s, _, _, cx| {
                s.files.focus = p;
                s.files.panes[p].layout = which;
                cx.notify();
            }))
        };
        let t = self.tree.clone().unwrap();
        let toolbar = div()
            .flex_none()
            .h(px(34.0))
            .px(px(10.0))
            .flex()
            .items_center()
            .gap(px(3.0))
            .border_b_1()
            .border_color(theme::line())
            .when(split, |d| {
                d.child(mini(SharedString::from(format!("pane-up-{p}")), "↑").on_click(cx.listener(move |s, _, _, cx| s.p_up(p, cx))))
                    .child(
                        div()
                            .max_w(px((width * 0.3).max(60.0)))
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .mr(px(6.0))
                            .child(if at == ROOT { t.meta.root_path().display().to_string() } else { t.name_lossy(at).into_owned() }),
                    )
            })
            .when(width > 520.0, |d| d.child(div().text_size(px(11.5)).text_color(theme::faint()).mr(px(3.0)).child("Sort")))
            .child(sort_pill("Size", Sort::Size))
            .child(sort_pill("Name", Sort::Name))
            .child(sort_pill("Date", Sort::Date))
            .child(sort_pill("Type", Sort::Kind))
            .child(div().flex_1())
            .children(slider)
            .when(width > 640.0, |d| d.child(div().text_size(px(11.5)).text_color(theme::faint()).mx(px(6.0)).child(format!("{} items", count(n as u64)))))
            .child(layout_pill("Grid", Layout::Grid))
            .child(layout_pill("List", Layout::List))
            .child(layout_pill("Columns", Layout::Columns))
            .when(p + 1 == if split { 2 } else { 1 }, |d| {
                // The window's toggles sit at the far right.
                d.child(div().w(px(1.0)).h(px(16.0)).mx(px(4.0)).bg(theme::line()))
                    .child(pill("split".into(), "Split", split).on_click(cx.listener(|s, _, _, cx| s.toggle_split(cx))))
                    .child(pill("info".into(), "Info", info_open).on_click(cx.listener(|s, _, _, cx| {
                        s.files.info = !s.files.info;
                        cx.notify();
                    })))
            });

        let body: AnyElement = match layout {
            Layout::Columns => self.render_columns(p, cx),
            _ => {
                let cols = self.cols(p);
                let grid = layout == Layout::Grid;
                let rows = n.div_ceil(cols);
                let tile_h = self.files.tile_h();
                let need = if self.files.tile > 200.0 { THUMB_BIG } else { THUMB_SMALL };
                uniform_list(
                    SharedString::from(format!("files-{p}")),
                    rows,
                    cx.processor(move |s: &mut Self, range: Range<usize>, _window, cx| {
                        let list = s.pane_list(p);
                        let mut out = Vec::new();
                        for r in range {
                            if grid {
                                let items: Vec<NodeId> = list.iter().skip(r * cols).take(cols).copied().collect();
                                for &id in &items {
                                    s.want_thumb(id, need, cx);
                                }
                                out.push(
                                    div()
                                        .w_full()
                                        .h(px(tile_h))
                                        .px(px(8.0))
                                        .flex()
                                        .children(items.into_iter().map(|id| s.render_tile(p, id, cx)))
                                        .into_any_element(),
                                );
                            } else if let Some(&id) = list.get(r) {
                                s.want_thumb(id, THUMB_SMALL, cx);
                                out.push(s.render_file_row(p, id, cx));
                            }
                        }
                        out
                    }),
                )
                .track_scroll(self.files.panes[p].scroll.handle.clone())
                .flex_1()
                .min_h(px(0.0))
                .relative()
                .top(px(self.files.panes[p].scroll.stretch()))
                .into_any_element()
            }
        };
        // Moving between folders: in slides from the right, out from the left.
        if self.files.panes[p].last_at != at {
            let last = self.files.panes[p].last_at;
            self.files.panes[p].dir = if t.is_ancestor(last, at) { 1.0 } else if t.is_ancestor(at, last) { -1.0 } else { 0.0 };
            self.files.panes[p].last_at = at;
            self.files.panes[p].marked.clear();
            if layout != Layout::Columns {
                self.files.panes[p].scroll.to_top();
            }
        }
        let dir = self.files.panes[p].dir;
        let key = SharedString::from(format!("pane-anim-{p}-{at}-{layout:?}"));
        // Sized by flex, not percentages: a percentage of a stretched box comes out as nothing here.
        let body = crate::anim::enter(div().flex_1().min_h(px(0.0)).flex().flex_col().child(body), key, 40.0 * dir, if dir == 0.0 { 10.0 } else { 0.0 });
        let zoom: Option<crate::smooth::Zoom> = (layout == Layout::Grid).then(|| {
            let this = cx.entity().downgrade();
            Rc::new(move |f: f32, cx: &mut gpui::App| {
                this.update(cx, |s, cx| s.zoom_tiles(f, cx)).ok();
            }) as crate::smooth::Zoom
        });
        let catcher = (layout != Layout::Columns).then(|| self.files.panes[p].scroll.catcher_zoom(cx.entity_id(), zoom));

        div()
            .id(("pane", p))
            .w(px(width))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .when(split, |d| d.border_t_2().border_color(if focused { theme::accent() } else { theme::bg() }))
            .on_mouse_down(MouseButton::Left, cx.listener(move |s, _, _, cx| {
                if s.files.focus != p {
                    s.files.focus = p;
                    cx.notify();
                }
            }))
            .child(toolbar)
            .child(div().flex_1().min_h(px(0.0)).relative().overflow_hidden().flex().flex_col().children(catcher).child(body).when(n == 0, |d| {
                d.child(div().absolute().size_full().flex().items_center().justify_center().text_color(theme::faint()).child("Empty"))
            }))
            .into_any_element()
    }

    /// The grid's tile size: − [slider] +.
    fn render_slider(&self, cx: &mut Context<Self>) -> AnyElement {
        let frac = (self.files.tile - TILE_MIN) / (TILE_MAX - TILE_MIN);
        let at = self.files.slider.clone();
        div()
            .flex()
            .items_center()
            .gap(px(2.0))
            .mr(px(6.0))
            .child(mini("zoom-out", "−").on_click(cx.listener(|s, _, _, cx| s.zoom_tiles(1.0 / 1.2, cx))))
            .child(
                div()
                    .id("zoom-track")
                    .w(px(84.0))
                    .h(px(18.0))
                    .cursor_pointer()
                    .child(
                        canvas(
                            move |b, _, _| at.set(b),
                            move |b, _, window, _| {
                                let w = f32::from(b.size.width);
                                let y = b.origin.y + px(8.0);
                                window.paint_quad(gpui::fill(Bounds::new(gpui::point(b.origin.x, y), gpui::size(px(w), px(3.0))), theme::raised()).corner_radii(px(1.5)));
                                window.paint_quad(gpui::fill(Bounds::new(gpui::point(b.origin.x, y), gpui::size(px(w * frac), px(3.0))), theme::accent()).corner_radii(px(1.5)));
                                window.paint_quad(
                                    gpui::fill(Bounds::new(gpui::point(b.origin.x + px(w * frac - 6.0), b.origin.y + px(3.5)), gpui::size(px(12.0), px(12.0))), theme::text())
                                        .corner_radii(px(6.0)),
                                );
                            },
                        )
                        .size_full(),
                    )
                    .on_mouse_down(MouseButton::Left, cx.listener(|s, ev: &MouseDownEvent, _, cx| s.slide(ev.position.x, cx)))
                    .on_mouse_move(cx.listener(|s, ev: &MouseMoveEvent, _, cx| {
                        if ev.pressed_button == Some(MouseButton::Left) {
                            s.slide(ev.position.x, cx);
                        }
                    })),
            )
            .child(mini("zoom-in", "+").on_click(cx.listener(|s, _, _, cx| s.zoom_tiles(1.2, cx))))
            .into_any_element()
    }

    fn slide(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let b = self.files.slider.get();
        let f = (f32::from(x - b.origin.x) / f32::from(b.size.width).max(1.0)).clamp(0.0, 1.0);
        self.files.tile = TILE_MIN + f * (TILE_MAX - TILE_MIN);
        cx.notify();
    }

    /// Columns: one per folder from the pane's folder to the selection;
    /// the rightmost ones that fit are shown.
    fn render_columns(&mut self, p: usize, cx: &mut Context<Self>) -> AnyElement {
        let chain = self.chain(p);
        let sort = self.files.panes[p].sort;
        let start = 0;
        if self.files.panes[p].chain_len != chain.len() {
            // Opened or closed a column: keep the newest in view.
            self.files.panes[p].chain_len = chain.len();
            self.files.panes[p].hscroll.scroll_to_item(chain.len()); // the spacer after the last
        }
        while self.files.panes[p].columns.len() < chain.len() {
            self.files.panes[p].columns.push(Scroller::new());
        }
        let sel = self.p_sel(p);
        let mut cols: Vec<AnyElement> = Vec::new();
        for k in start..chain.len() {
            let folder = chain[k];
            let n = self.list_of(folder, sort).len();
            // The item chosen in this column: the next folder down, or the selection.
            let chosen = chain.get(k + 1).copied().or(sel.filter(|&s| self.tree().node(s).parent == folder));
            let active = chain.len() - 1 == k;
            let col = div()
                    .flex_none()
                    .w(px(COL_W))
                    .h_full()
                    .border_r_1()
                    .border_color(theme::line())
                    .child(
                        uniform_list(
                            SharedString::from(format!("col-{p}-{k}")),
                            n,
                            cx.processor(move |s: &mut Self, range: Range<usize>, _window, cx| {
                                let list = s.list_of(folder, sort);
                                range
                                    .filter_map(|i| list.get(i).copied())
                                    .map(|id| {
                                        s.want_thumb(id, THUMB_SMALL, cx);
                                        let marked = s.files.panes[p].marked.contains(&id);
                        s.render_column_row(p, id, chosen == Some(id) || marked, active || marked, cx)
                                    })
                                    .collect::<Vec<_>>()
                            }),
                        )
                        .track_scroll(self.files.panes[p].columns[k].handle.clone())
                        .size_full()
                        .relative()
                        .top(px(self.files.panes[p].columns[k].stretch())),
                    )
                    .child(self.files.panes[p].columns[k].catcher(cx.entity_id()))
                    .relative()
                    .overflow_hidden();
            // A new column slides out from the one before it.
            cols.push(crate::anim::enter(col, SharedString::from(format!("colanim-{p}-{folder}")), -28.0, 0.0));
        }
        div()
            .id(("columns", p))
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .overflow_x_scroll()
            .track_scroll(&self.files.panes[p].hscroll)
            .children(cols)
            .child(div().flex_none().w(px(40.0)).h_full())
            .into_any_element()
    }

    fn render_column_row(&mut self, p: usize, id: NodeId, chosen: bool, active: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = self.tree.clone().unwrap();
        let n = t.node(id);
        let playing = self.files.playing.as_ref().is_some_and(|x| x.id == id);
        div()
            .id(("col-row", id as usize))
            .w_full()
            .h(px(COL_ROW))
            .px(px(8.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .cursor_pointer()
            .when(chosen && active, |d| d.bg(Hsla { a: 0.5, ..theme::accent_dim() }))
            .when(chosen && !active, |d| d.bg(theme::raised()))
            .when(!chosen, |d| d.hover(|s| s.bg(theme::raised())))
            .on_click(cx.listener(move |s, ev: &gpui::ClickEvent, _, cx| {
                if ev.click_count() >= 2 && s.tree().node(id).is_dir() {
                    s.pick(p, id, cx); // columns open folders on one click
                } else {
                    s.click(p, id, ev, cx);
                }
            }))
            .child(self.badge(id, 18.0))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(12.5))
                    .when(playing, |d| d.text_color(theme::accent()))
                    .child(t.name_lossy(id).into_owned()),
            )
            .child(div().flex_none().text_size(px(11.0)).text_color(theme::faint()).child(bytes(n.size())))
            .when(n.is_dir(), |d| d.child(div().flex_none().text_color(theme::faint()).child("›")))
            .into_any_element()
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
                .flex_none()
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
            .flex_none()
            .size(px(size))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(size * 0.14))
            .bg(Hsla { a: 0.2, ..c })
            .border_1()
            .border_color(Hsla { a: 0.5, ..c })
            .text_size(px((size * 0.27).clamp(6.0, 26.0)))
            .font_weight(FontWeight::BOLD)
            .text_color(c)
            .child(if size >= 22.0 { tag(t, id) } else { String::new() })
            .into_any_element()
    }

    fn render_file_row(&mut self, p: usize, id: NodeId, cx: &mut Context<Self>) -> AnyElement {
        let t = self.tree.clone().unwrap();
        let n = t.node(id);
        let whole = t.node(self.p_at(p)).size().max(1);
        let sel = self.p_sel(p) == Some(id) || self.files.panes[p].marked.contains(&id);
        let playing = self.files.playing.as_ref().is_some_and(|x| x.id == id);
        let room = self.files.panes[p].width;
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
            .on_click(cx.listener(move |s, ev: &gpui::ClickEvent, _, cx| s.click(p, id, ev, cx)))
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
            .when(room > 400.0, |d| {
                d.child(div().flex_none().w(px(76.0)).flex().justify_end().text_size(px(11.5)).text_color(theme::faint()).child(age(n.mtime, now())))
            })
            .into_any_element()
    }

    fn render_tile(&mut self, p: usize, id: NodeId, cx: &mut Context<Self>) -> AnyElement {
        let t = self.tree.clone().unwrap();
        let n = t.node(id);
        let sel = self.p_sel(p) == Some(id) || self.files.panes[p].marked.contains(&id);
        let m = media_of(&t, id);
        let pic = self.files.thumb(id).cloned();
        let (tile, art_h) = (self.files.tile, self.files.art_h());
        let art: AnyElement = match pic {
            Some(pic) => img(ImageSource::Render(pic)).w_full().h_full().object_fit(ObjectFit::Cover).into_any_element(),
            None => div().size_full().flex().items_center().justify_center().child(self.badge(id, (art_h * 0.52).min(140.0))).into_any_element(),
        };
        div()
            .id(("tile", id as usize))
            .flex_none()
            .w(px(tile - 8.0))
            .h(px(self.files.tile_h() - 8.0))
            .m(px(4.0))
            .p(px(5.0))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .rounded(px(9.0))
            .cursor_pointer()
            .when(sel, |d| d.bg(Hsla { a: 0.45, ..theme::accent_dim() }))
            .when(!sel, |d| d.hover(|s| s.bg(theme::raised())))
            .on_click(cx.listener(move |s, ev: &gpui::ClickEvent, _, cx| s.click(p, id, ev, cx)))
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(art_h))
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
            .child(div().text_size(px(10.5)).text_color(theme::faint()).truncate().child(if n.is_dir() {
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
                    .child(button("pv-open", if n.is_dir() { "Open folder" } else { "Open" }).on_click(cx.listener(move |s, _, _, cx| {
                        let p = if s.chart == Chart::Files { s.files.focus } else { 0 };
                        s.open_item(p, id, cx)
                    })))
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
        let items: Vec<NodeId> = t.children(id).filter(|&c| !t.node(c).has(flags::REMOVED)).collect();
        self.render_breakdown(&items, "BIGGEST INSIDE")
    }

    /// What a set of items is made of, and the biggest of them. `items`
    /// biggest first, or not: they're sorted here.
    fn render_breakdown(&self, items: &[NodeId], biggest_title: &'static str) -> AnyElement {
        let t = self.tree();
        let total = items.iter().map(|&c| t.node(c).size()).sum::<u64>().max(1);
        let mut by: HashMap<Category, u64> = HashMap::new();
        for &c in items {
            let n = t.node(c);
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
        let mut biggest: Vec<NodeId> = items.to_vec();
        biggest.sort_by_key(|&c| std::cmp::Reverse(t.node(c).size()));
        biggest.truncate(6);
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
            .child(div().mt(px(4.0)).text_size(px(10.5)).text_color(theme::faint()).child(biggest_title))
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

    /// The info panel with several items marked: what they add up to, and
    /// what to do with them all.
    fn render_marked(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let ids = self.chosen();
        let t = self.tree.clone().unwrap();
        let total: u64 = ids.iter().map(|&id| t.node(id).size()).sum();
        let files: u64 = ids.iter().map(|&id| if t.node(id).is_dir() { t.node(id).items } else { 1 }).sum();
        let newest = ids.iter().map(|&id| t.node(id).mtime).max().unwrap_or(0);
        let fact = |k: &'static str, v: String| {
            div().flex().gap(px(10.0)).text_size(px(12.0)).child(div().w(px(80.0)).text_color(theme::faint()).child(k)).child(v)
        };
        let n = ids.len();
        div()
            .id("marked")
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
                    .items_center()
                    .child(div().flex_1().text_size(px(16.0)).font_weight(FontWeight::SEMIBOLD).child(format!("{} items", count(n as u64))))
                    .child(mini("clear-marks", "Clear").on_click(cx.listener(|s, _, _, cx| {
                        let p = s.files.focus;
                        s.files.panes[p].marked.clear();
                        cx.notify();
                    }))),
            )
            .child(div().text_size(px(28.0)).font_weight(FontWeight::BOLD).text_color(theme::accent()).child(bytes(total)))
            .child(self.render_breakdown(&ids, "BIGGEST OF THESE"))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(5.0))
                    .mt(px(4.0))
                    .child(fact("Files", count(files)))
                    .child(fact("Newest", age(newest, now()))),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(button("marked-copy", "Copy paths").on_click(cx.listener(|s, _, _, cx| {
                        let paths: Vec<String> = s.chosen().iter().map(|&id| s.tree().path(id).display().to_string()).collect();
                        s.copy(paths.join("\n"), "paths", cx);
                    })))
                    .when(!clean::read_only(), |d| {
                        d.child(
                            button("marked-trash", "Move to Trash")
                                .text_color(theme::danger())
                                .on_click(cx.listener(|s, _, _, cx| {
                                    let ids = s.chosen();
                                    s.ask_trash(ids, cx);
                                })),
                        )
                    }),
            )
            .child(div().text_size(px(11.0)).text_color(theme::faint()).child("Ctrl/⌘-click to add or take away, Shift-click for a range, Esc to clear."))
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
