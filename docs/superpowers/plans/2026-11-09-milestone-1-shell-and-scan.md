# DriveViewer Milestone 1: Shell and Scan Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A Rune window on Windows that opens with the DriveViewer dark theme and fonts, lists every non-system drive, scans each on a worker thread, and shows the Library: shelves per top-level folder with one card per project folder carrying real counts, sizes and dates.

**Architecture:** A Cargo workspace with three crates. `dv-scan` (pure Rust, no Rune) walks a drive into a `Tree` of buckets and projects and reports progress over a channel. `dv-drives` (Windows API) lists volumes with label, serial and capacity. `dv-app` is the only crate that touches Rune: it holds `State`, drains scan messages in `poll`, and draws the title bar, rail and Library. No thumbnails, no cache, no stars yet; cards show neutral tiles where previews will go.

**Tech Stack:** Rust 1.99.1 (pinned), Rune at git rev `40c0aefa73e6b6d86a835fcd5ae46523dd3879bb` on `dev`, `windows-sys` 0.61 for drive enumeration, `tempfile` for scan tests, IBM Plex Sans and IBM Plex Mono (OFL) embedded.

## Global Constraints

- The app never writes to any drive it views. Nothing in this milestone writes anywhere except `target/`.
- All file IO runs on worker threads. The UI thread never calls `read_dir`.
- Rust toolchain `1.99.1` via `rust-toolchain.toml`. Edition `2024`.
- Rune pinned to rev `40c0aefa73e6b6d86a835fcd5ae46523dd3879bb`. Never depend on `dev` unpinned.
- Colors: base `#161616`, panel `#191919`, card `#1C1C1C`, raised `#222222`, border `#262626`, text `#ECEAE6`, secondary `#A9A6A0`, muted `#8A8782`, accent `#E0A043`, accent background `#201D19`, accent border `#4A3A22`.
- Fonts: IBM Plex Sans for UI, IBM Plex Mono with `'tnum' 1` for numbers, file names and sizes.
- Radius 3.0 on controls and tiles, 6.0 on cards and panels. No gradients, glass or glows.
- Every commit message ends with the two attribution lines given in the session's attribution reminder.
- Windows only for this milestone. Non-Windows builds compile with empty drive lists so tests run anywhere.

## File structure

```
DriveViewer/
  Cargo.toml                          workspace: members, shared package fields, shared deps
  rust-toolchain.toml                 channel 1.99.1
  .gitignore                          target/, *.sqlite
  assets/fonts/
    IBMPlexSans-Variable.ttf          downloaded, OFL
    IBMPlexMono-Regular.ttf           downloaded, OFL
    IBMPlexMono-Medium.ttf            downloaded, OFL
    OFL.txt                           license
  crates/dv-scan/
    Cargo.toml
    src/lib.rs                        re-exports
    src/kind.rs                       FileKind and kind_of(path)
    src/date.rs                       Date and date_in_name(name)
    src/tree.rs                       Stats, Project, Bucket, Tree, Progress, scan()
    src/worker.rs                     ScanMsg, scan_in_background()
  crates/dv-drives/
    Cargo.toml
    src/lib.rs                        Drive, list(), candidates()
    src/windows.rs                    the Win32 calls (cfg windows)
  crates/dv-app/
    Cargo.toml
    src/lib.rs                        pub mod theme, format, state, view; pub fn spec()
    src/main.rs                       App::new(spec()).titlebar(..).run()
    src/theme.rs                      Palette, text styles, font bytes
    src/format.rs                     bytes(), count(), date_label()
    src/state.rs                      State, DriveView, setup(), poll(), fixture()
    src/view/mod.rs                   view(): title band + rail + content
    src/view/rail.rs                  drive card, nav, folder list
    src/view/library.rs               shelves and card rows
    src/view/card.rs                  one project card
    tests/library.rs                  headless Runtime tests against the fixture
  docs/snapshots/library.png          headless snapshot of the fixture, committed
```

---

### Task 1: Workspace, toolchain, fonts, and a Rune window that builds

**Files:**
- Create: `Cargo.toml`
- Create: `rust-toolchain.toml`
- Modify: `.gitignore`
- Create: `assets/fonts/` (four downloaded files)
- Create: `crates/dv-app/Cargo.toml`
- Create: `crates/dv-app/src/main.rs`
- Create: `crates/dv-app/src/lib.rs`

**Interfaces:**
- Produces: a workspace where `cargo build -p dv-app` succeeds and `cargo run -p dv-app -- --snap target/hello.png` writes a PNG.

- [ ] **Step 1: Write the workspace manifest**

`Cargo.toml`:

```toml
[workspace]
resolver = "2"
members = ["crates/dv-app", "crates/dv-scan", "crates/dv-drives"]

[workspace.package]
edition = "2024"
version = "0.1.0"
license = "MIT"

[workspace.dependencies]
rune = { git = "https://github.com/anomalyco/rune", rev = "40c0aefa73e6b6d86a835fcd5ae46523dd3879bb" }
tempfile = "3"

[profile.release]
opt-level = 3
debug = false
```

`rust-toolchain.toml`:

```toml
[toolchain]
channel = "1.99.1"
components = ["clippy", "rustfmt"]
```

Replace `.gitignore` with:

```
target/
*.sqlite
*.png
!docs/snapshots/*.png
```

- [ ] **Step 2: Download the fonts**

Run from the repo root (Git Bash):

```bash
mkdir -p assets/fonts
curl -L -o assets/fonts/IBMPlexSans-Variable.ttf "https://github.com/google/fonts/raw/main/ofl/ibmplexsans/IBMPlexSans%5Bwdth%2Cwght%5D.ttf"
curl -L -o assets/fonts/IBMPlexMono-Regular.ttf "https://github.com/google/fonts/raw/main/ofl/ibmplexmono/IBMPlexMono-Regular.ttf"
curl -L -o assets/fonts/IBMPlexMono-Medium.ttf "https://github.com/google/fonts/raw/main/ofl/ibmplexmono/IBMPlexMono-Medium.ttf"
curl -L -o assets/fonts/OFL.txt "https://github.com/google/fonts/raw/main/ofl/ibmplexsans/OFL.txt"
ls -la assets/fonts
```

Expected: four files, each TTF over 100 KB. If any is under 1 KB it is an error page; retry.

- [ ] **Step 3: Write the dv-app crate with a minimal window**

`crates/dv-app/Cargo.toml`:

```toml
[package]
name = "dv-app"
version.workspace = true
edition.workspace = true
license.workspace = true

[lib]
path = "src/lib.rs"

[[bin]]
name = "driveviewer"
path = "src/main.rs"

[dependencies]
rune = { workspace = true }
```

`crates/dv-app/src/lib.rs`:

```rust
//! DriveViewer: the Rune app crate. Everything that knows about Rune lives here.

use rune::{AppSpec, Cx, El, col, oklch, text};

#[derive(Default)]
pub struct State;

pub fn view(_s: &State, _cx: &mut Cx<State>) -> El {
    col().w_full().h_full().center()
        .fill(oklch(0.18, 0.0, 0.0))
        .child(text("DriveViewer").color(oklch(0.93, 0.0, 0.0)))
}

pub fn spec() -> AppSpec<State> {
    AppSpec::new("DriveViewer", (1440.0, 900.0), State::default, view)
}
```

`crates/dv-app/src/main.rs`:

```rust
fn main() {
    rune::App::new(dv_app::spec()).run();
}
```

- [ ] **Step 4: Create empty placeholder crates so the workspace resolves**

`crates/dv-scan/Cargo.toml`:

```toml
[package]
name = "dv-scan"
version.workspace = true
edition.workspace = true
license.workspace = true

[dependencies]

[dev-dependencies]
tempfile = { workspace = true }
```

`crates/dv-scan/src/lib.rs`:

```rust
//! Walks a drive into a tree of buckets and projects. No UI, no Windows API.
```

`crates/dv-drives/Cargo.toml`:

```toml
[package]
name = "dv-drives"
version.workspace = true
edition.workspace = true
license.workspace = true

[target.'cfg(windows)'.dependencies]
windows-sys = { version = "0.61", features = ["Win32_Foundation", "Win32_Storage_FileSystem", "Win32_System_SystemInformation"] }
```

`crates/dv-drives/src/lib.rs`:

```rust
//! Lists the volumes attached to this machine. Windows only; other platforms see none.
```

- [ ] **Step 5: Build**

Run: `cargo build -p dv-app`

Expected: the first build downloads Rune and compiles wgpu, which takes several minutes. It ends with `Finished `dev` profile`. If rustup reports it is installing `1.99.1`, let it finish.

- [ ] **Step 6: Headless snapshot**

Run: `cargo run -p dv-app -- --snap target/hello.png`

Expected: a line of per-frame timing on stderr and a file `target/hello.png` of 1440×900 pixels showing a dark background with the word DriveViewer. Open it to confirm.

- [ ] **Step 7: Commit**

```bash
git add Cargo.toml Cargo.lock rust-toolchain.toml .gitignore assets crates
git commit -m "Scaffold workspace with Rune window and Plex fonts

Co-Authored-By: Claude Fable 5.1 <noreply@anthropic.com>
Claude-Session: https://claude.ai/code/session_01WWNRHyQZoFaJXBV7cSM9TW"
```

---

### Task 2: dv-scan file kinds and folder dates

**Files:**
- Create: `crates/dv-scan/src/kind.rs`
- Create: `crates/dv-scan/src/date.rs`
- Modify: `crates/dv-scan/src/lib.rs`

**Interfaces:**
- Produces: `pub enum FileKind { Photo, Raw, Video, Other }`, `pub fn kind_of(path: &Path) -> FileKind`, `pub struct Date { pub year: i32, pub month: u32, pub day: u32 }` (derives `Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord`), `pub fn date_in_name(name: &str) -> Option<Date>`.

- [ ] **Step 1: Write the failing tests**

`crates/dv-scan/src/kind.rs`:

```rust
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FileKind {
    Photo,
    Raw,
    Video,
    Other,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sony_raw_is_raw() {
        assert_eq!(kind_of(Path::new("F:/x/FR402106.ARW")), FileKind::Raw);
        assert_eq!(kind_of(Path::new("a.arw")), FileKind::Raw);
        assert_eq!(kind_of(Path::new("a.DNG")), FileKind::Raw);
    }

    #[test]
    fn jpegs_are_photos() {
        assert_eq!(kind_of(Path::new("2026.10.24 Dance Night-6.jpg")), FileKind::Photo);
        assert_eq!(kind_of(Path::new("x.JPEG")), FileKind::Photo);
        assert_eq!(kind_of(Path::new("x.png")), FileKind::Photo);
    }

    #[test]
    fn mp4_is_video() {
        assert_eq!(kind_of(Path::new("C8477.MP4")), FileKind::Video);
        assert_eq!(kind_of(Path::new("clip.mov")), FileKind::Video);
    }

    #[test]
    fn everything_else_is_other() {
        assert_eq!(kind_of(Path::new("READ ME.txt")), FileKind::Other);
        assert_eq!(kind_of(Path::new("noext")), FileKind::Other);
        assert_eq!(kind_of(Path::new("C0174M01.XML")), FileKind::Other);
    }
}
```

`crates/dv-scan/src/date.rs`:

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Date {
    pub year: i32,
    pub month: u32,
    pub day: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dotted_prefix() {
        assert_eq!(date_in_name("2026.10.24 Dance Night"), Some(Date { year: 2026, month: 10, day: 24 }));
    }

    #[test]
    fn single_digit_day() {
        assert_eq!(date_in_name("2026.8.9 Charlotte, NC"), Some(Date { year: 2026, month: 8, day: 9 }));
    }

    #[test]
    fn dashed_prefix() {
        assert_eq!(date_in_name("2026-08-14"), Some(Date { year: 2026, month: 8, day: 14 }));
    }

    #[test]
    fn no_date() {
        assert_eq!(date_in_name("MetroPowerlifting"), None);
        assert_eq!(date_in_name("Gym Edit Footage"), None);
        assert_eq!(date_in_name("2026"), None);
    }

    #[test]
    fn rejects_impossible_dates() {
        assert_eq!(date_in_name("2026.13.01 x"), None);
        assert_eq!(date_in_name("2026.02.40 x"), None);
    }

    #[test]
    fn dates_order_chronologically() {
        let a = Date { year: 2026, month: 8, day: 9 };
        let b = Date { year: 2026, month: 10, day: 24 };
        assert!(a < b);
    }
}
```

`crates/dv-scan/src/lib.rs`:

```rust
//! Walks a drive into a tree of buckets and projects. No UI, no Windows API.

pub mod date;
pub mod kind;

pub use date::{Date, date_in_name};
pub use kind::{FileKind, kind_of};
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p dv-scan`

Expected: compile error, `cannot find function kind_of` and `cannot find function date_in_name`.

- [ ] **Step 3: Implement**

Add to `crates/dv-scan/src/kind.rs` above the tests:

```rust
pub fn kind_of(path: &Path) -> FileKind {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return FileKind::Other;
    };
    match ext.to_ascii_lowercase().as_str() {
        "jpg" | "jpeg" | "png" | "heic" | "heif" | "tif" | "tiff" | "webp" => FileKind::Photo,
        "arw" | "dng" | "cr2" | "cr3" | "nef" | "raf" | "orf" | "rw2" => FileKind::Raw,
        "mp4" | "mov" | "mxf" | "mts" | "m4v" | "avi" => FileKind::Video,
        _ => FileKind::Other,
    }
}
```

Add to `crates/dv-scan/src/date.rs` above the tests:

```rust
/// A leading `YYYY.MM.DD` or `YYYY-MM-DD` (single-digit month and day allowed).
pub fn date_in_name(name: &str) -> Option<Date> {
    let head: String = name.chars().take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-').collect();
    let parts: Vec<&str> = head.split(['.', '-']).filter(|p| !p.is_empty()).collect();
    if parts.len() < 3 || parts[0].len() != 4 {
        return None;
    }
    let year: i32 = parts[0].parse().ok()?;
    let month: u32 = parts[1].parse().ok()?;
    let day: u32 = parts[2].parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    Some(Date { year, month, day })
}
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p dv-scan`

Expected: `test result: ok. 10 passed`.

- [ ] **Step 5: Commit**

```bash
git add crates/dv-scan
git commit -m "dv-scan: file kinds and folder-name dates

Co-Authored-By: Claude Fable 5.1 <noreply@anthropic.com>
Claude-Session: https://claude.ai/code/session_01WWNRHyQZoFaJXBV7cSM9TW"
```

---

### Task 3: dv-scan tree model and synchronous scan

**Files:**
- Create: `crates/dv-scan/src/tree.rs`
- Modify: `crates/dv-scan/src/lib.rs`

**Interfaces:**
- Consumes: `FileKind`, `kind_of`, `Date`, `date_in_name` from Task 2.
- Produces:
  - `pub struct Stats { pub files: u64, pub bytes: u64, pub photos: u64, pub raws: u64, pub videos: u64, pub others: u64 }` with `pub fn add(&mut self, kind: FileKind, bytes: u64)` and `pub fn merge(&mut self, other: &Stats)`.
  - `pub struct Project { pub name: String, pub path: PathBuf, pub date: Option<Date>, pub stats: Stats }`
  - `pub struct Bucket { pub name: String, pub path: PathBuf, pub projects: Vec<Project>, pub loose: Stats }` with `pub fn stats(&self) -> Stats` (projects plus loose).
  - `pub struct Tree { pub root: PathBuf, pub buckets: Vec<Bucket>, pub loose: Stats }` with `pub fn stats(&self) -> Stats`.
  - `pub struct Progress { pub files: u64, pub bytes: u64, pub bucket_done: Option<String> }`
  - `pub fn scan(root: &Path, on_progress: &mut dyn FnMut(Progress)) -> std::io::Result<Tree>`
  - `pub const SKIP_DIRS: [&str; 5]`.

- [ ] **Step 1: Write the failing tests**

`crates/dv-scan/src/tree.rs`:

```rust
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::date::{Date, date_in_name};
use crate::kind::{FileKind, kind_of};

/// Folders at a drive root that are the OS's, never the user's.
pub const SKIP_DIRS: [&str; 5] = ["$RECYCLE.BIN", "System Volume Information", ".Spotlight-V100", ".fseventsd", ".Trashes"];

/// How often `scan` reports progress, in files.
const PROGRESS_EVERY: u64 = 500;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub files: u64,
    pub bytes: u64,
    pub photos: u64,
    pub raws: u64,
    pub videos: u64,
    pub others: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Project {
    pub name: String,
    pub path: PathBuf,
    pub date: Option<Date>,
    pub stats: Stats,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bucket {
    pub name: String,
    pub path: PathBuf,
    pub projects: Vec<Project>,
    /// Files sitting directly in the bucket, not in a project folder.
    pub loose: Stats,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tree {
    pub root: PathBuf,
    pub buckets: Vec<Bucket>,
    /// Files sitting at the drive root.
    pub loose: Stats,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub files: u64,
    pub bytes: u64,
    /// Set when a whole bucket has just finished.
    pub bucket_done: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::Write;

    fn touch(path: &Path, bytes: usize) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut f = File::create(path).unwrap();
        f.write_all(&vec![0u8; bytes]).unwrap();
    }

    fn fixture() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let r = dir.path();
        touch(&r.join("READ ME.txt"), 97);
        touch(&r.join("Client Work/2026.10.24 Dance Night/edit-1.jpg"), 1000);
        touch(&r.join("Client Work/2026.10.24 Dance Night/RAW/FR1.ARW"), 5000);
        touch(&r.join("Client Work/2026.10.24 Dance Night/RAW/FR2.ARW"), 5000);
        touch(&r.join("Client Work/2026.10.24 Dance Night/Video/C1.MP4"), 20000);
        touch(&r.join("Client Work/2026.10.10 Marina Wedding/a.jpg"), 300);
        touch(&r.join("Client Work/MetroPowerlifting/b.jpg"), 300);
        touch(&r.join("Client Work/stray.jpg"), 10);
        touch(&r.join("Gym/2026.10.21 220kg Deadlift/C9.MP4"), 7000);
        touch(&r.join("$RECYCLE.BIN/S-1-5/junk.bin"), 999);
        touch(&r.join("System Volume Information/x.bin"), 999);
        dir
    }

    #[test]
    fn buckets_are_top_level_dirs_minus_system_ones() {
        let dir = fixture();
        let tree = scan(dir.path(), &mut |_| {}).unwrap();
        let names: Vec<&str> = tree.buckets.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(names, vec!["Client Work", "Gym"]);
        assert_eq!(tree.loose.files, 1);
        assert_eq!(tree.loose.bytes, 97);
    }

    #[test]
    fn projects_carry_recursive_stats_and_dates() {
        let dir = fixture();
        let tree = scan(dir.path(), &mut |_| {}).unwrap();
        let client = &tree.buckets[0];
        let dance = client.projects.iter().find(|p| p.name == "2026.10.24 Dance Night").unwrap();
        assert_eq!(dance.date, Some(Date { year: 2026, month: 10, day: 24 }));
        assert_eq!(dance.stats, Stats { files: 4, bytes: 31000, photos: 1, raws: 2, videos: 1, others: 0 });
        assert_eq!(client.loose, Stats { files: 1, bytes: 10, photos: 1, raws: 0, videos: 0, others: 0 });
        assert_eq!(client.stats().files, 1 + 4 + 1 + 1);
    }

    #[test]
    fn projects_sort_newest_first_then_undated_by_name() {
        let dir = fixture();
        let tree = scan(dir.path(), &mut |_| {}).unwrap();
        let names: Vec<&str> = tree.buckets[0].projects.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["2026.10.24 Dance Night", "2026.10.10 Marina Wedding", "MetroPowerlifting"]);
    }

    #[test]
    fn tree_stats_sum_everything_counted() {
        let dir = fixture();
        let tree = scan(dir.path(), &mut |_| {}).unwrap();
        let all = tree.stats();
        assert_eq!(all.files, 9);
        assert_eq!(all.bytes, 97 + 1000 + 5000 + 5000 + 20000 + 300 + 300 + 10 + 7000);
    }

    #[test]
    fn progress_reports_each_bucket_done() {
        let dir = fixture();
        let mut done = Vec::new();
        scan(dir.path(), &mut |p| {
            if let Some(b) = p.bucket_done {
                done.push(b);
            }
        })
        .unwrap();
        assert_eq!(done, vec!["Client Work".to_string(), "Gym".to_string()]);
    }

    #[test]
    fn missing_root_is_an_error() {
        let err = scan(Path::new("Z:/definitely/not/here"), &mut |_| {});
        assert!(err.is_err());
    }
}
```

Modify `crates/dv-scan/src/lib.rs`:

```rust
//! Walks a drive into a tree of buckets and projects. No UI, no Windows API.

pub mod date;
pub mod kind;
pub mod tree;

pub use date::{Date, date_in_name};
pub use kind::{FileKind, kind_of};
pub use tree::{Bucket, Progress, Project, SKIP_DIRS, Stats, Tree, scan};
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p dv-scan tree`

Expected: compile error, `cannot find function scan` and missing `stats` methods.

- [ ] **Step 3: Implement**

Insert into `crates/dv-scan/src/tree.rs` between the `Progress` struct and `#[cfg(test)]`:

```rust
impl Stats {
    pub fn add(&mut self, kind: FileKind, bytes: u64) {
        self.files += 1;
        self.bytes += bytes;
        match kind {
            FileKind::Photo => self.photos += 1,
            FileKind::Raw => self.raws += 1,
            FileKind::Video => self.videos += 1,
            FileKind::Other => self.others += 1,
        }
    }

    pub fn merge(&mut self, other: &Stats) {
        self.files += other.files;
        self.bytes += other.bytes;
        self.photos += other.photos;
        self.raws += other.raws;
        self.videos += other.videos;
        self.others += other.others;
    }
}

impl Bucket {
    pub fn stats(&self) -> Stats {
        let mut s = self.loose;
        for p in &self.projects {
            s.merge(&p.stats);
        }
        s
    }
}

impl Tree {
    pub fn stats(&self) -> Stats {
        let mut s = self.loose;
        for b in &self.buckets {
            s.merge(&b.stats());
        }
        s
    }
}

/// Counts files and bytes under `dir`, recursively, into `stats`. Unreadable entries are skipped.
struct Walker<'a> {
    on_progress: &'a mut dyn FnMut(Progress),
    files: u64,
    bytes: u64,
}

impl Walker<'_> {
    fn tick(&mut self, bytes: u64) {
        self.files += 1;
        self.bytes += bytes;
        if self.files % PROGRESS_EVERY == 0 {
            (self.on_progress)(Progress { files: self.files, bytes: self.bytes, bucket_done: None });
        }
    }

    fn bucket_done(&mut self, name: &str) {
        (self.on_progress)(Progress { files: self.files, bytes: self.bytes, bucket_done: Some(name.to_string()) });
    }

    fn walk(&mut self, dir: &Path, stats: &mut Stats) {
        let Ok(entries) = fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            let path = entry.path();
            if ft.is_dir() {
                self.walk(&path, stats);
            } else if let Ok(meta) = entry.metadata() {
                let len = meta.len();
                stats.add(kind_of(&path), len);
                self.tick(len);
            }
        }
    }
}

fn name_of(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Walks `root`: its directories become buckets, their directories become projects, and
/// everything below a project is counted into it. Calls `on_progress` every 500 files and
/// once per finished bucket. Fails only if `root` itself cannot be read.
pub fn scan(root: &Path, on_progress: &mut dyn FnMut(Progress)) -> io::Result<Tree> {
    let mut walker = Walker { on_progress, files: 0, bytes: 0 };
    let mut tree = Tree { root: root.to_path_buf(), buckets: Vec::new(), loose: Stats::default() };

    let mut top: Vec<fs::DirEntry> = fs::read_dir(root)?.flatten().collect();
    top.sort_by_key(|e| e.file_name().to_string_lossy().to_lowercase());

    for entry in top {
        let name = name_of(&entry.path());
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_symlink() || SKIP_DIRS.contains(&name.as_str()) {
            continue;
        }
        if !ft.is_dir() {
            if let Ok(meta) = entry.metadata() {
                tree.loose.add(kind_of(&entry.path()), meta.len());
                walker.tick(meta.len());
            }
            continue;
        }

        let mut bucket = Bucket { name: name.clone(), path: entry.path(), projects: Vec::new(), loose: Stats::default() };
        if let Ok(children) = fs::read_dir(&bucket.path) {
            for child in children.flatten() {
                let Ok(cft) = child.file_type() else { continue };
                if cft.is_symlink() {
                    continue;
                }
                let cpath = child.path();
                if cft.is_dir() {
                    let mut stats = Stats::default();
                    walker.walk(&cpath, &mut stats);
                    let pname = name_of(&cpath);
                    bucket.projects.push(Project { date: date_in_name(&pname), name: pname, path: cpath, stats });
                } else if let Ok(meta) = child.metadata() {
                    bucket.loose.add(kind_of(&cpath), meta.len());
                    walker.tick(meta.len());
                }
            }
        }
        bucket.projects.sort_by(|a, b| match (a.date, b.date) {
            (Some(x), Some(y)) => y.cmp(&x),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
        });
        walker.bucket_done(&name);
        tree.buckets.push(bucket);
    }
    Ok(tree)
}
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p dv-scan`

Expected: `test result: ok. 16 passed`.

- [ ] **Step 5: Commit**

```bash
git add crates/dv-scan
git commit -m "dv-scan: tree model and synchronous scan with progress

Co-Authored-By: Claude Fable 5.1 <noreply@anthropic.com>
Claude-Session: https://claude.ai/code/session_01WWNRHyQZoFaJXBV7cSM9TW"
```

---

### Task 4: dv-scan background worker

**Files:**
- Create: `crates/dv-scan/src/worker.rs`
- Modify: `crates/dv-scan/src/lib.rs`

**Interfaces:**
- Consumes: `scan`, `Tree`, `Progress` from Task 3.
- Produces:
  - `pub enum ScanMsg { Progress(Progress), Done(Tree), Failed(String) }`
  - `pub type Wake = std::sync::Arc<dyn Fn() + Send + Sync>;`
  - `pub fn scan_in_background(root: PathBuf, tx: std::sync::mpsc::Sender<ScanMsg>, wake: Wake) -> std::thread::JoinHandle<()>`

  `wake` is called after every message is sent. In the app it is Rune's `Waker`, which has exactly this type.

- [ ] **Step 1: Write the failing test**

`crates/dv-scan/src/worker.rs`:

```rust
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::thread::{self, JoinHandle};

use crate::tree::{Progress, Tree, scan};

#[derive(Debug)]
pub enum ScanMsg {
    Progress(Progress),
    Done(Tree),
    Failed(String),
}

/// Called after each message so a UI can poll. Rune's `Waker` is this exact type.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    #[test]
    fn worker_sends_progress_then_done_and_wakes_each_time() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("Gym/2026.01.31 Meet")).unwrap();
        fs::write(dir.path().join("Gym/2026.01.31 Meet/a.jpg"), b"x").unwrap();

        let wakes = Arc::new(AtomicUsize::new(0));
        let w = wakes.clone();
        let wake: Wake = Arc::new(move || {
            w.fetch_add(1, Ordering::SeqCst);
        });
        let (tx, rx) = mpsc::channel();
        let handle = scan_in_background(dir.path().to_path_buf(), tx, wake);
        handle.join().unwrap();

        let msgs: Vec<ScanMsg> = rx.try_iter().collect();
        assert!(matches!(msgs[0], ScanMsg::Progress(Progress { bucket_done: Some(_), .. })));
        let ScanMsg::Done(tree) = msgs.last().unwrap() else { panic!("last message is Done") };
        assert_eq!(tree.buckets[0].name, "Gym");
        assert_eq!(wakes.load(Ordering::SeqCst), msgs.len());
    }

    #[test]
    fn worker_reports_failure_for_missing_root() {
        let (tx, rx) = mpsc::channel();
        let wake: Wake = Arc::new(|| {});
        scan_in_background(PathBuf::from("Z:/nope/nope"), tx, wake).join().unwrap();
        let msgs: Vec<ScanMsg> = rx.try_iter().collect();
        assert_eq!(msgs.len(), 1);
        assert!(matches!(msgs[0], ScanMsg::Failed(_)));
    }
}
```

Modify `crates/dv-scan/src/lib.rs`, add:

```rust
pub mod worker;
pub use worker::{ScanMsg, Wake, scan_in_background};
```

- [ ] **Step 2: Run the test to verify it fails**

Run: `cargo test -p dv-scan worker`

Expected: compile error, `cannot find function scan_in_background`.

- [ ] **Step 3: Implement**

Insert into `crates/dv-scan/src/worker.rs` above `#[cfg(test)]`:

```rust
/// Scans `root` on a new thread. Every `Progress`, then one `Done` or `Failed`, goes to `tx`,
/// and `wake` runs after each send. The thread name shows in profilers and panics.
pub fn scan_in_background(root: PathBuf, tx: Sender<ScanMsg>, wake: Wake) -> JoinHandle<()> {
    thread::Builder::new()
        .name(format!("dv-scan {}", root.display()))
        .spawn(move || {
            // `wake` is an `Arc<dyn Fn()>`, which is not itself callable: deref it first.
            let send = |msg: ScanMsg| {
                if tx.send(msg).is_ok() {
                    (*wake)();
                }
            };
            let result = scan(&root, &mut |p| send(ScanMsg::Progress(p)));
            match result {
                Ok(tree) => send(ScanMsg::Done(tree)),
                Err(e) => send(ScanMsg::Failed(format!("{}: {e}", root.display()))),
            }
        })
        .expect("spawn scan thread")
}
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p dv-scan`

Expected: `test result: ok. 18 passed`.

- [ ] **Step 5: Commit**

```bash
git add crates/dv-scan
git commit -m "dv-scan: background worker with channel and wake

Co-Authored-By: Claude Fable 5.1 <noreply@anthropic.com>
Claude-Session: https://claude.ai/code/session_01WWNRHyQZoFaJXBV7cSM9TW"
```

---

### Task 5: dv-drives volume listing

**Files:**
- Modify: `crates/dv-drives/src/lib.rs`
- Create: `crates/dv-drives/src/windows.rs`

**Interfaces:**
- Produces:
  - `pub struct Drive { pub letter: char, pub label: String, pub serial: u32, pub filesystem: String, pub total_bytes: u64, pub free_bytes: u64, pub removable: bool }` with `pub fn root(&self) -> PathBuf` returning `F:\`.
  - `pub fn list() -> Vec<Drive>`: every ready volume with a drive letter.
  - `pub fn candidates() -> Vec<Drive>`: `list()` minus the Windows system drive and minus drives with zero capacity.
  - `pub fn system_letter() -> Option<char>`.

- [ ] **Step 1: Write the failing tests**

`crates/dv-drives/src/lib.rs`:

```rust
//! Lists the volumes attached to this machine. Windows only; other platforms see none.

use std::path::PathBuf;

#[cfg(windows)]
mod windows;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Drive {
    pub letter: char,
    pub label: String,
    pub serial: u32,
    pub filesystem: String,
    pub total_bytes: u64,
    pub free_bytes: u64,
    /// Windows reports the drive type as removable. External SSDs often report as fixed, so
    /// callers must not rely on this alone.
    pub removable: bool,
}

impl Drive {
    pub fn root(&self) -> PathBuf {
        PathBuf::from(format!("{}:\\", self.letter))
    }

    pub fn used_bytes(&self) -> u64 {
        self.total_bytes.saturating_sub(self.free_bytes)
    }
}

/// Every ready volume with a drive letter.
pub fn list() -> Vec<Drive> {
    #[cfg(windows)]
    {
        windows::list()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// The letter Windows is installed on, `None` off Windows.
pub fn system_letter() -> Option<char> {
    #[cfg(windows)]
    {
        windows::system_letter()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Drives worth showing: not the system drive, and with a known capacity.
pub fn candidates() -> Vec<Drive> {
    let sys = system_letter();
    list().into_iter().filter(|d| Some(d.letter) != sys && d.total_bytes > 0).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_is_letter_colon_backslash() {
        let d = Drive { letter: 'F', label: String::new(), serial: 1, filesystem: "exFAT".into(), total_bytes: 10, free_bytes: 4, removable: false };
        assert_eq!(d.root(), PathBuf::from("F:\\"));
        assert_eq!(d.used_bytes(), 6);
    }

    #[cfg(windows)]
    #[test]
    fn the_system_drive_is_listed_with_capacity_and_serial() {
        let sys = system_letter().expect("Windows has a system drive");
        let drives = list();
        let c = drives.iter().find(|d| d.letter == sys).expect("system drive listed");
        assert!(c.total_bytes > 0);
        assert!(c.free_bytes <= c.total_bytes);
        assert_ne!(c.serial, 0);
        assert!(!c.filesystem.is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn candidates_exclude_the_system_drive() {
        let sys = system_letter().unwrap();
        assert!(candidates().iter().all(|d| d.letter != sys));
    }
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p dv-drives`

Expected: compile error, `file not found for module windows`.

- [ ] **Step 3: Implement the Win32 calls**

`crates/dv-drives/src/windows.rs`:

```rust
use windows_sys::Win32::Storage::FileSystem::{
    DRIVE_REMOVABLE, GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
};
use windows_sys::Win32::System::SystemInformation::GetWindowsDirectoryW;

use crate::Drive;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

pub fn system_letter() -> Option<char> {
    let mut buf = [0u16; 260];
    // SAFETY: buf is a valid, writable buffer of the length passed.
    let n = unsafe { GetWindowsDirectoryW(buf.as_mut_ptr(), buf.len() as u32) };
    if n == 0 {
        return None;
    }
    from_wide(&buf).chars().next().map(|c| c.to_ascii_uppercase())
}

fn drive_at(letter: char) -> Option<Drive> {
    let root = wide(&format!("{letter}:\\"));
    // SAFETY: root is a NUL-terminated UTF-16 string.
    let kind = unsafe { GetDriveTypeW(root.as_ptr()) };
    let mut label = [0u16; 261];
    let mut fs = [0u16; 261];
    let mut serial: u32 = 0;
    let mut max_len: u32 = 0;
    let mut flags: u32 = 0;
    // SAFETY: every pointer is to a live local of the stated length.
    let ok = unsafe {
        GetVolumeInformationW(
            root.as_ptr(),
            label.as_mut_ptr(),
            label.len() as u32,
            &mut serial,
            &mut max_len,
            &mut flags,
            fs.as_mut_ptr(),
            fs.len() as u32,
        )
    };
    if ok == 0 {
        // No medium (an empty card reader) or not ready: not a volume to show.
        return None;
    }
    let mut free: u64 = 0;
    let mut total: u64 = 0;
    let mut total_free: u64 = 0;
    // SAFETY: as above.
    let ok = unsafe { GetDiskFreeSpaceExW(root.as_ptr(), &mut free, &mut total, &mut total_free) };
    if ok == 0 {
        total = 0;
        total_free = 0;
    }
    Some(Drive {
        letter,
        label: from_wide(&label),
        serial,
        filesystem: from_wide(&fs),
        total_bytes: total,
        free_bytes: total_free,
        removable: kind == DRIVE_REMOVABLE,
    })
}

pub fn list() -> Vec<Drive> {
    // SAFETY: no arguments, returns a bitmask.
    let mask = unsafe { GetLogicalDrives() };
    (0..26u32)
        .filter(|i| mask & (1 << i) != 0)
        .map(|i| (b'A' + i as u8) as char)
        .filter_map(drive_at)
        .collect()
}
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p dv-drives`

Expected: `test result: ok. 3 passed`. If `GetWindowsDirectoryW` is reported as not found, the feature name is wrong: confirm `Win32_System_SystemInformation` is in `Cargo.toml` features exactly.

- [ ] **Step 5: Print what the machine has**

Add a tiny example to look at real output. `crates/dv-drives/examples/list.rs`:

```rust
fn main() {
    for d in dv_drives::list() {
        println!("{}: {:>10} {:<24} serial {:08X} {:>8.2} GB used of {:>8.2} GB{}", d.letter, d.filesystem, d.label, d.serial,
            d.used_bytes() as f64 / 1e9, d.total_bytes as f64 / 1e9, if d.removable { " (removable)" } else { "" });
    }
    println!("system: {:?}", dv_drives::system_letter());
}
```

Run: `cargo run -p dv-drives --example list`

Expected: a line for `C:` and, when the SSD is plugged in, a line for `F:` with the label `Studio SSD` and about 3.7 TB total.

- [ ] **Step 6: Commit**

```bash
git add crates/dv-drives
git commit -m "dv-drives: list Windows volumes with label, serial and capacity

Co-Authored-By: Claude Fable 5.1 <noreply@anthropic.com>
Claude-Session: https://claude.ai/code/session_01WWNRHyQZoFaJXBV7cSM9TW"
```

---

### Task 6: dv-app theme and formatting helpers

**Files:**
- Create: `crates/dv-app/src/theme.rs`
- Create: `crates/dv-app/src/format.rs`
- Modify: `crates/dv-app/src/lib.rs`
- Modify: `crates/dv-app/Cargo.toml`

**Interfaces:**
- Consumes: `dv_scan::Date`.
- Produces:
  - `theme::Palette { bg, panel, card, raised, border, text, text2, muted, accent, accent_bg, accent_border, tile_a, tile_b }` all `rune::Color`; `theme::palette() -> &'static Palette`.
  - Text styles: `theme::UI`, `theme::UI_MED`, `theme::UI_STRONG`, `theme::TITLE`, `theme::H1`, `theme::MONO`, `theme::MONO_SMALL`, all `rune::TextStyle` consts.
  - `theme::FONTS: &[&[u8]]`, `theme::FAMILIES: (&str, &str)`.
  - `format::bytes(u64) -> String`, `format::count(u64) -> String`, `format::date_label(Date) -> String`.

- [ ] **Step 1: Add the dependency and write the failing tests**

In `crates/dv-app/Cargo.toml` under `[dependencies]` add:

```toml
dv-scan = { path = "../dv-scan" }
dv-drives = { path = "../dv-drives" }
```

`crates/dv-app/src/format.rs`:

```rust
use dv_scan::Date;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_pick_a_unit_and_sensible_precision() {
        assert_eq!(bytes(97), "97 B");
        assert_eq!(bytes(621_000_000), "621 MB");
        assert_eq!(bytes(1_491_000_000), "1.5 GB");
        assert_eq!(bytes(9_644_000_000), "9.6 GB");
        assert_eq!(bytes(16_448_000_000), "16 GB");
        assert_eq!(bytes(190_028_000_000), "190 GB");
        assert_eq!(bytes(1_268_000_000_000), "1.27 TB");
        assert_eq!(bytes(3_700_000_000_000), "3.70 TB");
    }

    #[test]
    fn counts_get_thousands_separators() {
        assert_eq!(count(0), "0");
        assert_eq!(count(382), "382");
        assert_eq!(count(3364), "3,364");
        assert_eq!(count(25_650), "25,650");
        assert_eq!(count(1_234_567), "1,234,567");
    }

    #[test]
    fn dates_read_like_a_caption() {
        assert_eq!(date_label(Date { year: 2026, month: 10, day: 24 }), "Oct 24, 2026");
        assert_eq!(date_label(Date { year: 2026, month: 1, day: 1 }), "Jan 1, 2026");
    }
}
```

`crates/dv-app/src/theme.rs`:

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_palette_color_is_opaque_and_dark_ui_reads_light_text() {
        let p = palette();
        for c in [p.bg, p.panel, p.card, p.raised, p.border, p.text, p.text2, p.muted, p.accent, p.accent_bg, p.accent_border] {
            assert_eq!(c.a, 1.0);
        }
        assert!(p.text.luminance() > p.bg.luminance());
        assert!(p.muted.luminance() > p.border.luminance());
    }

    #[test]
    fn hex_parses_to_linear_light() {
        assert_eq!(c("#ffffff"), Color::WHITE);
        assert_eq!(c("#000000"), Color::BLACK);
        let mid = c("#808080");
        assert!((mid.r - 0.2159).abs() < 0.001, "sRGB 128 is about 0.216 linear, got {}", mid.r);
    }

    #[test]
    fn fonts_are_embedded_and_named() {
        assert_eq!(FONTS.len(), 3);
        assert!(FONTS.iter().all(|f| f.len() > 100_000));
        assert_eq!(FAMILIES, ("IBM Plex Sans", "IBM Plex Mono"));
    }
}
```

Modify `crates/dv-app/src/lib.rs` to add at the top:

```rust
pub mod format;
pub mod theme;
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p dv-app`

Expected: compile errors, `cannot find function bytes`, `cannot find function palette`.

- [ ] **Step 3: Implement format**

Add to `crates/dv-app/src/format.rs` above the tests:

```rust
/// "97 B", "621 MB", "9.6 GB", "16 GB", "190 GB", "1.27 TB". Decimal units, as drive makers use.
pub fn bytes(n: u64) -> String {
    let b = n as f64;
    if b >= 1e12 {
        format!("{:.2} TB", b / 1e12)
    } else if b >= 1e10 {
        format!("{:.0} GB", b / 1e9)
    } else if b >= 1e9 {
        format!("{:.1} GB", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.0} MB", b / 1e6)
    } else if b >= 1e3 {
        format!("{:.0} KB", b / 1e3)
    } else {
        format!("{n} B")
    }
}

/// "3,364"
pub fn count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// "Oct 24, 2026"
pub fn date_label(d: Date) -> String {
    let m = MONTHS[(d.month.clamp(1, 12) - 1) as usize];
    format!("{m} {}, {}", d.day, d.year)
}
```

- [ ] **Step 4: Implement theme**

Add to `crates/dv-app/src/theme.rs` above the tests:

```rust
//! The visual system from the design spec: one dark neutral palette, one amber accent,
//! IBM Plex Sans for UI and IBM Plex Mono with tabular figures for numbers.

use std::sync::OnceLock;

use rune::{Color, TextStyle};

/// `#rrggbb` (sRGB) to Rune's linear-light `Color`. Rune's own `hex` is not re-exported at
/// the crate root in the pinned revision, so this crate carries the eight lines itself.
pub fn c(s: &str) -> Color {
    let h = s.strip_prefix('#').expect("palette hex starts with #");
    assert_eq!(h.len(), 6, "palette hex is #rrggbb: {s}");
    let ch = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).expect("palette hex digits") as f32 / 255.0;
    let lin = |v: f32| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
    Color { r: lin(ch(0)), g: lin(ch(2)), b: lin(ch(4)), a: 1.0 }
}

pub struct Palette {
    pub bg: Color,
    pub panel: Color,
    pub card: Color,
    pub raised: Color,
    pub border: Color,
    pub text: Color,
    pub text2: Color,
    pub muted: Color,
    pub accent: Color,
    pub accent_bg: Color,
    pub accent_border: Color,
    /// Two neutral tones for the tiles that stand in for thumbnails until Milestone 2.
    pub tile_a: Color,
    pub tile_b: Color,
}

pub fn palette() -> &'static Palette {
    static P: OnceLock<Palette> = OnceLock::new();
    P.get_or_init(|| Palette {
        bg: c("#161616"),
        panel: c("#191919"),
        card: c("#1C1C1C"),
        raised: c("#222222"),
        border: c("#262626"),
        text: c("#ECEAE6"),
        text2: c("#A9A6A0"),
        muted: c("#8A8782"),
        accent: c("#E0A043"),
        accent_bg: c("#201D19"),
        accent_border: c("#4A3A22"),
        tile_a: c("#242424"),
        tile_b: c("#2A2A2A"),
    })
}

pub const RADIUS_CONTROL: f32 = 3.0;
pub const RADIUS_CARD: f32 = 6.0;

pub const UI: TextStyle = TextStyle::new(13.0, 400.0);
pub const UI_MED: TextStyle = TextStyle::new(14.0, 500.0);
pub const UI_STRONG: TextStyle = TextStyle::new(15.0, 500.0);
pub const TITLE: TextStyle = TextStyle::new(20.0, 600.0).tracking(-0.2);
pub const H1: TextStyle = TextStyle::new(28.0, 600.0).tracking(-0.4);
pub const MONO: TextStyle = TextStyle::new(12.0, 400.0).mono().features("'tnum' 1");
pub const MONO_SMALL: TextStyle = TextStyle::new(11.0, 400.0).mono().features("'tnum' 1");

pub static FONTS: &[&[u8]] = &[
    include_bytes!("../../../assets/fonts/IBMPlexSans-Variable.ttf"),
    include_bytes!("../../../assets/fonts/IBMPlexMono-Regular.ttf"),
    include_bytes!("../../../assets/fonts/IBMPlexMono-Medium.ttf"),
];

pub const FAMILIES: (&str, &str) = ("IBM Plex Sans", "IBM Plex Mono");
```

- [ ] **Step 5: Run the tests to verify they pass**

Run: `cargo test -p dv-app`

Expected: `test result: ok. 6 passed`.

- [ ] **Step 6: Commit**

```bash
git add crates/dv-app
git commit -m "dv-app: palette, text styles, embedded fonts, formatting helpers

Co-Authored-By: Claude Fable 5.1 <noreply@anthropic.com>
Claude-Session: https://claude.ai/code/session_01WWNRHyQZoFaJXBV7cSM9TW"
```

---

### Task 7: dv-app state, setup, poll and a fixture scene

**Files:**
- Create: `crates/dv-app/src/state.rs`
- Modify: `crates/dv-app/src/lib.rs`

**Interfaces:**
- Consumes: `dv_drives::{Drive, candidates}`, `dv_scan::{Tree, Progress, ScanMsg, scan_in_background, Stats, Bucket, Project, Date}`.
- Produces:
  - `pub enum ScanStatus { Scanning, Done, Failed(String) }`
  - `pub struct DriveView { pub drive: Drive, pub tree: Option<Tree>, pub progress: Progress, pub status: ScanStatus }`
  - `pub struct State { pub drives: Vec<DriveView>, rx: Option<Receiver<(u32, ScanMsg)>>, wake: Option<Waker> }` with `State::default()`, `State::new_fixture()`, `State::total_files(&self) -> u64`.
  - `pub fn setup(s: &mut State, wake: rune::Waker)`
  - `pub fn poll(s: &mut State, now: f64, tx: &mut rune::Tx) -> bool`
  - `pub fn fixture(s: &mut State)` (a scene for snapshots and tests, no disk IO)
  - `pub fn apply(s: &mut State, serial: u32, msg: ScanMsg)` (what `poll` does per message, exposed for tests).

- [ ] **Step 1: Write the failing tests**

`crates/dv-app/src/state.rs`:

```rust
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};

use dv_drives::Drive;
use dv_scan::{Bucket, Date, Progress, Project, ScanMsg, Stats, Tree, scan_in_background};
use rune::{Tx, Waker};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScanStatus {
    Scanning,
    Done,
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct DriveView {
    pub drive: Drive,
    pub tree: Option<Tree>,
    pub progress: Progress,
    pub status: ScanStatus,
}

pub struct State {
    pub drives: Vec<DriveView>,
    rx: Option<Receiver<(u32, ScanMsg)>>,
    wake: Option<Waker>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_has_one_drive_with_two_buckets() {
        let mut s = State::default();
        fixture(&mut s);
        assert_eq!(s.drives.len(), 1);
        let tree = s.drives[0].tree.as_ref().unwrap();
        assert_eq!(tree.buckets.len(), 2);
        assert_eq!(tree.buckets[0].name, "Client Work");
        assert_eq!(s.drives[0].status, ScanStatus::Done);
    }

    #[test]
    fn progress_messages_update_counts_and_done_installs_the_tree() {
        let mut s = State::default();
        s.drives.push(DriveView {
            drive: Drive { letter: 'F', label: "SSD".into(), serial: 42, filesystem: "exFAT".into(), total_bytes: 10, free_bytes: 5, removable: false },
            tree: None,
            progress: Progress::default(),
            status: ScanStatus::Scanning,
        });
        apply(&mut s, 42, ScanMsg::Progress(Progress { files: 500, bytes: 1000, bucket_done: None }));
        assert_eq!(s.drives[0].progress.files, 500);
        assert_eq!(s.drives[0].status, ScanStatus::Scanning);

        let tree = Tree { root: PathBuf::from("F:\\"), buckets: Vec::new(), loose: Stats::default() };
        apply(&mut s, 42, ScanMsg::Done(tree));
        assert_eq!(s.drives[0].status, ScanStatus::Done);
        assert!(s.drives[0].tree.is_some());

        apply(&mut s, 42, ScanMsg::Failed("boom".into()));
        assert_eq!(s.drives[0].status, ScanStatus::Failed("boom".into()));
    }

    #[test]
    fn messages_for_unknown_serials_are_ignored() {
        let mut s = State::default();
        apply(&mut s, 7, ScanMsg::Progress(Progress::default()));
        assert!(s.drives.is_empty());
    }
}
```

Modify `crates/dv-app/src/lib.rs` to add `pub mod state;` and replace the placeholder `State` struct with `pub use state::{State, setup, poll, fixture};` (the `view` function keeps compiling because it ignores its state for now).

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p dv-app state`

Expected: compile errors, `cannot find function fixture`, `cannot find function apply`, no `Default` for `State`.

- [ ] **Step 3: Implement**

Insert into `crates/dv-app/src/state.rs` between `State` and `#[cfg(test)]`:

```rust
impl Default for State {
    fn default() -> Self {
        State { drives: Vec::new(), rx: None, wake: None }
    }
}

impl State {
    pub fn total_files(&self) -> u64 {
        self.drives.iter().map(|d| d.tree.as_ref().map(|t| t.stats().files).unwrap_or(d.progress.files)).sum()
    }
}

/// Runs once, before the first frame. Lists drives and starts one scan per drive. Messages
/// carry the drive's serial so one channel serves every scan.
pub fn setup(s: &mut State, wake: Waker) {
    let (tx, rx): (Sender<(u32, ScanMsg)>, Receiver<(u32, ScanMsg)>) = mpsc::channel();
    s.rx = Some(rx);
    s.wake = Some(wake.clone());
    for drive in dv_drives::candidates() {
        let serial = drive.serial;
        let (dtx, drx) = mpsc::channel::<ScanMsg>();
        // Tag each message with its serial on a tiny relay thread; the scanner stays generic.
        let relay_tx = tx.clone();
        std::thread::spawn(move || {
            for msg in drx {
                if relay_tx.send((serial, msg)).is_err() {
                    break;
                }
            }
        });
        scan_in_background(drive.root(), dtx, wake.clone());
        s.drives.push(DriveView { drive, tree: None, progress: Progress::default(), status: ScanStatus::Scanning });
    }
}

/// One message into state. Unknown serials (a drive removed meanwhile) are dropped.
pub fn apply(s: &mut State, serial: u32, msg: ScanMsg) {
    let Some(view) = s.drives.iter_mut().find(|d| d.drive.serial == serial) else { return };
    match msg {
        ScanMsg::Progress(p) => view.progress = p,
        ScanMsg::Done(tree) => {
            let st = tree.stats();
            view.progress = Progress { files: st.files, bytes: st.bytes, bucket_done: None };
            view.tree = Some(tree);
            view.status = ScanStatus::Done;
        }
        ScanMsg::Failed(e) => view.status = ScanStatus::Failed(e),
    }
}

/// Before every frame. Drains every waiting message; true when any arrived.
pub fn poll(s: &mut State, _now: f64, _tx: &mut Tx) -> bool {
    let Some(rx) = s.rx.as_ref() else { return false };
    let pending: Vec<(u32, ScanMsg)> = rx.try_iter().collect();
    let changed = !pending.is_empty();
    for (serial, msg) in pending {
        apply(s, serial, msg);
    }
    changed
}

fn st(files: u64, bytes: u64, photos: u64, raws: u64, videos: u64) -> Stats {
    Stats { files, bytes, photos, raws, videos, others: files - photos - raws - videos }
}

fn proj(bucket: &str, name: &str, date: Option<(i32, u32, u32)>, stats: Stats) -> Project {
    Project {
        name: name.to_string(),
        path: PathBuf::from(format!("F:\\{bucket}\\{name}")),
        date: date.map(|(y, m, d)| Date { year: y, month: m, day: d }),
        stats,
    }
}

/// A scene with real numbers from the design canvas and no disk. `--scene fixture` draws it.
pub fn fixture(s: &mut State) {
    let client = Bucket {
        name: "Client Work".into(),
        path: PathBuf::from("F:\\Client Work"),
        loose: Stats::default(),
        projects: vec![
            proj("Client Work", "2026.10.29 Club Mixer", Some((2026, 10, 29)), st(50, 16_448_000_000, 6, 0, 44)),
            proj("Client Work", "2026.10.24 Dance Night", Some((2026, 10, 24)), st(3460, 190_028_000_000, 71, 3364, 25)),
            proj("Client Work", "2026.10.18 Julian Party", Some((2026, 10, 18)), st(89, 1_901_000_000, 89, 0, 0)),
            proj("Client Work", "2026.10.16 Julian Photoshoot", Some((2026, 10, 16)), st(88, 1_491_000_000, 88, 0, 0)),
            proj("Client Work", "2026.10.10 Marina Wedding", Some((2026, 10, 10)), st(382, 9_644_000_000, 382, 0, 0)),
            proj("Client Work", "MetroPowerlifting", None, st(3862, 97_558_000_000, 1002, 2860, 0)),
        ],
    };
    let gym = Bucket {
        name: "Gym".into(),
        path: PathBuf::from("F:\\Gym"),
        loose: Stats::default(),
        projects: vec![
            proj("Gym", "2026.10.31 H-TOWN SHOWDOWN", Some((2026, 10, 31)), st(34, 7_168_000_000, 23, 0, 11)),
            proj("Gym", "2026.10.21 220kg Deadlift", Some((2026, 10, 21)), st(6, 7_298_000_000, 0, 0, 6)),
            proj("Gym", "Gym Edit Footage", None, st(43, 34_534_000_000, 0, 0, 43)),
        ],
    };
    let tree = Tree { root: PathBuf::from("F:\\"), buckets: vec![client, gym], loose: st(1, 97, 0, 0, 0) };
    let stats = tree.stats();
    s.drives = vec![DriveView {
        drive: Drive {
            letter: 'F',
            label: "Studio SSD".into(),
            serial: 0xF00D_CAFE,
            filesystem: "exFAT".into(),
            total_bytes: 3_700_000_000_000,
            free_bytes: 2_430_000_000_000,
            removable: false,
        },
        tree: Some(tree),
        progress: Progress { files: stats.files, bytes: stats.bytes, bucket_done: None },
        status: ScanStatus::Done,
    }];
}
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p dv-app`

Expected: `test result: ok. 9 passed`.

- [ ] **Step 5: Commit**

```bash
git add crates/dv-app
git commit -m "dv-app: state, drive scans wired through setup and poll, fixture scene

Co-Authored-By: Claude Fable 5.1 <noreply@anthropic.com>
Claude-Session: https://claude.ai/code/session_01WWNRHyQZoFaJXBV7cSM9TW"
```

---

### Task 8: The Library view with title band, rail, shelves and cards

**Files:**
- Create: `crates/dv-app/src/view/mod.rs`
- Create: `crates/dv-app/src/view/rail.rs`
- Create: `crates/dv-app/src/view/library.rs`
- Create: `crates/dv-app/src/view/card.rs`
- Modify: `crates/dv-app/src/lib.rs`
- Modify: `crates/dv-app/src/main.rs`
- Create: `crates/dv-app/tests/library.rs`

**Interfaces:**
- Consumes: `State`, `DriveView`, `ScanStatus` (Task 7), `theme::*`, `format::*` (Task 6), `dv_scan::{Bucket, Project}`.
- Produces:
  - `pub fn view(s: &State, cx: &mut Cx<State>) -> El` in `view/mod.rs`.
  - `pub fn rail(s: &State) -> El`, `pub fn library(s: &State) -> El`, `pub fn card(p: &Project) -> El`.
  - `pub fn spec() -> AppSpec<State>` in `lib.rs` now carries fonts, families, setup, poll, min_size and the `fixture` scene.
  - Element keys the tests and later milestones rely on: `"titlebar"`, `"rail"`, `"drive-<letter>"`, `"nav-library"`, `"nav-starred"`, `"nav-storage"`, `"content"`, `"shelf-<bucket name>"`, `"card-<project name>"`.
  - `pub const TITLEBAR_HEIGHT: f32 = 40.0;` in `view/mod.rs`.

- [ ] **Step 1: Write the failing headless test**

`crates/dv-app/tests/library.rs`:

```rust
use dv_app::{State, fixture, view};
use rune::{Env, Runtime};

fn runtime() -> Runtime<State> {
    let mut s = State::default();
    fixture(&mut s);
    let mut rt = Runtime::new(s, view, (1440.0, 900.0), Env::new(true, 1.0));
    rt.frame(0.0);
    rt
}

fn text_present(rt: &Runtime<State>, needle: &str) -> bool {
    rt.elements().iter().any(|e| e.text.as_deref() == Some(needle))
}

#[test]
fn the_shell_has_a_title_band_a_rail_and_content() {
    let rt = runtime();
    assert!(rt.find("titlebar").is_some());
    assert!(rt.find("rail").is_some());
    assert!(rt.find("content").is_some());
    let (rail, _) = rt.presented("rail").unwrap();
    assert!((rail[2] - 240.0).abs() < 1.0, "rail is 240 wide, got {}", rail[2]);
}

#[test]
fn the_rail_names_the_drive_and_its_capacity() {
    let rt = runtime();
    assert!(rt.find("drive-F").is_some());
    assert!(text_present(&rt, "Studio SSD"));
    assert!(text_present(&rt, "1.27 TB used"));
    assert!(text_present(&rt, "2.43 TB free"));
    assert!(rt.find("nav-library").is_some());
}

#[test]
fn every_bucket_is_a_shelf_and_every_project_is_a_card() {
    let rt = runtime();
    assert!(rt.find("shelf-Client Work").is_some());
    assert!(rt.find("shelf-Gym").is_some());
    assert!(rt.find("card-2026.10.24 Dance Night").is_some());
    assert!(rt.find("card-Gym Edit Footage").is_some());
}

#[test]
fn cards_show_a_clean_name_date_counts_and_size() {
    let rt = runtime();
    assert!(text_present(&rt, "Dance Night"), "date prefix stripped from the card name");
    assert!(text_present(&rt, "Oct 24, 2026"));
    assert!(text_present(&rt, "3,364 ARW"));
    assert!(text_present(&rt, "71 JPG"));
    assert!(text_present(&rt, "25 MP4"));
    assert!(text_present(&rt, "190 GB"));
    assert!(text_present(&rt, "Gym Edit Footage"));
    assert!(text_present(&rt, "No date"));
}

#[test]
fn shelf_headers_summarize_their_bucket() {
    let rt = runtime();
    assert!(text_present(&rt, "6 projects · 317 GB"));
    assert!(text_present(&rt, "3 projects · 49 GB"));
}

#[test]
fn an_empty_state_says_so_instead_of_drawing_nothing() {
    let mut rt = Runtime::new(State::default(), view, (1440.0, 900.0), Env::new(true, 1.0));
    rt.frame(0.0);
    assert!(text_present(&rt, "No drives to show"));
}
```

- [ ] **Step 2: Run the test to verify it fails**

Run: `cargo test -p dv-app --test library`

Expected: compile error, `unresolved import dv_app::fixture` or `view` signature mismatch.

- [ ] **Step 3: Write the view modules**

`crates/dv-app/src/view/mod.rs`:

```rust
//! The window: a 40 pt title band, the rail, and the content area with the Library.

pub mod card;
pub mod library;
pub mod rail;

use rune::{Color, Cx, El, ScrollSpec, col, row, text};

use crate::state::State;
use crate::theme::{self, palette};

pub const TITLEBAR_HEIGHT: f32 = 40.0;
pub const RAIL_WIDTH: f32 = 240.0;

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    let p = palette();
    cx.caption_color(Color::WHITE);
    let insets = cx.chrome_insets();

    let titlebar = row()
        .key("titlebar")
        .w_full()
        .h(TITLEBAR_HEIGHT)
        .fill(p.panel)
        .center_y()
        .window_drag()
        .pl(insets.leading + 14.0)
        .pr(insets.trailing + 14.0)
        .gap(8.0)
        .child(text("DriveViewer").font(theme::UI_MED).color(p.text2));

    let content = col()
        .key("content")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .fill(p.bg)
        .child(
            library::library(s)
                .scroll(ScrollSpec { stick_bottom: false })
                .grow(1.0)
                .min_h(0.0),
        );

    col()
        .key("root")
        .w_full()
        .h_full()
        .fill(p.bg)
        .child(titlebar)
        .child(
            row()
                .grow(1.0)
                .min_h(0.0)
                .w_full()
                .child(rail::rail(s))
                .child(content),
        )
}
```

`crates/dv-app/src/view/rail.rs`:

```rust
use rune::{El, col, el, row, text};

use crate::format;
use crate::state::{DriveView, ScanStatus, State};
use crate::theme::{self, RADIUS_CARD, RADIUS_CONTROL, palette};

use super::RAIL_WIDTH;

pub fn rail(s: &State) -> El {
    let p = palette();
    let mut rail = col()
        .key("rail")
        .w(RAIL_WIDTH)
        .h_full()
        .fill(p.panel)
        .border_sides([0.0, 1.0, 0.0, 0.0], p.border)
        .padding(14.0)
        .gap(22.0);

    let mut drives = col().gap(8.0);
    for d in &s.drives {
        drives = drives.child(drive_card(d));
    }
    rail = rail.child(drives);

    let nav = col()
        .gap(2.0)
        .child(nav_item("nav-library", "Library", true))
        .child(nav_item("nav-starred", "Starred", false))
        .child(nav_item("nav-storage", "Storage", false));
    rail = rail.child(nav);

    let files = s.total_files();
    let status = if s.drives.iter().any(|d| d.status == ScanStatus::Scanning) {
        format!("Scanning. {} files so far.", format::count(files))
    } else if s.drives.is_empty() {
        "No drives to show.".to_string()
    } else {
        format!("{} files.", format::count(files))
    };
    rail.child(el().grow(1.0)).child(text(status).font(theme::MONO).color(p.muted).wrap())
}

fn drive_card(d: &DriveView) -> El {
    let p = palette();
    let used = d.drive.used_bytes();
    let frac = if d.drive.total_bytes > 0 { used as f32 / d.drive.total_bytes as f32 } else { 0.0 };
    let label = if d.drive.label.is_empty() { format!("Drive {}", d.drive.letter) } else { d.drive.label.clone() };
    let bar = row()
        .w_full()
        .h(8.0)
        .radius(2.0)
        .fill(p.border)
        .child(el().grow(frac.max(0.01)).h(8.0).radius(2.0).fill(p.text2))
        .child(el().grow((1.0 - frac).max(0.0)));
    col()
        .key(format!("drive-{}", d.drive.letter))
        .padding(12.0)
        .gap(10.0)
        .radius(RADIUS_CARD)
        .fill(p.card)
        .border(1.0, p.border)
        .child(
            row()
                .justify_between()
                .gap(8.0)
                .child(text(label).font(theme::UI_MED).color(p.text).truncate())
                .child(text(format!("{}:", d.drive.letter)).font(theme::MONO).color(p.muted)),
        )
        .child(bar)
        .child(
            row()
                .justify_between()
                .child(text(format!("{} used", format::bytes(used))).font(theme::MONO).color(p.text2))
                .child(text(format!("{} free", format::bytes(d.drive.free_bytes))).font(theme::MONO).color(p.muted)),
        )
}

fn nav_item(key: &'static str, label: &'static str, on: bool) -> El {
    let p = palette();
    let (fill, ink) = if on { (p.accent_bg, p.accent) } else { (rune::Color::TRANSPARENT, p.text2) };
    row()
        .key(key)
        .role("button")
        .label(label)
        .h(36.0)
        .px(10.0)
        .center_y()
        .radius(RADIUS_CONTROL)
        .fill(fill)
        .hover(p.raised)
        .child(text(label).font(theme::UI_MED).color(ink))
}
```

`crates/dv-app/src/view/library.rs`:

```rust
use dv_scan::Bucket;
use rune::{El, col, el, row, text};

use crate::format;
use crate::state::{ScanStatus, State};
use crate::theme::{self, palette};

use super::card::card;

const CARDS_PER_ROW: usize = 4;
const GAP: f32 = 20.0;

pub fn library(s: &State) -> El {
    let p = palette();
    let mut page = col().w_full().padding(32.0).gap(36.0);

    if s.drives.is_empty() {
        return page.child(
            col()
                .gap(8.0)
                .child(text("No drives to show").font(theme::TITLE).color(p.text))
                .child(text("Plug in a drive. DriveViewer lists every drive except the one Windows runs from.").font(theme::UI).color(p.text2).wrap()),
        );
    }

    for d in &s.drives {
        match (&d.tree, &d.status) {
            (Some(tree), _) => {
                for b in &tree.buckets {
                    page = page.child(shelf(b));
                }
            }
            (None, ScanStatus::Failed(e)) => {
                page = page.child(text(format!("Could not read {}: {e}", d.drive.letter)).font(theme::UI).color(p.text2));
            }
            (None, _) => {
                page = page.child(
                    text(format!("Scanning {}:  {} files so far", d.drive.letter, format::count(d.progress.files)))
                        .font(theme::UI)
                        .color(p.text2),
                );
            }
        }
    }
    page
}

fn shelf(b: &Bucket) -> El {
    let p = palette();
    let stats = b.stats();
    let meta = format!("{} projects · {}", b.projects.len(), format::bytes(stats.bytes));
    let header = row()
        .items_end()
        .gap(14.0)
        .pb(14.0)
        .child(text(b.name.clone()).font(theme::TITLE).color(p.text))
        .child(text(meta).font(theme::MONO).color(p.muted));

    let mut grid = col().gap(GAP);
    for chunk in b.projects.chunks(CARDS_PER_ROW) {
        let mut r = row().gap(GAP).w_full();
        for proj in chunk {
            r = r.child(card(proj));
        }
        for _ in chunk.len()..CARDS_PER_ROW {
            r = r.child(el().grow(1.0).min_w(0.0));
        }
        grid = grid.child(r);
    }

    col().key(format!("shelf-{}", b.name)).w_full().child(header).child(grid)
}
```

`crates/dv-app/src/view/card.rs`:

```rust
use dv_scan::Project;
use rune::{El, col, el, row, text};

use crate::format;
use crate::theme::{self, RADIUS_CARD, palette};

/// "2026.10.24 Dance Night" shows as "Dance Night"; a name without a date is unchanged.
pub fn display_name(p: &Project) -> String {
    if p.date.is_none() {
        return p.name.clone();
    }
    let rest: String = p.name.chars().skip_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-').collect();
    let trimmed = rest.trim();
    if trimmed.is_empty() { p.name.clone() } else { trimmed.to_string() }
}

pub fn card(p: &Project) -> El {
    let pal = palette();
    let s = &p.stats;

    // Six neutral tiles where the contact sheet's previews will go in Milestone 2.
    let tile = |i: usize| el().grow(1.0).min_w(0.0).aspect_ratio(1.5).fill(if i % 2 == 0 { pal.tile_a } else { pal.tile_b });
    let tiles = col()
        .w_full()
        .gap(2.0)
        .fill(pal.bg)
        .child(row().w_full().gap(2.0).child(tile(0)).child(tile(1)).child(tile(2)))
        .child(row().w_full().gap(2.0).child(tile(3)).child(tile(4)).child(tile(5)));

    let mut stats = row().gap(10.0);
    if s.raws > 0 {
        stats = stats.child(text(format!("{} ARW", format::count(s.raws))).font(theme::MONO).color(pal.muted));
    }
    if s.photos > 0 {
        stats = stats.child(text(format!("{} JPG", format::count(s.photos))).font(theme::MONO).color(pal.muted));
    }
    if s.videos > 0 {
        stats = stats.child(text(format!("{} MP4", format::count(s.videos))).font(theme::MONO).color(pal.muted));
    }
    stats = stats.child(text(format::bytes(s.bytes)).font(theme::MONO).color(pal.muted));

    let date = match p.date {
        Some(d) => format::date_label(d),
        None => "No date".to_string(),
    };

    let meta = col()
        .px(14.0)
        .pt(12.0)
        .pb(14.0)
        .gap(6.0)
        .child(
            row()
                .justify_between()
                .gap(12.0)
                .child(text(display_name(p)).font(theme::UI_STRONG).color(pal.text).truncate().grow(1.0).min_w(0.0))
                .child(text(date).font(theme::MONO).color(pal.muted)),
        )
        .child(stats);

    col()
        .key(format!("card-{}", p.name))
        .role("button")
        .label(display_name(p))
        .grow(1.0)
        .min_w(0.0)
        .radius(RADIUS_CARD)
        .fill(pal.card)
        .border(1.0, pal.border)
        .hover(pal.raised)
        .clip_rounded(RADIUS_CARD)
        .child(tiles)
        .child(meta)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dv_scan::{Date, Stats};
    use std::path::PathBuf;

    fn p(name: &str, date: Option<Date>) -> Project {
        Project { name: name.into(), path: PathBuf::new(), date, stats: Stats::default() }
    }

    #[test]
    fn display_name_drops_the_date_prefix() {
        let d = Some(Date { year: 2026, month: 10, day: 24 });
        assert_eq!(display_name(&p("2026.10.24 Dance Night", d)), "Dance Night");
        assert_eq!(display_name(&p("2026.8.9 Charlotte, NC", d)), "Charlotte, NC");
        assert_eq!(display_name(&p("2026-08-14", d)), "2026-08-14", "a bare date keeps its name");
        assert_eq!(display_name(&p("MetroPowerlifting", None)), "MetroPowerlifting");
    }
}
```

Replace `crates/dv-app/src/lib.rs` entirely:

```rust
//! DriveViewer: the Rune app crate. Everything that knows about Rune lives here.

pub mod format;
pub mod state;
pub mod theme;
pub mod view;

pub use state::{State, fixture, poll, setup};
pub use view::view;

use rune::AppSpec;

pub fn spec() -> AppSpec<State> {
    AppSpec::<State> {
        fonts: theme::FONTS,
        families: theme::FAMILIES,
        min_size: Some((960.0, 600.0)),
        setup: Some(setup),
        poll: Some(poll),
        scenes: &[("fixture", fixture)],
        ..AppSpec::new("DriveViewer", (1440.0, 900.0), State::default, view)
    }
}
```

Replace `crates/dv-app/src/main.rs`:

```rust
fn main() {
    rune::App::new(dv_app::spec())
        .titlebar(rune::Titlebar::new(dv_app::view::TITLEBAR_HEIGHT))
        .run();
}
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p dv-app`

Expected: `test result: ok.` for the lib tests (10) and `test result: ok. 6 passed` for `tests/library.rs`. If `shelf_headers_summarize_their_bucket` fails on the byte string, print `format::bytes` of the fixture totals and adjust the expected strings in the test to what the fixture numbers actually produce; the fixture values are the source of truth.

If the compiler rejects a Rune method name, look it up in the pinned source at `~/.cargo/git/checkouts/rune-*/40c0aef/crates/rune/src/el/layout.rs` and `visual.rs`; the method list this plan used was read from that revision.

- [ ] **Step 5: Look at it headless**

Run: `cargo run -p dv-app -- --snap target/library.png --scene fixture --size 1440x900 --theme dark`

Expected: `target/library.png` shows the title band, the rail with the drive card and three nav items, and two shelves ("Client Work" with six cards over two rows, "Gym" with three cards) on a dark ground. Text is IBM Plex. Open the PNG and compare against the "1 · Library" artboard on the design canvas. Fix spacing that is clearly off before committing, but do not add features.

- [ ] **Step 6: Commit**

```bash
git add crates/dv-app
git commit -m "dv-app: title band, rail, Library shelves and project cards

Co-Authored-By: Claude Fable 5.1 <noreply@anthropic.com>
Claude-Session: https://claude.ai/code/session_01WWNRHyQZoFaJXBV7cSM9TW"
```

---

### Task 9: Run against the real drive, snapshot, and acceptance

**Files:**
- Create: `docs/snapshots/library.png`
- Create: `justfile`

**Interfaces:**
- Consumes: everything above.
- Produces: a committed reference snapshot and a `just` recipe set so later milestones run the same checks.

- [ ] **Step 1: Write the justfile**

`justfile` at the repo root:

```make
# DriveViewer tasks. Install just with `cargo install just` or `winget install Casey.Just`.

default: test

test:
    cargo test --workspace

run:
    cargo run -p dv-app

snap:
    cargo run -p dv-app -- --snap docs/snapshots/library.png --scene fixture --size 1440x900 --theme dark

tree:
    cargo run -p dv-app -- --tree target/library-tree.json --scene fixture --size 1440x900

drives:
    cargo run -p dv-drives --example list

clippy:
    cargo clippy --workspace --all-targets -- -D warnings
```

- [ ] **Step 2: Produce the reference snapshot**

Run: `just snap` (or the `cargo run` line inside it if `just` is not installed)

Expected: `docs/snapshots/library.png` written. Open it and confirm it matches what Task 8 Step 5 showed.

- [ ] **Step 3: Run the real app with F: connected**

Run: `cargo run -p dv-app`

Walk this checklist and note each result in the commit message body:

1. The window opens within a second with a dark title band reading DriveViewer, Windows caption buttons on the right, and the rail already listing `Studio SSD` with `1.27 TB used` and `2.43 TB free` (the exact numbers come from the drive).
2. Within about two seconds the status line at the bottom of the rail stops saying Scanning and reports about 25,650 files.
3. Shelves appear for Client Work, Dump, Gym, Kyra + Me, Others and Personal (alphabetical in this milestone). Client Work shows 11 cards; the Dance Night card reads `3,364 ARW  71 JPG  25 MP4  190 GB` and `Oct 24, 2026`.
4. The content area scrolls with the wheel. The rail stays put.
5. Dragging the title band moves the window; double-clicking it maximizes; the window menu opens on Alt+Space.
6. Task Manager shows the process under 300 MB while the Library is open.
7. Unplug the drive while the app is open: the app keeps running and does not crash (the shelves stay as they were; live removal handling is Milestone 6).

If item 3 shows a bucket whose project count is wrong, compare with Explorer. Files directly inside a bucket (not in a project folder) are counted as loose and do not get a card; that is intended.

- [ ] **Step 4: Clippy clean**

Run: `cargo clippy --workspace --all-targets -- -D warnings`

Expected: no warnings. Fix any before committing. Do not silence a lint with `allow` unless the code is right and the lint is wrong, and say why in a comment.

- [ ] **Step 5: Commit**

```bash
git add justfile docs/snapshots/library.png
git commit -m "Milestone 1: Library shell scans real drives; reference snapshot and just recipes

Checked against F: on 2026-11-09: <paste the checklist results here>

Co-Authored-By: Claude Fable 5.1 <noreply@anthropic.com>
Claude-Session: https://claude.ai/code/session_01WWNRHyQZoFaJXBV7cSM9TW"
```

---

## What this milestone deliberately leaves out

These are specified in the design spec and belong to later milestones. Do not add them here.

- Thumbnails, ARW preview extraction, the SQLite cache (Milestone 2).
- Project screen, stars, contact-sheet picks (Milestone 3).
- Storage treemap, Dump overlap, Dump shelf collapsed (Milestone 4).
- Colors, collage tray, OLE drag-out, Copy paths (Milestone 5).
- Tray icon, hidden start, raise on drive arrival, drive removal handling, Start-with-Windows, MP4 frames (Milestone 6).
- Search box, filter chips and the "Show all N" affordance on shelves. Every project gets a card in this milestone.

## Self-review notes

- Spec coverage for Milestone 1 (spec section 11, item 1): Rune window with rail and Library, real folder names, counts and sizes, custom title bar, fonts, dark theme. All present in Tasks 1, 6, 7, 8, 9.
- Hard constraint "no writes to the drive": `dv-scan` only reads; nothing else touches the drive.
- Hard constraint "UI thread never reads a file": `setup` spawns threads; `poll` only drains a channel.
- Type consistency: `Progress { files, bytes, bucket_done }`, `ScanMsg::{Progress, Done, Failed}`, `State::drives: Vec<DriveView>`, `DriveView { drive, tree, progress, status }`, `apply(s, serial, msg)` are used with the same shapes in Tasks 3, 4, 7, 8. `Drive::root()` returns `PathBuf` and `scan_in_background` takes `PathBuf`. `Wake` in `dv-scan` and `rune::Waker` are both `Arc<dyn Fn() + Send + Sync>`.
- Known risk: the variable Plex Sans file must yield weights 400, 500 and 600 through Parley. If the snapshot shows every weight identical, replace it with the three static TTFs from the IBM Plex release zip (`ibm-plex-sans.zip` under `fonts/complete/ttf/`) and list all three in `theme::FONTS`.
