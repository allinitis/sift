//! What changed between two scans of the same place.

use crate::tree::{NodeId, Tree, ROOT};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Added,
    Removed,
    Changed,
}

#[derive(Clone, Debug)]
pub struct Change {
    pub depth: usize,
    pub name: String,
    pub is_dir: bool,
    pub old: u64,
    pub new: u64,
    pub status: Status,
    /// The entry in the newer scan, if it still exists.
    pub new_node: Option<NodeId>,
}

impl Change {
    pub fn delta(&self) -> i64 {
        self.new as i64 - self.old as i64
    }
}

/// Changes as a tree in display order: each entry is followed by its
/// changed children, biggest change first. Only entries that changed by at
/// least `min_delta` bytes are shown or descended into.
pub fn diff(old: &Tree, new: &Tree, min_delta: u64, max_depth: usize) -> Vec<Change> {
    let mut out = Vec::new();
    walk(old, new, Some(ROOT), Some(ROOT), 0, min_delta, max_depth, &mut out);
    out
}

fn size(t: &Tree, id: Option<NodeId>) -> u64 {
    id.map(|i| t.node(i).size()).unwrap_or(0)
}

#[allow(clippy::too_many_arguments)]
fn walk(
    old: &Tree,
    new: &Tree,
    o: Option<NodeId>,
    n: Option<NodeId>,
    depth: usize,
    min_delta: u64,
    max_depth: usize,
    out: &mut Vec<Change>,
) {
    let (os, ns) = (size(old, o), size(new, n));
    let any = n.map(|i| new.node(i)).or(o.map(|i| old.node(i))).unwrap();
    out.push(Change {
        depth,
        name: if depth == 0 {
            new.meta.root_path().display().to_string()
        } else if let Some(i) = n {
            new.name_lossy(i).into_owned()
        } else {
            old.name_lossy(o.unwrap()).into_owned()
        },
        is_dir: any.is_dir(),
        old: os,
        new: ns,
        status: match (o, n) {
            (None, _) => Status::Added,
            (_, None) => Status::Removed,
            _ => Status::Changed,
        },
        new_node: n,
    });
    if depth >= max_depth {
        return;
    }

    let mut pairs: HashMap<&[u8], (Option<NodeId>, Option<NodeId>)> = HashMap::new();
    if let Some(o) = o {
        for c in old.children(o) {
            pairs.entry(old.name(c)).or_default().0 = Some(c);
        }
    }
    if let Some(n) = n {
        for c in new.children(n) {
            pairs.entry(new.name(c)).or_default().1 = Some(c);
        }
    }
    let mut pairs: Vec<_> = pairs
        .into_values()
        .map(|(a, b)| (a, b, size(new, b) as i64 - size(old, a) as i64))
        .filter(|&(_, _, d)| d.unsigned_abs() >= min_delta && d != 0)
        .collect();
    pairs.sort_by_key(|&(_, _, d)| std::cmp::Reverse(d.unsigned_abs()));
    for (a, b, _) in pairs {
        walk(old, new, a, b, depth + 1, min_delta, max_depth, out);
    }
}
