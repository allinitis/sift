//! Moving things to the Trash, and bringing them back.
//!
//! sift never deletes: everything goes to the system's Trash (Recycle Bin
//! on Windows). Undo restores from there on Linux and Windows; on macOS
//! Finder's "Put Back" does it.

use std::path::PathBuf;

/// Builds made for testers can't remove anything: SIFT_READ_ONLY set at
/// build time, or at run time.
pub fn read_only() -> bool {
    option_env!("SIFT_READ_ONLY").is_some() || std::env::var_os("SIFT_READ_ONLY").is_some()
}

pub fn trash(paths: &[PathBuf]) -> Result<(), String> {
    if read_only() {
        return Err("this copy of sift is read-only".into());
    }
    trash::delete_all(paths).map_err(|e| e.to_string())
}

pub fn can_undo() -> bool {
    cfg!(any(target_os = "linux", target_os = "windows"))
}

/// Restore these paths from the Trash. Returns how many came back.
#[cfg(any(target_os = "linux", target_os = "windows"))]
pub fn undo(paths: &[PathBuf]) -> Result<usize, String> {
    let items = trash::os_limited::list().map_err(|e| e.to_string())?;
    // The newest trashed copy of each path.
    let mut pick: Vec<trash::TrashItem> = Vec::new();
    for p in paths {
        if let Some(it) = items
            .iter()
            .filter(|it| it.original_path() == *p)
            .max_by_key(|it| it.time_deleted)
        {
            pick.push(it.clone());
        }
    }
    let n = pick.len();
    trash::os_limited::restore_all(pick).map_err(|e| e.to_string())?;
    Ok(n)
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
pub fn undo(_: &[PathBuf]) -> Result<usize, String> {
    Err("Open the Trash in Finder and choose Put Back".into())
}
