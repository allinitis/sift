//! Junk detectors. Each rule says what it found, why it's probably junk,
//! how sure it is, and how to clean it. Rules are data: add a row to
//! [`RULES`]. Earlier rules win when two claim the same folder, so the
//! specific ones come before the general ones.
//!
//! Nothing here touches the disk: rules look only at the scanned tree.

use crate::tree::{Kind, NodeId, Tree, NO_NODE, ROOT};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Safety {
    /// Comes back by itself, or was meant to be thrown away.
    Safe,
    /// Almost certainly not needed; a quick look is wise.
    Likely,
    /// Could matter: look before removing.
    Review,
}

impl Safety {
    pub fn name(self) -> &'static str {
        match self {
            Safety::Safe => "safe",
            Safety::Likely => "likely",
            Safety::Review => "review",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Group {
    BuildOutput,
    Cache,
    Trash,
    Logs,
    Installer,
    Download,
    AiModel,
    System,
}

impl Group {
    pub fn name(self) -> &'static str {
        match self {
            Group::BuildOutput => "Build output",
            Group::Cache => "Caches",
            Group::Trash => "Trash",
            Group::Logs => "Logs and crash dumps",
            Group::Installer => "Installers and disk images",
            Group::Download => "Unfinished and unpacked downloads",
            Group::AiModel => "AI models",
            Group::System => "System leftovers",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Cleanup {
    /// Moving it to the Trash is fine.
    Trash,
    /// Better done with the tool that owns it.
    Command(&'static str),
    /// Explained, never removed by sift.
    Explain,
}

#[derive(Clone, Copy, Debug)]
pub enum Os {
    Any,
    Linux,
    Mac,
    Windows,
}

impl Os {
    fn here(self) -> bool {
        match self {
            Os::Any => true,
            Os::Linux => cfg!(target_os = "linux"),
            Os::Mac => cfg!(target_os = "macos"),
            Os::Windows => cfg!(windows),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Match {
    /// A folder with one of these names, next to a file or folder with one
    /// of `beside` (empty: anywhere).
    Dir { names: &'static [&'static str], beside: &'static [&'static str] },
    /// A folder with one of these names that holds one of `holding`.
    DirHolding { names: &'static [&'static str], holding: &'static [&'static str] },
    /// A folder whose name starts with this, next to one of `beside`.
    DirPrefix { prefix: &'static str, beside: &'static [&'static str] },
    /// These paths inside the home folder; `*` matches any one name.
    Home(&'static [&'static str]),
    /// Each folder inside these home paths, one finding per folder.
    HomeEach(&'static [&'static str]),
    /// These absolute paths.
    Abs(&'static [&'static str]),
    /// Files with these extensions, at least `min_mb` and `min_days` old,
    /// inside the home's Downloads folder if `downloads`.
    Files { exts: &'static [&'static str], min_mb: u64, min_days: i64, downloads: bool },
    /// Archives next to a folder with the same name: probably unpacked.
    Unpacked,
    /// Files called `core` or `core.<number>`.
    CoreDump,
    /// A Python venv (holds pyvenv.cfg) beside a project file. Venvs that
    /// apps manage for themselves have no project beside them.
    VenvInProject,
    /// Python caches in your own code (not inside installed packages).
    PyCache,
}

/// Places where removing anything by hand breaks the program that owns
/// them: container image layers, Flatpak installs, Time Machine. No rule
/// reports anything inside these.
const PROTECTED_HOME: &[&str] = &[
    ".local/share/containers",
    ".local/share/flatpak",
    ".local/share/Steam",
    ".docker",
    "Library/Containers",
    "Library/Group Containers",
    "Library/Mobile Documents",
    "snap",
];
const PROTECTED_ABS: &[&str] = &[
    "/var/lib/containers",
    "/var/lib/docker",
    "/var/lib/flatpak",
    "/var/lib/snapd",
    "/snap",
    "/nix/store",
    "/System",
    "/usr",
    "C:\\Windows\\System32",
];

#[derive(Debug)]
pub struct Rule {
    pub id: &'static str,
    pub title: &'static str,
    pub group: Group,
    pub safety: Safety,
    pub why: &'static str,
    pub cleanup: Cleanup,
    pub os: Os,
    pub matcher: Match,
}

use Cleanup::*;
use Match::*;
use Safety::*;

pub static RULES: &[Rule] = &[
    // ── build output: next to the file that builds it ─────────────────
    Rule { id: "rust-target", title: "Rust build output", group: Group::BuildOutput, safety: Likely,
        why: "Cargo rebuilds target/ on the next build.", cleanup: Command("cargo clean"), os: Os::Any,
        matcher: Dir { names: &["target"], beside: &["Cargo.toml"] } },
    Rule { id: "node-modules", title: "Node packages", group: Group::BuildOutput, safety: Likely,
        why: "npm install (or pnpm, yarn) fetches node_modules again.", cleanup: Trash, os: Os::Any,
        matcher: Dir { names: &["node_modules"], beside: &["package.json"] } },
    Rule { id: "python-venv", title: "Python virtual environment", group: Group::BuildOutput, safety: Likely,
        why: "A venv is rebuilt from requirements with pip install.", cleanup: Trash, os: Os::Any,
        matcher: VenvInProject },
    Rule { id: "python-cache", title: "Python bytecode", group: Group::BuildOutput, safety: Safe,
        why: "Python writes __pycache__ again when it runs.", cleanup: Trash, os: Os::Any,
        matcher: PyCache },
    Rule { id: "gradle-build", title: "Gradle / Android build output", group: Group::BuildOutput, safety: Likely,
        why: "Gradle rebuilds build/ and .gradle/ on the next build.", cleanup: Trash, os: Os::Any,
        matcher: Dir { names: &["build", ".gradle"], beside: &["build.gradle", "build.gradle.kts", "settings.gradle", "settings.gradle.kts"] } },
    Rule { id: "cmake-build", title: "CMake build folder", group: Group::BuildOutput, safety: Likely,
        why: "CMake makes the build folder again.", cleanup: Trash, os: Os::Any,
        matcher: DirPrefix { prefix: "cmake-build-", beside: &["CMakeLists.txt"] } },
    Rule { id: "cmake-build-dir", title: "CMake build folder", group: Group::BuildOutput, safety: Likely,
        why: "CMake makes the build folder again.", cleanup: Trash, os: Os::Any,
        matcher: DirHolding { names: &["build", "_build", "out"], holding: &["CMakeCache.txt"] } },
    Rule { id: "next-build", title: "Web framework build output", group: Group::BuildOutput, safety: Likely,
        why: "Rebuilt by the framework's build command.", cleanup: Trash, os: Os::Any,
        matcher: Dir { names: &[".next", ".nuxt", ".svelte-kit", ".parcel-cache", ".turbo", ".angular"], beside: &["package.json"] } },
    Rule { id: "zig-cache", title: "Zig build cache", group: Group::BuildOutput, safety: Safe,
        why: "Zig rebuilds its cache.", cleanup: Trash, os: Os::Any,
        matcher: Dir { names: &["zig-cache", ".zig-cache", "zig-out"], beside: &["build.zig"] } },
    Rule { id: "dart-tool", title: "Dart / Flutter build output", group: Group::BuildOutput, safety: Likely,
        why: "flutter pub get and flutter build recreate these.", cleanup: Command("flutter clean"), os: Os::Any,
        matcher: Dir { names: &[".dart_tool", "build"], beside: &["pubspec.yaml"] } },
    Rule { id: "xcode-derived", title: "Xcode DerivedData", group: Group::BuildOutput, safety: Safe,
        why: "Xcode rebuilds DerivedData for each project.", cleanup: Trash, os: Os::Mac,
        matcher: Home(&["Library/Developer/Xcode/DerivedData"]) },
    Rule { id: "xcode-device-support", title: "Old iOS device support", group: Group::BuildOutput, safety: Likely,
        why: "Xcode downloads symbols for a device again when it's plugged in.", cleanup: Trash, os: Os::Mac,
        matcher: Home(&["Library/Developer/Xcode/iOS DeviceSupport", "Library/Developer/Xcode/watchOS DeviceSupport"]) },
    Rule { id: "xcode-simulators", title: "iOS simulators", group: Group::BuildOutput, safety: Review,
        why: "Unused simulators can be removed with simctl.", cleanup: Command("xcrun simctl delete unavailable"), os: Os::Mac,
        matcher: Home(&["Library/Developer/CoreSimulator/Devices"]) },

    // ── AI models: big, deliberate, but often forgotten ────────────────
    Rule { id: "ollama", title: "Ollama models", group: Group::AiModel, safety: Review,
        why: "Models you no longer run can be removed; `ollama list` shows them.", cleanup: Command("ollama rm <model>"), os: Os::Any,
        matcher: Home(&[".ollama/models"]) },
    Rule { id: "huggingface", title: "Hugging Face model cache", group: Group::AiModel, safety: Review,
        why: "Downloaded models; fetched again when a program asks for them.", cleanup: Command("hf cache delete"), os: Os::Any,
        matcher: Home(&[".cache/huggingface"]) },
    Rule { id: "lm-studio", title: "LM Studio models", group: Group::AiModel, safety: Review,
        why: "Models you no longer use can be removed in LM Studio.", cleanup: Explain, os: Os::Any,
        matcher: Home(&[".lmstudio/models", ".cache/lm-studio/models"]) },

    // ── package-manager caches: re-downloaded when needed ──────────────
    Rule { id: "cargo-registry", title: "Cargo download cache", group: Group::Cache, safety: Safe,
        why: "Crates are downloaded again when a project needs them.", cleanup: Trash, os: Os::Any,
        matcher: Home(&[".cargo/registry/cache", ".cargo/registry/src", ".cargo/git/checkouts"]) },
    Rule { id: "npm-cache", title: "npm / pnpm / yarn cache", group: Group::Cache, safety: Safe,
        why: "Packages are downloaded again when needed.", cleanup: Trash, os: Os::Any,
        matcher: Home(&[".npm/_cacache", ".cache/yarn", ".local/share/pnpm/store", "AppData/Local/npm-cache", "Library/Caches/Yarn", "Library/pnpm/store"]) },
    Rule { id: "gradle-cache", title: "Gradle and Maven caches", group: Group::Cache, safety: Likely,
        why: "Downloaded again on the next build.", cleanup: Trash, os: Os::Any,
        matcher: Home(&[".gradle/caches", ".gradle/wrapper/dists", ".m2/repository"]) },
    Rule { id: "go-cache", title: "Go build cache", group: Group::Cache, safety: Safe,
        why: "Go rebuilds its cache.", cleanup: Command("go clean -cache"), os: Os::Any,
        matcher: Home(&[".cache/go-build", "Library/Caches/go-build", "AppData/Local/go-build"]) },
    Rule { id: "thumbnails", title: "Thumbnails", group: Group::Cache, safety: Safe,
        why: "Remade when you next look at the pictures.", cleanup: Trash, os: Os::Any,
        matcher: Home(&[".cache/thumbnails", ".thumbnails"]) },
    Rule { id: "flatpak-cache", title: "Flatpak app caches", group: Group::Cache, safety: Safe,
        why: "Each app rebuilds its own cache.", cleanup: Trash, os: Os::Linux,
        matcher: Home(&[".var/app/*/cache"]) },
    Rule { id: "homebrew-cache", title: "Homebrew downloads", group: Group::Cache, safety: Safe,
        why: "Old downloads of installed packages.", cleanup: Command("brew cleanup --prune=all"), os: Os::Mac,
        matcher: Home(&["Library/Caches/Homebrew"]) },
    Rule { id: "dnf-cache", title: "Package downloads (dnf)", group: Group::Cache, safety: Safe,
        why: "Already-installed packages and metadata.", cleanup: Command("sudo dnf clean all"), os: Os::Linux,
        matcher: Abs(&["/var/cache/libdnf5", "/var/cache/dnf", "/var/cache/PackageKit"]) },
    Rule { id: "apt-cache", title: "Package downloads (apt)", group: Group::Cache, safety: Safe,
        why: "Already-installed packages.", cleanup: Command("sudo apt clean"), os: Os::Linux,
        matcher: Abs(&["/var/cache/apt/archives"]) },
    Rule { id: "app-caches", title: "App cache", group: Group::Cache, safety: Likely,
        why: "Apps rebuild their caches; the app may be slower the first time.", cleanup: Trash, os: Os::Any,
        matcher: HomeEach(&[".cache", "Library/Caches", "AppData/Local/Temp"]) },

    // ── trash, logs, dumps ─────────────────────────────────────────────
    Rule { id: "trash", title: "Trash", group: Group::Trash, safety: Review,
        why: "Already thrown away, but still taking space until the Trash is emptied.", cleanup: Explain, os: Os::Any,
        matcher: Home(&[".local/share/Trash", ".Trash"]) },
    Rule { id: "journal", title: "System journal", group: Group::Logs, safety: Safe,
        why: "Old log entries; the newest are kept.", cleanup: Command("sudo journalctl --vacuum-size=500M"), os: Os::Linux,
        matcher: Abs(&["/var/log/journal"]) },
    Rule { id: "coredumps", title: "Crash dumps", group: Group::Logs, safety: Safe,
        why: "Memory dumps of programs that crashed; only useful for debugging.", cleanup: Command("sudo rm -f /var/lib/systemd/coredump/*"), os: Os::Linux,
        matcher: Abs(&["/var/lib/systemd/coredump", "/var/crash"]) },
    Rule { id: "win-crashdumps", title: "Crash dumps", group: Group::Logs, safety: Safe,
        why: "Memory dumps of programs that crashed.", cleanup: Trash, os: Os::Windows,
        matcher: Home(&["AppData/Local/CrashDumps"]) },
    Rule { id: "mac-logs", title: "Logs", group: Group::Logs, safety: Safe,
        why: "Old app logs.", cleanup: Trash, os: Os::Mac,
        matcher: Home(&["Library/Logs"]) },
    Rule { id: "core-files", title: "Core dump", group: Group::Logs, safety: Safe,
        why: "A memory dump left by a crash.", cleanup: Trash, os: Os::Any,
        matcher: CoreDump },
    Rule { id: "big-logs", title: "Large log file", group: Group::Logs, safety: Likely,
        why: "A log over 100 MB is rarely read again.", cleanup: Trash, os: Os::Any,
        matcher: Files { exts: &["log"], min_mb: 100, min_days: 0, downloads: false } },

    // ── Windows system leftovers ───────────────────────────────────────
    Rule { id: "windows-old", title: "Previous Windows installation", group: Group::System, safety: Likely,
        why: "Kept after an upgrade in case you roll back.", cleanup: Command("cleanmgr (Disk Cleanup → Previous Windows installations)"), os: Os::Windows,
        matcher: Abs(&["C:\\Windows.old"]) },
    Rule { id: "windows-update", title: "Windows Update downloads", group: Group::System, safety: Safe,
        why: "Updates that are already installed.", cleanup: Command("cleanmgr (Disk Cleanup → Windows Update Cleanup)"), os: Os::Windows,
        matcher: Abs(&["C:\\Windows\\SoftwareDistribution\\Download", "C:\\Windows\\ServiceProfiles\\NetworkService\\AppData\\Local\\Microsoft\\Windows\\DeliveryOptimization"]) },
    Rule { id: "windows-sxs", title: "Windows component store", group: Group::System, safety: Review,
        why: "Never delete WinSxS by hand. Windows can trim it safely.", cleanup: Command("Dism.exe /online /Cleanup-Image /StartComponentCleanup"), os: Os::Windows,
        matcher: Abs(&["C:\\Windows\\WinSxS"]) },
    Rule { id: "recycle-bin", title: "Recycle Bin", group: Group::Trash, safety: Review,
        why: "Already thrown away, but still taking space until emptied.", cleanup: Explain, os: Os::Windows,
        matcher: Abs(&["C:\\$Recycle.Bin"]) },

    // ── downloads ──────────────────────────────────────────────────────
    Rule { id: "partial-downloads", title: "Unfinished download", group: Group::Download, safety: Likely,
        why: "A download that never finished.", cleanup: Trash, os: Os::Any,
        matcher: Files { exts: &["part", "crdownload", "partial", "download", "!qb"], min_mb: 1, min_days: 2, downloads: false } },
    Rule { id: "unpacked", title: "Archive already unpacked", group: Group::Download, safety: Likely,
        why: "There's a folder of the same name right beside it.", cleanup: Trash, os: Os::Any,
        matcher: Unpacked },
    Rule { id: "old-installers", title: "Old installer", group: Group::Installer, safety: Likely,
        why: "Installers in Downloads are rarely needed once installed.", cleanup: Trash, os: Os::Any,
        matcher: Files { exts: &["iso", "dmg", "exe", "msi", "deb", "rpm", "appimage", "pkg", "flatpakref"], min_mb: 20, min_days: 30, downloads: true } },
];

#[derive(Clone, Debug)]
pub struct Finding {
    pub node: NodeId,
    pub rule: &'static Rule,
    pub bytes: u64,
    /// For build output: days since anything else in the project changed.
    pub idle_days: Option<i64>,
    /// For build output: a built app inside (an .apk, .ipa, installer…),
    /// which may be the only copy of that version.
    pub holds: Option<Built>,
}

/// A finished app found in build output.
#[derive(Clone, Debug)]
pub struct Built {
    pub name: String,
    /// A release build (or an installer), not a debug one.
    pub release: bool,
    /// How many such files there are.
    pub count: usize,
}

/// Apps and installers: what a build is *for*. Rebuilding them later can
/// fail (old toolchains, signing keys, dependencies gone), so they're never
/// counted as safely disposable.
const BUILT: &[&str] = &["apk", "aab", "ipa", "xcarchive", "msi", "msix", "appx", "dmg", "pkg", "appimage", "deb", "rpm", "snap", "flatpak"];

fn built_in(t: &Tree, id: NodeId) -> Option<Built> {
    let mut best: Option<Built> = None;
    let mut count = 0;
    for d in t.descendants(id) {
        let n = t.node(d);
        let Some(ext) = t.extension(d) else { continue };
        let ext = ext.to_ascii_lowercase();
        // .xcarchive is a folder; the rest are files.
        // Real apps are big; tiny matches are something else (test snapshots…).
        if !BUILT.contains(&ext.as_str()) || (n.is_dir() && ext != "xcarchive") || n.apparent < 100_000 && !n.is_dir() {
            continue;
        }
        count += 1;
        let name = t.name_lossy(d).into_owned();
        let lower = name.to_lowercase();
        let release = !lower.contains("debug") && (lower.contains("release") || !matches!(ext.as_str(), "apk"));
        if best.as_ref().is_none_or(|b| release && !b.release) {
            best = Some(Built { name, release, count: 0 });
        }
    }
    best.map(|b| Built { count, ..b })
}

impl Finding {
    /// Safety, adjusted: build output of a project untouched for months
    /// is safe; of one being worked on today, only likely.
    pub fn safety(&self) -> Safety {
        // A release build or installer may be the only copy of that version.
        match &self.holds {
            Some(b) if b.release => return Review,
            Some(_) => return Likely.max(self.rule.safety),
            None => {}
        }
        match (self.rule.group, self.idle_days) {
            (Group::BuildOutput, Some(d)) if d >= 60 && self.rule.safety == Likely => Safe,
            _ => self.rule.safety,
        }
    }

    /// Whether moving it to the Trash is a sound way to clear it: always
    /// for Trash rules, and for build output even when a command exists
    /// (removing target/ is what `cargo clean` does).
    pub fn trashable(&self) -> bool {
        match self.rule.cleanup {
            Cleanup::Trash => true,
            Cleanup::Command(_) => self.rule.group == Group::BuildOutput && self.rule.safety != Review,
            Cleanup::Explain => false,
        }
    }

    pub fn note(&self) -> Option<String> {
        if let Some(b) = &self.holds {
            let more = if b.count > 1 { format!(" and {} more built apps", b.count - 1) } else { String::new() };
            return Some(format!("holds {}{more}: keep a copy if you need that version", b.name));
        }
        let d = self.idle_days?;
        Some(match d {
            0 => "project changed today".into(),
            1 => "project changed yesterday".into(),
            2..=59 => format!("project untouched for {d} days"),
            60..=729 => format!("project untouched for {} months", d / 30),
            _ => format!("project untouched for {} years", d / 365),
        })
    }
}

pub struct Options {
    pub home: Option<PathBuf>,
    pub now: i64,
    /// Ignore findings smaller than this.
    pub min_bytes: u64,
}

impl Options {
    pub fn new(now: i64) -> Options {
        Options { home: home_dir(), now, min_bytes: 1_000_000 }
    }
}

pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from)
}

fn has_sibling(t: &Tree, id: NodeId, names: &[&str]) -> bool {
    let p = t.node(id).parent;
    p != NO_NODE && names.iter().any(|n| t.child_named(p, n.as_bytes()).is_some())
}

fn has_child(t: &Tree, id: NodeId, names: &[&str]) -> bool {
    names.iter().any(|n| t.child_named(id, n.as_bytes()).is_some())
}

fn name_in(t: &Tree, id: NodeId, names: &[&str]) -> bool {
    let name = t.name(id);
    names.iter().any(|n| n.as_bytes() == name)
}

/// Node ids for a path relative to `base`, with `*` matching any one name.
fn resolve(t: &Tree, base: NodeId, rel: &str) -> Vec<NodeId> {
    let mut cur = vec![base];
    for part in rel.split(['/', '\\']).filter(|p| !p.is_empty()) {
        let mut next = Vec::new();
        for c in cur {
            if part == "*" {
                next.extend(t.children(c).filter(|&k| t.node(k).is_dir()));
            } else if let Some(k) = t.child_named(c, part.as_bytes()) {
                next.push(k);
            }
        }
        cur = next;
    }
    cur
}

/// The node of an absolute path, if the scan reached it.
fn find_abs(t: &Tree, p: &Path) -> Option<NodeId> {
    t.find(p)
}

/// Newest change among a folder's other entries, in days ago.
fn idle_days(t: &Tree, id: NodeId, now: i64) -> Option<i64> {
    let parent = t.node(id).parent;
    if parent == NO_NODE {
        return None;
    }
    let newest = t.children(parent).filter(|&c| c != id).map(|c| t.node(c).mtime).max()?;
    Some(((now - newest) / 86_400).max(0))
}

/// Run every rule over the tree. Results are biggest first; a folder is
/// reported once, by the first rule that claims it, and nothing inside a
/// reported folder is reported again.
pub fn find(t: &Tree, opts: &Options) -> Vec<Finding> {
    let mut claimed: HashMap<NodeId, usize> = HashMap::new();
    let mut claim = |id: NodeId, rule: usize| {
        claimed.entry(id).or_insert(rule);
    };
    let home = opts.home.as_deref().and_then(|h| {
        if t.meta.root_path() == h {
            Some(ROOT)
        } else {
            find_abs(t, h)
        }
    });

    let rules: Vec<(usize, &Rule)> = RULES.iter().enumerate().filter(|(_, r)| r.os.here()).collect();

    // Path rules: resolve straight to nodes.
    for &(ri, r) in &rules {
        match r.matcher {
            Home(paths) => {
                if let Some(h) = home {
                    for p in paths {
                        for id in resolve(t, h, p) {
                            claim(id, ri);
                        }
                    }
                }
            }
            HomeEach(paths) => {
                if let Some(h) = home {
                    for p in paths {
                        for id in resolve(t, h, p) {
                            for c in t.children(id) {
                                claim(c, ri);
                            }
                        }
                    }
                }
            }
            Abs(paths) => {
                for p in paths {
                    if let Some(id) = find_abs(t, Path::new(p)) {
                        claim(id, ri);
                    }
                }
            }
            _ => {}
        }
    }

    // Shape rules: one pass over every node.
    let in_downloads = home.and_then(|h| t.child_named(h, b"Downloads"));
    for id in 1..t.nodes.len() as NodeId {
        let n = t.node(id);
        for &(ri, r) in &rules {
            let hit = match r.matcher {
                Dir { names, beside } => n.is_dir() && name_in(t, id, names) && (beside.is_empty() || has_sibling(t, id, beside)),
                DirHolding { names, holding } => n.is_dir() && name_in(t, id, names) && has_child(t, id, holding),
                DirPrefix { prefix, beside } => {
                    n.is_dir() && t.name(id).starts_with(prefix.as_bytes()) && has_sibling(t, id, beside)
                }
                Files { exts, min_mb, min_days, downloads } => {
                    n.kind == Kind::File
                        && n.size() >= min_mb * 1_000_000
                        && opts.now - n.mtime >= min_days * 86_400
                        && t.extension(id).is_some_and(|e| exts.contains(&e.as_str()))
                        && (!downloads || in_downloads.is_some_and(|d| t.is_ancestor(d, id)))
                }
                Unpacked => n.kind == Kind::File && is_unpacked(t, id),
                PyCache => {
                    n.is_dir()
                        && name_in(t, id, &["__pycache__", ".pytest_cache", ".mypy_cache", ".ruff_cache", ".tox"])
                        && !t.ancestors(id).any(|a| {
                            let name = t.name(a);
                            name == b"site-packages" || name == b"dist-packages" || name == b"node_modules"
                        })
                }
                VenvInProject => {
                    n.is_dir()
                        && has_child(t, id, &["pyvenv.cfg"])
                        && has_sibling(
                            t,
                            id,
                            &["pyproject.toml", "requirements.txt", "setup.py", "setup.cfg", "Pipfile", "poetry.lock", "uv.lock"],
                        )
                }
                CoreDump => {
                    n.kind == Kind::File && n.size() >= 1_000_000 && {
                        let name = t.name(id);
                        name == b"core"
                            || name.strip_prefix(b"core.").is_some_and(|r| !r.is_empty() && r.iter().all(u8::is_ascii_digit))
                    }
                }
                _ => false,
            };
            if hit {
                claim(id, ri);
                break;
            }
        }
    }

    let mut protected: HashSet<NodeId> = PROTECTED_ABS.iter().filter_map(|p| find_abs(t, Path::new(p))).collect();
    if let Some(h) = home {
        protected.extend(PROTECTED_HOME.iter().flat_map(|p| resolve(t, h, p)));
    }
    if !protected.is_empty() {
        claimed.retain(|&id, _| !protected.contains(&id) && !t.ancestors(id).any(|a| protected.contains(&a)));
    }

    // Keep the outermost claims, and among equals the earliest rule.
    let mut ids: Vec<NodeId> = claimed.keys().copied().collect();
    ids.sort_unstable();
    let set: HashSet<NodeId> = ids.iter().copied().collect();
    let mut out: Vec<Finding> = ids
        .into_iter()
        .filter(|&id| !t.ancestors(id).any(|a| set.contains(&a)))
        .map(|id| {
            let rule = &RULES[claimed[&id]];
            Finding {
                node: id,
                rule,
                bytes: t.node(id).size(),
                idle_days: (rule.group == Group::BuildOutput && !matches!(rule.matcher, Home(_)))
                    .then(|| idle_days(t, id, opts.now))
                    .flatten(),
                // Package folders hold other people's code, never your builds.
                holds: (rule.group == Group::BuildOutput && !matches!(rule.id, "node-modules" | "python-venv" | "python-cache"))
                    .then(|| built_in(t, id))
                    .flatten(),
            }
        })
        .filter(|f| f.bytes >= opts.min_bytes)
        .collect();
    out.sort_by_key(|f| std::cmp::Reverse(f.bytes));
    out
}

fn is_unpacked(t: &Tree, id: NodeId) -> bool {
    let name = t.name_lossy(id).to_lowercase();
    let stem = [".tar.gz", ".tar.xz", ".tar.bz2", ".tar.zst", ".tgz", ".zip", ".7z", ".rar", ".tar"]
        .iter()
        .find_map(|ext| name.strip_suffix(ext));
    let Some(stem) = stem else { return false };
    if stem.is_empty() || t.node(id).size() < 1_000_000 {
        return false;
    }
    let parent = t.node(id).parent;
    t.children(parent).any(|c| t.node(c).is_dir() && t.name_lossy(c).to_lowercase() == stem)
}

/// Junk bytes inside every node (for colouring the chart).
pub fn junk_bytes(t: &Tree, findings: &[Finding]) -> Vec<u64> {
    let mut v = vec![0u64; t.nodes.len()];
    for f in findings {
        v[f.node as usize] = f.bytes;
    }
    for id in (1..t.nodes.len() as NodeId).rev() {
        let p = t.node(id).parent as usize;
        if p != NO_NODE as usize {
            v[p] += v[id as usize];
        }
    }
    // Findings never nest, so a finding's own count is exact.
    v
}

/// Totals by group, biggest first.
pub fn by_group(findings: &[Finding]) -> Vec<(Group, u64, usize)> {
    let mut m: HashMap<Group, (u64, usize)> = HashMap::new();
    for f in findings {
        let e = m.entry(f.rule.group).or_default();
        e.0 += f.bytes;
        e.1 += 1;
    }
    let mut v: Vec<_> = m.into_iter().map(|(g, (b, n))| (g, b, n)).collect();
    v.sort_by_key(|x| std::cmp::Reverse(x.1));
    v
}
