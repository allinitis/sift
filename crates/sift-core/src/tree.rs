//! The scanned tree: one flat arena of nodes. Children of a node sit next
//! to each other (`first_child .. first_child + child_count`), sorted by
//! size, largest first.

use crate::platform;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

pub type NodeId = u32;
pub const NO_NODE: NodeId = u32::MAX;
pub const ROOT: NodeId = 0;

pub mod flags {
    /// Another hard link to a file already counted: adds no space.
    pub const HARDLINK_DUP: u8 = 1;
    /// The directory, or part of it, could not be read.
    pub const READ_ERROR: u8 = 2;
    /// Another filesystem is mounted here; not descended into.
    pub const MOUNT_POINT: u8 = 4;
    /// Skipped by an exclude rule.
    pub const EXCLUDED: u8 = 8;
    /// Moved to the Trash or deleted since the scan.
    pub const REMOVED: u8 = 16;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Dir,
    File,
    Symlink,
    Other,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Node {
    /// The name's place in [`Tree::names`]: platform-encoded bytes. The
    /// root's name is its full path. One shared buffer instead of a heap
    /// string per entry roughly halves a scan's memory.
    pub name_at: u32,
    pub name_len: u32,
    pub parent: NodeId,
    pub first_child: NodeId,
    pub child_count: u32,
    pub kind: Kind,
    pub flags: u8,
    /// For a directory: its own size plus everything below it.
    pub apparent: u64,
    pub allocated: u64,
    /// Entries below this one (not counting itself).
    pub items: u64,
    /// For a directory: the newest modification time below it.
    pub mtime: i64,
}

impl Node {
    pub fn is_dir(&self) -> bool {
        self.kind == Kind::Dir
    }

    pub fn has(&self, flag: u8) -> bool {
        self.flags & flag != 0
    }

    /// Disk space this entry adds to its parent's total.
    pub fn size(&self) -> u64 {
        if self.has(flags::HARDLINK_DUP) { 0 } else { self.allocated }
    }

    pub fn apparent_size(&self) -> u64 {
        if self.has(flags::HARDLINK_DUP) { 0 } else { self.apparent }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ScanError {
    pub path: Box<[u8]>,
    pub message: String,
}

impl ScanError {
    pub fn path_lossy(&self) -> Cow<'_, str> {
        String::from_utf8_lossy(&self.path)
    }
}

/// The small summary saved uncompressed at the head of a scan file, so
/// listing scans never needs to load the trees.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ScanMeta {
    pub root: Box<[u8]>,
    pub platform: String,
    pub sift_version: String,
    /// Seconds since the Unix epoch.
    pub scanned_at: i64,
    pub duration_ms: u64,
    pub entries: u64,
    pub allocated: u64,
    pub apparent: u64,
    pub error_count: u64,
    pub hardlink_dups: u64,
    pub mount_points: u64,
    pub one_file_system: bool,
}

impl ScanMeta {
    pub fn root_path(&self) -> PathBuf {
        PathBuf::from(platform::name_from_bytes(&self.root).into_owned())
    }
}

#[derive(Clone, Debug)]
pub struct Tree {
    pub meta: ScanMeta,
    pub nodes: Vec<Node>,
    /// Every name, end to end (see [`Node::name_at`]).
    pub names: Vec<u8>,
    /// The first errors met (capped); `meta.error_count` has the total.
    pub errors: Vec<ScanError>,
}

impl Tree {
    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id as usize]
    }

    pub fn root(&self) -> &Node {
        self.node(ROOT)
    }

    pub fn name(&self, id: NodeId) -> &[u8] {
        let n = self.node(id);
        &self.names[n.name_at as usize..(n.name_at + n.name_len) as usize]
    }

    pub fn name_os(&self, id: NodeId) -> Cow<'_, OsStr> {
        platform::name_from_bytes(self.name(id))
    }

    pub fn name_lossy(&self, id: NodeId) -> Cow<'_, str> {
        String::from_utf8_lossy(self.name(id))
    }

    /// The lowercase extension of a file's name, without the dot.
    pub fn extension(&self, id: NodeId) -> Option<String> {
        let name = self.name(id);
        let dot = name.iter().rposition(|&b| b == b'.')?;
        if dot == 0 || dot + 1 == name.len() || name.len() - dot > 12 {
            return None;
        }
        Some(String::from_utf8_lossy(&name[dot + 1..]).to_lowercase())
    }

    /// Every node below `id` (not `id` itself), depth first.
    pub fn descendants(&self, id: NodeId) -> Descendants<'_> {
        Descendants { tree: self, stack: self.children(id).rev().collect() }
    }

    /// Ancestors from the parent up to the root.
    pub fn ancestors(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let mut cur = self.node(id).parent;
        std::iter::from_fn(move || {
            if cur == NO_NODE {
                return None;
            }
            let here = cur;
            cur = self.node(cur).parent;
            Some(here)
        })
    }

    pub fn is_ancestor(&self, a: NodeId, mut b: NodeId) -> bool {
        while b != NO_NODE {
            if a == b {
                return true;
            }
            b = self.node(b).parent;
        }
        false
    }

    pub fn children(&self, id: NodeId) -> std::ops::Range<NodeId> {
        let n = &self.nodes[id as usize];
        if n.child_count == 0 {
            0..0
        } else {
            n.first_child..n.first_child + n.child_count
        }
    }

    pub fn depth(&self, mut id: NodeId) -> usize {
        let mut d = 0;
        while self.node(id).parent != NO_NODE {
            id = self.node(id).parent;
            d += 1;
        }
        d
    }

    /// The full path of a node.
    pub fn path(&self, id: NodeId) -> PathBuf {
        let mut chain = Vec::new();
        let mut cur = id;
        while cur != NO_NODE {
            chain.push(cur);
            cur = self.node(cur).parent;
        }
        let mut path = PathBuf::new();
        for &n in chain.iter().rev() {
            path.push(self.name_os(n));
        }
        path
    }

    /// Find the node for a path inside the scanned root.
    pub fn find(&self, path: &Path) -> Option<NodeId> {
        let rel = path.strip_prefix(self.meta.root_path()).ok()?;
        let mut cur = ROOT;
        for comp in rel.components() {
            let want = platform::name_to_bytes(comp.as_os_str());
            cur = self.children(cur).find(|&c| *self.name(c) == *want)?;
        }
        Some(cur)
    }

    /// Mark a node as gone (moved to the Trash) and take its size and
    /// items off every folder above it.
    /// Returns what was taken off, for [`Tree::restore`].
    pub fn remove(&mut self, id: NodeId) -> Option<Removed> {
        let n = &self.nodes[id as usize];
        if n.has(flags::REMOVED) || id == ROOT {
            return None;
        }
        let removed = Removed { id, allocated: n.allocated, apparent: n.apparent, flags: n.flags };
        let (alloc, app, items) = (n.size(), n.apparent_size(), n.items + 1);
        let mut p = n.parent;
        while p != NO_NODE {
            let pn = &mut self.nodes[p as usize];
            pn.allocated = pn.allocated.saturating_sub(alloc);
            pn.apparent = pn.apparent.saturating_sub(app);
            pn.items = pn.items.saturating_sub(items);
            p = pn.parent;
        }
        let n = &mut self.nodes[id as usize];
        n.flags |= flags::REMOVED;
        n.allocated = 0;
        n.apparent = 0;
        self.meta.allocated = self.nodes[0].allocated;
        self.meta.apparent = self.nodes[0].apparent;
        Some(removed)
    }

    /// Undo a [`Tree::remove`] (the files came back from the Trash).
    pub fn restore(&mut self, r: Removed) {
        let n = &mut self.nodes[r.id as usize];
        if !n.has(flags::REMOVED) {
            return;
        }
        n.flags = r.flags;
        n.allocated = r.allocated;
        n.apparent = r.apparent;
        let (alloc, app, items) = (n.size(), n.apparent_size(), n.items + 1);
        let mut p = n.parent;
        while p != NO_NODE {
            let pn = &mut self.nodes[p as usize];
            pn.allocated += alloc;
            pn.apparent += app;
            pn.items += items;
            p = pn.parent;
        }
        self.meta.allocated = self.nodes[0].allocated;
        self.meta.apparent = self.nodes[0].apparent;
    }

    /// Look a child up by name.
    pub fn child_named(&self, id: NodeId, name: &[u8]) -> Option<NodeId> {
        self.children(id).find(|&c| self.name(c) == name)
    }
}

/// What [`Tree::remove`] took away.
#[derive(Clone, Copy, Debug)]
pub struct Removed {
    pub id: NodeId,
    allocated: u64,
    apparent: u64,
    flags: u8,
}

pub struct Descendants<'a> {
    tree: &'a Tree,
    stack: Vec<NodeId>,
}

impl Iterator for Descendants<'_> {
    type Item = NodeId;
    fn next(&mut self) -> Option<NodeId> {
        let id = self.stack.pop()?;
        self.stack.extend(self.tree.children(id).rev());
        Some(id)
    }
}
