//! Duplicate files and near-identical folders.
//!
//! Files: same size → same first and last 16 KB → same BLAKE3 of the
//! whole file. Each stage only reads files still in a group, so most
//! files are never opened.
//!
//! Folders: identical trees are found from the scan alone (names and
//! sizes, hashed bottom up). Near-identical ones, such as `gnubg` and
//! `gnubg BACKUP`, are compared by the files they share.

use crate::tree::{Kind, NodeId, Tree, NO_NODE};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering::Relaxed};

#[derive(Default, Debug)]
pub struct Progress {
    /// 0 grouping, 1 sampling, 2 hashing whole files, 3 done.
    pub stage: AtomicU8,
    pub files_done: AtomicU64,
    pub files_total: AtomicU64,
    pub bytes_done: AtomicU64,
    pub bytes_total: AtomicU64,
    pub cancel: AtomicBool,
}

#[derive(Clone, Debug)]
pub struct Group {
    pub size: u64,
    /// Sorted by path.
    pub files: Vec<NodeId>,
}

impl Group {
    /// Space freed by keeping just one.
    pub fn wasted(&self) -> u64 {
        self.size * (self.files.len() as u64 - 1)
    }
}

const SAMPLE: usize = 16 * 1024;

fn sample(path: &std::path::Path, size: u64) -> Option<[u8; 32]> {
    let mut f = File::open(path).ok()?;
    let mut h = blake3::Hasher::new();
    let mut buf = vec![0u8; SAMPLE];
    let n = f.read(&mut buf).ok()?;
    h.update(&buf[..n]);
    if size > (SAMPLE * 2) as u64 {
        f.seek(SeekFrom::End(-(SAMPLE as i64))).ok()?;
        let n = f.read(&mut buf).ok()?;
        h.update(&buf[..n]);
    }
    Some(*h.finalize().as_bytes())
}

fn full(path: &std::path::Path, p: &Progress) -> Option<[u8; 32]> {
    let mut f = File::open(path).ok()?;
    let mut h = blake3::Hasher::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        if p.cancel.load(Relaxed) {
            return None;
        }
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        p.bytes_done.fetch_add(n as u64, Relaxed);
    }
    Some(*h.finalize().as_bytes())
}

/// Regroup each group by a key; drop groups left with one file.
fn refine<K: Eq + Hash + Send>(
    t: &Tree,
    groups: Vec<Vec<NodeId>>,
    key: impl Fn(NodeId) -> Option<K> + Sync,
    p: &Progress,
) -> Vec<Vec<NodeId>> {
    groups
        .into_par_iter()
        .flat_map_iter(|g| {
            let mut m: HashMap<K, Vec<NodeId>> = HashMap::new();
            for id in g {
                if p.cancel.load(Relaxed) {
                    break;
                }
                if let Some(k) = key(id) {
                    m.entry(k).or_default().push(id);
                }
                p.files_done.fetch_add(1, Relaxed);
            }
            let _ = t;
            m.into_values().filter(|v| v.len() > 1)
        })
        .collect()
}

/// Find files with identical content, at least `min_size` bytes.
/// Biggest waste first.
pub fn files(t: &Tree, min_size: u64, p: &Progress) -> Vec<Group> {
    p.stage.store(0, Relaxed);
    let mut by_size: HashMap<u64, Vec<NodeId>> = HashMap::new();
    for (i, n) in t.nodes.iter().enumerate() {
        if n.kind == Kind::File && n.size() >= min_size.max(1) && n.apparent >= min_size.max(1) {
            by_size.entry(n.apparent).or_default().push(i as NodeId);
        }
    }
    let groups: Vec<Vec<NodeId>> = by_size.into_values().filter(|v| v.len() > 1).collect();

    p.stage.store(1, Relaxed);
    p.files_done.store(0, Relaxed);
    p.files_total.store(groups.iter().map(|g| g.len() as u64).sum(), Relaxed);
    let groups = refine(t, groups, |id| sample(&t.path(id), t.node(id).apparent), p);

    p.stage.store(2, Relaxed);
    p.files_done.store(0, Relaxed);
    p.files_total.store(groups.iter().map(|g| g.len() as u64).sum(), Relaxed);
    p.bytes_total.store(groups.iter().flatten().map(|&id| t.node(id).apparent).sum(), Relaxed);
    let groups = refine(t, groups, |id| full(&t.path(id), p), p);

    let mut out: Vec<Group> = groups
        .into_iter()
        .map(|mut files| {
            files.sort_by_cached_key(|&id| t.path(id));
            Group { size: t.node(files[0]).apparent, files }
        })
        .collect();
    out.sort_by_key(|g| std::cmp::Reverse(g.wasted()));
    p.stage.store(3, Relaxed);
    out
}

#[derive(Clone, Debug)]
pub struct FolderMatch {
    /// Two or more folders that are copies of each other, by path.
    pub folders: Vec<NodeId>,
    /// 0..=1: for near copies, the lowest share of a folder's bytes
    /// found in another of the group.
    pub similarity: f32,
    /// Bytes present in all of them: roughly what removing one copy frees.
    pub shared: u64,
    /// True when names and sizes match all the way down.
    pub identical: bool,
}

/// Names too common to say anything about two folders being copies.
const GENERIC: &[&str] = &[
    "lib", "lib64", "src", "bin", "include", "share", "build", "debug", "release", "out", "target", "cache", "tmp",
    "temp", "test", "tests", "docs", "doc", "data", "assets", "res", "resources", "public", "static", "vendor",
    "dist", "deps", "python", "site", "packages", "modules", "local", "usr", "var", "etc", "home", "config",
    "scripts", "tools", "app", "apps", "images", "img", "icons", "fonts", "locale", "locales", "plugins", "models",
    "examples", "export", "exports", "media", "files", "backup", "backups", "new", "old", "misc", "main",
];

/// Inside installed-package folders copies are normal and not yours.
fn in_package_store(t: &Tree, id: NodeId) -> bool {
    std::iter::once(id).chain(t.ancestors(id)).any(|a| {
        let n = t.name(a);
        n == b"site-packages" || n == b"dist-packages" || n == b"node_modules" || n == b".git" || n.starts_with(b"python3.")
    })
}

/// Folders that are copies, or nearly, of each other, at least `min_size`.
/// `skip` leaves out folders (with everything in them), such as junk that
/// will be cleared anyway. Biggest first.
pub fn folders(t: &Tree, min_size: u64, skip: &HashSet<NodeId>) -> Vec<FolderMatch> {
    let n = t.nodes.len();
    // Bottom-up hash of each folder's shape: names, kinds and sizes.
    let mut h = vec![0u64; n];
    for id in (0..n as NodeId).rev() {
        let node = t.node(id);
        let mut s = DefaultHasher::new();
        if node.is_dir() {
            let mut kids: Vec<(&[u8], u64)> = t.children(id).map(|c| (t.name(c), h[c as usize])).collect();
            kids.sort_unstable();
            kids.hash(&mut s);
        } else {
            node.apparent.hash(&mut s);
            (node.kind as u8).hash(&mut s);
        }
        h[id as usize] = s.finish();
    }

    // Folders worth comparing at all.
    let mut skipped = vec![false; n];
    for id in 0..n as NodeId {
        let p = t.node(id).parent;
        skipped[id as usize] = skip.contains(&id) || (p != NO_NODE && skipped[p as usize]);
    }
    let eligible = |id: NodeId| {
        let node = t.node(id);
        node.is_dir() && node.size() >= min_size && node.items > 0 && !skipped[id as usize] && !in_package_store(t, id)
    };

    let mut out = Vec::new();

    // Identical trees: one group per shape.
    let mut by_hash: HashMap<u64, Vec<NodeId>> = HashMap::new();
    for id in 1..n as NodeId {
        if eligible(id) {
            by_hash.entry(h[id as usize]).or_default().push(id);
        }
    }
    for (_, mut g) in by_hash {
        if g.len() < 2 {
            continue;
        }
        // Drop members nested in another member.
        g.sort_unstable();
        let all = g.clone();
        g.retain(|&id| !all.iter().any(|&o| o != id && t.is_ancestor(o, id)));
        if g.len() < 2 {
            continue;
        }
        g.sort_by_cached_key(|&id| t.path(id));
        out.push(FolderMatch { shared: t.node(g[0]).size(), folders: g, similarity: 1.0, identical: true });
    }

    // Near copies: same name once copy-words are dropped, similar size.
    let mut by_name: HashMap<String, Vec<NodeId>> = HashMap::new();
    for id in 1..n as NodeId {
        if eligible(id) && t.node(id).items <= 300_000 {
            let key = normalise(&t.name_lossy(id));
            if key.len() >= 3 && !GENERIC.contains(&key.as_str()) {
                by_name.entry(key).or_default().push(id);
            }
        }
    }
    let identical_shape: HashSet<u64> =
        out.iter().map(|m| h[m.folders[0] as usize]).collect();
    let groups: Vec<Vec<NodeId>> = by_name.into_values().filter(|g| g.len() >= 2 && g.len() <= 40).collect();
    let pairs: Vec<(NodeId, NodeId, f32, u64)> = groups
        .par_iter()
        .flat_map_iter(|g| {
            let maps: HashMap<NodeId, HashMap<Vec<u8>, u64>> = g.iter().map(|&id| (id, file_map(t, id))).collect();
            let mut found = Vec::new();
            for (i, &a) in g.iter().enumerate() {
                for &b in &g[i + 1..] {
                    let (sa, sb) = (t.node(a).size(), t.node(b).size());
                    if sa.min(sb) * 2 < sa.max(sb)
                        || t.is_ancestor(a, b)
                        || t.is_ancestor(b, a)
                        || (h[a as usize] == h[b as usize] && identical_shape.contains(&h[a as usize]))
                    {
                        continue;
                    }
                    let (fa, fb) = (&maps[&a], &maps[&b]);
                    let shared: u64 = fa.iter().filter(|(p, s)| fb.get(*p) == Some(s)).map(|(_, s)| *s).sum();
                    let sim = shared as f32 / sa.max(sb) as f32;
                    if sim >= 0.5 {
                        found.push((a, b, sim, shared));
                    }
                }
            }
            found
        })
        .collect();

    // Join pairs that share a folder into one group.
    let mut parent: HashMap<NodeId, NodeId> = HashMap::new();
    fn root(p: &mut HashMap<NodeId, NodeId>, x: NodeId) -> NodeId {
        let mut r = x;
        while let Some(&up) = p.get(&r) {
            if up == r {
                break;
            }
            r = up;
        }
        p.insert(x, r);
        r
    }
    for &(a, b, _, _) in &pairs {
        parent.entry(a).or_insert(a);
        parent.entry(b).or_insert(b);
        let (ra, rb) = (root(&mut parent, a), root(&mut parent, b));
        if ra != rb {
            parent.insert(ra, rb);
        }
    }
    let mut clusters: HashMap<NodeId, FolderMatch> = HashMap::new();
    for &(a, b, sim, shared) in &pairs {
        let r = root(&mut parent, a);
        let m = clusters.entry(r).or_insert(FolderMatch { folders: Vec::new(), similarity: 1.0, shared: u64::MAX, identical: false });
        for x in [a, b] {
            if !m.folders.contains(&x) {
                m.folders.push(x);
            }
        }
        m.similarity = m.similarity.min(sim);
        m.shared = m.shared.min(shared);
    }
    for (_, mut m) in clusters {
        m.folders.sort_by_cached_key(|&id| t.path(id));
        out.push(m);
    }

    // A group nested inside another group's folders adds nothing new.
    let tops: Vec<Vec<NodeId>> = out.iter().map(|m| m.folders.clone()).collect();
    out.retain(|m| {
        !tops.iter().any(|top| {
            *top != m.folders && m.folders.iter().all(|&f| top.iter().any(|&o| o != f && t.is_ancestor(o, f)))
        })
    });
    // A group whose folders all belong to a bigger group says nothing new.
    let all: Vec<Vec<NodeId>> = out.iter().map(|m| m.folders.clone()).collect();
    out.retain(|m| !all.iter().any(|o| o.len() > m.folders.len() && m.folders.iter().all(|f| o.contains(f))));
    out.sort_by_key(|m| std::cmp::Reverse(m.shared * (m.folders.len() as u64 - 1)));
    out
}

/// "gnubg BACKUP", "gnubg (copy 2)", "gnubg-old", "DuDarlig-BACKUP-2025-x"
/// → "gnubg", "gnubg", "gnubg", "dudarlig": the name up to the first word
/// that marks a copy, letters only.
pub fn normalise(name: &str) -> String {
    const COPY_WORDS: &[&str] =
        &["backup", "backups", "bak", "copy", "kopie", "old", "orig", "original", "archive", "archived", "snapshot"];
    let lower = name.to_lowercase();
    let mut out = String::new();
    for word in lower.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()) {
        if COPY_WORDS.contains(&word) {
            break;
        }
        out.extend(word.chars().filter(|c| c.is_alphabetic()));
    }
    out
}

/// Every file below `root`: relative path → size.
fn file_map(t: &Tree, root: NodeId) -> HashMap<Vec<u8>, u64> {
    let mut m = HashMap::new();
    let mut stack: Vec<(NodeId, Vec<u8>)> = vec![(root, Vec::new())];
    while let Some((id, rel)) = stack.pop() {
        for c in t.children(id) {
            let mut p = rel.clone();
            p.push(b'/');
            p.extend_from_slice(t.name(c));
            let node = t.node(c);
            if node.is_dir() {
                stack.push((c, p));
            } else {
                m.insert(p, node.apparent);
            }
        }
    }
    m
}

#[cfg(test)]
mod tests {
    #[test]
    fn names() {
        assert_eq!(super::normalise("gnubg BACKUP"), "gnubg");
        assert_eq!(super::normalise("DuDarlig-BACKUP-2025-pre-federative"), "dudarlig");
        assert_eq!(super::normalise("gnubg-core"), "gnubgcore");
        assert_eq!(super::normalise("Photos (copy 2)"), "photos");
    }
}
