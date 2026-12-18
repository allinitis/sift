//! The search language. Terms are joined by AND; a leading `-` negates.
//!
//! ```text
//! report              name contains "report" (any case)
//! *.iso  photo-??.jpg name matches a glob
//! "two words"         a name with a space
//! size>500M size<1k   decimal units (k M G T); KiB MiB GiB for binary
//! age>1y age<7d       modified longer / less ago than (h d w m y)
//! ext:iso,qcow2       any of these extensions
//! kind:video,model    by category (video audio image doc archive disk model code program data)
//! type:file type:dir  files, folders or links
//! in:node_modules     inside a folder whose name contains this; with a / it matches the path
//! depth<3             levels below the scanned folder
//! junk                found by a junk rule (app and `sift junk`)
//! dupe                has an identical copy (after a duplicate search)
//! -in:.git -ext:log   anything negated
//! ```

use crate::kinds::{self, Category};
use crate::tree::{Kind, NodeId, Tree};
use rayon::prelude::*;
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cmp {
    Gt,
    Lt,
    Eq,
}

impl Cmp {
    fn test<T: PartialOrd>(self, a: T, b: T) -> bool {
        match self {
            Cmp::Gt => a > b,
            Cmp::Lt => a < b,
            Cmp::Eq => a == b,
        }
    }
}

#[derive(Clone, Debug)]
pub enum Pred {
    Name(Vec<u8>),
    Glob(Vec<u8>),
    Size(Cmp, u64),
    Age(Cmp, i64),
    Ext(Vec<String>),
    Category(Vec<Category>),
    Type(Kind),
    In(Vec<u8>),
    InPath(String),
    Depth(Cmp, usize),
    Junk,
    Dupe,
}

#[derive(Clone, Debug)]
pub struct Term {
    pub neg: bool,
    pub pred: Pred,
}

#[derive(Clone, Debug, Default)]
pub struct Query {
    pub terms: Vec<Term>,
}

/// Things a query may ask about that the tree alone doesn't know.
#[derive(Default)]
pub struct Context<'a> {
    pub now: i64,
    /// Nodes found by junk rules.
    pub junk: Option<&'a HashSet<NodeId>>,
    /// Files with an identical copy.
    pub dupes: Option<&'a HashSet<NodeId>>,
}

pub fn parse_size(s: &str) -> Option<u64> {
    let s = s.trim().to_ascii_lowercase();
    let split = s.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(s.len());
    let (num, unit) = s.split_at(split);
    let n: f64 = num.parse().ok()?;
    let mul: f64 = match unit.trim() {
        "" | "b" => 1.0,
        "k" | "kb" => 1e3,
        "m" | "mb" => 1e6,
        "g" | "gb" => 1e9,
        "t" | "tb" => 1e12,
        "kib" => 1024.0,
        "mib" => 1024.0 * 1024.0,
        "gib" => 1024.0 * 1024.0 * 1024.0,
        "tib" => 1024f64.powi(4),
        _ => return None,
    };
    Some((n * mul) as u64)
}

/// "7d" → seconds.
pub fn parse_age(s: &str) -> Option<i64> {
    let s = s.trim().to_ascii_lowercase();
    let split = s.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(s.len());
    let (num, unit) = s.split_at(split);
    let n: f64 = num.parse().ok()?;
    let day = 86_400.0;
    let mul = match unit {
        "h" => 3600.0,
        "" | "d" => day,
        "w" => 7.0 * day,
        "m" | "mo" => 30.44 * day,
        "y" => 365.25 * day,
        _ => return None,
    };
    Some((n * mul) as i64)
}

fn tokens(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    for c in s.chars() {
        match c {
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn cmp_value(rest: &str) -> Option<(Cmp, &str)> {
    let rest = rest.trim_start_matches(':');
    if let Some(v) = rest.strip_prefix(">=").or(rest.strip_prefix('>')) {
        Some((Cmp::Gt, v))
    } else if let Some(v) = rest.strip_prefix("<=").or(rest.strip_prefix('<')) {
        Some((Cmp::Lt, v))
    } else if let Some(v) = rest.strip_prefix('=') {
        Some((Cmp::Eq, v))
    } else {
        None
    }
}

impl Query {
    pub fn parse(s: &str) -> Result<Query, String> {
        let mut terms = Vec::new();
        for tok in tokens(s) {
            let (neg, t) = match tok.strip_prefix('-') {
                Some(rest) if !rest.is_empty() => (true, rest.to_string()),
                _ => (false, tok.clone()),
            };
            let lower = t.to_lowercase();
            let pred = if let Some(r) = lower.strip_prefix("size") {
                let (c, v) = cmp_value(r).ok_or(format!("{t}: write size>100M or size<1k"))?;
                Pred::Size(c, parse_size(v).ok_or(format!("{t}: I don't know the size {v:?}"))?)
            } else if let Some(r) = lower.strip_prefix("age").or(lower.strip_prefix("modified")) {
                let (c, v) = cmp_value(r).ok_or(format!("{t}: write age>1y or age<7d"))?;
                Pred::Age(c, parse_age(v).ok_or(format!("{t}: I don't know the age {v:?}"))?)
            } else if let Some(r) = lower.strip_prefix("depth") {
                let (c, v) = cmp_value(r).ok_or(format!("{t}: write depth<3"))?;
                Pred::Depth(c, v.parse().map_err(|_| format!("{t}: depth is a number"))?)
            } else if let Some(v) = lower.strip_prefix("ext:") {
                Pred::Ext(v.split(',').map(|e| e.trim_start_matches('.').to_string()).filter(|e| !e.is_empty()).collect())
            } else if let Some(v) = lower.strip_prefix("kind:") {
                let mut cats = Vec::new();
                for k in v.split(',') {
                    cats.push(Category::parse(k).ok_or(format!(
                        "{t}: kinds are video, audio, image, doc, archive, disk, model, code, program, data"
                    ))?);
                }
                Pred::Category(cats)
            } else if let Some(v) = lower.strip_prefix("type:") {
                Pred::Type(match v {
                    "file" | "f" => Kind::File,
                    "dir" | "d" | "folder" => Kind::Dir,
                    "link" | "symlink" | "l" => Kind::Symlink,
                    _ => return Err(format!("{t}: type is file, dir or link")),
                })
            } else if let Some(v) = lower.strip_prefix("in:") {
                if v.contains('/') || v.contains('\\') {
                    Pred::InPath(v.replace('\\', "/"))
                } else {
                    Pred::In(v.as_bytes().to_vec())
                }
            } else if lower == "junk" {
                Pred::Junk
            } else if lower == "dupe" || lower == "dupes" || lower == "duplicate" {
                Pred::Dupe
            } else if lower.contains('*') || lower.contains('?') {
                Pred::Glob(lower.into_bytes())
            } else {
                Pred::Name(lower.into_bytes())
            };
            terms.push(Term { neg, pred });
        }
        Ok(Query { terms })
    }

    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }

    pub fn needs(&self, p: fn(&Pred) -> bool) -> bool {
        self.terms.iter().any(|t| p(&t.pred))
    }

    pub fn matches(&self, tree: &Tree, id: NodeId, cx: &Context) -> bool {
        self.terms.iter().all(|t| t.neg != test(&t.pred, tree, id, cx))
    }
}

fn test(p: &Pred, tree: &Tree, id: NodeId, cx: &Context) -> bool {
    let n = tree.node(id);
    match p {
        Pred::Name(s) => contains_ci(tree.name(id), s),
        Pred::Glob(g) => glob_ci(tree.name(id), g),
        Pred::Size(c, v) => c.test(n.size(), *v),
        Pred::Age(c, secs) => c.test(cx.now - n.mtime, *secs),
        Pred::Ext(exts) => n.kind == Kind::File && tree.extension(id).is_some_and(|e| exts.contains(&e)),
        Pred::Category(cats) => n.kind == Kind::File && cats.contains(&kinds::of(tree, id)),
        Pred::Type(k) => n.kind == *k,
        Pred::In(s) => tree.ancestors(id).any(|a| contains_ci(tree.name(a), s)),
        Pred::InPath(s) => {
            let p = tree.path(id).to_string_lossy().to_lowercase().replace('\\', "/");
            p.contains(s.as_str())
        }
        Pred::Depth(c, d) => c.test(tree.depth(id), *d),
        Pred::Junk => cx.junk.is_some_and(|j| j.contains(&id) || tree.ancestors(id).any(|a| j.contains(&a))),
        Pred::Dupe => cx.dupes.is_some_and(|d| d.contains(&id)),
    }
}

/// ASCII case-insensitive substring test; `needle` is already lowercase.
pub fn contains_ci(hay: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.len() > hay.len() {
        return false;
    }
    if !needle.is_ascii() {
        return String::from_utf8_lossy(hay).to_lowercase().contains(&*String::from_utf8_lossy(needle));
    }
    hay.windows(needle.len()).any(|w| w.eq_ignore_ascii_case(needle))
}

/// `*` and `?` glob, ASCII case-insensitive, over the whole name.
pub fn glob_ci(name: &[u8], pat: &[u8]) -> bool {
    let (mut n, mut p) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while n < name.len() {
        if p < pat.len() && (pat[p] == b'?' || pat[p].eq_ignore_ascii_case(&name[n])) {
            n += 1;
            p += 1;
        } else if p < pat.len() && pat[p] == b'*' {
            star = Some(p);
            mark = n;
            p += 1;
        } else if let Some(s) = star {
            p = s + 1;
            mark += 1;
            n = mark;
        } else {
            return false;
        }
    }
    while p < pat.len() && pat[p] == b'*' {
        p += 1;
    }
    p == pat.len()
}

pub struct Found {
    /// Largest first, at most the limit asked for.
    pub hits: Vec<NodeId>,
    pub count: usize,
    /// Bytes of all matches, counting nested matches once.
    pub bytes: u64,
    /// Every match (for highlighting).
    pub all: HashSet<NodeId>,
}

pub fn search(tree: &Tree, q: &Query, cx: &Context, limit: usize) -> Found {
    let all: Vec<NodeId> =
        (1..tree.nodes.len() as NodeId).into_par_iter().filter(|&id| q.matches(tree, id, cx)).collect();
    let set: HashSet<NodeId> = all.iter().copied().collect();
    let bytes = all
        .iter()
        .filter(|&&id| !tree.ancestors(id).any(|a| set.contains(&a)))
        .map(|&id| tree.node(id).size())
        .sum();
    let mut hits = all.clone();
    let k = limit.min(hits.len());
    if k > 0 && k < hits.len() {
        hits.select_nth_unstable_by_key(k - 1, |&i| std::cmp::Reverse(tree.node(i).size()));
    }
    hits.truncate(k);
    hits.sort_by_key(|&i| std::cmp::Reverse(tree.node(i).size()));
    Found { count: all.len(), hits, bytes, all: set }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs_and_units() {
        assert!(glob_ci(b"Photo-01.JPG", b"photo-??.jpg"));
        assert!(glob_ci(b"a.tar.gz", b"*.gz"));
        assert!(!glob_ci(b"a.tar.gz", b"*.zip"));
        assert!(glob_ci(b"anything", b"*"));
        assert_eq!(parse_size("500M"), Some(500_000_000));
        assert_eq!(parse_size("1.5gb"), Some(1_500_000_000));
        assert_eq!(parse_size("1KiB"), Some(1024));
        assert_eq!(parse_age("7d"), Some(7 * 86_400));
        assert!(contains_ci(b"MyReport.PDF", b"report"));
    }

    #[test]
    fn parses() {
        let q = Query::parse(r#"size>1G age>1y ext:iso,qcow2 -in:node_modules "my file" kind:video"#).unwrap();
        assert_eq!(q.terms.len(), 6);
        assert!(q.terms[3].neg);
        assert!(Query::parse("size>lots").is_err());
        assert!(Query::parse("kind:bananas").is_err());
    }
}
