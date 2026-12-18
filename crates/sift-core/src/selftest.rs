//! A plain-text report a tester can send back: what was scanned, how fast,
//! whether our numbers match the OS, and what could not be read.
//! It holds no file contents and no user names beyond the paths scanned.

use crate::format::{bytes, count, duration_ms};
use crate::tree::{flags, Kind, Tree, ROOT};
use std::fmt::Write;
use std::fs;
use std::path::Path;

const SAMPLE: usize = 2000;

pub fn report(tree: &Tree) -> String {
    let m = &tree.meta;
    let mut s = String::new();
    let root = m.root_path();
    let _ = writeln!(s, "sift self-test report");
    let _ = writeln!(s, "=====================");
    let _ = writeln!(s, "sift version   {}", m.sift_version);
    let _ = writeln!(s, "platform       {} / {}", std::env::consts::OS, std::env::consts::ARCH);
    if let Some(v) = sysinfo::System::long_os_version() {
        let _ = writeln!(s, "os             {v}");
    }
    let _ = writeln!(s, "cpu threads    {}", std::thread::available_parallelism().map(|n| n.get()).unwrap_or(0));
    let _ = writeln!(s, "scanned        {}", root.display());
    let _ = writeln!(s, "one filesystem {}", m.one_file_system);
    let _ = writeln!(s);

    let secs = (m.duration_ms as f64 / 1000.0).max(0.001);
    let _ = writeln!(s, "Scan");
    let _ = writeln!(s, "  time         {}", duration_ms(m.duration_ms));
    let _ = writeln!(s, "  entries      {} ({}/s)", count(m.entries), count((m.entries as f64 / secs) as u64));
    let _ = writeln!(s, "  on disk      {} ({} bytes)", bytes(m.allocated), m.allocated);
    let _ = writeln!(s, "  file sizes   {} ({} bytes)", bytes(m.apparent), m.apparent);
    let _ = writeln!(s, "  hard links   {} extra links counted once", count(m.hardlink_dups));
    let _ = writeln!(s, "  mounts       {} other filesystems not entered", count(m.mount_points));
    let _ = writeln!(s, "  errors       {}", count(m.error_count));
    let _ = writeln!(s);

    // Compare with what the OS says about the disk the root is on.
    let disks = sysinfo::Disks::new_with_refreshed_list();
    let disk = disks
        .list()
        .iter()
        .filter(|d| root.starts_with(d.mount_point()))
        .max_by_key(|d| d.mount_point().as_os_str().len());
    let _ = writeln!(s, "Disk");
    match disk {
        Some(d) => {
            let used = d.total_space().saturating_sub(d.available_space());
            let _ = writeln!(s, "  mount        {}", d.mount_point().display());
            let _ = writeln!(s, "  filesystem   {}", d.file_system().to_string_lossy());
            let _ = writeln!(s, "  size         {}", bytes(d.total_space()));
            let _ = writeln!(s, "  used (OS)    {}", bytes(used));
            if d.mount_point() == root && used > 0 {
                let pct = m.allocated as f64 / used as f64 * 100.0;
                let _ = writeln!(s, "  scan / used  {pct:.1}%  (100% is ideal; lower means space we could not see)");
            } else {
                let _ = writeln!(s, "  scan / used  n/a (the scan root is not the mount point)");
            }
        }
        None => {
            let _ = writeln!(s, "  (no disk found for this path)");
        }
    }
    let _ = writeln!(s);

    // Re-read a spread of files and check the tree recorded them right.
    let files: Vec<_> = (0..tree.nodes.len() as u32).filter(|&i| tree.node(i).kind == Kind::File).collect();
    let step = (files.len() / SAMPLE).max(1);
    let (mut checked, mut same, mut differ, mut gone) = (0, 0, 0, 0);
    let mut examples = Vec::new();
    for &id in files.iter().step_by(step).take(SAMPLE) {
        checked += 1;
        let p = tree.path(id);
        match fs::symlink_metadata(&p) {
            Ok(md) if md.len() == tree.node(id).apparent => same += 1,
            Ok(md) => {
                differ += 1;
                if examples.len() < 5 {
                    examples.push(format!("    {} : recorded {}, now {}", p.display(), tree.node(id).apparent, md.len()));
                }
            }
            Err(_) => gone += 1,
        }
    }
    let _ = writeln!(s, "Spot check ({checked} files re-read)");
    let _ = writeln!(s, "  same         {same}");
    let _ = writeln!(s, "  changed      {differ}  (normal for logs and caches being written)");
    let _ = writeln!(s, "  missing      {gone}  (deleted since, or the path did not rebuild)");
    for e in examples {
        let _ = writeln!(s, "{e}");
    }
    let _ = writeln!(s);

    let _ = writeln!(s, "Largest at the top level");
    for c in tree.children(ROOT).take(12) {
        let n = tree.node(c);
        let pct = n.size() as f64 / tree.root().size().max(1) as f64 * 100.0;
        let mut tag = String::new();
        if n.has(flags::MOUNT_POINT) {
            tag.push_str("  [other filesystem]");
        }
        if n.has(flags::READ_ERROR) {
            tag.push_str("  [partly unreadable]");
        }
        let _ = writeln!(s, "  {:>10}  {pct:5.1}%  {}{tag}", bytes(n.size()), tree.name_lossy(c));
    }
    let _ = writeln!(s);

    let _ = writeln!(s, "Errors (first 30 of {})", count(m.error_count));
    for e in tree.errors.iter().take(30) {
        let _ = writeln!(s, "  {} : {}", e.path_lossy(), e.message);
    }
    s
}

/// A file name for the report, safe on every platform.
pub fn report_file_name(tree: &Tree) -> String {
    format!("sift-report-{}-{}.txt", std::env::consts::OS, tree.meta.scanned_at)
}

pub fn write_report(tree: &Tree, dir: &Path) -> std::io::Result<std::path::PathBuf> {
    let p = dir.join(report_file_name(tree));
    fs::write(&p, report(tree))?;
    Ok(p)
}
