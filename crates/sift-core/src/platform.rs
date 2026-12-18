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
    // TODO(windows): GetCompressedFileSizeW for NTFS compression and
    // cloud placeholders, cluster rounding, and file ids for hard links.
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

/// Paths never worth descending into, even when scanning across mounts.
pub fn default_excludes() -> Vec<PathBuf> {
    if cfg!(target_os = "linux") {
        ["/proc", "/sys", "/dev", "/run"].iter().map(PathBuf::from).collect()
    } else {
        Vec::new()
    }
}
