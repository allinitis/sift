# sift: project status

*Pick up from **NEXT.md** (machine-only, not in git). This file is the detailed history.*

## 18 Dec 2026 (night): browser, polish, first public release

**Released:** the repo is public, and v0.1.0 is out:
- universal macOS dmg (Apple silicon and Intel joined with lipo);
- Windows x64 and ARM64;
- Linux x86_64 and aarch64.

Test builds are read-only (`SIFT_READ_ONLY`). Screenshots are in `docs/screenshots/`.

**Since the evening entry, in commit order:**
- **Labels and hover card:**
  - readable labels;
  - a hover card with what fills a folder;
  - wheel zoom on the charts.
- **File browser:**
  - list and grid of thumbnails, straight from the scan;
  - previews: photos, video stills, a sound waveform, text.
- **Video and keys:**
  - video plays in the preview: ffmpeg pictures, paced by the sound's clock (`video.rs`);
  - playback stops when its item leaves the screen;
  - files picked in a chart preview beside it;
  - back/forward history and the usual keys;
  - a search box with a real selection (`field.rs`).
- **Junk:** build output holding a built app (.apk, .ipa, installers) is never "safe".
- **Finder-style browser:**
  - Grid (zoomable), List, Columns;
  - two panes side by side;
  - an info panel that folds away.
- **Polish:**
  - the scanning screen is a particle vortex (`loader.rs`);
  - eased scrolling that stretches at the ends (`smooth.rs`);
  - slide and fade transitions (`anim::enter`).
- **Look menu:** accent, background, chart palette, motion, saved in `~/.config/sift/look`.
- **Multi-select:** with totals, bulk Trash and copying paths.
- **CI:** five builds; a `v*` tag makes a draft release.

**Lesson:** inside the animated wrappers, size boxes with flex (`flex_1().min_h(0)`), not percentages. A `size_full()` child of a stretched box came out 0 px wide.

**Next:**
- testers' feedback;
- dragging files between panes (needs moving nodes in the tree);
- enabling Trash in releases;
- signing.

## 18 Dec 2026 (evening): the app, junk, copies, search, builds

**Core additions** (`sift-core`):
- **Memory:** names are now one shared buffer (`Tree::names`). A home scan of 2.65 M entries takes about 180 MB, down from 416 MB. The scan file format is now version 2.
- **`query.rs`:** the search language. Searches run in parallel and take around 100 ms over 2.6 M entries.
- **`kinds.rs`:** file categories, and for each folder the category that fills it most.
- **`junk.rs`:** about 40 rules as data. Results are cut to the outermost claim, and earlier (more specific) rules win.
  - **Protected areas:** container layers, Flatpak, Steam, `/usr` and the like are never reported.
  - **Python venvs** count only when they sit beside a project file. App-managed venvs, such as Medipulator's demucs env, are left alone.
  - **`__pycache__`** inside `site-packages` is ignored.
  - **Build output** is "safe" once its project has been untouched for 60 days or more.
  - On this machine: 188.8 GB in 318 places, found in about 0.3 s.
- **`dupes.rs`:**
  - **Identical files:** grouped by size, then a sample of the first and last 16 KB, then BLAKE3 of the whole file. Here: 86 GB read in 45 s.
  - **Copied folders:** a bottom-up hash of each folder's shape finds identical trees. Names normalised up to a copy word ("gnubg BACKUP" → "gnubg") find near copies, compared by the files they share. Groups are joined (union-find), with junk and package stores left out. Takes about 0.9 s.
- **`Tree::remove`/`restore`:** keep the sizes right after moving things to the Trash and after Undo.

**The app** (`sift-app`, gpui 0.2.2, the xattr patch copied from Medipulator):
- **Rings:** a sunburst, 6 rings. Zooming eases a view (`a + b·angle`, ring shift) back to identity, so a clicked folder unfolds from its own place.
- **Treemap:** squarified, with folder frames and name strips, and gradient "cushion" tiles. Zooming eases a rectangle transform.
- **Colour modes:** Folders, Age, Kind, Junk. Search dims everything except matches and the folders that lead to them.
- **Left panel (a uniform list):** Contents, Found, Junk (tickboxes, "Select safe", Move to Trash), Copies (folders, then identical files on request), Changes (compared with the previous scan of the same root).
- **Moving to the Trash:** asks first, works in the background, then shows Undo (Linux/Windows restore from the Trash; macOS says "Put Back").
- **Window:** Linux draws its own decorations (resize edges, min/max/close). macOS and Windows use native ones.
- **Test hooks:** `SIFT_VIEW=treemap,age,junk,copies,changes,search:QUERY,at:PATH` and `SIFT_SLOW=1`. Screenshots come through the desktop portal (see NEXT.md).
- **Tests:** ring and treemap geometry, hit-testing and the zoom transform. A Trash round trip runs with `--ignored` (it uses the real Trash).

**Builds:** `.github/workflows/build.yml` on Linux, macOS and Windows. On each:
- tests run;
- `sift self-test` runs on the runner;
- the result is packaged.

Builds are read-only for now (`SIFT_READ_ONLY=1`).

**First CI runs:** all three green on the first push. The `sift self-test` spot check matched 2000/2000 files on Ubuntu (ext4), macOS 26 (APFS, arm64) and Windows (NTFS). Windows on-disk sizes come out as whole 4 KB clusters. Packages: Linux 8 MB, macOS 4 MB, Windows 5 MB.

**Step 5 (fast paths for each system), partly done:**
- **btrfs/XFS:** FIEMAP shared vs exclusive (`sift space`, and "What would deleting free?" in the app). Checked with a reflink copy: 50 MB exclusive became 0 exclusive and 100 MB shared.
- **Windows:** `GetCompressedFileSizeW` for compressed, sparse and cloud files, plus cluster rounding.
- **macOS:** `/` means `/System/Volumes/Data`.
- **Not done:**
  - reading the NTFS file table directly, and the change journal;
  - Windows hard links;
  - APFS clones.
- Old scans are pruned to 5 per folder.

## 18 Dec 2026: step 1, the core and the command

**What was built:**
- A Cargo workspace (edition 2024): `sift-core` and `sift-cli` (binary `sift`).

**The scanner** (`scan.rs`):
- A rayon task per directory; subdirectories fan out as more tasks.
- Builds an owned tree first. The hard-link pass and the folder totals run after the walk. Then it flattens breadth first into an arena (`tree.rs`), where each node's children are contiguous and sorted largest first.

**Hard links:**
- A parallel first-seen-wins approach made totals depend on thread timing, so sizes hopped between folders across scans. The test caught it.
- Now the scan only records (dev, ino). A pass afterwards in name order flags every link after the first, as du does. Then the totals are added.

**Platform layer** (`platform.rs`):
- Unix: blocks × 512, dev, ino, nlink.
- Windows: file length only for now.
- Names are stored as the platform's raw bytes, so non-UTF-8 names survive. A saved scan refuses to load on another OS.

**Saved scans** (`store.rs`):
- A small uncompressed header (ScanMeta), then a postcard body compressed with lz4.
- Pure Rust, so it cross-compiles without a C toolchain.
- Written to a temporary file, then renamed into place.

**Comparing scans** (`diff.rs`):
- Matches children by name and shows the biggest change first.
- Only descends into entries that changed by at least `min_delta`.

**The self-test report** (`selftest.rs`):
- OS and CPU, scan speed, totals, and how the scan total compares with the disk's used space.
- Re-reads 2000 sampled files to check them.
- Lists the top-level folders and the first errors.

**Measured on the Fedora btrfs machine:**
- `/usr`: 506,036 entries, the same count `find` gives.
  - On disk: 44,070,686,720 bytes, equal to `du -sx -B1`.
  - File data: 42,962,693,074 bytes, which `du --apparent-size` also reports.
  - Time: about 0.29 s warm, against 1.9 s for du.
- `~`: 2.65 M entries, 787.8 GB, 8.9 s.
  - Saved scan file: 48 MB.
  - Loading it: 0.65 s and 416 MB of memory.

**Already visible:**
- `kafana1.mp4` (12.5 GB) is in both `~/Videos` and `Pony Art Garden/…/Footage`.
- `Rust-1` is 33.7 GB.
- Both are cases for the step 4 junk detectors.
