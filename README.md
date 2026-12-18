# sift

See what fills your disk, and what can go. A faster, more truthful
successor to GNOME's Disk Usage Analyzer (Baobab), for Linux, macOS and
Windows, in Rust and gpui.

![The rings: a home folder of 800 GB, coloured by folder](docs/screenshots/rings.png)

**[Download the latest test build](https://github.com/allinitis/sift/releases/latest)**:
Linux (x86-64, ARM), macOS (one app for Apple silicon and Intel), Windows
(x64, ARM). See [For testers](#for-testers) below.

- **Rings and treemap:** both zoom with animation. Colour them by folder,
  **age** (new is hot, old is cold), **kind** (video, AI models, code …) or
  **junk**.
- **Hover anything:** a card by the pointer with its size, share, age, what
  fills it and its biggest contents. Scroll to zoom in and out like a map.
- **A file browser with previews:** the folder as a list or a grid of
  thumbnails, listed straight from the scan. Photos (turned the right way up),
  video stills you can scrub, sound with a waveform you can play, the start of
  text and code. Video and sound need ffmpeg installed.
- **Search everything:** results are instant and light up in the chart.
  `size>1G age>1y kind:video -in:Backups`
- **Junk, with reasons:** build output of projects you haven't touched,
  caches, AI models, old installers, unpacked archives, logs, crash dumps.
  Each finding says how sure it is and how to clear it.
- **Copies:** folders that are copies of each other (`gnubg` vs
  `gnubg BACKUP`), and identical files, found by content.
- **Changes:** what grew since the last scan of the same folder.
- **Nothing is deleted:** things go to the Trash, with Undo.
- **Yours:** accent colour, background, chart palette and how much moves,
  from the Look menu.

| | |
|---|---|
| ![Junk in the rings: safe green, likely amber, review violet](docs/screenshots/junk-rings.png) | ![The treemap coloured by junk](docs/screenshots/junk-treemap.png) |
| **Junk**, with how sure it is, in the rings… | …and in the treemap |
| ![A video file picked in the rings, previewed beside it](docs/screenshots/video-preview.png) | ![The file browser in columns, with a video preview](docs/screenshots/columns.png) |
| Click a file in a chart to **preview** it: video plays, with sound | The **browser**: grid, list or columns, split in two if you like |
| ![The treemap by kind, with copied folders listed](docs/screenshots/copies-treemap.png) | ![The Look menu](docs/screenshots/look.png) |
| **Kind** colours and **copies** of folders | The **Look** menu |

![Scanning: a vortex of particles](docs/screenshots/scanning.png)
*Scanning: a million items in 2.5 seconds; the faster it finds them, the
thicker the stream.*

## Layout

- `crates/sift-core`: scanner, tree, saved scans, search, junk rules,
  duplicates, scan comparison, self-test report. No UI.
- `crates/sift-cli`: the `sift` command.
- `crates/sift-app`: the window (gpui 0.2.2).
- `packaging/`: Linux tarball, macOS .app/.dmg, Windows zip.
- `.github/workflows/build.yml`: builds and tests all three on every push.

## Building

```sh
cargo build --release
./target/release/sift-app            # the app
./target/release/sift-app ~/Music    # straight to scanning a folder
```

gpui 0.2.2 needs the local `patches/xattr` (see the root `Cargo.toml`).

## The command

```sh
sift scan ~                       # scan, show 2 levels, save the scan
sift show --at ~/Documents -d 3
sift find 'kind:video size>1G age>1y'
sift junk                         # what can probably go, and how
sift dupes                        # copied folders, then identical files
sift diff                         # latest vs the previous scan of that folder
sift scans                        # saved scans, newest first
sift self-test ~                  # a report for the developer
```

Scans are kept in `~/.local/share/sift/scans` (macOS: `~/Library/Application
Support/sift/scans`, Windows: `%LOCALAPPDATA%\sift\scans`).

### Search

| | |
|---|---|
| `report`, `*.iso`, `"two words"` | name contains / glob, any case |
| `size>500M`, `size<1k` | decimal units; `KiB MiB GiB` for binary |
| `age>1y`, `age<7d` | modified longer / less ago than (`h d w m y`) |
| `ext:iso,qcow2` | extensions |
| `kind:video,model` | video audio image doc archive disk model code program data |
| `type:dir`, `in:node_modules`, `in:Documents/Work` | |
| `depth<3`, `junk`, `dupe` | |
| `-in:.git` | any term negated |

## For testers

1. Download your system's file from the
   [latest release](https://github.com/allinitis/sift/releases/latest).
   Test builds are read-only: they never move anything to the Trash.
   - **macOS:** `sift-macos-universal.dmg`. Open it, drag sift to
     Applications, then right-click sift → Open the first time (it isn't
     signed by Apple). To let it see everything, give it Full Disk Access
     (System Settings → Privacy & Security).
   - **Windows:** `sift-windows-x64.zip` (or `-arm64` on ARM laptops such
     as Snapdragon ones). Unzip, run `sift-app.exe`; at the blue warning
     choose "More info → Run anyway".
   - **Linux:** `sift-linux-x86_64.tar.gz` (or `-aarch64`). Unpack, run
     `./sift-app`, or `./install.sh` to add it to the app grid.
2. For video and sound previews, have ffmpeg installed (`brew install
   ffmpeg`, `winget install ffmpeg`, or your package manager).
3. Run `sift self-test` on your home folder and send back the
   `sift-report-….txt` it writes. It contains folder names and sizes only.

## Numbers

- **On disk** is allocated space (like `du`); **file data** is the file
  lengths (like `ls -l`).
- Sizes are decimal (1 GB = 10⁹ bytes), as in Baobab.
- Extra hard links count once: the first in path order, so totals stay
  the same from scan to scan.
- Symlinks are never followed. Other filesystems are not entered; on btrfs
  that includes subvolumes such as `/home`, as in Baobab.

## Keys (app)

| | |
|---|---|
| `/`, Ctrl+F | search (again: select what's typed) |
| Alt+← / Alt+→ (⌘[ ⌘] on macOS), mouse back/forward | back / forward |
| Backspace, Alt+↑, right-click or scroll down on a chart | up a folder |
| Home | the top |
| Enter | open the selected folder, or the file in its app |
| Delete | move the selected item to the Trash (asks first) |
| Ctrl+C | copy the selected item's path |
| Esc | close the preview, clear the search, or go up |
| F5, Ctrl+R / Ctrl+O | rescan / scan a folder |
| T | rings → treemap → files |
| 1–4 | colour by folder, age, kind, junk |
| Ctrl + / Ctrl − / Ctrl 0 | label size |

The file browser works like Finder: Grid (with a size slider), List, or
Columns, where each folder opens in a new column to the right. **Split**
shows two panes side by side, each with its own folder and view; **Info**
opens or closes the preview panel. Arrows, Page Up/Down, Home/End move
(in Columns → goes into a folder and ← comes back out); Enter opens;
Space plays or stops; double-click opens in the system's app.
Ctrl/⌘ 1, 2, 3: Grid, List, Columns. Ctrl/⌘ I: info panel. Ctrl/⌘ +/−
or Ctrl/⌘ + scroll: grid size. F3: split. Tab: the other pane.

Several at once: Ctrl/⌘-click adds or takes away, Shift-click or
Shift+arrows take a range, Ctrl/⌘ A takes everything in the folder. The
info panel then shows what they add up to and what they're made of;
Delete moves them all to the Trash, Ctrl/⌘ C copies their paths, Esc
clears.

**Look** (top right) picks the accent colour, the background, the chart's
colours by folder (Vivid, Pastel, Neon, one colour from the accent, Sunset)
and how much moves (Lively, Calm, Still). It's remembered. In the search
box: Shift+arrows select, Ctrl+A all, Ctrl+←/→ by word, Ctrl+C/X/V.

Clicking a file in the rings or treemap shows its preview beside the chart.
Videos play in the preview, with their sound; click the picture to pause,
the bar or a still to jump.
