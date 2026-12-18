//! The window: a panel of lists on the left (contents, search results,
//! junk, duplicates, changes), the chart on the right.

mod files;

use crate::anim::Tween;
use crate::clean;
use crate::colors::{self, Highlight, JunkInfo, Mode, Paint};
use crate::field::{Field, Outcome};
use crate::rings;
use crate::theme;
use crate::treemap::{self, Rect, Xform};
use gpui::{
    canvas, div, hsla, prelude::*, px, AnyElement, Bounds, ClipboardItem, Context, CursorStyle, Decorations,
    FocusHandle, FontWeight, Hsla, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, PathPromptOptions,
    Pixels, Point, ResizeEdge, SharedString, Size, Stateful, Div, Window, uniform_list,
};
use sift_core::diff::{self, Change};
use sift_core::dupes::{self, FolderMatch};
use sift_core::format::{age, bytes, count, duration_ms, signed_bytes};
use sift_core::junk::{self, Cleanup, Finding, Safety};
use sift_core::kinds::{self, Category};
use sift_core::query::{self, Query};
use sift_core::tree::{flags, Removed};
use sift_core::{scan, store, Kind, NodeId, Progress, ScanMeta, ScanOptions, Tree, ROOT};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;
use std::time::{Duration, Instant};

const PANEL_W: f32 = 440.0;
const ROW_H: f32 = 30.0;
const TALL_ROW_H: f32 = 40.0;
const EDGE: f32 = 5.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Chart {
    Rings,
    Treemap,
    Files,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tab {
    Browse,
    Search,
    Junk,
    Dupes,
    Changes,
}

enum Stage {
    Welcome,
    Scanning { root: PathBuf, progress: Arc<Progress>, started: Instant },
    Loading(PathBuf),
    Ready,
}

#[derive(Clone, Copy, Debug)]
enum Row {
    Child(NodeId),
    Hit(NodeId),
    GroupHead(usize),
    Finding(usize),
    Title(&'static str),
    FolderHead(usize),
    FolderMember(NodeId),
    FileHead(usize),
    FileMember(NodeId),
    FindFiles,
    Change(usize),
    Empty(&'static str),
}

struct Zoom {
    tween: Tween,
    rings: rings::View,
    map: Xform,
}

struct Confirm {
    items: Vec<(NodeId, PathBuf)>,
    bytes: u64,
}

struct Toast {
    text: String,
    undo: Option<Vec<(PathBuf, Removed)>>,
    at: Instant,
}

#[derive(Default)]
struct Analysis {
    kinds: Option<Arc<Vec<(Category, u8)>>>,
    junk: Option<Vec<Finding>>,
    junk_info: Option<JunkInfo>,
    junk_groups: Vec<(junk::Group, u64, usize)>,
    folders: Option<Vec<FolderMatch>>,
    files: Option<Vec<dupes::Group>>,
    files_progress: Option<Arc<dupes::Progress>>,
    /// (when the older scan was made, the changes)
    changes: Option<(i64, Vec<Change>)>,
    no_earlier_scan: bool,
}

pub struct Sift {
    focus: FocusHandle,
    stage: Stage,
    tree: Option<Arc<Tree>>,
    scan_file: Option<PathBuf>,
    /// Bumped whenever the tree changes, so stale background results are dropped.
    version: u64,
    at: NodeId,
    chart: Chart,
    mode: Mode,
    tab: Tab,
    hover: Option<NodeId>,
    selected: Option<NodeId>,
    zoom: Option<Zoom>,
    chart_bounds: Rc<Cell<Bounds<Pixels>>>,
    segs: Rc<Vec<rings::Seg>>,
    segs_key: Option<(NodeId, u64)>,
    cells: Rc<Vec<treemap::Cell>>,
    cells_key: Option<(NodeId, u64, i32, i32)>,
    a: Analysis,
    search: Field,
    searching: bool,
    search_gen: u64,
    found: Option<query::Found>,
    hi: Option<Rc<Highlight>>,
    search_error: Option<String>,
    checked: HashSet<NodeId>,
    confirm: Option<Confirm>,
    toast: Option<Toast>,
    scroll: crate::smooth::Scroller,
    recent: Vec<(PathBuf, ScanMeta)>,
    error: Option<String>,
    /// SIFT_VIEW's at:PATH, applied once a tree is loaded.
    pending_at: Option<PathBuf>,
    /// SIFT_VIEW's hover:PATH: as if the pointer rested on it.
    pending_hover: Option<PathBuf>,
    /// SIFT_VIEW's pick:PATH: selected in the browser.
    pending_pick: Option<PathBuf>,
    /// SIFT_VIEW's play:SECONDS: the picked item starts playing there.
    pending_play: Option<f64>,
    pending_split: bool,
    /// A new tree: the chart opens with a flourish when it's next drawn.
    intro: bool,
    /// The look menu is open.
    look_open: bool,
    pending_marks: Vec<PathBuf>,
    swarm: Rc<RefCell<crate::loader::Swarm>>,
    /// What deleting a node would really free (None while measuring).
    space: std::collections::HashMap<NodeId, Option<sift_core::space::Space>>,
    /// The pointer over the chart, in window coordinates.
    mouse: Option<Point<Pixels>>,
    /// Chart labels and the hover card: Ctrl + / Ctrl − / Ctrl 0.
    label_scale: f32,
    /// Scroll-wheel travel not yet turned into a zoom step.
    wheel: f32,
    /// The file browser's state.
    files: files::Files,
    /// Bumped when things are trashed or put back.
    tree_edits: u64,
    /// The panel beside the file browser (folded away by default: the
    /// browser shows the same contents).
    panel_in_files: bool,
    /// Folders to go back to, and forward to.
    history: (Vec<NodeId>, Vec<NodeId>),
    in_history: bool,
}

fn home() -> PathBuf {
    junk::home_dir().unwrap_or_else(|| PathBuf::from("/"))
}

/// The folder "whole disk" scans.
fn disk_root() -> PathBuf {
    if cfg!(windows) {
        PathBuf::from("C:\\")
    } else if cfg!(target_os = "macos") {
        // Everything writable lives on the Data volume; "/" is the sealed system.
        PathBuf::from("/System/Volumes/Data")
    } else {
        PathBuf::from("/")
    }
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn rect_of(b: Bounds<Pixels>) -> Rect {
    Rect { x: f32::from(b.origin.x), y: f32::from(b.origin.y), w: f32::from(b.size.width), h: f32::from(b.size.height) }
}

impl Sift {
    pub fn new(arg: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window);
        let mut s = Sift {
            focus,
            stage: Stage::Welcome,
            tree: None,
            scan_file: None,
            version: 0,
            at: ROOT,
            chart: Chart::Rings,
            mode: Mode::Folders,
            tab: Tab::Browse,
            hover: None,
            selected: None,
            zoom: None,
            chart_bounds: Rc::new(Cell::new(Bounds::default())),
            segs: Rc::new(Vec::new()),
            segs_key: None,
            cells: Rc::new(Vec::new()),
            cells_key: None,
            a: Analysis::default(),
            search: Field::default(),
            searching: false,
            search_gen: 0,
            found: None,
            hi: None,
            search_error: None,
            checked: HashSet::new(),
            confirm: None,
            toast: None,
            scroll: crate::smooth::Scroller::new(),
            recent: store::list().unwrap_or_default(),
            error: None,
            pending_at: None,
            pending_hover: None,
            pending_pick: None,
            pending_play: None,
            pending_split: false,
            intro: false,
            look_open: false,
            pending_marks: Vec::new(),
            swarm: Rc::new(RefCell::new(crate::loader::Swarm::default())),
            space: Default::default(),
            mouse: None,
            label_scale: 1.0,
            wheel: 0.0,
            files: files::Files::default(),
            tree_edits: 0,
            panel_in_files: false,
            history: (Vec::new(), Vec::new()),
            in_history: false,
        };
        // For screenshots and testing: SIFT_VIEW=treemap,age,junk,search:size>1G
        if let Ok(v) = std::env::var("SIFT_VIEW") {
            for part in v.split(',') {
                match part {
                    "rings" => s.chart = Chart::Rings,
                    "treemap" => s.chart = Chart::Treemap,
                    "files" => s.chart = Chart::Files,
                    "grid" => s.files.panes[0].layout = files::Layout::Grid,
                    "columns" => s.files.panes[0].layout = files::Layout::Columns,
                    "split" => s.pending_split = true,
                    "look" => s.look_open = true,
                    p if p.starts_with("mark:") => s.pending_marks.push(PathBuf::from(&p[5..])),
                    "noinfo" => s.files.info = false,
                    p if p.starts_with("tile:") => s.files.tile = p[5..].parse::<f32>().unwrap_or(156.0).clamp(files::TILE_MIN, files::TILE_MAX),
                    p if p.starts_with("pick:") => s.pending_pick = Some(PathBuf::from(&p[5..])),
                    p if p.starts_with("play:") => s.pending_play = p[5..].parse().ok(),
                    "folders" => s.mode = Mode::Folders,
                    "age" => s.mode = Mode::Age,
                    "kind" => s.mode = Mode::Kind,
                    "junkmode" => s.mode = Mode::Junk,
                    "junk" => s.tab = Tab::Junk,
                    "copies" => s.tab = Tab::Dupes,
                    "changes" => s.tab = Tab::Changes,
                    p if p.starts_with("search:") => {
                        s.search = Field::new(&p[7..]);
                    }
                    p if p.starts_with("at:") => s.pending_at = Some(PathBuf::from(&p[3..])),
                    p if p.starts_with("hover:") => s.pending_hover = Some(PathBuf::from(&p[6..])),
                    p if p.starts_with("scale:") => s.label_scale = p[6..].parse().unwrap_or(1.0),
                    _ => {}
                }
            }
        }
        match arg {
            Some(p) if p.extension().is_some_and(|e| e == store::EXTENSION) => s.open_scan(p, cx),
            Some(p) => s.start_scan(p, cx),
            None => {}
        }
        s
    }

    fn tree(&self) -> &Tree {
        self.tree.as_deref().expect("a tree")
    }

    // ── scanning and loading ─────────────────────────────────────────────

    fn start_scan(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        let progress = Arc::new(Progress::default());
        self.swarm.borrow_mut().reset();
        self.stage = Stage::Scanning { root: root.clone(), progress: progress.clone(), started: Instant::now() };
        self.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let p = progress.clone();
            let r = root.clone();
            let result = cx
                .background_executor()
                .spawn(async move { scan(&r, &ScanOptions::default(), &p) })
                .await;
            // SIFT_HOLD=seconds: stay on the scanning screen, for looking at it.
            if let Some(hold) = std::env::var("SIFT_HOLD").ok().and_then(|v| v.parse::<u64>().ok()) {
                cx.background_executor().timer(Duration::from_secs(hold)).await;
            }
            this.update(cx, |s, cx| {
                if progress.cancel.load(Relaxed) {
                    s.stage = if s.tree.is_some() { Stage::Ready } else { Stage::Welcome };
                    cx.notify();
                    return;
                }
                match result {
                    Ok(tree) => {
                        let tree = Arc::new(tree);
                        s.set_tree(tree.clone(), None, cx);
                        // Keep it, quietly.
                        cx.spawn(async move |this, cx| {
                            let saved = cx.background_executor().spawn(async move { store::save_auto(&tree) }).await;
                            this.update(cx, |s, cx| {
                                if let Ok(p) = saved {
                                    s.scan_file = Some(p);
                                    s.recent = store::list().unwrap_or_default();
                                    s.load_changes(cx);
                                }
                            })
                            .ok();
                        })
                        .detach();
                    }
                    Err(e) => {
                        s.error = Some(format!("Couldn't scan {}: {e}", root.display()));
                        s.stage = if s.tree.is_some() { Stage::Ready } else { Stage::Welcome };
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    fn open_scan(&mut self, file: PathBuf, cx: &mut Context<Self>) {
        self.stage = Stage::Loading(file.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let f = file.clone();
            let loaded = cx.background_executor().spawn(async move { store::load(&f) }).await;
            this.update(cx, |s, cx| match loaded {
                Ok(t) => {
                    s.set_tree(Arc::new(t), Some(file), cx);
                    s.load_changes(cx);
                }
                Err(e) => {
                    s.error = Some(format!("Couldn't open that scan: {e}"));
                    s.stage = Stage::Welcome;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn set_tree(&mut self, tree: Arc<Tree>, file: Option<PathBuf>, cx: &mut Context<Self>) {
        self.tree = Some(tree);
        self.scan_file = file;
        self.version += 1;
        self.intro = true;
        self.at = ROOT;
        self.hover = None;
        self.selected = None;
        self.zoom = None;
        self.a = Analysis::default();
        self.found = None;
        self.hi = None;
        self.checked.clear();
        self.space.clear();
        self.files.reset();
        self.history = (Vec::new(), Vec::new());
        self.stage = Stage::Ready;
        if self.tab == Tab::Search && self.search.text.is_empty() {
            self.tab = Tab::Browse;
        }
        self.analyse(cx);
        if !self.search.text.is_empty() {
            self.run_search(cx);
        }
        if std::mem::take(&mut self.pending_split) {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_millis(2600)).await;
                this.update(cx, |s, cx| s.toggle_split(cx)).ok();
            })
            .detach();
        }
        if let Some(p) = self.pending_pick.take() {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_millis(2500)).await;
                this.update(cx, |s, cx| {
                    if let Some(id) = s.tree.as_ref().and_then(|t| t.find(&p)) {
                        s.pick(0, id, cx);
                    }
                    for m in std::mem::take(&mut s.pending_marks) {
                        if let Some(id) = s.tree.as_ref().and_then(|t| t.find(&m)) {
                            s.files.panes[0].marked.insert(id);
                        }
                    }
                })
                .ok();
                cx.background_executor().timer(Duration::from_millis(2000)).await;
                this.update(cx, |s, cx| {
                    if let (Some(at), Some(id)) = (s.pending_play, s.selected) {
                        s.start_play_for_test(id, at, cx);
                    }
                })
                .ok();
            })
            .detach();
        }
        if let Some(p) = self.pending_hover.take() {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_millis(3200)).await;
                this.update(cx, |s, cx| {
                    let Some(id) = s.tree.as_ref().and_then(|t| t.find(&p)) else { return };
                    let b = s.chart_bounds.get();
                    let at = match s.chart {
                        Chart::Rings => s.segs.iter().find(|g| g.id == id).map(|g| {
                            let geo = rings::Geo::new(b, &s.segs);
                            let (r0, r1) = geo.radii(g.depth as f32);
                            let a = (g.a0 + g.a1) / 2.0 - std::f32::consts::FRAC_PI_2;
                            ((r0 + r1) / 2.0 * a.cos() + geo.cx, (r0 + r1) / 2.0 * a.sin() + geo.cy)
                        }),
                        Chart::Treemap => s.cells.iter().find(|c| c.id == id).map(|c| (c.r.x + c.r.w / 2.0, c.r.y + c.r.h / 2.0)),
                        Chart::Files => None,
                    };
                    if let Some((x, y)) = at {
                        s.hover = Some(id);
                        s.mouse = Some(gpui::point(px(x), px(y)));
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
        if let Some(p) = self.pending_at.take() {
            // Let the chart get its size first, then zoom, as a click would.
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_millis(1500)).await;
                this.update(cx, |s, cx| {
                    if let Some(id) = s.tree.as_ref().and_then(|t| t.find(&p)) {
                        s.go(id, cx);
                    }
                })
                .ok();
            })
            .detach();
        }
        cx.notify();
    }

    /// Everything that can be worked out from the tree, in the background.
    fn analyse(&mut self, cx: &mut Context<Self>) {
        let tree = self.tree.clone().unwrap();
        let version = self.version;
        let t = tree.clone();
        cx.spawn(async move |this, cx| {
            let kinds = cx.background_executor().spawn(async move { kinds::dominant(&t) }).await;
            this.update(cx, |s, cx| {
                if s.version == version {
                    s.a.kinds = Some(Arc::new(kinds));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();

        let t = tree.clone();
        cx.spawn(async move |this, cx| {
            let (found, info) = cx
                .background_executor()
                .spawn({
                    let t = t.clone();
                    async move {
                        let found = junk::find(&t, &junk::Options::new(now()));
                        let info = junk_info(&t, &found);
                        (found, info)
                    }
                })
                .await;
            let skip: HashSet<NodeId> = found.iter().map(|f| f.node).collect();
            this.update(cx, |s, cx| {
                if s.version == version {
                    s.a.junk_groups = junk::by_group(&found);
                    s.a.junk = Some(found);
                    s.a.junk_info = Some(info);
                    cx.notify();
                }
            })
            .ok();
            let folders = cx.background_executor().spawn(async move { dupes::folders(&t, 20_000_000, &skip) }).await;
            this.update(cx, |s, cx| {
                if s.version == version {
                    s.a.folders = Some(folders);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Compare with the previous scan of the same folder.
    fn load_changes(&mut self, cx: &mut Context<Self>) {
        let Some(tree) = self.tree.clone() else { return };
        let version = self.version;
        let me = self.scan_file.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let root = tree.meta.root_path();
                    let older = store::list()
                        .ok()?
                        .into_iter()
                        .find(|(p, m)| m.root_path() == root && m.scanned_at < tree.meta.scanned_at && Some(p) != me.as_ref())?;
                    let old = store::load(&older.0).ok()?;
                    Some((old.meta.scanned_at, diff::diff(&old, &tree, 5_000_000, 12)))
                })
                .await;
            this.update(cx, |s, cx| {
                if s.version == version {
                    s.a.no_earlier_scan = result.is_none();
                    s.a.changes = result;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn find_identical_files(&mut self, cx: &mut Context<Self>) {
        let Some(tree) = self.tree.clone() else { return };
        let progress = Arc::new(dupes::Progress::default());
        self.a.files_progress = Some(progress.clone());
        let version = self.version;
        cx.spawn(async move |this, cx| {
            let p = progress.clone();
            let task = cx.background_executor().spawn(async move { dupes::files(&tree, 1_000_000, &p) });
            // Redraw the progress now and then until it's done.
            loop {
                cx.background_executor().timer(Duration::from_millis(150)).await;
                let busy = progress.stage.load(Relaxed) < 3 && !progress.cancel.load(Relaxed);
                if this.update(cx, |_, cx| cx.notify()).is_err() || !busy {
                    break;
                }
            }
            let groups = task.await;
            this.update(cx, |s, cx| {
                if s.version == version && !progress.cancel.load(Relaxed) {
                    s.a.files = Some(groups);
                }
                s.a.files_progress = None;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // ── search ──────────────────────────────────────────────────────────

    fn run_search(&mut self, cx: &mut Context<Self>) {
        self.search_gen += 1;
        let sgen = self.search_gen;
        let text = self.search.text.clone();
        if text.trim().is_empty() {
            self.found = None;
            self.hi = None;
            self.search_error = None;
            cx.notify();
            return;
        }
        let q = match Query::parse(&text) {
            Ok(q) => q,
            Err(e) => {
                self.search_error = Some(e);
                cx.notify();
                return;
            }
        };
        self.search_error = None;
        self.tab = Tab::Search;
        let Some(tree) = self.tree.clone() else { return };
        let junk: HashSet<NodeId> = self.a.junk.iter().flatten().map(|f| f.node).collect();
        let dupes: HashSet<NodeId> =
            self.a.files.iter().flatten().flat_map(|g| g.files.iter().copied()).collect();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(120)).await;
            if this.update(cx, |s, _| s.search_gen != sgen).unwrap_or(true) {
                return;
            }
            let (found, hi) = cx
                .background_executor()
                .spawn(async move {
                    let qcx = query::Context { now: now(), junk: Some(&junk), dupes: Some(&dupes) };
                    let found = query::search(&tree, &q, &qcx, 2000);
                    let hi = (found.count <= 400_000).then(|| {
                        let mut around = HashSet::new();
                        for &id in &found.all {
                            for a in tree.ancestors(id) {
                                if !around.insert(a) {
                                    break;
                                }
                            }
                        }
                        Highlight { hits: found.all.clone(), around }
                    });
                    (found, hi)
                })
                .await;
            this.update(cx, |s, cx| {
                if s.search_gen == sgen {
                    s.found = Some(found);
                    s.hi = hi.map(Rc::new);
                    s.scroll.to_top();
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn clear_search(&mut self, cx: &mut Context<Self>) {
        self.search = Field::default();
        self.searching = false;
        self.found = None;
        self.hi = None;
        self.search_error = None;
        if self.tab == Tab::Search {
            self.tab = Tab::Browse;
        }
        cx.notify();
    }

    // ── navigation ──────────────────────────────────────────────────────

    fn ensure_layouts(&mut self) {
        let Some(tree) = self.tree.clone() else { return };
        if self.segs_key != Some((self.at, self.version)) {
            self.segs = Rc::new(rings::layout(&tree, self.at));
            self.segs_key = Some((self.at, self.version));
        }
        let b = self.chart_bounds.get();
        let (w, h) = (f32::from(b.size.width) as i32, f32::from(b.size.height) as i32);
        if self.cells_key != Some((self.at, self.version, w, h)) {
            self.cells = Rc::new(treemap::layout(&tree, self.at, map_area(b), 5));
            self.cells_key = Some((self.at, self.version, w, h));
        }
    }

    /// Move the chart to `to`, animating when it's a step in or out.
    fn go(&mut self, to: NodeId, cx: &mut Context<Self>) {
        let Some(tree) = self.tree.clone() else { return };
        let to = if tree.node(to).is_dir() { to } else { tree.node(to).parent };
        if to == self.at || to == sift_core::tree::NO_NODE {
            return;
        }
        if !self.in_history {
            self.history.0.push(self.at);
            if self.history.0.len() > 200 {
                self.history.0.remove(0);
            }
            self.history.1.clear();
        }
        self.ensure_layouts();
        let full = map_area(self.chart_bounds.get());
        let from = self.at;
        let mut zoom = None;
        if tree.is_ancestor(from, to) {
            // In: the clicked folder grows out of where it is.
            let ring = self.segs.iter().find(|s| s.id == to).map(|s| rings::View {
                a: s.a0,
                b: ((s.a1 - s.a0) / std::f32::consts::TAU).max(1e-4),
                shift: s.depth as f32,
            });
            let map = self.cells.iter().find(|c| c.id == to).map(|c| Xform::onto(full, c.r));
            if let (Some(r), Some(m)) = (ring.or(Some(rings::View::IDENTITY)), map.or(Some(Xform::IDENTITY))) {
                zoom = Some(Zoom { tween: Tween::new(520), rings: r, map: m });
            }
            self.at = to;
        } else if tree.is_ancestor(to, from) {
            // Out: the folder we were in shrinks back into its place.
            self.at = to;
            self.ensure_layouts();
            let ring = self.segs.iter().find(|s| s.id == from).map(|s| {
                let b = std::f32::consts::TAU / (s.a1 - s.a0).max(1e-4);
                rings::View { a: -s.a0 * b, b, shift: -(s.depth as f32) }
            });
            let map = self.cells.iter().find(|c| c.id == from).map(|c| Xform::onto(c.r, full));
            zoom = Some(Zoom {
                tween: Tween::new(480),
                rings: ring.unwrap_or(rings::View::IDENTITY),
                map: map.unwrap_or(Xform::IDENTITY),
            });
        } else {
            self.at = to;
        }
        self.zoom = zoom;
        self.hover = None;
        if self.tab == Tab::Browse {
            self.scroll.to_top();
        }
        cx.notify();
    }

    fn up(&mut self, cx: &mut Context<Self>) {
        if let Some(t) = &self.tree {
            let p = t.node(self.at).parent;
            if p != sift_core::tree::NO_NODE {
                self.go(p, cx);
            }
        }
    }

    /// Show a node: its folder in the chart, it highlighted.
    fn reveal_in_chart(&mut self, id: NodeId, cx: &mut Context<Self>) {
        let Some(tree) = self.tree.clone() else { return };
        let parent = tree.node(id).parent;
        let target = if parent == sift_core::tree::NO_NODE { ROOT } else { parent };
        self.go(target, cx);
        self.selected = Some(id);
        cx.notify();
    }

    // ── chart pointer ───────────────────────────────────────────────────

    fn chart_hit(&self, pos: Point<Pixels>) -> Option<rings::Hit> {
        let (x, y) = (f32::from(pos.x), f32::from(pos.y));
        match self.chart {
            Chart::Rings => rings::hit(&rings::Geo::new(self.chart_bounds.get(), &self.segs), &self.segs, x, y),
            Chart::Treemap => treemap::hit(&self.cells, x, y).map(rings::Hit::Seg),
            Chart::Files => None,
        }
    }

    fn on_chart_move(&mut self, ev: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.mouse = Some(ev.position);
        if self.zoom.is_some() {
            return;
        }
        if self.hover.is_some() {
            cx.notify(); // the card follows the pointer
        }
        let h = match self.chart_hit(ev.position) {
            Some(rings::Hit::Seg(id)) => Some(id),
            _ => None,
        };
        if h != self.hover {
            self.hover = h;
            cx.notify();
        }
    }

    fn on_chart_down(&mut self, ev: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if ev.button == MouseButton::Right {
            self.up(cx);
            return;
        }
        match self.chart_hit(ev.position) {
            Some(rings::Hit::Center) => self.up(cx),
            Some(rings::Hit::Seg(id)) => {
                if self.tree().node(id).is_dir() && self.tree().node(id).child_count > 0 {
                    self.go(id, cx);
                } else {
                    self.selected = Some(id);
                    cx.notify();
                }
            }
            None => {}
        }
    }

    /// The wheel zooms like a map: up goes one level toward the pointer,
    /// down goes one level out.
    fn on_chart_wheel(&mut self, ev: &gpui::ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        let dy = f32::from(ev.delta.pixel_delta(px(40.0)).y);
        if self.zoom.is_some() {
            self.wheel = 0.0;
            return;
        }
        self.wheel += dy;
        if self.wheel.abs() < 40.0 {
            return;
        }
        let inward = self.wheel > 0.0;
        self.wheel = 0.0;
        if !inward {
            self.up(cx);
            return;
        }
        let Some(rings::Hit::Seg(id)) = self.chart_hit(ev.position) else { return };
        let t = self.tree.clone().unwrap();
        // The ancestor of `id` just below the folder in focus.
        let step = std::iter::once(id).chain(t.ancestors(id)).find(|&a| t.node(a).parent == self.at);
        if let Some(step) = step
            && t.node(step).is_dir()
            && t.node(step).child_count > 0
        {
            self.go(step, cx);
        }
    }

    // ── cleaning ────────────────────────────────────────────────────────

    fn ask_trash(&mut self, ids: Vec<NodeId>, cx: &mut Context<Self>) {
        if clean::read_only() || ids.is_empty() {
            return;
        }
        let t = self.tree();
        let mut ids = ids;
        ids.sort_unstable();
        ids.dedup();
        // Nothing inside something already chosen.
        let set: HashSet<NodeId> = ids.iter().copied().collect();
        ids.retain(|&id| !t.ancestors(id).any(|a| set.contains(&a)) && !t.node(id).has(flags::REMOVED));
        let bytes = ids.iter().map(|&id| t.node(id).size()).sum();
        let items = ids.into_iter().map(|id| (id, t.path(id))).collect();
        self.confirm = Some(Confirm { items, bytes });
        cx.notify();
    }

    fn do_trash(&mut self, cx: &mut Context<Self>) {
        let Some(c) = self.confirm.take() else { return };
        let paths: Vec<PathBuf> = c.items.iter().map(|x| x.1.clone()).collect();
        let version = self.version;
        cx.spawn(async move |this, cx| {
            let p = paths.clone();
            let result = cx.background_executor().spawn(async move { clean::trash(&p) }).await;
            this.update(cx, |s, cx| {
                match result {
                    Ok(()) if s.version == version => {
                        let tree = Arc::make_mut(s.tree.as_mut().unwrap());
                        let mut undo = Vec::new();
                        for (id, path) in &c.items {
                            if let Some(r) = tree.remove(*id) {
                                undo.push((path.clone(), r));
                            }
                        }
                        s.after_tree_change();
                        let n = c.items.len();
                        s.toast = Some(Toast {
                            text: format!(
                                "Moved {} {} ({}) to the Trash",
                                n,
                                if n == 1 { "item" } else { "items" },
                                bytes(c.bytes)
                            ),
                            undo: Some(undo),
                            at: Instant::now(),
                        });
                        s.checked.clear();
                    }
                    Ok(()) => {}
                    Err(e) => {
                        s.toast = Some(Toast { text: format!("Couldn't move to the Trash: {e}"), undo: None, at: Instant::now() })
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn do_undo(&mut self, cx: &mut Context<Self>) {
        let Some(undo) = self.toast.as_mut().and_then(|t| t.undo.take()) else { return };
        let version = self.version;
        cx.spawn(async move |this, cx| {
            let paths: Vec<PathBuf> = undo.iter().map(|x| x.0.clone()).collect();
            let result = cx.background_executor().spawn(async move { clean::undo(&paths) }).await;
            this.update(cx, |s, cx| {
                match result {
                    Ok(n) if s.version == version => {
                        let tree = Arc::make_mut(s.tree.as_mut().unwrap());
                        for (_, r) in &undo {
                            tree.restore(*r);
                        }
                        s.after_tree_change();
                        s.toast = Some(Toast { text: format!("Put back {n} from the Trash"), undo: None, at: Instant::now() });
                    }
                    Ok(_) => {}
                    Err(e) => s.toast = Some(Toast { text: e, undo: None, at: Instant::now() }),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Sizes changed: redo layouts and the junk colouring (cheap), keep the rest.
    fn after_tree_change(&mut self) {
        self.tree_edits += 1;
        self.segs_key = None;
        self.cells_key = None;
        let tree = self.tree.clone().unwrap();
        if let Some(found) = &mut self.a.junk {
            for f in found.iter_mut() {
                f.bytes = tree.node(f.node).size();
            }
            found.retain(|f| f.bytes > 0);
            self.a.junk_info = Some(junk_info(&tree, found));
            self.a.junk_groups = junk::by_group(found);
        }
        let gone = |id: NodeId| tree.node(id).has(flags::REMOVED) || tree.ancestors(id).any(|a| tree.node(a).has(flags::REMOVED));
        if let Some(f) = &mut self.a.folders {
            for m in f.iter_mut() {
                m.folders.retain(|&id| !gone(id));
            }
            f.retain(|m| m.folders.len() > 1);
        }
        if let Some(g) = &mut self.a.files {
            for m in g.iter_mut() {
                m.files.retain(|&id| !gone(id));
            }
            g.retain(|m| m.files.len() > 1);
        }
        if let Some(found) = &mut self.found {
            found.hits.retain(|&id| !gone(id));
        }
    }

    // ── keys ────────────────────────────────────────────────────────────

    fn on_key(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let ks = &ev.keystroke;
        if self.look_open && ks.key == "escape" {
            self.look_open = false;
            cx.notify();
            return;
        }
        if self.confirm.is_some() {
            match ks.key.as_str() {
                "escape" => self.confirm = None,
                "enter" => self.do_trash(cx),
                _ => {}
            }
            cx.notify();
            return;
        }
        let ctrl = ks.modifiers.control || ks.modifiers.platform;
        if self.chart == Chart::Files && !self.searching && self.files_key(ks, cx) {
            return;
        }
        if ctrl && matches!(ks.key.as_str(), "=" | "+" | "-" | "0") {
            self.label_scale = match ks.key.as_str() {
                "-" => (self.label_scale - 0.15).max(0.8),
                "0" => 1.0,
                _ => (self.label_scale + 0.15).min(2.0),
            };
            cx.notify();
            return;
        }
        if ctrl && ks.key == "f" || (!self.searching && ks.key == "/") {
            // Again, or with words already there: select them, to type over.
            self.search.select_all();
            self.searching = true;
            cx.notify();
            return;
        }
        if self.searching {
            let paste = || cx.read_from_clipboard().and_then(|c| c.text());
            match self.search.key(ks, paste) {
                Outcome::Edited => self.run_search(cx),
                Outcome::Moved => {}
                Outcome::Copy(text, cut) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    if cut {
                        self.run_search(cx);
                    }
                }
                Outcome::Escape => {
                    if self.search.text.is_empty() {
                        self.searching = false;
                    } else {
                        self.clear_search(cx);
                    }
                }
                Outcome::Enter | Outcome::Tab(_) => self.searching = false,
                Outcome::Ignored => {}
            }
            cx.notify();
            return;
        }
        let m = &ks.modifiers;
        let mac = cfg!(target_os = "macos");
        match ks.key.as_str() {
            // Back / forward / up, as in file managers and browsers.
            "left" if m.alt && !mac || m.platform && mac => self.back(cx),
            "[" if m.platform => self.back(cx),
            "right" if m.alt && !mac || m.platform && mac => self.forward(cx),
            "]" if m.platform => self.forward(cx),
            "up" if m.alt || m.platform => self.up(cx),
            "browserback" => self.back(cx),
            "browserforward" => self.forward(cx),
            "f5" => {
                let root = self.tree().meta.root_path();
                self.start_scan(root, cx);
            }
            "r" if ctrl => {
                let root = self.tree().meta.root_path();
                self.start_scan(root, cx);
            }
            "o" if ctrl => self.choose_folder(cx),
            "c" if ctrl => {
                let id = self.selected.unwrap_or(self.at);
                let path = self.tree().path(id).display().to_string();
                self.copy(path, "path", cx);
            }
            "delete" => {
                if let Some(id) = self.selected {
                    self.ask_trash(vec![id], cx);
                }
            }
            "enter" => {
                if let Some(id) = self.selected {
                    if self.tree().node(id).is_dir() {
                        self.go(id, cx);
                    } else {
                        cx.open_with_system(&self.tree().path(id));
                    }
                }
            }
            "escape" if self.shown_file().is_some() => {
                self.selected = None;
                cx.notify();
            }
            "backspace" | "escape" => {
                if ks.key == "escape" && self.found.is_some() {
                    self.clear_search(cx);
                } else {
                    self.up(cx);
                }
            }
            "t" => {
                self.chart = match self.chart {
                    Chart::Rings => Chart::Treemap,
                    Chart::Treemap => Chart::Files,
                    Chart::Files => Chart::Rings,
                };
                cx.notify();
            }
            "1" | "2" | "3" | "4" => {
                self.mode = Mode::ALL[ks.key.parse::<usize>().unwrap() - 1];
                cx.notify();
            }
            "home" => self.go(ROOT, cx),
            _ => {}
        }
    }

    fn choose_folder(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Scan".into()) });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(p) = paths.into_iter().next()
            {
                this.update(cx, |s, cx| s.start_scan(p, cx)).ok();
            }
        })
        .detach();
    }

    /// Back and forward through the folders visited, as in a browser.
    fn back(&mut self, cx: &mut Context<Self>) {
        while let Some(to) = self.history.0.pop() {
            if self.tree.as_ref().is_some_and(|t| !t.node(to).has(flags::REMOVED)) {
                self.history.1.push(self.at);
                self.in_history = true;
                self.go(to, cx);
                self.in_history = false;
                return;
            }
        }
    }

    fn forward(&mut self, cx: &mut Context<Self>) {
        if let Some(to) = self.history.1.pop() {
            self.history.0.push(self.at);
            self.in_history = true;
            self.go(to, cx);
            self.in_history = false;
        }
    }

    fn measure_space(&mut self, id: NodeId, cx: &mut Context<Self>) {
        if self.space.contains_key(&id) {
            return;
        }
        let path = self.tree().path(id);
        let version = self.version;
        self.space.insert(id, None);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_executor()
                .spawn(async move { sift_core::space::measure(&path, &sift_core::space::Progress::default()) })
                .await;
            this.update(cx, |s, cx| {
                if s.version == version {
                    match r {
                        Ok(sp) => {
                            s.space.insert(id, Some(sp));
                        }
                        Err(_) => {
                            s.space.remove(&id);
                        }
                    }
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn copy(&mut self, text: String, what: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.toast = Some(Toast { text: format!("Copied {what}"), undo: None, at: Instant::now() });
        cx.notify();
    }
}

fn map_area(b: Bounds<Pixels>) -> Rect {
    let r = rect_of(b);
    Rect { x: r.x + 6.0, y: r.y + 6.0, w: (r.w - 12.0).max(10.0), h: (r.h - 12.0).max(10.0) }
}

fn junk_info(t: &Tree, found: &[Finding]) -> JunkInfo {
    JunkInfo {
        bytes: junk::junk_bytes(t, found),
        safety: found.iter().map(|f| (f.node, f.safety())).collect(),
    }
}

// ── small widgets ───────────────────────────────────────────────────────

fn pill(id: impl Into<gpui::ElementId>, label: impl Into<SharedString>, on: bool) -> Stateful<Div> {
    div()
        .id(id)
        .px(px(9.0))
        .py(px(4.0))
        .rounded(px(7.0))
        .cursor_pointer()
        .text_size(px(12.5))
        .when(on, |d| d.bg(theme::accent_dim()).text_color(theme::text()))
        .when(!on, |d| d.text_color(theme::muted()).hover(|s| s.bg(theme::hover()).text_color(theme::text())))
        .child(label.into())
}

fn button(id: impl Into<gpui::ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id)
        .px(px(12.0))
        .py(px(6.0))
        .rounded(px(8.0))
        .bg(theme::raised())
        .border_1()
        .border_color(theme::line())
        .cursor_pointer()
        .text_size(px(12.5))
        .hover(|s| s.bg(theme::hover()))
        .child(label.into())
}

fn primary(id: impl Into<gpui::ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id)
        .px(px(14.0))
        .py(px(7.0))
        .rounded(px(8.0))
        .bg(theme::accent())
        .text_color(hsla(0.0, 0.0, 0.08, 1.0))
        .font_weight(FontWeight::SEMIBOLD)
        .cursor_pointer()
        .text_size(px(12.5))
        .hover(|s| s.opacity(0.88))
        .child(label.into())
}

fn mini(id: impl Into<gpui::ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id)
        .px(px(7.0))
        .py(px(2.0))
        .rounded(px(5.0))
        .text_size(px(11.5))
        .text_color(theme::muted())
        .cursor_pointer()
        .hover(|s| s.bg(theme::raised()).text_color(theme::text()))
        .child(label.into())
}

fn swatch(c: Hsla) -> Div {
    div().flex_none().size(px(9.0)).rounded(px(3.0)).bg(c)
}

fn bar(frac: f32, c: Hsla, w: f32) -> Div {
    div()
        .flex_none()
        .w(px(w))
        .h(px(5.0))
        .rounded(px(3.0))
        .bg(theme::raised())
        .child(div().h_full().rounded(px(3.0)).bg(c).w(px((frac.clamp(0.0, 1.0) * w).max(if frac > 0.0 { 2.0 } else { 0.0 }))))
}

fn resize_edge(pos: Point<Pixels>, size: Size<Pixels>) -> Option<ResizeEdge> {
    let (x, y, w, h) = (f32::from(pos.x), f32::from(pos.y), f32::from(size.width), f32::from(size.height));
    let (l, r, t, b) = (x < EDGE, x > w - EDGE, y < EDGE, y > h - EDGE);
    Some(match (l, r, t, b) {
        (true, _, true, _) => ResizeEdge::TopLeft,
        (_, true, true, _) => ResizeEdge::TopRight,
        (true, _, _, true) => ResizeEdge::BottomLeft,
        (_, true, _, true) => ResizeEdge::BottomRight,
        (_, _, true, _) => ResizeEdge::Top,
        (_, _, _, true) => ResizeEdge::Bottom,
        (true, _, _, _) => ResizeEdge::Left,
        (_, true, _, _) => ResizeEdge::Right,
        _ => return None,
    })
}

// ── rendering ───────────────────────────────────────────────────────────

impl Render for Sift {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(z) = &self.zoom
            && z.tween.done()
        {
            self.zoom = None;
        }
        if self.zoom.is_some() || matches!(self.stage, Stage::Scanning { .. } | Stage::Loading(_)) {
            window.request_animation_frame();
        }
        if self.toast.as_ref().is_some_and(|t| t.at.elapsed() > Duration::from_secs(if t.undo.is_some() { 12 } else { 4 })) {
            self.toast = None;
        }
        if self.toast.is_some() {
            // Check again in a moment so it fades away by itself.
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_millis(500)).await;
                this.update(cx, |_, cx| cx.notify()).ok();
            })
            .detach();
        }

        if self.tree.is_some() && matches!(self.stage, Stage::Ready) {
            let shown = self.shown_file();
            if self.files.playing_id().is_some_and(|p| Some(p) != shown) {
                self.stop_playing();
            }
            if let Some(id) = shown {
                self.load_preview(id, cx);
            }
        }
        let deco = window.window_decorations();
        let body: AnyElement = match &self.stage {
            Stage::Welcome => self.render_welcome(cx).into_any_element(),
            Stage::Scanning { .. } | Stage::Loading(_) => self.render_busy(cx).into_any_element(),
            Stage::Ready => self.render_main(window, cx).into_any_element(),
        };

        let client = matches!(deco, Decorations::Client { .. }) && !window.is_maximized();
        let mut root = div()
            .id("sift")
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(theme::bg())
            .text_color(theme::text())
            .font_family(theme::FONT)
            .text_size(px(13.0))
            .on_key_down(cx.listener(Self::on_key))
            .on_mouse_down(MouseButton::Navigate(gpui::NavigationDirection::Back), cx.listener(|s, _, _, cx| s.back(cx)))
            .on_mouse_down(MouseButton::Navigate(gpui::NavigationDirection::Forward), cx.listener(|s, _, _, cx| s.forward(cx)))
            .child(self.render_topbar(deco, window, cx))
            .child(div().flex_1().min_h(px(0.0)).child(body));

        if client {
            root = root
                .child(
                    canvas(
                        |_, window, _| {
                            window.insert_hitbox(
                                Bounds::new(Point::default(), window.window_bounds().get_bounds().size),
                                gpui::HitboxBehavior::Normal,
                            )
                        },
                        |_, hitbox, window, _| {
                            let size = window.window_bounds().get_bounds().size;
                            if let Some(edge) = resize_edge(window.mouse_position(), size) {
                                window.set_cursor_style(
                                    match edge {
                                        ResizeEdge::Top | ResizeEdge::Bottom => CursorStyle::ResizeUpDown,
                                        ResizeEdge::Left | ResizeEdge::Right => CursorStyle::ResizeLeftRight,
                                        ResizeEdge::TopLeft | ResizeEdge::BottomRight => CursorStyle::ResizeUpLeftDownRight,
                                        ResizeEdge::TopRight | ResizeEdge::BottomLeft => CursorStyle::ResizeUpRightDownLeft,
                                    },
                                    &hitbox,
                                );
                            }
                        },
                    )
                    .absolute()
                    .size_full(),
                )
                .on_mouse_move(|_, window, _| window.refresh())
                .on_mouse_down(MouseButton::Left, |ev, window, cx| {
                    let size = window.window_bounds().get_bounds().size;
                    if let Some(edge) = resize_edge(ev.position, size) {
                        window.start_window_resize(edge);
                        cx.stop_propagation();
                    }
                })
                .border_1()
                .border_color(theme::line());
        }

        root.children(self.render_look(cx)).children(self.render_confirm(cx)).children(self.render_toast(cx))
    }
}

impl Sift {
    fn render_topbar(&mut self, deco: Decorations, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ready = matches!(self.stage, Stage::Ready);
        let client = matches!(deco, Decorations::Client { .. });
        let mac = cfg!(target_os = "macos");
        let drag = |id: &'static str| {
            div()
                .id(id)
                .h_full()
                .on_mouse_down(MouseButton::Left, |ev, window, _| {
                    if ev.click_count == 2 {
                        window.zoom_window();
                    } else {
                        window.start_window_move();
                    }
                })
        };

        let (before, chosen, after) = self.search.parts();
        let searching = self.searching;
        let search_box = div()
            .id("search")
            .flex()
            .items_center()
            .gap(px(8.0))
            .w(px(360.0))
            .h(px(30.0))
            .px(px(10.0))
            .rounded(px(8.0))
            .bg(if searching { theme::raised() } else { theme::panel() })
            .border_1()
            .border_color(if self.search_error.is_some() {
                theme::danger()
            } else if searching {
                theme::accent()
            } else {
                theme::line()
            })
            .cursor(CursorStyle::IBeam)
            .on_click(cx.listener(|s, _, _, cx| {
                s.searching = true;
                cx.notify();
            }))
            .child(div().text_color(theme::faint()).child("⌕"))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .when(self.search.text.is_empty() && !searching, |d| {
                        d.text_color(theme::faint()).child("Search  ·  size>1G  age>1y  kind:video  junk")
                    })
                    .when(!self.search.text.is_empty() || searching, |d| {
                        d.child(before)
                            .when(searching && chosen.is_empty(), |d| d.child(div().w(px(1.5)).h(px(16.0)).bg(theme::accent())))
                            .when(!chosen.is_empty(), |d| {
                                d.child(div().bg(if searching { theme::accent_dim() } else { theme::hover() }).rounded(px(2.0)).child(chosen))
                            })
                            .child(after)
                    }),
            )
            .when(!self.search.text.is_empty(), |d| {
                d.child(mini("clear-search", "✕").on_click(cx.listener(|s, _, _, cx| s.clear_search(cx))))
            });

        let mut bar = div()
            .flex_none()
            .h(px(46.0))
            .w_full()
            .flex()
            .items_center()
            .gap(px(10.0))
            .pl(px(if mac { 80.0 } else { 14.0 }))
            .pr(px(8.0))
            .bg(theme::panel())
            .border_b_1()
            .border_color(theme::line())
            .child(
                drag("logo")
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .child(div().size(px(14.0)).rounded(px(7.0)).bg(gpui::linear_gradient(
                        135.0,
                        gpui::linear_color_stop(theme::accent(), 0.0),
                        gpui::linear_color_stop(hsla(190.0 / 360.0, 0.8, 0.6, 1.0), 1.0),
                    )))
                    .child(div().font_weight(FontWeight::BOLD).text_size(px(15.0)).child("sift")),
            )
            .child(
                div()
                    .flex()
                    .gap(px(4.0))
                    .child(pill("scan-home", "Home", false).on_click(cx.listener(|s, _, _, cx| s.start_scan(home(), cx))))
                    .child(pill("scan-disk", "Whole disk", false).on_click(cx.listener(|s, _, _, cx| s.start_scan(disk_root(), cx))))
                    .child(pill("scan-folder", "Folder…", false).on_click(cx.listener(|s, _, _, cx| s.choose_folder(cx))))
                    .when(ready, |d| {
                        d.child(pill("rescan", "Rescan", false).on_click(cx.listener(|s, _, _, cx| {
                            let root = s.tree().meta.root_path();
                            s.start_scan(root, cx)
                        })))
                    }),
            )
            .child(drag("drag-1").flex_1())
            .when(ready, |d| d.child(search_box))
            .child(drag("drag-2").flex_1())
            .when(ready, |d| {
                d.child(
                    div()
                        .flex()
                        .gap(px(2.0))
                        .p(px(2.0))
                        .rounded(px(9.0))
                        .bg(theme::bg())
                        .child(pill("chart-rings", "Rings", self.chart == Chart::Rings).on_click(cx.listener(|s, _, _, cx| {
                            s.chart = Chart::Rings;
                            cx.notify();
                        })))
                        .child(pill("chart-map", "Treemap", self.chart == Chart::Treemap).on_click(cx.listener(|s, _, _, cx| {
                            s.chart = Chart::Treemap;
                            cx.notify();
                        })))
                        .child(pill("chart-files", "Files", self.chart == Chart::Files).on_click(cx.listener(|s, _, _, cx| {
                            s.chart = Chart::Files;
                            cx.notify();
                        }))),
                )
                .child(div().flex().gap(px(2.0)).p(px(2.0)).rounded(px(9.0)).bg(theme::bg()).children(Mode::ALL.iter().map(|&m| {
                    pill(SharedString::from(format!("mode-{}", m.name())), m.name(), self.mode == m).on_click(cx.listener(
                        move |s, _, _, cx| {
                            s.mode = m;
                            cx.notify();
                        },
                    ))
                })))
            });
        bar = bar.child(
            mini("look", "◐  Look")
                .ml(px(6.0))
                .when(self.look_open, |d| d.bg(theme::raised()).text_color(theme::text()))
                .on_click(cx.listener(|s, _, _, cx| {
                    s.look_open = !s.look_open;
                    cx.notify();
                })),
        );
        if client {
            let max = window.is_maximized();
            bar = bar.child(
                div()
                    .flex()
                    .gap(px(2.0))
                    .ml(px(6.0))
                    .child(mini("win-min", "—").on_click(|_, window, _| window.minimize_window()))
                    .child(mini("win-max", if max { "❐" } else { "□" }).on_click(|_, window, _| window.zoom_window()))
                    .child(
                        mini("win-close", "✕")
                            .hover(|s| s.bg(theme::danger()).text_color(theme::text()))
                            .on_click(|_, window, _| window.remove_window()),
                    ),
            );
        }
        bar
    }

    fn render_welcome(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let card = |id: &'static str, title: &'static str, sub: String| {
            div()
                .id(id)
                .w(px(220.0))
                .p(px(18.0))
                .rounded(px(14.0))
                .bg(theme::panel())
                .border_1()
                .border_color(theme::line())
                .cursor_pointer()
                .hover(|s| s.bg(theme::raised()).border_color(theme::accent()))
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(div().text_size(px(16.0)).font_weight(FontWeight::SEMIBOLD).child(title))
                .child(div().text_size(px(12.0)).text_color(theme::muted()).child(sub))
        };
        let recent: Vec<_> = self.recent.iter().take(6).cloned().collect();
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(26.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(6.0))
                    .child(div().text_size(px(30.0)).font_weight(FontWeight::BOLD).child("What's filling your disk?"))
                    .child(
                        div()
                            .text_color(theme::muted())
                            .child("Scan, then explore the rings, search everything, and find what can go."),
                    ),
            )
            .children(self.error.clone().map(|e| div().text_color(theme::danger()).child(e)))
            .child(
                div()
                    .flex()
                    .gap(px(14.0))
                    .child(card("w-home", "Home folder", home().display().to_string()).on_click(cx.listener(|s, _, _, cx| s.start_scan(home(), cx))))
                    .child(card("w-disk", "Whole disk", disk_root().display().to_string()).on_click(cx.listener(|s, _, _, cx| s.start_scan(disk_root(), cx))))
                    .child(card("w-folder", "A folder…", "Choose any folder".into()).on_click(cx.listener(|_, _, _, cx| {
                        let rx = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Scan".into()) });
                        cx.spawn(async move |this, cx| {
                            if let Ok(Ok(Some(paths))) = rx.await
                                && let Some(p) = paths.into_iter().next()
                            {
                                this.update(cx, |s, cx| s.start_scan(p, cx)).ok();
                            }
                        })
                        .detach();
                    }))),
            )
            .when(!recent.is_empty(), |d| {
                d.child(
                    div()
                        .w(px(688.0))
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(div().text_size(px(12.0)).text_color(theme::faint()).mb(px(4.0)).child("OPEN AN EARLIER SCAN (instant)"))
                        .children(recent.into_iter().enumerate().map(|(i, (path, m))| {
                            div()
                                .id(("recent", i))
                                .flex()
                                .items_center()
                                .gap(px(12.0))
                                .px(px(12.0))
                                .py(px(7.0))
                                .rounded(px(8.0))
                                .cursor_pointer()
                                .hover(|s| s.bg(theme::panel()))
                                .on_click(cx.listener(move |s, _, _, cx| s.open_scan(path.clone(), cx)))
                                .child(div().flex_1().truncate().child(m.root_path().display().to_string()))
                                .child(div().w(px(90.0)).text_color(theme::muted()).child(bytes(m.allocated)))
                                .child(div().w(px(130.0)).text_color(theme::faint()).child(format!("{} ago", ago(m.scanned_at))))
                        })),
                )
            })
    }

    fn render_busy(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let (title, progress) = match &self.stage {
            Stage::Scanning { root, progress, .. } => (format!("Scanning {}", root.display()), Some(progress.clone())),
            Stage::Loading(p) => (format!("Opening {}", p.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default()), None),
            _ => (String::new(), None),
        };
        let (items, size, secs) = match &self.stage {
            Stage::Scanning { progress, started, .. } => {
                (progress.entries.load(Relaxed), progress.bytes.load(Relaxed), started.elapsed().as_secs_f32())
            }
            _ => (0, 0, 0.0),
        };
        let rate = self.swarm.borrow().rate;
        let swarm = self.swarm.clone();
        let stat = |big: String, small: &'static str| {
            div()
                .flex()
                .flex_col()
                .items_center()
                .min_w(px(120.0))
                .child(div().text_size(px(26.0)).font_weight(FontWeight::SEMIBOLD).child(big))
                .child(div().text_size(px(11.0)).text_color(theme::faint()).child(small))
        };
        div()
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(theme::bg())
            .child(
                canvas(|_, _, _| {}, move |b, _, window, _| swarm.borrow_mut().paint(b, items, size, window))
                    .absolute()
                    .size_full(),
            )
            .child(
                div()
                    .absolute()
                    .bottom(px(0.0))
                    .left(px(0.0))
                    .right(px(0.0))
                    .h(px(250.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(14.0))
                    .child(div().text_size(px(15.0)).text_color(theme::muted()).max_w(px(700.0)).truncate().child(title))
                    .when(progress.is_some(), |d| {
                        d.child(
                            div()
                                .flex()
                                .gap(px(28.0))
                                .child(stat(count(items), "items"))
                                .child(stat(bytes(size), "found"))
                                .child(stat(format!("{}/s", count(rate.max(0.0) as u64)), "items a second"))
                                .child(stat(format!("{secs:.1} s"), "so far")),
                        )
                    })
                    .children(progress.map(|p| {
                        button("cancel-scan", "Stop").on_click(cx.listener(move |_, _, _, cx| {
                            p.cancel.store(true, Relaxed);
                            cx.notify();
                        }))
                    })),
            )
    }

    fn render_main(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_layouts();
        let panel = if self.chart != Chart::Files || self.panel_in_files {
            self.render_panel(cx).into_any_element()
        } else {
            div()
                .flex_none()
                .w(px(40.0))
                .h_full()
                .pt(px(8.0))
                .flex()
                .flex_col()
                .items_center()
                .bg(theme::panel())
                .border_r_1()
                .border_color(theme::line())
                .child(mini("show-panel", "›").on_click(cx.listener(|s, _, _, cx| {
                    s.panel_in_files = true;
                    cx.notify();
                })))
                .into_any_element()
        };
        div()
            .size_full()
            .flex()
            .child(panel)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .child(self.render_crumbs(cx))
                    .child({
                        let view = if self.chart == Chart::Files {
                            self.render_files(window, cx).into_any_element()
                        } else {
                            self.render_chart(window, cx).into_any_element()
                        };
                        // Switching chart: the new one rises into place.
                        let key = SharedString::from(format!("chart-anim-{:?}", self.chart));
                        crate::anim::enter(div().flex_1().min_h(px(0.0)).flex().flex_col().child(view), key, 0.0, 16.0)
                    })
                    .child(self.render_info(cx))
                    .child(self.render_status()),
            )
            .children(if self.chart != Chart::Files { self.shown_file().map(|id| self.render_preview(id, cx)) } else { None })
    }

    fn render_crumbs(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.tree();
        let mut chain: Vec<NodeId> = t.ancestors(self.at).collect();
        chain.reverse();
        chain.push(self.at);
        let crumbs: Vec<(NodeId, String)> = chain
            .into_iter()
            .map(|id| (id, if id == ROOT { t.meta.root_path().display().to_string() } else { t.name_lossy(id).into_owned() }))
            .collect();
        let n = crumbs.len();
        div()
            .flex_none()
            .h(px(36.0))
            .flex()
            .items_center()
            .gap(px(2.0))
            .px(px(12.0))
            .overflow_hidden()
            .child(mini("up", "↑ Up").on_click(cx.listener(|s, _, _, cx| s.up(cx))))
            .children(crumbs.into_iter().enumerate().map(move |(i, (id, name))| {
                div()
                    .flex()
                    .items_center()
                    .flex_shrink()
                    .min_w(px(0.0))
                    .when(i > 0, |d| d.child(div().text_color(theme::faint()).px(px(2.0)).child("›")))
                    .child(
                        div()
                            .id(("crumb", i))
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(5.0))
                            .truncate()
                            .cursor_pointer()
                            .when(i + 1 == n, |d| d.font_weight(FontWeight::SEMIBOLD))
                            .when(i + 1 != n, |d| d.text_color(theme::muted()))
                            .hover(|s| s.bg(theme::raised()).text_color(theme::text()))
                            .on_click(cx.listener(move |s, _, _, cx| s.go(id, cx)))
                            .child(name),
                    )
            }))
    }

    fn colors_for(&self, ids: impl Iterator<Item = (NodeId, f32, u8)>) -> Vec<Hsla> {
        let tree = self.tree();
        let kinds = self.a.kinds.clone();
        let p = Paint {
            tree,
            now: now(),
            kinds: kinds.as_deref().map(|v| v.as_slice()),
            junk: self.a.junk_info.as_ref(),
            hi: self.hi.as_deref(),
        };
        ids.map(|(id, hue, depth)| colors::color(self.mode, &p, id, hue, depth)).collect()
    }

    fn render_chart(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bounds_cell = self.chart_bounds.clone();
        let chart = self.chart;
        if self.intro && self.chart_bounds.get().size.width > px(0.0) {
            // The rings fan open from twelve o'clock; the map grows from the middle.
            self.intro = false;
            let full = map_area(self.chart_bounds.get());
            let small = Rect { x: full.x + full.w * 0.1, y: full.y + full.h * 0.1, w: full.w * 0.8, h: full.h * 0.8 };
            self.zoom = Some(Zoom {
                tween: Tween::new(1000),
                rings: rings::View { a: 0.0, b: 0.04, shift: 0.0001 },
                map: Xform::onto(full, small),
            });
        }
        let hover = self.hover.or(self.selected);
        let (t, zoom_rings, zoom_map) = match &self.zoom {
            Some(z) => {
                let t = z.tween.t();
                (t, z.rings.lerp(rings::View::IDENTITY, t), z.map.lerp(Xform::IDENTITY, t))
            }
            None => (1.0, rings::View::IDENTITY, Xform::IDENTITY),
        };
        let animating = self.zoom.is_some();
        let segs = self.segs.clone();
        let cells = self.cells.clone();
        let colors: Rc<Vec<Hsla>> = Rc::new(match chart {
            Chart::Rings => self.colors_for(segs.iter().map(|s| (s.id, s.hue, s.depth))),
            Chart::Treemap | Chart::Files => self.colors_for(cells.iter().map(|c| (c.id, c.hue, c.depth))),
        });
        let neutral = self.mode != Mode::Folders;
        let painted = {
            let colors = colors.clone();
            let segs = segs.clone();
            let cells = cells.clone();
            canvas(
                move |bounds, window, _| {
                    if bounds_cell.get() != bounds {
                        bounds_cell.set(bounds);
                        window.refresh();
                    }
                },
                move |bounds, _, window, _| match chart {
                    Chart::Rings => rings::paint(window, &rings::Geo::new(bounds, &segs), &segs, &colors, zoom_rings, t, hover),
                    Chart::Treemap => treemap::paint(window, rect_of(bounds), &cells, &colors, zoom_map, hover, neutral),
                    Chart::Files => {}
                },
            )
            .absolute()
            .size_full()
        };

        let b = self.chart_bounds.get();
        let (ox, oy) = (f32::from(b.origin.x), f32::from(b.origin.y));
        let tree = self.tree.clone().unwrap();
        let mut labels: Vec<AnyElement> = Vec::new();
        if !animating {
            match chart {
                Chart::Rings => {
                    let g = rings::Geo::new(b, &segs);
                    let k = self.label_scale;
                    for (i, x, y, w) in rings::label_spots(&g, &segs, k) {
                        let id = segs[i].id;
                        let ink = theme::ink_on(colors[i]);
                        let Some(name) = rings::fit_name(&tree.name_lossy(id), w, k) else { continue };
                        labels.push(
                            div()
                                .absolute()
                                .left(px(x - ox - w / 2.0))
                                .top(px(y - oy - 8.0 * k))
                                .w(px(w))
                                .h(px(16.0 * k))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(11.5 * k))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(ink)
                                .child(name)
                                .into_any_element(),
                        );
                    }
                    // The middle: what's hovered, or the folder in focus.
                    let show = self.hover.unwrap_or(self.at);
                    let n = tree.node(show);
                    let whole = tree.node(self.at).size().max(1);
                    let name = if show == ROOT { tree.meta.root_path().display().to_string() } else { tree.name_lossy(show).into_owned() };
                    let hole = g.hole * 1.9;
                    labels.push(
                        div()
                            .absolute()
                            .left(px(g.cx - ox - hole / 2.0))
                            .top(px(g.cy - oy - 30.0))
                            .w(px(hole))
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(1.0))
                            .child(div().w_full().flex().justify_center().text_size(px(11.5)).text_color(theme::muted()).child(div().truncate().child(name)))
                            .child(div().text_size(px(20.0)).font_weight(FontWeight::BOLD).child(bytes(n.size())))
                            .child(div().text_size(px(11.0)).text_color(theme::faint()).child(if show == self.at {
                                if self.at == ROOT { format!("{} items", count(n.items)) } else { "click to go up".into() }
                            } else {
                                format!("{:.1}%", n.size() as f64 / whole as f64 * 100.0)
                            }))
                            .into_any_element(),
                    );
                }
                Chart::Files => {}
                Chart::Treemap => {
                    let k = self.label_scale;
                    for (ci, c) in treemap::label_cells(&cells, k) {
                        let r = c.r;
                        // The tile's lighter corner, where the name sits.
                        let mut tile = colors[ci];
                        tile.l = (tile.l + 0.1).min(0.9);
                        let ink = theme::ink_on(tile);
                        let ink_dim = Hsla { a: ink.a * 0.7, ..ink };
                        let name = tree.name_lossy(c.id).into_owned();
                        let sz = bytes(tree.node(c.id).size());
                        let el = if c.frame {
                            div()
                                .absolute()
                                .left(px(r.x - ox + 5.0))
                                .top(px(r.y - oy + 1.0))
                                .w(px(r.w - 10.0))
                                .h(px(treemap::HEADER - 2.0))
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .text_size(px(11.0))
                                .text_color(hsla(0.0, 0.0, 1.0, 0.88))
                                .child(div().truncate().font_weight(FontWeight::SEMIBOLD).child(name))
                                .when(r.w >= 130.0, |d| d.child(div().flex_none().text_color(hsla(0.0, 0.0, 1.0, 0.55)).child(sz)))
                        } else {
                            div()
                                .absolute()
                                .left(px(r.x - ox + 5.0))
                                .top(px(r.y - oy + 4.0))
                                .w(px(r.w - 10.0))
                                .flex()
                                .flex_col()
                                .text_size(px(11.5 * k))
                                .text_color(ink)
                                .child(div().truncate().font_weight(FontWeight::SEMIBOLD).child(name))
                                .when(r.h > 38.0 * k, |d| d.child(div().truncate().text_color(ink_dim).child(sz)))
                        };
                        labels.push(el.into_any_element());
                    }
                }
            }
        }

        div()
            .id("chart")
            .flex_1()
            .min_h(px(0.0))
            .relative()
            .overflow_hidden()
            .cursor_pointer()
            .on_mouse_move(cx.listener(Self::on_chart_move))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_chart_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_chart_down))
            .on_scroll_wheel(cx.listener(Self::on_chart_wheel))
            .on_hover(cx.listener(|s, h: &bool, _, cx| {
                if !*h {
                    s.mouse = None;
                    if s.hover.is_some() {
                        s.hover = None;
                    }
                    cx.notify();
                }
            }))
            .child(painted)
            .children(labels)
            .children(if animating { None } else { self.render_card() })
    }

    /// The card beside the pointer: what's under it, in full.
    fn render_card(&self) -> Option<AnyElement> {
        let id = self.hover?;
        let mouse = self.mouse?;
        let t = self.tree();
        let b = self.chart_bounds.get();
        let k = self.label_scale;
        let (mx, my) = (f32::from(mouse.x - b.origin.x), f32::from(mouse.y - b.origin.y));
        let (bw, bh) = (f32::from(b.size.width), f32::from(b.size.height));
        let w = 280.0 * k;
        let n = t.node(id);
        let here = t.node(self.at).size().max(1);
        let share = n.size() as f64 / here as f64;
        let parent = t.node(id).parent;
        let parent_share = if parent != sift_core::tree::NO_NODE && parent != self.at {
            Some((n.size() as f64 / t.node(parent).size().max(1) as f64, t.name_lossy(parent).into_owned()))
        } else {
            None
        };
        let where_ = {
            // The end of a long path says where it is; keep that.
            let p = t.path(parent.min(id)).display().to_string();
            let max = (44.0 * k) as usize;
            let n = p.chars().count();
            if n > max { format!("…{}", p.chars().skip(n - max + 1).collect::<String>()) } else { p }
        };
        let accent = match self.chart {
            Chart::Rings => self.segs.iter().position(|s| s.id == id).map(|i| self.colors_for(std::iter::once((id, self.segs[i].hue, self.segs[i].depth)))[0]),
            Chart::Treemap => self.cells.iter().position(|c| c.id == id).map(|i| self.colors_for(std::iter::once((id, self.cells[i].hue, self.cells[i].depth)))[0]),
            Chart::Files => None,
        }
        .unwrap_or(theme::accent());
        let finding = self.a.junk.iter().flatten().find(|f| f.node == id || t.is_ancestor(f.node, id));
        let mut facts: Vec<String> = Vec::new();
        if n.is_dir() {
            facts.push(format!("{} items", count(n.items)));
            if let Some(kinds) = &self.a.kinds
                && let Some(&(c, sh)) = kinds.get(id as usize)
                && sh >= 128
                && c != Category::Other
            {
                facts.push(format!("mostly {} ({}%)", c.name().to_lowercase(), sh as u32 * 100 / 255));
            }
        } else {
            facts.push(kinds::of(t, id).name().to_string());
            if n.apparent != n.allocated {
                facts.push(format!("{} of data", bytes(n.apparent)));
            }
        }
        facts.push(format!("modified {}", age(n.mtime, now()).to_lowercase()));
        let inside: Vec<(String, u64)> = if n.is_dir() {
            t.children(id)
                .filter(|&c| !t.node(c).has(flags::REMOVED) && t.node(c).size() > 0)
                .take(4)
                .map(|c| (t.name_lossy(c).into_owned() + if t.node(c).is_dir() { "/" } else { "" }, t.node(c).size()))
                .collect()
        } else {
            Vec::new()
        };
        let biggest = inside.first().map(|x| x.1).unwrap_or(1).max(1);
        let size_txt = |v: f32| px(v * k);
        // Right of the pointer, or left when there's no room; below, or above.
        let left = if mx + 22.0 + w < bw { mx + 22.0 } else { (mx - 22.0 - w).max(4.0) };
        let card = div()
            .absolute()
            .left(px(left))
            .w(px(w))
            .p(px(12.0))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .rounded(px(10.0))
            .bg(hsla(228.0 / 360.0, 0.2, 0.11, 1.0))
            .border_1()
            .border_color(theme::line())
            .shadow_lg()
            .text_size(size_txt(12.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(div().flex_none().size(px(10.0 * k)).rounded(px(3.0)).bg(accent))
                    .child(div().font_weight(FontWeight::SEMIBOLD).text_size(size_txt(13.5)).line_clamp(2).child(
                        if id == ROOT { t.meta.root_path().display().to_string() } else { t.name_lossy(id).into_owned() + if n.is_dir() { "/" } else { "" } },
                    )),
            )
            .child(div().text_size(size_txt(11.0)).text_color(theme::faint()).truncate().child(where_))
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(px(8.0))
                    .child(div().text_size(size_txt(20.0)).font_weight(FontWeight::BOLD).child(bytes(n.size())))
                    .child(div().text_color(theme::muted()).child(format!("{:.1}% of {}", share * 100.0, if self.at == ROOT { "all".into() } else { t.name_lossy(self.at).into_owned() }))),
            )
            .child(bar(share as f32, accent, w - 24.0))
            .children(parent_share.map(|(p, name)| div().text_size(size_txt(11.0)).text_color(theme::faint()).child(format!("{:.1}% of {name}", p * 100.0))))
            .child(div().text_color(theme::muted()).child(facts.join("  ·  ")))
            .when(!inside.is_empty(), |d| {
                d.child(div().mt(px(2.0)).text_size(size_txt(10.5)).text_color(theme::faint()).child("BIGGEST INSIDE")).children(inside.into_iter().map(
                    |(name, sz)| {
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .text_size(size_txt(11.5))
                            .child(div().flex_1().min_w(px(0.0)).truncate().child(name))
                            .child(bar(sz as f32 / biggest as f32, Hsla { a: 0.7, ..accent }, 48.0))
                            .child(div().flex_none().w(px(62.0 * k)).flex().justify_end().text_color(theme::muted()).child(bytes(sz)))
                    },
                ))
            })
            .children(finding.map(|f| {
                div()
                    .mt(px(2.0))
                    .p(px(8.0))
                    .rounded(px(6.0))
                    .bg(Hsla { a: 0.12, ..theme::safety(f.safety()) })
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(div().font_weight(FontWeight::SEMIBOLD).text_color(theme::safety(f.safety())).child(format!("{} · {}", f.rule.title, f.safety().name())))
                    .child(div().text_size(size_txt(11.0)).text_color(theme::muted()).child(f.rule.why))
                    .children(f.note().map(|n| div().text_size(size_txt(11.0)).text_color(theme::safety(f.safety())).child(n)))
            }))
            .child(div().text_size(size_txt(10.5)).text_color(theme::faint()).child(if n.is_dir() && n.child_count > 0 {
                "click to open  ·  scroll to zoom"
            } else {
                "click to select"
            }));
        let card = if my < bh * 0.55 { card.top(px(my + 18.0)) } else { card.bottom(px(bh - my + 18.0)) };
        Some(card.into_any_element())
    }

    fn render_info(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.tree();
        let show = self.hover.or(self.selected).unwrap_or(self.at);
        let n = t.node(show);
        let whole = t.node(self.at).size().max(1);
        let mut parts: Vec<String> = vec![bytes(n.size())];
        if show != self.at {
            parts.push(format!("{:.1}% of this folder", n.size() as f64 / whole as f64 * 100.0));
        }
        if n.is_dir() {
            parts.push(format!("{} items", count(n.items)));
        } else {
            parts.push(kinds::of(t, show).name().to_string());
        }
        parts.push(format!("modified {}", age(n.mtime, now()).to_lowercase()));
        let finding = self
            .a
            .junk
            .iter()
            .flatten()
            .find(|f| f.node == show || t.is_ancestor(f.node, show));
        let name = if show == ROOT { t.meta.root_path().display().to_string() } else { t.name_lossy(show).into_owned() };
        div()
            .flex_none()
            .h(px(34.0))
            .px(px(14.0))
            .flex()
            .items_center()
            .gap(px(12.0))
            .border_t_1()
            .border_color(theme::line())
            .child(div().font_weight(FontWeight::SEMIBOLD).max_w(px(320.0)).truncate().child(name))
            .child(div().text_color(theme::muted()).truncate().child(parts.join("  ·  ")))
            .children(finding.map(|f| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .text_color(theme::safety(f.safety()))
                    .child(swatch(theme::safety(f.safety())))
                    .child(div().truncate().child(format!("{} ({}): {}", f.rule.title, f.safety().name(), f.rule.why)))
            }))
            .when(sift_core::space::supported() && finding.is_none(), |d| {
                d.child(match self.space.get(&show) {
                    None => mini(("space", show as usize), "What would deleting free?")
                        .on_click(cx.listener(move |s, _, _, cx| s.measure_space(show, cx)))
                        .into_any_element(),
                    Some(None) => div().text_color(theme::faint()).child("measuring…").into_any_element(),
                    Some(Some(sp)) => div()
                        .flex()
                        .gap(px(8.0))
                        .child(div().text_color(theme::shrink()).child(format!("frees {}", bytes(sp.exclusive))))
                        .when(sp.shared > 0, |d| {
                            d.child(div().text_color(theme::faint()).child(format!("{} shared with snapshots or copies", bytes(sp.shared))))
                        })
                        .into_any_element(),
                })
            })
            .child(div().flex_1())
            .child(self.render_legend())
    }

    fn render_legend(&self) -> AnyElement {
        let chip = |c: Hsla, label: &str| {
            div().flex().items_center().gap(px(4.0)).text_size(px(11.0)).text_color(theme::muted()).child(swatch(c)).child(label.to_string())
        };
        match self.mode {
            Mode::Folders => div().into_any_element(),
            Mode::Age => div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .text_size(px(11.0))
                .text_color(theme::muted())
                .child("today")
                .children([0.0, 7.0, 30.0, 120.0, 365.0, 1100.0, 3650.0].map(|d| div().w(px(14.0)).h(px(8.0)).rounded(px(2.0)).bg(colors::age_color(d))))
                .child("10 years")
                .into_any_element(),
            Mode::Kind => div()
                .flex()
                .gap(px(8.0))
                .children(
                    [Category::Video, Category::Audio, Category::Image, Category::Model, Category::Code, Category::Binary, Category::Archive, Category::Data]
                        .map(|c| chip(colors::category_color(c), c.name())),
                )
                .into_any_element(),
            Mode::Junk => div()
                .flex()
                .gap(px(8.0))
                .child(chip(theme::safety(Safety::Safe), "safe"))
                .child(chip(theme::safety(Safety::Likely), "likely"))
                .child(chip(theme::safety(Safety::Review), "review first"))
                .into_any_element(),
        }
    }

    fn render_status(&self) -> impl IntoElement {
        let m = &self.tree().meta;
        let mut parts = vec![
            m.root_path().display().to_string(),
            format!("{} on disk", bytes(m.allocated)),
            format!("{} items", count(m.entries)),
            format!("scanned {} ago in {}", ago(m.scanned_at), duration_ms(m.duration_ms)),
        ];
        if m.error_count > 0 {
            parts.push(format!("{} unreadable", count(m.error_count)));
        }
        if m.mount_points > 0 {
            parts.push(format!("{} other filesystems not entered", m.mount_points));
        }
        if clean::read_only() {
            parts.push("read-only".into());
        }
        div()
            .flex_none()
            .h(px(26.0))
            .px(px(14.0))
            .flex()
            .items_center()
            .bg(theme::panel())
            .border_t_1()
            .border_color(theme::line())
            .text_size(px(11.5))
            .text_color(theme::faint())
            .child(div().truncate().child(parts.join("   ·   ")))
    }

    // ── the left panel ──────────────────────────────────────────────────

    fn rows(&self) -> Vec<Row> {
        let t = self.tree();
        match self.tab {
            Tab::Browse => {
                let v: Vec<Row> = t.children(self.at).filter(|&c| !t.node(c).has(flags::REMOVED)).map(Row::Child).collect();
                if v.is_empty() { vec![Row::Empty("This folder is empty.")] } else { v }
            }
            Tab::Search => match &self.found {
                Some(f) if !f.hits.is_empty() => f.hits.iter().map(|&id| Row::Hit(id)).collect(),
                Some(_) => vec![Row::Empty("Nothing matches.")],
                None => vec![Row::Empty("Type to search. Try size>1G, age>1y, kind:video, ext:iso, junk, -in:.git")],
            },
            Tab::Junk => match &self.a.junk {
                None => vec![Row::Empty("Looking for junk…")],
                Some(f) if f.is_empty() => vec![Row::Empty("No junk found here.")],
                Some(f) => {
                    let mut rows = Vec::new();
                    for (gi, (g, _, _)) in self.a.junk_groups.iter().enumerate() {
                        rows.push(Row::GroupHead(gi));
                        rows.extend(f.iter().enumerate().filter(|(_, x)| x.rule.group == *g).map(|(i, _)| Row::Finding(i)));
                    }
                    rows
                }
            },
            Tab::Dupes => {
                let mut rows = vec![Row::Title("FOLDERS THAT ARE COPIES")];
                match &self.a.folders {
                    None => rows.push(Row::Empty("Comparing folders…")),
                    Some(f) if f.is_empty() => rows.push(Row::Empty("No copied folders over 20 MB.")),
                    Some(f) => {
                        for (i, m) in f.iter().enumerate().take(200) {
                            rows.push(Row::FolderHead(i));
                            rows.extend(m.folders.iter().map(|&id| Row::FolderMember(id)));
                        }
                    }
                }
                rows.push(Row::Title("IDENTICAL FILES"));
                match &self.a.files {
                    None => rows.push(Row::FindFiles),
                    Some(g) if g.is_empty() => rows.push(Row::Empty("No identical files over 1 MB.")),
                    Some(g) => {
                        for (i, m) in g.iter().enumerate().take(500) {
                            rows.push(Row::FileHead(i));
                            rows.extend(m.files.iter().map(|&id| Row::FileMember(id)));
                        }
                    }
                }
                rows
            }
            Tab::Changes => match &self.a.changes {
                Some((_, c)) if c.len() > 1 => (1..c.len()).map(Row::Change).collect(),
                Some(_) => vec![Row::Empty("Nothing changed by more than 5 MB.")],
                None if self.a.no_earlier_scan => vec![Row::Empty("No earlier scan of this folder. Rescan later to see what changed.")],
                None => vec![Row::Empty("Comparing with the last scan…")],
            },
        }
    }

    fn render_panel(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let junk_total: Option<u64> = self.a.junk.as_ref().map(|f| f.iter().map(|x| x.bytes).sum());
        let dupe_count = self.a.folders.as_ref().map(|f| f.len());
        let tab = |s: &Self, id: &'static str, label: String, which: Tab| {
            pill(id, label, s.tab == which).on_click(cx.listener(move |s, _, _, cx| {
                s.tab = which;
                s.scroll.to_top();
                cx.notify();
            }))
        };
        let tabs = div()
            .flex_none()
            .flex()
            .gap(px(2.0))
            .p(px(8.0))
            .overflow_hidden()
            .border_b_1()
            .border_color(theme::line())
            .when(self.chart == Chart::Files, |d| {
                d.child(mini("hide-panel", "‹").on_click(cx.listener(|s, _, _, cx| {
                    s.panel_in_files = false;
                    cx.notify();
                })))
            })
            .child(tab(self, "tab-browse", "Contents".into(), Tab::Browse))
            .when(self.found.is_some() || !self.search.text.is_empty(), |d| {
                d.child(tab(self, "tab-search", match &self.found {
                    Some(f) => format!("Found {}", count(f.count as u64)),
                    None => "Search".into(),
                }, Tab::Search))
            })
            .child(tab(self, "tab-junk", match junk_total {
                Some(b) => format!("Junk {}", bytes(b)),
                None => "Junk".into(),
            }, Tab::Junk))
            .child(tab(self, "tab-dupes", match dupe_count {
                Some(n) => format!("Copies {n}"),
                None => "Copies".into(),
            }, Tab::Dupes))
            .child(tab(self, "tab-changes", "Changes".into(), Tab::Changes));

        let rows = Rc::new(self.rows());
        let n = rows.len();
        let row_h = if matches!(self.tab, Tab::Junk | Tab::Dupes) { TALL_ROW_H } else { ROW_H };
        let list = uniform_list(
            "rows",
            n,
            cx.processor(move |s: &mut Self, range: Range<usize>, _window, cx| {
                let rows = s.rows();
                range.filter_map(|i| rows.get(i).copied().map(|r| s.render_row(i, r, row_h, cx))).collect::<Vec<_>>()
            }),
        )
        .track_scroll(self.scroll.handle.clone())
        .flex_1()
        .min_h(px(0.0))
        .relative()
        .top(px(self.scroll.stretch()));
        let tab_key = SharedString::from(format!("panel-{:?}", self.tab));
        let list = div()
            .flex_1()
            .min_h(px(0.0))
            .relative()
            .overflow_hidden()
            .child(self.scroll.catcher(cx.entity_id()))
            .flex()
            .flex_col()
            .child(crate::anim::enter(div().flex_1().min_h(px(0.0)).flex().flex_col().child(list), tab_key, 0.0, 14.0));

        div()
            .flex_none()
            .w(px(PANEL_W))
            .h_full()
            .flex()
            .flex_col()
            .bg(theme::panel())
            .border_r_1()
            .border_color(theme::line())
            .child(tabs)
            .children(self.render_panel_head(cx))
            .child(list)
    }

    /// A summary and actions above the list, per tab.
    fn render_panel_head(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let head = || div().flex_none().px(px(12.0)).py(px(10.0)).flex().flex_col().gap(px(8.0)).border_b_1().border_color(theme::line());
        match self.tab {
            Tab::Search => {
                if let Some(e) = &self.search_error {
                    return Some(head().child(div().text_color(theme::danger()).child(e.clone())).into_any_element());
                }
                let f = self.found.as_ref()?;
                Some(
                    head()
                        .child(div().text_color(theme::muted()).child(format!(
                            "{} matches · {} in all{}",
                            count(f.count as u64),
                            bytes(f.bytes),
                            if f.count > f.hits.len() { format!(" · biggest {} shown", f.hits.len()) } else { String::new() }
                        )))
                        .into_any_element(),
                )
            }
            Tab::Junk => {
                let found = self.a.junk.as_ref()?;
                let mut by = [0u64; 3];
                for f in found {
                    by[f.safety() as usize] += f.bytes;
                }
                let total: u64 = by.iter().sum::<u64>().max(1);
                let sel: Vec<NodeId> = self.checked.iter().copied().collect();
                let sel_bytes: u64 = sel.iter().map(|&id| self.tree().node(id).size()).sum();
                let ro = clean::read_only();
                Some(
                    head()
                        .child(
                            div()
                                .flex()
                                .items_baseline()
                                .gap(px(8.0))
                                .child(div().text_size(px(22.0)).font_weight(FontWeight::BOLD).child(bytes(by.iter().sum())))
                                .child(div().text_color(theme::muted()).child(format!("probably junk, in {} places", found.len()))),
                        )
                        .child(div().flex().h(px(8.0)).rounded(px(4.0)).overflow_hidden().children(
                            [Safety::Safe, Safety::Likely, Safety::Review].map(|s| {
                                div().h_full().bg(theme::safety(s)).w(px(PANEL_W * 0.92 * by[s as usize] as f32 / total as f32))
                            }),
                        ))
                        .child(
                            div()
                                .flex()
                                .gap(px(12.0))
                                .text_size(px(11.5))
                                .children([Safety::Safe, Safety::Likely, Safety::Review].map(|s| {
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(4.0))
                                        .text_color(theme::muted())
                                        .child(swatch(theme::safety(s)))
                                        .child(format!("{} {}", s.name(), bytes(by[s as usize])))
                                })),
                        )
                        .when(!ro, |d| {
                            d.child(
                                div()
                                    .flex()
                                    .gap(px(6.0))
                                    .items_center()
                                    .child(button("sel-safe", "Select safe").on_click(cx.listener(|s, _, _, cx| {
                                        if let Some(f) = &s.a.junk {
                                            s.checked = f
                                                .iter()
                                                .filter(|x| x.safety() == Safety::Safe && x.trashable())
                                                .map(|x| x.node)
                                                .collect();
                                        }
                                        cx.notify();
                                    })))
                                    .when(!sel.is_empty(), |d| {
                                        d.child(button("sel-none", "Clear").on_click(cx.listener(|s, _, _, cx| {
                                            s.checked.clear();
                                            cx.notify();
                                        })))
                                        .child(div().flex_1())
                                        .child(primary("trash-sel", format!("Move {} to Trash · {}", sel.len(), bytes(sel_bytes))).on_click(
                                            cx.listener(move |s, _, _, cx| s.ask_trash(sel.clone(), cx)),
                                        ))
                                    }),
                            )
                        })
                        .into_any_element(),
                )
            }
            Tab::Dupes => {
                let p = self.a.files_progress.clone()?;
                let stage = p.stage.load(Relaxed);
                let (done, total) = if stage >= 2 {
                    (p.bytes_done.load(Relaxed), p.bytes_total.load(Relaxed))
                } else {
                    (p.files_done.load(Relaxed), p.files_total.load(Relaxed))
                };
                let frac = done as f32 / total.max(1) as f32;
                let label = match stage {
                    0 => "Grouping by size…".to_string(),
                    1 => format!("Sampling {} of {} files…", count(done), count(total)),
                    _ => format!("Reading {} of {}…", bytes(done), bytes(total)),
                };
                Some(
                    head()
                        .child(div().text_color(theme::muted()).child(label))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(bar(frac, theme::accent(), PANEL_W - 110.0))
                                .child(mini("stop-dupes", "Stop").on_click(cx.listener(move |_, _, _, cx| {
                                    p.cancel.store(true, Relaxed);
                                    cx.notify();
                                }))),
                        )
                        .into_any_element(),
                )
            }
            Tab::Changes => {
                let (when, changes) = self.a.changes.as_ref()?;
                let first = changes.first()?;
                Some(
                    head()
                        .child(div().flex().items_baseline().gap(px(8.0))
                            .child(div().text_size(px(20.0)).font_weight(FontWeight::BOLD)
                                .text_color(if first.delta() > 0 { theme::grow() } else { theme::shrink() })
                                .child(signed_bytes(first.delta())))
                            .child(div().text_color(theme::muted()).child(format!("since the scan {} ago", ago(*when)))))
                        .into_any_element(),
                )
            }
            Tab::Browse => None,
        }
    }

    fn row_base(&self, i: usize, h: f32) -> Stateful<Div> {
        div()
            .id(("row", i))
            .h(px(h))
            .w_full()
            .flex()
            .items_center()
            .gap(px(8.0))
            .px(px(12.0))
    }

    fn actions(&self, id: NodeId, trash: bool, cx: &mut Context<Self>) -> Div {
        let path = self.tree().path(id);
        let p1 = path.clone();
        let p2 = path.clone();
        div()
            .flex()
            .flex_none()
            .gap(px(1.0))
            .child(mini(("show", id as usize), "Show").on_click(cx.listener(move |_, _, _, cx| {
                cx.stop_propagation();
                cx.reveal_path(&p1);
            })))
            .child(mini(("copy", id as usize), "Copy").on_click(cx.listener(move |s, _, _, cx| {
                cx.stop_propagation();
                s.copy(p2.display().to_string(), "the path", cx);
            })))
            .when(trash && !clean::read_only(), |d| {
                d.child(
                    mini(("trash", id as usize), "Trash")
                        .hover(|s| s.bg(theme::danger()).text_color(theme::text()))
                        .on_click(cx.listener(move |s, _, _, cx| {
                            cx.stop_propagation();
                            s.ask_trash(vec![id], cx);
                        })),
                )
            })
    }

    fn render_row(&mut self, i: usize, row: Row, h: f32, cx: &mut Context<Self>) -> AnyElement {
        let tree = self.tree.clone().unwrap();
        let now = now();
        let highlighted = |id: NodeId| self.hover == Some(id) || self.selected == Some(id);
        match row {
            Row::Child(id) | Row::Hit(id) => {
                let n = tree.node(id);
                let whole = tree.node(if matches!(row, Row::Child(_)) { self.at } else { ROOT }).size().max(1);
                let frac = n.size() as f32 / whole as f32;
                let color = self
                    .segs
                    .iter()
                    .find(|s| s.id == id)
                    .map(|s| self.colors_for(std::iter::once((s.id, s.hue, s.depth)))[0])
                    .unwrap_or(theme::faint());
                let hot = highlighted(id);
                let sub = match row {
                    Row::Hit(_) => {
                        let p = tree.path(tree.node(id).parent);
                        let root = tree.meta.root_path();
                        Some(p.strip_prefix(&root).map(|r| r.display().to_string()).unwrap_or_else(|_| p.display().to_string()))
                    }
                    _ => None,
                };
                let is_hit = matches!(row, Row::Hit(_));
                self.row_base(i, h)
                    .cursor_pointer()
                    .when(hot, |d| d.bg(theme::raised()))
                    .hover(|s| s.bg(theme::raised()))
                    .on_hover(cx.listener(move |s, on: &bool, _, cx| {
                        let want = if *on { Some(id) } else { None };
                        if *on || s.hover == Some(id) {
                            s.hover = want;
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if is_hit {
                            s.reveal_in_chart(id, cx);
                        } else if s.tree().node(id).is_dir() {
                            s.go(id, cx);
                        } else {
                            s.selected = Some(id);
                            cx.notify();
                        }
                    }))
                    .child(swatch(if is_hit { theme::accent() } else { color }))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(div().flex_shrink().min_w(px(0.0)).max_w(px(if sub.is_some() { 190.0 } else { 400.0 })).truncate()
                                .when(n.is_dir(), |d| d.font_weight(FontWeight::SEMIBOLD))
                                .child(format!("{}{}", tree.name_lossy(id), if n.is_dir() { "/" } else { "" })))
                            .children(sub.map(|s| div().flex_1().min_w(px(0.0)).truncate().text_size(px(11.5)).text_color(theme::faint()).child(s))),
                    )
                    .when(!hot, |d| {
                        d.child(bar(frac, color, 44.0))
                            .child(div().flex_none().w(px(66.0)).flex().justify_end().child(bytes(n.size())))
                            .child(div().flex_none().w(px(62.0)).flex().justify_end().text_size(px(11.5)).text_color(theme::faint()).child(age(n.mtime, now)))
                    })
                    .when(hot, |d| {
                        d.child(div().flex_none().w(px(66.0)).flex().justify_end().child(bytes(n.size())))
                            .child(self.actions(id, true, cx))
                    })
                    .into_any_element()
            }
            Row::GroupHead(gi) => {
                let (g, b, n) = self.a.junk_groups[gi];
                self.row_base(i, h)
                    .pt(px(8.0))
                    .child(div().flex_1().text_size(px(11.5)).font_weight(FontWeight::SEMIBOLD).text_color(theme::muted()).child(g.name().to_uppercase()))
                    .child(div().text_size(px(11.5)).text_color(theme::faint()).child(format!("{} · {}", bytes(b), n)))
                    .into_any_element()
            }
            Row::Finding(fi) => {
                let f = self.a.junk.as_ref().unwrap()[fi].clone();
                let id = f.node;
                let checked = self.checked.contains(&id);
                let can_trash = f.trashable() && !clean::read_only();
                let hot = highlighted(id);
                let path = tree.path(id);
                let short = path
                    .strip_prefix(home())
                    .map(|p| format!("~/{}", p.display()))
                    .unwrap_or_else(|_| path.display().to_string());
                let mut sub = vec![short];
                if let Some(note) = f.note() {
                    sub.push(note);
                }
                let command = match f.rule.cleanup {
                    Cleanup::Command(c) => Some(c),
                    _ => None,
                };
                self.row_base(i, h)
                    .cursor_pointer()
                    .when(hot, |d| d.bg(theme::raised()))
                    .hover(|s| s.bg(theme::raised()))
                    .on_hover(cx.listener(move |s, on: &bool, _, cx| {
                        if *on || s.hover == Some(id) {
                            s.hover = if *on { Some(id) } else { None };
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |s, _, _, cx| s.reveal_in_chart(id, cx)))
                    .child(
                        div()
                            .id(("check", id as usize))
                            .flex_none()
                            .size(px(15.0))
                            .rounded(px(4.0))
                            .border_1()
                            .border_color(if can_trash { theme::muted() } else { theme::line() })
                            .when(checked, |d| d.bg(theme::accent()).border_color(theme::accent()))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(10.0))
                            .text_color(theme::bg())
                            .when(checked, |d| d.child("✓"))
                            .when(can_trash, |d| {
                                d.cursor_pointer().on_click(cx.listener(move |s, _, _, cx| {
                                    cx.stop_propagation();
                                    if !s.checked.remove(&id) {
                                        s.checked.insert(id);
                                    }
                                    cx.notify();
                                }))
                            }),
                    )
                    .child(swatch(theme::safety(f.safety())))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .child(div().truncate().child(f.rule.title))
                            .child(div().truncate().text_size(px(11.0)).text_color(theme::faint()).child(sub.join("  ·  "))),
                    )
                    .child(div().flex_none().w(px(64.0)).flex().justify_end().child(bytes(f.bytes)))
                    .when(hot, |d| {
                        let d = d.child(self.actions(id, can_trash, cx));
                        match command {
                            Some(c) => d.child(mini(("cmd", id as usize), "Command").on_click(cx.listener(move |s, _, _, cx| {
                                cx.stop_propagation();
                                s.copy(c.to_string(), &format!("“{c}”"), cx);
                            }))),
                            None => d,
                        }
                    })
                    .into_any_element()
            }
            Row::Title(t) => self
                .row_base(i, h)
                .items_end()
                .pb(px(6.0))
                .child(div().text_size(px(11.5)).font_weight(FontWeight::SEMIBOLD).text_color(theme::muted()).child(t))
                .into_any_element(),
            Row::FolderHead(gi) => {
                let m = &self.a.folders.as_ref().unwrap()[gi];
                let label = if m.identical { "identical".to_string() } else { format!("{:.0}% the same", m.similarity * 100.0) };
                self.row_base(i, h)
                    .pt(px(8.0))
                    .child(div().flex_1().text_size(px(11.5)).text_color(theme::muted()).child(format!(
                        "{} copies · {}",
                        m.folders.len(),
                        label
                    )))
                    .child(div().text_size(px(11.5)).text_color(theme::faint()).child(format!("{} each", bytes(m.shared))))
                    .into_any_element()
            }
            Row::FileHead(gi) => {
                let g = &self.a.files.as_ref().unwrap()[gi];
                self.row_base(i, h)
                    .pt(px(8.0))
                    .child(div().flex_1().text_size(px(11.5)).text_color(theme::muted()).child(format!(
                        "{} copies of {}",
                        g.files.len(),
                        bytes(g.size)
                    )))
                    .child(div().text_size(px(11.5)).text_color(theme::faint()).child(format!("{} extra", bytes(g.wasted()))))
                    .into_any_element()
            }
            Row::FolderMember(id) | Row::FileMember(id) => {
                let hot = highlighted(id);
                let path = tree.path(id);
                let short = path
                    .strip_prefix(home())
                    .map(|p| format!("~/{}", p.display()))
                    .unwrap_or_else(|_| path.display().to_string());
                let n = tree.node(id);
                self.row_base(i, h)
                    .pl(px(22.0))
                    .cursor_pointer()
                    .when(hot, |d| d.bg(theme::raised()))
                    .hover(|s| s.bg(theme::raised()))
                    .on_hover(cx.listener(move |s, on: &bool, _, cx| {
                        if *on || s.hover == Some(id) {
                            s.hover = if *on { Some(id) } else { None };
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |s, _, _, cx| s.reveal_in_chart(id, cx)))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .child(div().truncate().child(tree.name_lossy(id).into_owned()))
                            .child(div().truncate().text_size(px(11.0)).text_color(theme::faint()).child(format!("{short}  ·  {}", age(n.mtime, now)))),
                    )
                    .when(hot, |d| d.child(self.actions(id, true, cx)))
                    .into_any_element()
            }
            Row::FindFiles => self
                .row_base(i, h)
                .child(div().flex_1().text_size(px(11.5)).text_color(theme::faint()).child("Reads files of the same size to compare them."))
                .when(self.a.files_progress.is_none(), |d| {
                    d.child(button("find-files", "Find identical files").on_click(cx.listener(|s, _, _, cx| s.find_identical_files(cx))))
                })
                .into_any_element(),
            Row::Change(ci) => {
                let (_, changes) = self.a.changes.as_ref().unwrap();
                let c = changes[ci].clone();
                let d = c.delta();
                let node = c.new_node;
                self.row_base(i, h)
                    .cursor_pointer()
                    .hover(|s| s.bg(theme::raised()))
                    .when_some(node, |el, id| el.on_click(cx.listener(move |s, _, _, cx| s.reveal_in_chart(id, cx))))
                    .child(
                        div()
                            .flex_none()
                            .w(px(84.0))
                            .flex()
                            .justify_end()
                            .text_color(if d > 0 { theme::grow() } else { theme::shrink() })
                            .child(signed_bytes(d)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .pl(px(c.depth.saturating_sub(1) as f32 * 12.0))
                            .truncate()
                            .when(c.is_dir, |d| d.font_weight(FontWeight::SEMIBOLD))
                            .child(format!(
                                "{}{}{}",
                                c.name,
                                if c.is_dir { "/" } else { "" },
                                match c.status {
                                    diff::Status::Added => "  (new)",
                                    diff::Status::Removed => "  (gone)",
                                    diff::Status::Changed => "",
                                }
                            )),
                    )
                    .child(div().flex_none().text_size(px(11.0)).text_color(theme::faint()).child(format!("{} → {}", bytes(c.old), bytes(c.new))))
                    .into_any_element()
            }
            Row::Empty(text) => self
                .row_base(i, h)
                .child(div().text_color(theme::faint()).text_size(px(12.0)).truncate().child(text))
                .into_any_element(),
        }
    }

    /// The look menu: accent, background, chart colours, motion.
    fn render_look(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.look_open {
            return None;
        }
        let look = theme::look();
        let this = cx.entity().downgrade();
        let set = move |f: fn(&mut theme::Look, u8), v: u8| {
            let this = this.clone();
            move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut gpui::App| {
                let mut l = theme::look();
                f(&mut l, v);
                theme::set_look(l);
                this.update(cx, |s, cx| {
                    s.intro = l.motion < 2; // show it off
                    cx.notify();
                })
                .ok();
            }
        };
        let heading = |t: &'static str| div().text_size(px(11.0)).text_color(theme::faint()).mt(px(6.0)).child(t);
        let ring = |on: bool| if on { theme::text() } else { hsla(0.0, 0.0, 0.0, 0.0) };

        let accents = div().flex().gap(px(8.0)).children(theme::ACCENTS.iter().enumerate().map(|(i, &(name, h, sat, l))| {
            let on = look.accent == i as u8;
            div()
                .id(SharedString::from(format!("accent-{name}")))
                .size(px(26.0))
                .rounded(px(13.0))
                .border_2()
                .border_color(ring(on))
                .p(px(3.0))
                .cursor_pointer()
                .child(div().size_full().rounded(px(10.0)).bg(hsla(h / 360.0, sat, l, 1.0)))
                .on_click(set(|l, v| l.accent = v, i as u8))
        }));
        let bases = div().flex().gap(px(6.0)).children(theme::BASES.iter().enumerate().map(|(i, &(name, h, ss, dl))| {
            let on = look.base == i as u8;
            div()
                .id(SharedString::from(format!("base-{name}")))
                .w(px(62.0))
                .h(px(44.0))
                .rounded(px(8.0))
                .border_2()
                .border_color(if on { theme::accent() } else { theme::line() })
                .bg(hsla(h / 360.0, (0.18 * ss).min(1.0), (0.075 + dl).max(0.0), 1.0))
                .cursor_pointer()
                .flex()
                .items_end()
                .p(px(5.0))
                .text_size(px(10.0))
                .text_color(theme::muted())
                .child(name)
                .on_click(set(|l, v| l.base = v, i as u8))
        }));
        let palettes = div().flex().flex_col().gap(px(5.0)).children(theme::PALETTES.iter().enumerate().map(|(i, &name)| {
            let on = look.palette == i as u8;
            let mut cur = look;
            cur.palette = i as u8;
            // A strip of the palette's colours, drawn with it set.
            let strip: Vec<Hsla> = (0..18).map(|k| crate::colors::folder_color_in(cur, k as f32 / 18.0, 1.0, false)).collect();
            div()
                .id(SharedString::from(format!("palette-{name}")))
                .flex()
                .items_center()
                .gap(px(10.0))
                .p(px(4.0))
                .rounded(px(7.0))
                .cursor_pointer()
                .when(on, |d| d.bg(theme::raised()))
                .hover(|d| d.bg(theme::hover()))
                .child(div().flex().h(px(14.0)).w(px(180.0)).rounded(px(4.0)).overflow_hidden().children(strip.into_iter().map(|c| div().flex_1().h_full().bg(c))))
                .child(div().text_size(px(12.0)).when(on, |d| d.text_color(theme::accent())).child(name))
                .on_click(set(|l, v| l.palette = v, i as u8))
        }));
        let motions = div().flex().gap(px(4.0)).children(theme::MOTIONS.iter().enumerate().map(|(i, &name)| {
            pill(SharedString::from(format!("motion-{name}")), name, look.motion == i as u8).on_click(set(|l, v| l.motion = v, i as u8))
        }));
        let card = div()
            .id("look-card")
            .w(px(300.0))
            .p(px(16.0))
            .rounded(px(14.0))
            .bg(theme::panel())
            .border_1()
            .border_color(theme::line())
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(div().text_size(px(15.0)).font_weight(FontWeight::SEMIBOLD).child("Look"))
            .child(heading("ACCENT"))
            .child(accents)
            .child(heading("BACKGROUND"))
            .child(bases)
            .child(heading("CHART COLOURS (BY FOLDER)"))
            .child(palettes)
            .child(heading("MOTION"))
            .child(motions);
        Some(
            div()
                .id("look-backdrop")
                .absolute()
                .size_full()
                .on_click(cx.listener(|s, _, _, cx| {
                    s.look_open = false;
                    cx.notify();
                }))
                .child(div().absolute().top(px(46.0)).right(px(12.0)).child(crate::anim::enter(card, "look-anim", 0.0, -10.0)))
                .into_any_element(),
        )
    }

    fn render_confirm(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let c = self.confirm.as_ref()?;
        let names: Vec<String> = c.items.iter().take(6).map(|(_, p)| p.display().to_string()).collect();
        let more = c.items.len().saturating_sub(6);
        Some(
            div()
                .id("confirm-backdrop")
                .absolute()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(hsla(0.0, 0.0, 0.0, 0.55))
                .on_click(cx.listener(|s, _, _, cx| {
                    s.confirm = None;
                    cx.notify();
                }))
                .child(
                    div()
                        .id("confirm")
                        .w(px(520.0))
                        .p(px(20.0))
                        .rounded(px(14.0))
                        .bg(theme::panel())
                        .border_1()
                        .border_color(theme::line())
                        .flex()
                        .flex_col()
                        .gap(px(12.0))
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(div().text_size(px(17.0)).font_weight(FontWeight::SEMIBOLD).child(format!(
                            "Move {} to the Trash?",
                            if c.items.len() == 1 { "this".to_string() } else { format!("these {}", c.items.len()) }
                        )))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(3.0))
                                .text_size(px(12.0))
                                .text_color(theme::muted())
                                .children(names.into_iter().map(|n| div().truncate().child(n)))
                                .when(more > 0, |d| d.child(format!("… and {more} more"))),
                        )
                        .child(div().text_color(theme::muted()).child(format!(
                            "{} will be freed once the Trash is emptied.{}",
                            bytes(c.bytes),
                            if clean::can_undo() { " You can undo this." } else { "" }
                        )))
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap(px(8.0))
                                .child(button("confirm-no", "Cancel").on_click(cx.listener(|s, _, _, cx| {
                                    s.confirm = None;
                                    cx.notify();
                                })))
                                .child(primary("confirm-yes", "Move to Trash").on_click(cx.listener(|s, _, _, cx| s.do_trash(cx)))),
                        ),
                )
                .into_any_element(),
        )
    }

    fn render_toast(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = self.toast.as_ref()?;
        let can_undo = t.undo.is_some() && clean::can_undo();
        Some(
            div()
                .absolute()
                .bottom(px(44.0))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.0))
                        .px(px(16.0))
                        .py(px(9.0))
                        .rounded(px(10.0))
                        .bg(theme::raised())
                        .border_1()
                        .border_color(theme::line())
                        .shadow_lg()
                        .child(t.text.clone())
                        .when(can_undo, |d| d.child(button("undo", "Undo").on_click(cx.listener(|s, _, _, cx| s.do_undo(cx))))),
                )
                .into_any_element(),
        )
    }
}

fn ago(ts: i64) -> String {
    let s = (now() - ts).max(0);
    match s {
        0..=59 => "moments".into(),
        60..=3599 => format!("{} min", s / 60),
        3600..=86_399 => format!("{} h", s / 3600),
        _ => format!("{} days", s / 86_400),
    }
}

#[allow(dead_code)]
fn _kind(_: Kind) {}
