//! Saved scans. File layout:
//!
//! ```text
//! "SIFT" | version: u16 LE | meta length: u32 LE | meta (postcard)
//!        | body: lz4 (size-prepended) of postcard { nodes, errors }
//! ```
//! The meta sits uncompressed at the front so a list of scans is cheap.

use crate::platform;
use crate::tree::{Node, ScanError, ScanMeta, Tree};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Write};
use std::path::{Path, PathBuf};

const MAGIC: &[u8; 4] = b"SIFT";
const VERSION: u16 = 2;
pub const EXTENSION: &str = "sift";

#[derive(Serialize, Deserialize)]
struct Body {
    nodes: Vec<Node>,
    names: Vec<u8>,
    errors: Vec<ScanError>,
}

/// The same layout as [`Body`], borrowed, so saving copies nothing.
#[derive(Serialize)]
struct BodyRef<'a> {
    nodes: &'a [Node],
    #[serde(with = "serde_bytes_ref")]
    names: &'a [u8],
    errors: &'a [ScanError],
}

mod serde_bytes_ref {
    pub fn serialize<S: serde::Serializer>(b: &[u8], s: S) -> Result<S::Ok, S::Error> {
        // A Vec<u8> serializes as a sequence; match that exactly.
        use serde::ser::SerializeSeq;
        let mut seq = s.serialize_seq(Some(b.len()))?;
        for x in b {
            seq.serialize_element(x)?;
        }
        seq.end()
    }
}

fn bad(msg: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

/// Where scans are kept: `~/.local/share/sift/scans` on Linux,
/// `~/Library/Application Support/sift/scans` on macOS,
/// `%LOCALAPPDATA%\sift\scans` on Windows.
pub fn scans_dir() -> PathBuf {
    dirs::data_local_dir().unwrap_or_else(std::env::temp_dir).join("sift").join("scans")
}

pub fn save(tree: &Tree, path: &Path) -> io::Result<()> {
    let meta = postcard::to_allocvec(&tree.meta).map_err(bad)?;
    let body = BodyRef { nodes: &tree.nodes, names: &tree.names, errors: &tree.errors };
    let body = postcard::to_allocvec(&body).map_err(bad)?;
    let body = lz4_flex::compress_prepend_size(&body);

    let tmp = path.with_extension("partial");
    {
        let mut f = io::BufWriter::new(File::create(&tmp)?);
        f.write_all(MAGIC)?;
        f.write_all(&VERSION.to_le_bytes())?;
        f.write_all(&(meta.len() as u32).to_le_bytes())?;
        f.write_all(&meta)?;
        f.write_all(&body)?;
        f.into_inner().map_err(|e| e.into_error())?.sync_all()?;
    }
    fs::rename(&tmp, path)
}

/// How many scans of each folder are kept.
pub const KEEP_PER_ROOT: usize = 5;

/// Remove all but the newest `keep` scans of each folder. Returns how
/// many files went.
pub fn prune(keep: usize) -> io::Result<usize> {
    let mut seen: std::collections::HashMap<PathBuf, usize> = std::collections::HashMap::new();
    let mut removed = 0;
    for (path, meta) in list()? {
        let n = seen.entry(meta.root_path()).or_default();
        *n += 1;
        if *n > keep && fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}

/// Save into [`scans_dir`] under a name made from the time and the root,
/// then keep only the newest [`KEEP_PER_ROOT`] scans of that folder.
pub fn save_auto(tree: &Tree) -> io::Result<PathBuf> {
    let dir = scans_dir();
    fs::create_dir_all(&dir)?;
    let root: String = tree
        .meta
        .root_path()
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '_' })
        .collect();
    let root = root.trim_matches('_');
    let root = if root.is_empty() { "root" } else { root };
    let root: String = root.chars().take(60).collect();
    let path = dir.join(format!("{}-{}.{EXTENSION}", tree.meta.scanned_at, root));
    save(tree, &path)?;
    let _ = prune(KEEP_PER_ROOT);
    Ok(path)
}

fn read_head(r: &mut impl Read) -> io::Result<ScanMeta> {
    let mut magic = [0u8; 4];
    r.read_exact(&mut magic)?;
    if &magic != MAGIC {
        return Err(bad("not a sift scan file"));
    }
    let mut v = [0u8; 2];
    r.read_exact(&mut v)?;
    let v = u16::from_le_bytes(v);
    if v != VERSION {
        return Err(bad(format!("scan file version {v}; this sift reads version {VERSION}")));
    }
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let mut meta = vec![0u8; u32::from_le_bytes(len) as usize];
    r.read_exact(&mut meta)?;
    postcard::from_bytes(&meta).map_err(bad)
}

pub fn load_meta(path: &Path) -> io::Result<ScanMeta> {
    read_head(&mut BufReader::new(File::open(path)?))
}

pub fn load(path: &Path) -> io::Result<Tree> {
    let mut r = BufReader::new(File::open(path)?);
    let meta = read_head(&mut r)?;
    if meta.platform != platform::PLATFORM {
        return Err(bad(format!("this scan was made on {}, not {}", meta.platform, platform::PLATFORM)));
    }
    let mut body = Vec::new();
    r.read_to_end(&mut body)?;
    let body = lz4_flex::decompress_size_prepended(&body).map_err(bad)?;
    let body: Body = postcard::from_bytes(&body).map_err(bad)?;
    Ok(Tree { meta, nodes: body.nodes, names: body.names, errors: body.errors })
}

/// All saved scans, newest first. Unreadable files are skipped.
pub fn list() -> io::Result<Vec<(PathBuf, ScanMeta)>> {
    let dir = scans_dir();
    let mut out = Vec::new();
    let rd = match fs::read_dir(&dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(e),
    };
    for ent in rd.flatten() {
        let p = ent.path();
        if p.extension().is_some_and(|e| e == EXTENSION)
            && let Ok(m) = load_meta(&p)
        {
            out.push((p, m));
        }
    }
    out.sort_by(|a, b| b.1.scanned_at.cmp(&a.1.scanned_at));
    Ok(out)
}
