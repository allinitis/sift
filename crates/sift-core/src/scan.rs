//! The parallel scanner. Each directory is read on a rayon task; its
//! subdirectories become further tasks, so all cores stay busy on wide
//! and deep trees alike.

use crate::platform::{self, Meta};
use crate::tree::{flags, Kind, Node, NodeId, ScanError, ScanMeta, Tree, NO_NODE};
use rayon::prelude::*;
use std::collections::{HashSet, VecDeque};
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::Mutex;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const MAX_KEPT_ERRORS: usize = 10_000;

#[derive(Clone, Debug)]
pub struct ScanOptions {
    /// Stay on the filesystem the root is on (like `du -x`). On btrfs this
    /// also stops at subvolumes, which is what Baobab does.
    pub one_file_system: bool,
    /// Directories that are listed but never descended into.
    pub excludes: Vec<PathBuf>,
    /// Worker threads; 0 means one per core.
    pub threads: usize,
}

impl Default for ScanOptions {
    fn default() -> Self {
        ScanOptions { one_file_system: true, excludes: platform::default_excludes(), threads: 0 }
    }
}

/// Live counters a UI can read while a scan runs, and a cancel switch.
#[derive(Default, Debug)]
pub struct Progress {
    pub entries: AtomicU64,
    pub bytes: AtomicU64,
    pub errors: AtomicU64,
    pub cancel: AtomicBool,
}

struct Ctx<'a> {
    opts: &'a ScanOptions,
    progress: &'a Progress,
    root_dev: u64,
    cluster: u64,
    errors: Mutex<Vec<ScanError>>,
    linked_files: AtomicU64,
    mount_points: AtomicU64,
}

impl Ctx<'_> {
    fn error(&self, path: &Path, err: &io::Error) {
        self.progress.errors.fetch_add(1, Relaxed);
        let mut errs = self.errors.lock().unwrap();
        if errs.len() < MAX_KEPT_ERRORS {
            errs.push(ScanError {
                path: platform::name_to_bytes(path.as_os_str()),
                message: err.to_string(),
            });
        }
    }
}

/// A node while the scan is running: owns its children.
struct Temp {
    name: OsString,
    kind: Kind,
    flags: u8,
    apparent: u64,
    allocated: u64,
    items: u64,
    mtime: i64,
    /// (device, inode) of a file with more than one hard link.
    link: Option<(u64, u64)>,
    children: Vec<Temp>,
}

impl Temp {
    fn new(name: OsString, m: &Meta) -> Temp {
        Temp {
            name,
            kind: m.kind,
            flags: 0,
            apparent: m.apparent,
            allocated: m.allocated,
            items: 0,
            mtime: m.mtime,
            link: None,
            children: Vec::new(),
        }
    }

    fn counted(&self) -> bool {
        self.flags & flags::HARDLINK_DUP == 0
    }

    /// Add the children's totals to this directory's own size.
    fn aggregate(&mut self) {
        for c in &self.children {
            if c.counted() {
                self.apparent += c.apparent;
                self.allocated += c.allocated;
            }
            self.items += 1 + c.items;
            self.mtime = self.mtime.max(c.mtime);
        }
    }

    fn descend(&self) -> bool {
        self.kind == Kind::Dir && self.flags & (flags::MOUNT_POINT | flags::EXCLUDED) == 0
    }
}

/// Scan `root` and build its tree.
pub fn scan(root: &Path, opts: &ScanOptions, progress: &Progress) -> io::Result<Tree> {
    let started = Instant::now();
    let scanned_at = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let root = std::path::absolute(root)?;
    // Follow a symlink given as the root itself; never below it.
    let md = fs::metadata(&root)?;
    let m = platform::meta(&md);

    let ctx = Ctx {
        opts,
        progress,
        root_dev: m.dev,
        cluster: platform::cluster_size(&root),
        errors: Mutex::new(Vec::new()),
        linked_files: AtomicU64::new(0),
        mount_points: AtomicU64::new(0),
    };

    let mut top = Temp::new(root.clone().into_os_string(), &m);
    let mut hardlink_dups = 0;
    if top.kind == Kind::Dir {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(opts.threads)
            .stack_size(16 << 20)
            .thread_name(|i| format!("sift-scan-{i}"))
            .build()
            .map_err(io::Error::other)?;
        pool.install(|| {
            fill(&mut top, &root, &ctx);
            // Which hard link counts must not depend on thread timing, or
            // sizes would hop between folders from one scan to the next.
            // Like du, the first in path order counts.
            if ctx.linked_files.load(Relaxed) > 0 {
                let mut seen = HashSet::new();
                mark_hardlinks(&mut top, &mut seen, &mut hardlink_dups);
            }
            aggregate_all(&mut top);
        });
    }

    let (nodes, names) = flatten(top);
    let mut errors = ctx.errors.into_inner().unwrap();
    errors.sort_by(|a, b| a.path.cmp(&b.path));
    let r = &nodes[0];
    let meta = ScanMeta {
        root: platform::name_to_bytes(root.as_os_str()),
        platform: platform::PLATFORM.to_string(),
        sift_version: env!("CARGO_PKG_VERSION").to_string(),
        scanned_at,
        duration_ms: started.elapsed().as_millis() as u64,
        entries: nodes.len() as u64,
        allocated: r.allocated,
        apparent: r.apparent,
        error_count: progress.errors.load(Relaxed),
        hardlink_dups,
        mount_points: ctx.mount_points.load(Relaxed),
        one_file_system: opts.one_file_system,
    };
    Ok(Tree { meta, nodes, names, errors })
}

fn fill(dir: &mut Temp, path: &Path, ctx: &Ctx) {
    if ctx.progress.cancel.load(Relaxed) {
        return;
    }
    let rd = match fs::read_dir(path) {
        Ok(rd) => rd,
        Err(e) => {
            dir.flags |= flags::READ_ERROR;
            ctx.error(path, &e);
            return;
        }
    };

    let mut kids = Vec::new();
    for ent in rd {
        let ent = match ent {
            Ok(e) => e,
            Err(e) => {
                dir.flags |= flags::READ_ERROR;
                ctx.error(path, &e);
                continue;
            }
        };
        // DirEntry::metadata never follows symlinks, and on Windows it
        // comes free with the directory listing.
        let md = match ent.metadata() {
            Ok(md) => md,
            Err(e) => {
                dir.flags |= flags::READ_ERROR;
                ctx.error(&ent.path(), &e);
                continue;
            }
        };
        let mut m = platform::meta(&md);
        if m.kind == Kind::File {
            m.allocated = platform::allocated(|| ent.path(), &md, &m, ctx.cluster);
        }
        let mut t = Temp::new(ent.file_name(), &m);

        match m.kind {
            Kind::File if m.nlink > 1 => {
                t.link = Some((m.dev, m.ino));
                ctx.linked_files.fetch_add(1, Relaxed);
            }
            Kind::Dir => {
                if ctx.opts.one_file_system && m.dev != ctx.root_dev {
                    t.flags |= flags::MOUNT_POINT;
                    ctx.mount_points.fetch_add(1, Relaxed);
                } else if !ctx.opts.excludes.is_empty() && ctx.opts.excludes.iter().any(|x| *x == ent.path()) {
                    t.flags |= flags::EXCLUDED;
                }
            }
            _ => {}
        }

        ctx.progress.entries.fetch_add(1, Relaxed);
        // Live estimate only: extra hard links are still counted here.
        ctx.progress.bytes.fetch_add(t.allocated, Relaxed);
        kids.push(t);
    }

    kids.par_iter_mut().filter(|t| t.descend()).for_each(|t| {
        let sub = path.join(&t.name);
        fill(t, &sub, ctx);
    });
    dir.children = kids;
}

/// Flag every hard link after the first, visiting entries in name order.
fn mark_hardlinks(dir: &mut Temp, seen: &mut HashSet<(u64, u64)>, dups: &mut u64) {
    dir.children.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    for c in &mut dir.children {
        if let Some(key) = c.link
            && !seen.insert(key)
        {
            c.flags |= flags::HARDLINK_DUP;
            *dups += 1;
        }
        if c.kind == Kind::Dir {
            mark_hardlinks(c, seen, dups);
        }
    }
}

/// Add up every directory, bottom up, in parallel.
fn aggregate_all(dir: &mut Temp) {
    dir.children.par_iter_mut().filter(|c| c.kind == Kind::Dir).for_each(aggregate_all);
    dir.aggregate();
}

/// Turn the owned tree into the flat arena, breadth first, so each
/// node's children are contiguous. Children are sorted largest first.
fn flatten(top: Temp) -> (Vec<Node>, Vec<u8>) {
    let total = 1 + top.items as usize;
    let mut nodes = Vec::with_capacity(total);
    let mut names = Vec::with_capacity(total * 12);
    let mut queue: VecDeque<(NodeId, Vec<Temp>)> = VecDeque::new();

    let (node, kids) = split(top, NO_NODE, &mut names);
    nodes.push(node);
    queue.push_back((0, kids));

    while let Some((pid, mut kids)) = queue.pop_front() {
        kids.sort_unstable_by(|a, b| b.allocated.cmp(&a.allocated).then_with(|| a.name.cmp(&b.name)));
        let first = nodes.len() as NodeId;
        nodes[pid as usize].first_child = first;
        nodes[pid as usize].child_count = kids.len() as u32;
        for k in kids {
            let id = nodes.len() as NodeId;
            let (n, grandkids) = split(k, pid, &mut names);
            nodes.push(n);
            if !grandkids.is_empty() {
                queue.push_back((id, grandkids));
            }
        }
    }
    names.shrink_to_fit();
    (nodes, names)
}

fn split(t: Temp, parent: NodeId, names: &mut Vec<u8>) -> (Node, Vec<Temp>) {
    let bytes = platform::name_to_bytes(&t.name);
    let name_at = names.len() as u32;
    names.extend_from_slice(&bytes);
    let node = Node {
        name_at,
        name_len: bytes.len() as u32,
        parent,
        first_child: NO_NODE,
        child_count: 0,
        kind: t.kind,
        flags: t.flags,
        apparent: t.apparent,
        allocated: t.allocated,
        items: t.items,
        mtime: t.mtime,
    };
    (node, t.children)
}
