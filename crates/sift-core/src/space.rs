//! How much deleting a folder would really free.
//!
//! On copy-on-write filesystems (btrfs, XFS with reflinks, APFS) a file's
//! data can be shared with a snapshot or a cloned copy: deleting it then
//! frees nothing. On Linux, FIEMAP marks such extents SHARED, and needs no
//! root. Elsewhere every byte counts as exclusive.

use rayon::prelude::*;
use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::Mutex;

#[derive(Default, Debug)]
pub struct Progress {
    pub files: AtomicU64,
    pub cancel: AtomicBool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Space {
    /// Bytes only these files use: freed on delete.
    pub exclusive: u64,
    /// Bytes shared with a snapshot or a reflinked copy: not freed.
    pub shared: u64,
    /// Bytes stored compressed (btrfs), counted at their full size above.
    pub compressed: u64,
    pub files: u64,
    pub errors: u64,
    /// False when this system can't tell shared from exclusive.
    pub measured: bool,
}

pub fn supported() -> bool {
    cfg!(target_os = "linux")
}

#[cfg(target_os = "linux")]
mod fiemap {
    use std::fs::File;
    use std::os::fd::AsRawFd;

    const FS_IOC_FIEMAP: libc::c_ulong = 0xC020_660B;
    const EXTENT_LAST: u32 = 0x1;
    const EXTENT_ENCODED: u32 = 0x8;
    const EXTENT_SHARED: u32 = 0x2000;
    const BATCH: usize = 128;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Extent {
        logical: u64,
        physical: u64,
        length: u64,
        reserved64: [u64; 2],
        flags: u32,
        reserved: [u32; 3],
    }

    #[repr(C)]
    struct Request {
        start: u64,
        length: u64,
        flags: u32,
        mapped: u32,
        count: u32,
        reserved: u32,
        extents: [Extent; BATCH],
    }

    /// (exclusive, shared, compressed) bytes of one file.
    pub fn file(f: &File) -> std::io::Result<(u64, u64, u64)> {
        let (mut excl, mut shared, mut comp) = (0, 0, 0);
        let mut start = 0u64;
        loop {
            let mut req = Request {
                start,
                length: u64::MAX - start,
                flags: 0,
                mapped: 0,
                count: BATCH as u32,
                reserved: 0,
                extents: [Extent::default(); BATCH],
            };
            // SAFETY: req is a correctly laid out fiemap request with room
            // for BATCH extents, as the kernel expects.
            let r = unsafe { libc::ioctl(f.as_raw_fd(), FS_IOC_FIEMAP as _, &mut req as *mut Request) };
            if r < 0 {
                return Err(std::io::Error::last_os_error());
            }
            if req.mapped == 0 {
                break;
            }
            let mut last = false;
            for e in &req.extents[..req.mapped as usize] {
                if e.flags & EXTENT_SHARED != 0 {
                    shared += e.length;
                } else {
                    excl += e.length;
                }
                if e.flags & EXTENT_ENCODED != 0 {
                    comp += e.length;
                }
                last |= e.flags & EXTENT_LAST != 0;
                start = e.logical + e.length;
            }
            if last {
                break;
            }
        }
        Ok((excl, shared, comp))
    }
}

/// Measure every file below `root` (or `root` itself, if a file).
pub fn measure(root: &Path, p: &Progress) -> io::Result<Space> {
    let mut files = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    let meta = std::fs::symlink_metadata(root)?;
    if meta.is_file() {
        files.push(root.to_path_buf());
        stack.clear();
    }
    let mut errors = 0;
    while let Some(dir) = stack.pop() {
        if p.cancel.load(Relaxed) {
            break;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else {
            errors += 1;
            continue;
        };
        for ent in rd.flatten() {
            match ent.file_type() {
                Ok(t) if t.is_dir() => stack.push(ent.path()),
                Ok(t) if t.is_file() => files.push(ent.path()),
                _ => {}
            }
        }
    }
    let seen: Mutex<HashSet<(u64, u64)>> = Mutex::new(HashSet::new());
    let total = Mutex::new(Space { errors, measured: supported(), ..Default::default() });
    files.par_iter().for_each(|f: &PathBuf| {
        if p.cancel.load(Relaxed) {
            return;
        }
        let r = one(f, &seen);
        p.files.fetch_add(1, Relaxed);
        let mut t = total.lock().unwrap();
        match r {
            Ok(Some((e, s, c))) => {
                t.exclusive += e;
                t.shared += s;
                t.compressed += c;
                t.files += 1;
            }
            Ok(None) => {}
            Err(_) => t.errors += 1,
        }
    });
    Ok(total.into_inner().unwrap())
}

/// One file's bytes; None for a hard link already counted.
fn one(f: &Path, seen: &Mutex<HashSet<(u64, u64)>>) -> io::Result<Option<(u64, u64, u64)>> {
    let file = std::fs::File::open(f)?;
    let md = file.metadata()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if md.nlink() > 1 && !seen.lock().unwrap().insert((md.dev(), md.ino())) {
            return Ok(None);
        }
    }
    #[cfg(target_os = "linux")]
    {
        let _ = &md;
        fiemap::file(&file).map(Some)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = seen;
        Ok(Some((md.len(), 0, 0)))
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    #[test]
    fn reflinked_copy_is_shared() {
        // In the build folder: often btrfs on Fedora; tmpfs has no FIEMAP.
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let a = dir.path().join("a.bin");
        std::fs::write(&a, vec![7u8; 4 << 20]).unwrap();
        let p = super::Progress::default();
        let Ok(alone) = super::measure(&a, &p) else { return };
        if alone.exclusive == 0 {
            return; // no FIEMAP here
        }
        assert!(alone.exclusive >= 4 << 20, "{alone:?}");
        let b = dir.path().join("b.bin");
        let ok = std::process::Command::new("cp").arg("--reflink=always").arg(&a).arg(&b).status().is_ok_and(|s| s.success());
        if !ok {
            return; // not a reflink-capable filesystem
        }
        let both = super::measure(&a, &p).unwrap();
        assert!(both.shared >= 4 << 20, "after a reflink copy the data is shared: {both:?}");
        assert_eq!(both.exclusive, 0, "{both:?}");
    }
}
