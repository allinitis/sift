//! Everything that differs between Linux, macOS and Windows lives here.
//! The rest of the core only sees [`Meta`] and byte-encoded names.

use crate::tree::Kind;
use std::borrow::Cow;
use std::ffi::OsStr;
use std::fs::{FileType, Metadata};
use std::path::PathBuf;

/// The OS tag stored in every saved scan. Names are stored in the
/// platform's own encoding, so a scan only loads on the OS that made it.
pub const PLATFORM: &str = std::env::consts::OS;

/// What the scanner needs to know about one directory entry.
#[derive(Clone, Copy, Debug)]
pub struct Meta {
    pub kind: Kind,
    /// Length in bytes, as `ls -l` shows it.
    pub apparent: u64,
    /// Bytes the filesystem allocated for it, as `du` shows it.
    pub allocated: u64,
    /// Modification time, seconds since the Unix epoch.
    pub mtime: i64,
    /// Device id: a different value means another filesystem.
    pub dev: u64,
    pub ino: u64,
    pub nlink: u64,
}

pub fn kind_of(ft: FileType) -> Kind {
    if ft.is_symlink() {
        Kind::Symlink
    } else if ft.is_dir() {
        Kind::Dir
    } else if ft.is_file() {
        Kind::File
    } else {
        Kind::Other
    }
}

#[cfg(unix)]
pub fn meta(md: &Metadata) -> Meta {
    use std::os::unix::fs::MetadataExt;
    Meta {
        kind: kind_of(md.file_type()),
        apparent: md.len(),
        // st_blocks is always in 512-byte units, whatever the block size.
        allocated: md.blocks().saturating_mul(512),
        mtime: md.mtime(),
        dev: md.dev(),
        ino: md.ino(),
        nlink: md.nlink(),
    }
}

#[cfg(not(unix))]
pub fn meta(md: &Metadata) -> Meta {
    // Allocated space is refined by `allocated` (it needs the path).
    // TODO(windows): file ids for hard links.
    let mtime = md
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    Meta {
        kind: kind_of(md.file_type()),
        apparent: md.len(),
        allocated: md.len(),
        mtime,
        dev: 0,
        ino: 0,
        nlink: 1,
    }
}

/// Bytes per allocation unit of the volume holding `root`: Windows only
/// (0 elsewhere, where st_blocks already says what's allocated).
pub fn cluster_size(root: &std::path::Path) -> u64 {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceW;
        let Some(volume) = root.ancestors().last() else { return 4096 };
        let wide: Vec<u16> = volume.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let (mut spc, mut bps, mut free, mut total) = (0u32, 0u32, 0u32, 0u32);
        // SAFETY: a NUL-terminated wide string and four valid out-pointers.
        let ok = unsafe { GetDiskFreeSpaceW(wide.as_ptr(), &mut spc, &mut bps, &mut free, &mut total) };
        if ok != 0 && spc > 0 && bps > 0 { spc as u64 * bps as u64 } else { 4096 }
    }
    #[cfg(not(windows))]
    {
        let _ = root;
        0
    }
}

/// A file's allocated bytes where the metadata alone can't tell (Windows:
/// compressed, sparse and cloud files ask NTFS; the rest round up to whole
/// clusters). Elsewhere: what [`meta`] found.
pub fn allocated(path: impl FnOnce() -> std::path::PathBuf, md: &Metadata, m: &Meta, cluster: u64) -> u64 {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::GetCompressedFileSizeW;
        const COMPRESSED: u32 = 0x800;
        const SPARSE: u32 = 0x200;
        const OFFLINE: u32 = 0x1000;
        const RECALL_ON_OPEN: u32 = 0x4_0000;
        const RECALL_ON_DATA_ACCESS: u32 = 0x40_0000;
        let round = |n: u64| if cluster > 1 { n.div_ceil(cluster) * cluster } else { n };
        if md.file_attributes() & (COMPRESSED | SPARSE | OFFLINE | RECALL_ON_OPEN | RECALL_ON_DATA_ACCESS) == 0 {
            return round(m.apparent);
        }
        let wide: Vec<u16> = path().as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let mut high = 0u32;
        // SAFETY: a NUL-terminated wide string and a valid out-pointer.
        let low = unsafe { GetCompressedFileSizeW(wide.as_ptr(), &mut high) };
        if low == u32::MAX {
            // Could be a real size ending in all ones; GetLastError tells.
            // SAFETY: no arguments.
            if unsafe { windows_sys::Win32::Foundation::GetLastError() } != 0 {
                return round(m.apparent);
            }
        }
        round(((high as u64) << 32) | low as u64)
    }
    #[cfg(not(windows))]
    {
        let _ = (path, md, cluster);
        m.allocated
    }
}

/// Encode a file name for storage.
pub fn name_to_bytes(name: &OsStr) -> Box<[u8]> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        name.as_bytes().into()
    }
    #[cfg(not(unix))]
    {
        name.as_encoded_bytes().into()
    }
}

/// Decode a stored file name.
pub fn name_from_bytes(bytes: &[u8]) -> Cow<'_, OsStr> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Cow::Borrowed(OsStr::from_bytes(bytes))
    }
    #[cfg(not(unix))]
    {
        // Windows names are WTF-8 here; nearly always valid UTF-8.
        match std::str::from_utf8(bytes) {
            Ok(s) => Cow::Borrowed(OsStr::new(s)),
            Err(_) => Cow::Owned(String::from_utf8_lossy(bytes).into_owned().into()),
        }
    }
}

/// The folder to scan when asked for `path`. On macOS "/" is the sealed,
/// read-only system volume and everything of yours lives on the Data
/// volume (firmlinked into /Users, /Applications …), so "/" means that.
pub fn effective_root(path: &std::path::Path) -> std::path::PathBuf {
    if cfg!(target_os = "macos") && path == std::path::Path::new("/") {
        std::path::PathBuf::from("/System/Volumes/Data")
    } else {
        path.to_path_buf()
    }
}

/// Paths never worth descending into, even when scanning across mounts.
pub fn default_excludes() -> Vec<PathBuf> {
    if cfg!(target_os = "linux") {
        ["/proc", "/sys", "/dev", "/run"].iter().map(PathBuf::from).collect()
    } else {
        Vec::new()
    }
}
