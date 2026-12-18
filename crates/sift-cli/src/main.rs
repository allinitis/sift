use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use sift_core::diff::{self, Status};
use sift_core::format::{age, bytes, count, duration_ms, signed_bytes};
use sift_core::tree::flags;
use sift_core::{dupes as dup, junk as jnk, query, scan, selftest, store, Kind, NodeId, Progress, ScanOptions, Tree, ROOT};
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Duration;

#[derive(Parser)]
#[command(name = "sift", version, about = "See what fills your disk, and what can go.")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Scan a folder (default: your home), show it, and save the scan
    Scan {
        path: Option<PathBuf>,
        #[command(flatten)]
        scan: ScanArgs,
        #[command(flatten)]
        view: ViewArgs,
        /// Don't keep this scan
        #[arg(long)]
        no_save: bool,
    },
    /// Show a saved scan (default: the latest)
    Show {
        /// "latest", a number from `sift scans`, or a scan file
        scan: Option<String>,
        /// Start the view at this folder inside the scan
        #[arg(long)]
        at: Option<PathBuf>,
        #[command(flatten)]
        view: ViewArgs,
    },
    /// List saved scans, newest first
    Scans,
    /// The largest files (or folders) in a saved scan
    Top {
        scan: Option<String>,
        #[arg(short = 'n', default_value_t = 25)]
        n: usize,
        /// List folders instead of files
        #[arg(long)]
        dirs: bool,
    },
    /// What grew or shrank between two scans of the same folder
    Diff {
        /// Older scan (default: the scan before NEW of the same folder)
        old: Option<String>,
        /// Newer scan (default: the latest)
        new: Option<String>,
        /// Ignore changes smaller than this many MB
        #[arg(long, default_value_t = 10.0)]
        min_mb: f64,
        #[arg(short, long, default_value_t = 4)]
        depth: usize,
    },
    /// Search a saved scan: sift find 'size>1G age>1y -in:.git'
    Find {
        /// The query (see `sift find --help`)
        #[arg(required = true, num_args = 1.., long_help = QUERY_HELP)]
        query: Vec<String>,
        #[arg(long)]
        scan: Option<String>,
        #[arg(short = 'n', default_value_t = 40)]
        n: usize,
    },
    /// What's probably junk in a saved scan, and how to clear it
    Junk {
        scan: Option<String>,
        /// Show every finding, not just the 40 biggest
        #[arg(long)]
        all: bool,
    },
    /// Identical files, and folders that are copies of each other
    Dupes {
        scan: Option<String>,
        /// Ignore files smaller than this many MB
        #[arg(long, default_value_t = 1.0)]
        min_mb: f64,
        /// Only compare folders (no file reading at all)
        #[arg(long)]
        folders_only: bool,
        #[arg(short = 'n', default_value_t = 25)]
        n: usize,
    },
    /// How much deleting a folder would really free (shared with snapshots or copies, or not)
    Space { path: PathBuf },
    /// Scan, then write a report to send back to the developer
    SelfTest {
        path: Option<PathBuf>,
        #[command(flatten)]
        scan: ScanArgs,
    },
}

#[derive(clap::Args)]
struct ScanArgs {
    /// Also enter other filesystems mounted below the folder
    #[arg(long)]
    cross_mounts: bool,
    /// Don't enter this folder (can repeat)
    #[arg(long, value_name = "PATH")]
    exclude: Vec<PathBuf>,
    /// Worker threads (default: one per core)
    #[arg(long, default_value_t = 0)]
    threads: usize,
}

#[derive(clap::Args)]
struct ViewArgs {
    /// How many levels to show
    #[arg(short, long, default_value_t = 2)]
    depth: usize,
    /// At most this many entries per folder
    #[arg(short = 'n', long, default_value_t = 12)]
    top: usize,
    /// Hide entries smaller than this % of the whole
    #[arg(long, default_value_t = 0.1)]
    min_pct: f64,
    /// Show file sizes instead of space used on disk
    #[arg(long)]
    apparent: bool,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Scan { path, scan: sa, view, no_save } => {
            let tree = run_scan(path, &sa)?;
            print_tree(&tree, ROOT, &view);
            print_footer(&tree);
            if !no_save {
                let p = store::save_auto(&tree).context("saving the scan")?;
                eprintln!("saved  {}", p.display());
            }
        }
        Cmd::Show { scan, at, view } => {
            let tree = load(scan.as_deref())?;
            let start = match at {
                Some(p) => {
                    let p = std::path::absolute(&p)?;
                    tree.find(&p).with_context(|| format!("{} is not in this scan", p.display()))?
                }
                None => ROOT,
            };
            print_tree(&tree, start, &view);
            print_footer(&tree);
        }
        Cmd::Scans => list_scans()?,
        Cmd::Top { scan, n, dirs } => top(&load(scan.as_deref())?, n, dirs),
        Cmd::Diff { old, new, min_mb, depth } => run_diff(old, new, min_mb, depth)?,
        Cmd::Find { query, scan, n } => find(&load(scan.as_deref())?, &query.join(" "), n)?,
        Cmd::Junk { scan, all } => junk(&load(scan.as_deref())?, all),
        Cmd::Dupes { scan, min_mb, folders_only, n } => dupes(&load(scan.as_deref())?, min_mb, folders_only, n),
        Cmd::Space { path } => {
            let started = std::time::Instant::now();
            let s = sift_core::space::measure(&path, &sift_core::space::Progress::default())?;
            if !s.measured {
                println!("This system can't tell shared data apart; everything counts as freed.");
            }
            println!("{:>10}  would be freed", bytes(s.exclusive));
            println!("{:>10}  shared with snapshots or copies (stays on disk)", bytes(s.shared));
            if s.compressed > 0 {
                println!("{:>10}  of that is stored compressed (takes less on disk)", bytes(s.compressed));
            }
            eprintln!("{} files · {} unreadable · {}", count(s.files), count(s.errors), duration_ms(started.elapsed().as_millis() as u64));
        }
        Cmd::SelfTest { path, scan: sa } => {
            let tree = run_scan(path, &sa)?;
            let report = selftest::report(&tree);
            println!("{report}");
            let p = selftest::write_report(&tree, &std::env::current_dir()?)?;
            eprintln!("Report written to {}", p.display());
            eprintln!("Please send that file back. It lists folder names and sizes, nothing inside your files.");
        }
    }
    Ok(())
}

fn run_scan(path: Option<PathBuf>, sa: &ScanArgs) -> Result<Tree> {
    let path = match path {
        Some(p) => p,
        None => dirs_home()?,
    };
    let path = {
        let eff = sift_core::platform::effective_root(&path);
        if eff != path {
            eprintln!("note: scanning {} (where macOS keeps everything of yours) instead of {}", eff.display(), path.display());
        }
        eff
    };
    let mut opts = ScanOptions { one_file_system: !sa.cross_mounts, threads: sa.threads, ..Default::default() };
    for x in &sa.exclude {
        opts.excludes.push(std::path::absolute(x)?);
    }

    let progress = Progress::default();
    let done = AtomicBool::new(false);
    let tty = std::io::stderr().is_terminal();
    let tree = std::thread::scope(|s| {
        if tty {
            s.spawn(|| {
                let spin = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
                let mut i = 0;
                while !done.load(Relaxed) {
                    eprint!(
                        "\r\x1b[2K{} scanning {}  {} items  {}",
                        spin[i % spin.len()],
                        path.display(),
                        count(progress.entries.load(Relaxed)),
                        bytes(progress.bytes.load(Relaxed))
                    );
                    let _ = std::io::stderr().flush();
                    i += 1;
                    std::thread::sleep(Duration::from_millis(80));
                }
                eprint!("\r\x1b[2K");
            });
        }
        let r = scan(&path, &opts, &progress);
        done.store(true, Relaxed);
        r
    });
    tree.with_context(|| format!("scanning {}", path.display()))
}

fn dirs_home() -> Result<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(PathBuf::from)
        .context("no home folder; give a path")
}

/// "latest" or nothing → newest; "3" → third newest; else a file path.
fn resolve(spec: Option<&str>) -> Result<PathBuf> {
    let all = store::list()?;
    match spec {
        None | Some("latest") => all.first().map(|x| x.0.clone()).context("no saved scans yet; run `sift scan`"),
        Some(s) if s.parse::<usize>().is_ok() => {
            let i: usize = s.parse()?;
            if i == 0 || i > all.len() {
                bail!("there are {} saved scans; see `sift scans`", all.len());
            }
            Ok(all[i - 1].0.clone())
        }
        Some(s) => Ok(PathBuf::from(s)),
    }
}

fn load(spec: Option<&str>) -> Result<Tree> {
    let p = resolve(spec)?;
    store::load(&p).with_context(|| format!("loading {}", p.display()))
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

fn when(ts: i64) -> String {
    chrono::DateTime::from_timestamp(ts, 0)
        .map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default()
}

// ── tree view ───────────────────────────────────────────────────────────

fn bar(frac: f64, width: usize) -> String {
    const PARTS: [char; 8] = ['▏', '▎', '▍', '▌', '▋', '▊', '▉', '█'];
    let eighths = (frac.clamp(0.0, 1.0) * (width * 8) as f64).round() as usize;
    let mut s = "█".repeat(eighths / 8);
    if !eighths.is_multiple_of(8) {
        s.push(PARTS[eighths % 8 - 1]);
    }
    format!("{s:<width$}")
}

fn tags(n: &sift_core::Node) -> String {
    let mut t = String::new();
    if n.has(flags::MOUNT_POINT) {
        t.push_str("  [other filesystem]");
    }
    if n.has(flags::EXCLUDED) {
        t.push_str("  [excluded]");
    }
    if n.has(flags::READ_ERROR) {
        t.push_str("  [unreadable]");
    }
    if n.has(flags::HARDLINK_DUP) {
        t.push_str("  [hard link]");
    }
    if n.kind == Kind::Symlink {
        t.push_str("  →");
    }
    t
}

fn print_tree(tree: &Tree, start: NodeId, v: &ViewArgs) {
    let size = |id: NodeId| {
        let n = tree.node(id);
        if v.apparent { n.apparent_size() } else { n.size() }
    };
    let whole = size(start).max(1) as f64;
    let now = now();
    let bold = std::io::stdout().is_terminal();
    let (b, r) = if bold { ("\x1b[1m", "\x1b[0m") } else { ("", "") };

    println!("{:>10}  {:>6}  {:10}  {:>9}  {:>9}  ", "Size", "%", "", "Items", "Modified");
    let line = |id: NodeId, prefix: &str, name: String| {
        let n = tree.node(id);
        let f = size(id) as f64 / whole;
        let items = if n.is_dir() { count(n.items) } else { String::new() };
        let (bb, rr) = if n.is_dir() { (b, r) } else { ("", "") };
        println!(
            "{:>10}  {:>5.1}%  {}  {:>9}  {:>9}  {prefix}{bb}{name}{rr}{}",
            bytes(size(id)),
            f * 100.0,
            bar(f, 10),
            items,
            age(n.mtime, now),
            tags(n)
        );
    };
    line(start, "", tree.path(start).display().to_string());
    walk(tree, start, String::new(), 1, v, whole, &size, &line);
}

#[allow(clippy::too_many_arguments)]
fn walk(
    tree: &Tree,
    id: NodeId,
    prefix: String,
    depth: usize,
    v: &ViewArgs,
    whole: f64,
    size: &dyn Fn(NodeId) -> u64,
    line: &dyn Fn(NodeId, &str, String),
) {
    if depth > v.depth {
        return;
    }
    let min = (whole * v.min_pct / 100.0) as u64;
    let mut kids: Vec<NodeId> = tree.children(id).collect();
    if v.apparent {
        kids.sort_by_key(|&c| std::cmp::Reverse(size(c)));
    }
    let shown: Vec<NodeId> = kids.iter().copied().filter(|&c| size(c) >= min.max(1)).take(v.top).collect();
    let hidden = kids.len() - shown.len();
    let hidden_size: u64 = kids.iter().filter(|c| !shown.contains(c)).map(|&c| size(c)).sum();

    for (i, &c) in shown.iter().enumerate() {
        let last = i + 1 == shown.len() && hidden == 0;
        let n = tree.node(c);
        let name = format!("{}{}", tree.name_lossy(c), if n.is_dir() { "/" } else { "" });
        line(c, &format!("{prefix}{}", if last { "└─ " } else { "├─ " }), name);
        if n.is_dir() {
            let deeper = format!("{prefix}{}", if last { "   " } else { "│  " });
            walk(tree, c, deeper, depth + 1, v, whole, size, line);
        }
    }
    if hidden > 0 {
        println!(
            "{:>10}  {:>6}  {:10}  {:>9}  {:>9}  {prefix}└─ … {} more",
            bytes(hidden_size),
            "",
            "",
            "",
            "",
            count(hidden as u64)
        );
    }
}

fn print_footer(tree: &Tree) {
    let m = &tree.meta;
    eprintln!();
    eprintln!(
        "{} items · {} on disk · {} of file data · scanned in {}",
        count(m.entries),
        bytes(m.allocated),
        bytes(m.apparent),
        duration_ms(m.duration_ms)
    );
    let mut notes = Vec::new();
    if m.hardlink_dups > 0 {
        notes.push(format!("{} hard links counted once", count(m.hardlink_dups)));
    }
    if m.mount_points > 0 {
        notes.push(format!("{} other filesystems not entered (--cross-mounts to include)", m.mount_points));
    }
    if m.error_count > 0 {
        notes.push(format!("{} entries unreadable (try sudo, or see `sift self-test`)", count(m.error_count)));
    }
    if !notes.is_empty() {
        eprintln!("{}", notes.join(" · "));
    }
}

// ── other commands ──────────────────────────────────────────────────────

fn list_scans() -> Result<()> {
    let all = store::list()?;
    if all.is_empty() {
        println!("No saved scans yet. They go in {}", store::scans_dir().display());
        return Ok(());
    }
    println!("{:>3}  {:16}  {:>10}  {:>10}  {:>8}  Folder", "#", "When", "Size", "Items", "Took");
    for (i, (_, m)) in all.iter().enumerate() {
        println!(
            "{:>3}  {:16}  {:>10}  {:>10}  {:>8}  {}",
            i + 1,
            when(m.scanned_at),
            bytes(m.allocated),
            count(m.entries),
            duration_ms(m.duration_ms),
            m.root_path().display()
        );
    }
    println!("\nKept in {}", store::scans_dir().display());
    Ok(())
}

fn top(tree: &Tree, n: usize, dirs: bool) {
    let want = if dirs { Kind::Dir } else { Kind::File };
    let mut ids: Vec<NodeId> =
        (1..tree.nodes.len() as NodeId).filter(|&i| tree.node(i).kind == want).collect();
    let n = n.min(ids.len());
    if n == 0 {
        return;
    }
    ids.select_nth_unstable_by_key(n - 1, |&i| std::cmp::Reverse(tree.node(i).size()));
    ids.truncate(n);
    ids.sort_by_key(|&i| std::cmp::Reverse(tree.node(i).size()));
    let now = now();
    for id in ids {
        let node = tree.node(id);
        println!("{:>10}  {:>9}  {}{}", bytes(node.size()), age(node.mtime, now), tree.path(id).display(), tags(node));
    }
}

fn run_diff(old: Option<String>, new: Option<String>, min_mb: f64, depth: usize) -> Result<()> {
    let new_path = resolve(new.as_deref())?;
    let new_tree = store::load(&new_path)?;
    let old_path = match old {
        Some(s) => resolve(Some(&s))?,
        None => {
            let root = new_tree.meta.root_path();
            store::list()?
                .into_iter()
                .filter(|(p, m)| m.root_path() == root && m.scanned_at < new_tree.meta.scanned_at && *p != new_path)
                .map(|(p, _)| p)
                .next()
                .with_context(|| format!("no earlier scan of {}; scan it again later and compare", root.display()))?
        }
    };
    let old_tree = store::load(&old_path)?;
    if old_tree.meta.root_path() != new_tree.meta.root_path() {
        eprintln!(
            "note: comparing different folders ({} and {})",
            old_tree.meta.root_path().display(),
            new_tree.meta.root_path().display()
        );
    }
    println!("{}  →  {}\n", when(old_tree.meta.scanned_at), when(new_tree.meta.scanned_at));
    let changes = diff::diff(&old_tree, &new_tree, (min_mb * 1e6) as u64, depth);
    for c in &changes {
        let indent = "   ".repeat(c.depth);
        let what = match c.status {
            Status::Added => "  (new)",
            Status::Removed => "  (gone)",
            Status::Changed => "",
        };
        println!(
            "{:>11}  {:>10} → {:<10}  {indent}{}{}{what}",
            signed_bytes(c.delta()),
            bytes(c.old),
            bytes(c.new),
            c.name,
            if c.is_dir && c.depth > 0 { "/" } else { "" }
        );
    }
    if changes.len() <= 1 {
        println!("\nNothing changed by more than {min_mb} MB.");
    }
    Ok(())
}


const QUERY_HELP: &str = "\
Terms are joined by AND; a leading - negates one.

  report              name contains \"report\" (any case)
  *.iso  photo-??.jpg name matches a glob
  \"two words\"         a name with a space
  size>500M size<1k   decimal units (k M G T); KiB MiB GiB for binary
  age>1y age<7d       modified longer / less ago than (h d w m y)
  ext:iso,qcow2       any of these extensions
  kind:video,model    video audio image doc archive disk model code program data
  type:file type:dir  files, folders or links
  in:node_modules     inside a folder whose name contains this (with / : the path)
  depth<3             levels below the scanned folder
  junk                found by a junk rule
  -in:.git -ext:log   anything negated

Examples:
  sift find kind:video size>1G age>1y
  sift find type:dir node_modules
  sift find ext:iso,dmg,img in:Downloads";

fn find(tree: &Tree, q: &str, n: usize) -> Result<()> {
    let q = query::Query::parse(q).map_err(|e| anyhow::anyhow!(e))?;
    let findings;
    let junk_set: std::collections::HashSet<NodeId>;
    let mut cx = query::Context { now: now(), ..Default::default() };
    if q.needs(|p| matches!(p, query::Pred::Junk)) {
        findings = jnk::find(tree, &jnk::Options::new(now()));
        junk_set = findings.iter().map(|f| f.node).collect();
        cx.junk = Some(&junk_set);
    }
    let started = std::time::Instant::now();
    let found = query::search(tree, &q, &cx, n);
    let now = now();
    for &id in &found.hits {
        let node = tree.node(id);
        println!(
            "{:>10}  {:>9}  {}{}{}",
            bytes(node.size()),
            age(node.mtime, now),
            tree.path(id).display(),
            if node.is_dir() { "/" } else { "" },
            tags(node)
        );
    }
    eprintln!(
        "\n{} matches · {} (nested matches counted once) · {} ms",
        count(found.count as u64),
        bytes(found.bytes),
        started.elapsed().as_millis()
    );
    Ok(())
}

fn junk(tree: &Tree, all: bool) {
    let started = std::time::Instant::now();
    let found = jnk::find(tree, &jnk::Options::new(now()));
    let total: u64 = found.iter().map(|f| f.bytes).sum();
    println!("Probably junk: {} in {} places\n", bytes(total), count(found.len() as u64));
    for (g, b, n) in jnk::by_group(&found) {
        println!("  {:>10}  {:<36} {} places", bytes(b), g.name(), n);
    }
    println!();
    let mut by_safety = [0u64; 3];
    for f in &found {
        by_safety[f.safety() as usize] += f.bytes;
    }
    println!(
        "  safe {}  ·  likely {}  ·  review first {}\n",
        bytes(by_safety[0]),
        bytes(by_safety[1]),
        bytes(by_safety[2])
    );
    for f in found.iter().take(if all { usize::MAX } else { 40 }) {
        let how = match f.rule.cleanup {
            jnk::Cleanup::Trash => "move to Trash".to_string(),
            jnk::Cleanup::Command(c) => format!("run: {c}"),
            jnk::Cleanup::Explain => "see why".to_string(),
        };
        println!(
            "{:>10}  {:<7} {:<28} {}",
            bytes(f.bytes),
            f.safety().name(),
            f.rule.title,
            tree.path(f.node).display()
        );
        let mut detail = vec![f.rule.why.to_string()];
        if let Some(n) = f.note() {
            detail.push(n);
        }
        detail.push(how);
        println!("{:>10}  {:<7} {}", "", "", detail.join(" · "));
    }
    if !all && found.len() > 40 {
        println!("… and {} more (--all)", found.len() - 40);
    }
    eprintln!("\n{} ms", started.elapsed().as_millis());
}

fn dupes(tree: &Tree, min_mb: f64, folders_only: bool, n: usize) {
    let started = std::time::Instant::now();
    let junk: std::collections::HashSet<NodeId> =
        jnk::find(tree, &jnk::Options::new(now())).into_iter().map(|f| f.node).collect();
    let folders = dup::folders(tree, (min_mb * 1e6).max(10e6) as u64, &junk);
    println!("Folders that are copies of each other (junk left out)\n");
    for m in folders.iter().take(n) {
        let label = if m.identical { "identical".to_string() } else { format!("{:.0}% same", m.similarity * 100.0) };
        for (i, &f) in m.folders.iter().enumerate() {
            if i == 0 {
                println!("{:>10}  {:<10}  {}", bytes(m.shared), label, tree.path(f).display());
            } else {
                println!("{:>10}  {:<10}  {}", "", "", tree.path(f).display());
            }
        }
    }
    eprintln!("({} ms)\n", started.elapsed().as_millis());
    if folders_only {
        return;
    }

    let progress = dup::Progress::default();
    let done = AtomicBool::new(false);
    let tty = std::io::stderr().is_terminal();
    let started = std::time::Instant::now();
    let groups = std::thread::scope(|s| {
        if tty {
            s.spawn(|| {
                while !done.load(Relaxed) {
                    let stage = ["grouping", "sampling", "hashing", "done"][progress.stage.load(Relaxed).min(3) as usize];
                    eprint!(
                        "\r\x1b[2K{stage} {}/{} files  {} / {}",
                        count(progress.files_done.load(Relaxed)),
                        count(progress.files_total.load(Relaxed)),
                        bytes(progress.bytes_done.load(Relaxed)),
                        bytes(progress.bytes_total.load(Relaxed))
                    );
                    std::thread::sleep(Duration::from_millis(100));
                }
                eprint!("\r\x1b[2K");
            });
        }
        let g = dup::files(tree, (min_mb * 1e6) as u64, &progress);
        done.store(true, Relaxed);
        g
    });
    let wasted: u64 = groups.iter().map(|g| g.wasted()).sum();
    println!("Identical files: {} could be freed in {} groups\n", bytes(wasted), count(groups.len() as u64));
    for g in groups.iter().take(n) {
        println!("{:>10}  {} copies of {}", bytes(g.wasted()), g.files.len(), bytes(g.size));
        for &f in &g.files {
            println!("{:>10}    {}", "", tree.path(f).display());
        }
    }
    eprintln!(
        "\n{} read in {}",
        bytes(progress.bytes_done.load(Relaxed)),
        duration_ms(started.elapsed().as_millis() as u64)
    );
}
