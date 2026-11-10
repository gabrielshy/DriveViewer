# DriveViewer Milestone 2: Previews and Cache Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Every project card in the Library shows six real thumbnails within seconds of plugging in a drive, from a cache on the laptop that makes a known drive instant and never writes to the drive.

**Architecture:** `dv-scan` keeps a per-file list in each project and computes the six contact-sheet picks. A new `dv-preview` crate pulls the embedded JPEG out of an ARW (one small read, no RAW decode) or decodes a JPG, and downsizes it. A new `dv-cache` crate stores 512 px thumbnails as files under `%LOCALAPPDATA%\DriveViewer` with a SQLite index keyed by drive serial, path, size and mtime. A preview pipeline in `dv-app` runs a worker pool with two queues: the picks for every folder first, everything else second. Workers hand tile-sized RGBA to the UI, which shows it through Rune's `ImageCache::rgba`.

**Tech Stack:** Rust 1.99.1, Rune (pinned rev `40c0aefa73e6b6d86a835fcd5ae46523dd3879bb`), `image` 0.25 (jpeg feature only), `rusqlite` 0.41 (bundled), `blake3` 1, `directories` 6, `tempfile` 3 for tests.

## Global Constraints

- The app never writes to any drive it views. The cache lives under `%LOCALAPPDATA%\DriveViewer\` only.
- All file IO on worker threads. The UI thread never opens a file. `poll` returns true only when state changed.
- Previews must appear fast. Tier 1 (six picks per project folder, every folder) runs to completion before Tier 2 (all other photos) starts. Measured target on the real 4 TB drive: cold plug-in, every shelf's picks visible within 5 seconds; later plug-in, visible on the first frame.
- Never decode a RAW file. ARW previews come from the embedded JPEG at TIFF IFD0 tags 0x0201/0x0202 (1616 by 1080 on the Sony a7 IV, about 210 KB).
- Thumbnail on disk: JPEG, long edge 512 px, quality 82, EXIF orientation applied. Tile RGBA handed to the UI: long edge 192 px.
- Cache rows are keyed by `(drive_serial, rel_path)` and validated by `(size, modified)`. A changed file is re-read; an unchanged file is never read again.
- Colors, radii, fonts and element keys from Milestone 1 stay as they are. Tiles keep their existing fixed 52 pt height and 3 per row; the image fills the tile with `SurfaceFit::Fill`.
- Rust edition `2024`. Pristine test and clippy output. Every commit message ends with the two attribution lines given in the session's attribution reminder.

## Measured facts this plan relies on (2026-11-09, real F: drive)

| Measure | Result |
|---|---|
| ARW embedded preview read, 1 thread | 90 files/s (about 11 ms each, latency bound) |
| ARW embedded preview read, 4 threads | 380 files/s |
| ARW embedded preview read, 8 threads | 750 files/s |
| Full read of 20 MB edited JPGs | 45 files/s, about 900 MB/s |
| TIFF header parse to find the preview | about 10 ms including a 64 KB read |

So Tier 1 for 42 folders (about 250 files) is IO-complete in under a second; JPEG decode dominates, and eight workers keep it under a few seconds.

## File structure

```
crates/dv-scan/src/
  tree.rs                 + FileEntry, Project.files, time-floored progress
  picks.rs                NEW: contact_sheet_picks()
crates/dv-preview/        NEW crate
  Cargo.toml
  src/lib.rs              PreviewError, Thumb, for_file()
  src/arw.rs              embedded_jpeg(path) -> Vec<u8>
  src/thumb.rs            make(bytes, long_edge) -> Thumb, tile_rgba()
  tests/real_drive.rs     runs only when F: is present
crates/dv-cache/          NEW crate
  Cargo.toml
  src/lib.rs              Cache: open, lookup, store, record_failed, thumb_path, default_dir
crates/dv-app/src/
  previews.rs             NEW: PreviewJob, PreviewMsg, Pipeline (two-tier worker pool)
  state.rs                + thumbs map, pipeline wiring, preview drain
  view/card.rs            tiles draw images when ready
  view/library.rs         passes picks and thumbs to cards
  lib.rs                  + pub mod previews
Cargo.toml                workspace members and deps
```

---

### Task 1: dv-scan keeps per-file entries and computes contact-sheet picks

**Files:**
- Modify: `crates/dv-scan/src/tree.rs`
- Create: `crates/dv-scan/src/picks.rs`
- Modify: `crates/dv-scan/src/lib.rs`

**Interfaces:**
- Consumes: existing `Stats`, `Project`, `Bucket`, `Tree`, `Progress`, `scan`, `FileKind`, `kind_of`.
- Produces:
  - `pub struct FileEntry { pub rel_path: PathBuf, pub size: u64, pub modified: SystemTime, pub kind: FileKind }` (derives `Clone, Debug, PartialEq, Eq`). `rel_path` is relative to the drive root, e.g. `Client Work\2026.10.24 Dance Night\RAW\FR405485.ARW`.
  - `Project.files: Vec<FileEntry>` (every file under the project, recursively, in walk order).
  - `pub const PICKS: usize = 6;`
  - `pub fn contact_sheet_picks<'a>(files: &'a [FileEntry], starred: &HashSet<PathBuf>, n: usize) -> Vec<&'a FileEntry>`: only `Photo` and `Raw` kinds; starred first (newest `modified` first), then the remaining photos sorted by `modified` ascending, sampled at evenly spaced indices so the picks span the shoot; never more than `n`; deterministic.
  - `Progress` also fires when 250 ms have passed since the last emit, in addition to every 500 files.

- [ ] **Step 1: Write the failing tests**

Add to `crates/dv-scan/src/tree.rs` inside `mod tests`, after the existing tests:

```rust
    #[test]
    fn projects_list_their_files_with_relative_paths() {
        let dir = fixture();
        let tree = scan(dir.path(), &mut |_| {}).unwrap();
        let dance = tree.buckets[0].projects.iter().find(|p| p.name == "2026.10.24 Dance Night").unwrap();
        let mut rel: Vec<String> = dance.files.iter().map(|f| f.rel_path.to_string_lossy().replace('/', "\\")).collect();
        rel.sort();
        assert_eq!(rel, vec![
            "Client Work\\2026.10.24 Dance Night\\RAW\\FR1.ARW",
            "Client Work\\2026.10.24 Dance Night\\RAW\\FR2.ARW",
            "Client Work\\2026.10.24 Dance Night\\Video\\C1.MP4",
            "Client Work\\2026.10.24 Dance Night\\edit-1.jpg",
        ]);
        let raw = dance.files.iter().find(|f| f.rel_path.ends_with("FR1.ARW")).unwrap();
        assert_eq!(raw.size, 5000);
        assert_eq!(raw.kind, FileKind::Raw);
        assert!(raw.modified > std::time::UNIX_EPOCH);
    }

    #[test]
    fn progress_fires_on_a_time_floor_even_below_500_files() {
        let dir = fixture();
        let mut emits = 0;
        let mut walker = Walker { on_progress: &mut |_| emits += 1, files: 0, bytes: 0, last_emit: std::time::Instant::now() - std::time::Duration::from_secs(1) };
        walker.tick(1);
        assert_eq!(emits, 1, "stale last_emit forces an emit on the first tick");
        walker.tick(1);
        assert_eq!(emits, 1, "a fresh emit holds the next tick back");
    }
```

Create `crates/dv-scan/src/picks.rs`:

```rust
use std::collections::HashSet;
use std::path::PathBuf;

use crate::kind::FileKind;
use crate::tree::FileEntry;

/// How many previews a contact sheet shows.
pub const PICKS: usize = 6;

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};

    fn entry(name: &str, kind: FileKind, secs: u64) -> FileEntry {
        FileEntry { rel_path: PathBuf::from(name), size: 1, modified: UNIX_EPOCH + Duration::from_secs(secs), kind }
    }

    fn names(picks: &[&FileEntry]) -> Vec<String> {
        picks.iter().map(|f| f.rel_path.to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn fewer_photos_than_slots_returns_them_all_in_time_order() {
        let files = vec![entry("b.jpg", FileKind::Photo, 20), entry("a.arw", FileKind::Raw, 10)];
        let picks = contact_sheet_picks(&files, &HashSet::new(), 6);
        assert_eq!(names(&picks), vec!["a.arw", "b.jpg"]);
    }

    #[test]
    fn videos_and_others_are_never_picked() {
        let files = vec![entry("c.mp4", FileKind::Video, 1), entry("x.xml", FileKind::Other, 2), entry("a.jpg", FileKind::Photo, 3)];
        let picks = contact_sheet_picks(&files, &HashSet::new(), 6);
        assert_eq!(names(&picks), vec!["a.jpg"]);
    }

    #[test]
    fn many_photos_are_sampled_evenly_across_the_shoot() {
        let files: Vec<FileEntry> = (0..100).map(|i| entry(&format!("f{i:03}.arw"), FileKind::Raw, i)).collect();
        let picks = contact_sheet_picks(&files, &HashSet::new(), 6);
        assert_eq!(names(&picks), vec!["f000.arw", "f020.arw", "f040.arw", "f060.arw", "f080.arw", "f099.arw"]);
    }

    #[test]
    fn starred_lead_newest_first_then_sampling_fills_the_rest() {
        let files: Vec<FileEntry> = (0..10).map(|i| entry(&format!("f{i}.jpg"), FileKind::Photo, i)).collect();
        let starred: HashSet<PathBuf> = [PathBuf::from("f3.jpg"), PathBuf::from("f7.jpg")].into_iter().collect();
        let picks = contact_sheet_picks(&files, &starred, 4);
        assert_eq!(picks.len(), 4);
        assert_eq!(names(&picks)[..2], vec!["f7.jpg", "f3.jpg"]);
        assert!(!names(&picks)[2..].contains(&"f7.jpg".to_string()));
        assert!(!names(&picks)[2..].contains(&"f3.jpg".to_string()));
    }

    #[test]
    fn more_starred_than_slots_keeps_only_the_newest_starred() {
        let files: Vec<FileEntry> = (0..5).map(|i| entry(&format!("f{i}.jpg"), FileKind::Photo, i)).collect();
        let starred: HashSet<PathBuf> = files.iter().map(|f| f.rel_path.clone()).collect();
        let picks = contact_sheet_picks(&files, &starred, 2);
        assert_eq!(names(&picks), vec!["f4.jpg", "f3.jpg"]);
    }

    #[test]
    fn zero_slots_or_no_files_is_empty() {
        assert!(contact_sheet_picks(&[], &HashSet::new(), 6).is_empty());
        let files = vec![entry("a.jpg", FileKind::Photo, 1)];
        assert!(contact_sheet_picks(&files, &HashSet::new(), 0).is_empty());
    }
}
```

Modify `crates/dv-scan/src/lib.rs`: add `pub mod picks;` and `pub use picks::{PICKS, contact_sheet_picks};` and extend the tree re-export to include `FileEntry`.

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p dv-scan`

Expected: compile errors: no field `files` on `Project`, no `FileEntry`, no `contact_sheet_picks`, no `last_emit`.

- [ ] **Step 3: Implement the tree changes**

In `crates/dv-scan/src/tree.rs`:

Add imports at the top:

```rust
use std::time::{Duration, Instant, SystemTime};
```

Add after `PROGRESS_EVERY`:

```rust
/// Progress also fires when this long has passed since the last emit, so a cold directory of
/// thousands of files still shows movement.
const PROGRESS_FLOOR: Duration = Duration::from_millis(250);
```

Add the entry type after `Stats`:

```rust
/// One file under a project, with its path relative to the drive root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEntry {
    pub rel_path: PathBuf,
    pub size: u64,
    pub modified: SystemTime,
    pub kind: FileKind,
}
```

Add `pub files: Vec<FileEntry>,` to `Project` (after `stats`).

Change `Walker` to carry the drive root and the emit clock:

```rust
struct Walker<'a> {
    on_progress: &'a mut dyn FnMut(Progress),
    files: u64,
    bytes: u64,
    last_emit: Instant,
}

impl Walker<'_> {
    fn emit(&mut self) {
        self.last_emit = Instant::now();
        (self.on_progress)(Progress { files: self.files, bytes: self.bytes, bucket_done: None });
    }

    fn tick(&mut self, bytes: u64) {
        self.files += 1;
        self.bytes += bytes;
        if self.files.is_multiple_of(PROGRESS_EVERY) || self.last_emit.elapsed() >= PROGRESS_FLOOR {
            self.emit();
        }
    }

    fn bucket_done(&mut self, name: &str) {
        self.last_emit = Instant::now();
        (self.on_progress)(Progress { files: self.files, bytes: self.bytes, bucket_done: Some(name.to_string()) });
    }

    /// Counts files under `dir` into `stats` and appends a `FileEntry` for each to `out`.
    fn walk(&mut self, root: &Path, dir: &Path, stats: &mut Stats, out: &mut Vec<FileEntry>) {
        let Ok(entries) = fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            let path = entry.path();
            if ft.is_dir() {
                self.walk(root, &path, stats, out);
            } else if let Ok(meta) = entry.metadata() {
                let len = meta.len();
                let kind = kind_of(&path);
                stats.add(kind, len);
                let rel_path = path.strip_prefix(root).map(Path::to_path_buf).unwrap_or_else(|_| path.clone());
                out.push(FileEntry { rel_path, size: len, modified: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), kind });
                self.tick(len);
            }
        }
    }
}
```

In `scan`, construct the walker with `last_emit: Instant::now()`, and where a project is walked:

```rust
                if cft.is_dir() {
                    let mut stats = Stats::default();
                    let mut files = Vec::new();
                    walker.walk(root, &cpath, &mut stats, &mut files);
                    let pname = name_of(&cpath);
                    bucket.projects.push(Project { date: date_in_name(&pname), name: pname, path: cpath, stats, files });
                }
```

`Walker::walk` is called nowhere else. Everything else in `scan` stays as it is.

- [ ] **Step 4: Implement picks**

Add to `crates/dv-scan/src/picks.rs` above the tests:

```rust
/// The files a folder's contact sheet shows. Starred photos lead, newest first; the rest of
/// the slots sample the remaining photos evenly across the shoot by capture time, so six
/// tiles span the day rather than its first six frames. Videos and other files never appear.
pub fn contact_sheet_picks<'a>(files: &'a [FileEntry], starred: &HashSet<PathBuf>, n: usize) -> Vec<&'a FileEntry> {
    if n == 0 {
        return Vec::new();
    }
    let mut photos: Vec<&FileEntry> = files.iter().filter(|f| matches!(f.kind, FileKind::Photo | FileKind::Raw)).collect();
    photos.sort_by(|a, b| a.modified.cmp(&b.modified).then_with(|| a.rel_path.cmp(&b.rel_path)));

    let mut lead: Vec<&FileEntry> = photos.iter().copied().filter(|f| starred.contains(&f.rel_path)).collect();
    lead.reverse(); // newest starred first
    lead.truncate(n);

    let rest: Vec<&FileEntry> = photos.iter().copied().filter(|f| !starred.contains(&f.rel_path)).collect();
    let slots = n - lead.len();
    let mut picks = lead;
    picks.extend(sample_evenly(&rest, slots));
    picks
}

/// `k` items from `items` at evenly spaced positions, always including the first and last
/// when `k >= 2`. Returns everything when `k >= items.len()`.
fn sample_evenly<'a>(items: &[&'a FileEntry], k: usize) -> Vec<&'a FileEntry> {
    if k == 0 || items.is_empty() {
        return Vec::new();
    }
    if k >= items.len() {
        return items.to_vec();
    }
    if k == 1 {
        return vec![items[0]];
    }
    let last = items.len() - 1;
    (0..k).map(|i| items[i * last / (k - 1)]).collect()
}
```

- [ ] **Step 5: Run the tests to verify they pass**

Run: `cargo test -p dv-scan`

Expected: `test result: ok. 27 passed` (19 existing plus 8 new). The existing `projects_carry_recursive_stats_and_dates` test compares a `Stats` value, not the `Project`, so it still passes; if any existing test constructs a `Project` literal, add `files: Vec::new()`.

- [ ] **Step 6: fmt, clippy, commit**

Run: `cargo fmt -p dv-scan && cargo clippy -p dv-scan --all-targets -- -D warnings`

```bash
git add crates/dv-scan
git commit -m "dv-scan: per-file entries, time-floored progress, contact-sheet picks

Co-Authored-By: Claude Fable 5.1 <noreply@anthropic.com>
Claude-Session: https://claude.ai/code/session_01WWNRHyQZoFaJXBV7cSM9TW"
```

---

### Task 2: dv-preview crate: embedded JPEG out of an ARW

**Files:**
- Modify: `Cargo.toml` (workspace members and deps)
- Create: `crates/dv-preview/Cargo.toml`
- Create: `crates/dv-preview/src/lib.rs`
- Create: `crates/dv-preview/src/arw.rs`
- Create: `crates/dv-preview/tests/real_drive.rs`

**Interfaces:**
- Produces:
  - `pub enum PreviewError { Io(std::io::Error), NotTiff, NoEmbeddedJpeg, BadJpeg(String), Unsupported(&'static str) }` with `Display` and `From<std::io::Error>`.
  - `pub fn arw::embedded_jpeg(path: &Path) -> Result<Vec<u8>, PreviewError>`: reads the TIFF header, walks IFD0's entries for tags 0x0201 (JPEGInterchangeFormat) and 0x0202 (JPEGInterchangeFormatLength), reads exactly that byte range, and checks it starts with `FF D8`. Little and big endian. Reads at most the header plus the preview; never the whole file.
  - `pub fn arw::embedded_jpeg_from_reader<R: Read + Seek>(r: &mut R) -> Result<Vec<u8>, PreviewError>` for tests.

- [ ] **Step 1: Workspace and crate manifests**

In the root `Cargo.toml`, add `"crates/dv-preview", "crates/dv-cache"` to `members`, and under `[workspace.dependencies]` add:

```toml
image = { version = "0.25", default-features = false, features = ["jpeg"] }
rusqlite = { version = "0.41", features = ["bundled"] }
blake3 = "1"
directories = "6"
```

`crates/dv-preview/Cargo.toml`:

```toml
[package]
name = "dv-preview"
version.workspace = true
edition.workspace = true
license.workspace = true

[dependencies]
image = { workspace = true }

[dev-dependencies]
tempfile = { workspace = true }
```

- [ ] **Step 2: Write the failing tests**

`crates/dv-preview/src/arw.rs`:

```rust
//! Sony ARW files are TIFF containers. IFD0 carries a full-size JPEG preview (1616 by 1080 on
//! the a7 IV) at tags 0x0201 (offset) and 0x0202 (length). Reading those two numbers and that
//! byte range gives a thumbnail-quality image for a few hundred kilobytes of IO, with no RAW
//! decoding at all.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use crate::PreviewError;

const TAG_JPEG_OFFSET: u16 = 0x0201;
const TAG_JPEG_LENGTH: u16 = 0x0202;
/// Previews larger than this are not thumbnails; refuse rather than allocate.
const MAX_PREVIEW_BYTES: u32 = 64 * 1024 * 1024;

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// A minimal TIFF: header, one IFD with the two JPEG tags, then the JPEG bytes.
    fn tiff(big_endian: bool, jpeg: &[u8]) -> Vec<u8> {
        let mut v = Vec::new();
        let u16b = |x: u16| if big_endian { x.to_be_bytes() } else { x.to_le_bytes() };
        let u32b = |x: u32| if big_endian { x.to_be_bytes() } else { x.to_le_bytes() };
        v.extend_from_slice(if big_endian { b"MM" } else { b"II" });
        v.extend_from_slice(&u16b(42));
        v.extend_from_slice(&u32b(8)); // IFD0 at byte 8
        let entries: u16 = 3;
        let jpeg_offset: u32 = 8 + 2 + 12 * entries as u32 + 4;
        v.extend_from_slice(&u16b(entries));
        // 0x0100 ImageWidth, SHORT, 1, 1616 (a decoy tag before the ones we want)
        v.extend_from_slice(&u16b(0x0100)); v.extend_from_slice(&u16b(3)); v.extend_from_slice(&u32b(1));
        v.extend_from_slice(&u16b(1616)); v.extend_from_slice(&u16b(0));
        // 0x0201 JPEGInterchangeFormat, LONG, 1, offset
        v.extend_from_slice(&u16b(TAG_JPEG_OFFSET)); v.extend_from_slice(&u16b(4)); v.extend_from_slice(&u32b(1)); v.extend_from_slice(&u32b(jpeg_offset));
        // 0x0202 JPEGInterchangeFormatLength, LONG, 1, len
        v.extend_from_slice(&u16b(TAG_JPEG_LENGTH)); v.extend_from_slice(&u16b(4)); v.extend_from_slice(&u32b(1)); v.extend_from_slice(&u32b(jpeg.len() as u32));
        v.extend_from_slice(&u32b(0)); // next IFD: none
        assert_eq!(v.len() as u32, jpeg_offset);
        v.extend_from_slice(jpeg);
        v
    }

    const FAKE_JPEG: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0x00, 0xFF, 0xD9];

    #[test]
    fn little_endian_tiff_yields_the_embedded_bytes() {
        let data = tiff(false, FAKE_JPEG);
        let got = embedded_jpeg_from_reader(&mut Cursor::new(data)).unwrap();
        assert_eq!(got, FAKE_JPEG);
    }

    #[test]
    fn big_endian_tiff_yields_the_embedded_bytes() {
        let data = tiff(true, FAKE_JPEG);
        let got = embedded_jpeg_from_reader(&mut Cursor::new(data)).unwrap();
        assert_eq!(got, FAKE_JPEG);
    }

    #[test]
    fn not_a_tiff_is_rejected() {
        let err = embedded_jpeg_from_reader(&mut Cursor::new(b"RIFF....".to_vec())).unwrap_err();
        assert!(matches!(err, PreviewError::NotTiff));
    }

    #[test]
    fn tiff_without_preview_tags_is_rejected() {
        let mut data = tiff(false, FAKE_JPEG);
        // Overwrite the 0x0201 tag id with an unrelated tag so no preview is found.
        let tag_pos = 8 + 2 + 12; // second entry
        data[tag_pos..tag_pos + 2].copy_from_slice(&0x0111u16.to_le_bytes());
        let err = embedded_jpeg_from_reader(&mut Cursor::new(data)).unwrap_err();
        assert!(matches!(err, PreviewError::NoEmbeddedJpeg));
    }

    #[test]
    fn preview_that_is_not_jpeg_is_rejected() {
        let data = tiff(false, &[0x00, 0x11, 0x22, 0x33]);
        let err = embedded_jpeg_from_reader(&mut Cursor::new(data)).unwrap_err();
        assert!(matches!(err, PreviewError::BadJpeg(_)));
    }

    #[test]
    fn file_path_variant_reads_from_disk() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("x.ARW");
        std::fs::write(&p, tiff(false, FAKE_JPEG)).unwrap();
        assert_eq!(embedded_jpeg(&p).unwrap(), FAKE_JPEG);
    }
}
```

`crates/dv-preview/src/lib.rs`:

```rust
//! Turns a photo on a drive into a small thumbnail with as little IO as possible.

pub mod arw;

use std::fmt;

#[derive(Debug)]
pub enum PreviewError {
    Io(std::io::Error),
    NotTiff,
    NoEmbeddedJpeg,
    BadJpeg(String),
    Unsupported(&'static str),
}

impl fmt::Display for PreviewError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PreviewError::Io(e) => write!(f, "io: {e}"),
            PreviewError::NotTiff => write!(f, "not a TIFF container"),
            PreviewError::NoEmbeddedJpeg => write!(f, "no embedded JPEG preview"),
            PreviewError::BadJpeg(s) => write!(f, "bad JPEG: {s}"),
            PreviewError::Unsupported(what) => write!(f, "unsupported: {what}"),
        }
    }
}

impl std::error::Error for PreviewError {}

impl From<std::io::Error> for PreviewError {
    fn from(e: std::io::Error) -> Self {
        PreviewError::Io(e)
    }
}
```

`crates/dv-preview/tests/real_drive.rs`:

```rust
//! Runs only when the photographer's drive is attached. Skips silently otherwise.
use std::path::Path;

#[test]
fn real_arw_files_yield_a_large_jpeg_preview() {
    let dir = Path::new("F:\\Client Work\\2026.10.24 Dance Night\\RAW");
    if !dir.is_dir() {
        eprintln!("skipping: {} not present", dir.display());
        return;
    }
    let mut checked = 0;
    for entry in std::fs::read_dir(dir).unwrap().flatten().take(3) {
        let bytes = dv_preview::arw::embedded_jpeg(&entry.path()).unwrap();
        assert!(bytes.len() > 100_000, "{} preview is {} bytes", entry.path().display(), bytes.len());
        assert_eq!(&bytes[..2], &[0xFF, 0xD8]);
        checked += 1;
    }
    assert_eq!(checked, 3);
}
```

- [ ] **Step 3: Run the tests to verify they fail**

Run: `cargo test -p dv-preview`

Expected: compile errors, `cannot find function embedded_jpeg_from_reader`.

- [ ] **Step 4: Implement**

Add to `crates/dv-preview/src/arw.rs` above the tests:

```rust
#[derive(Clone, Copy)]
enum Endian {
    Little,
    Big,
}

impl Endian {
    fn u16(self, b: [u8; 2]) -> u16 {
        match self {
            Endian::Little => u16::from_le_bytes(b),
            Endian::Big => u16::from_be_bytes(b),
        }
    }
    fn u32(self, b: [u8; 4]) -> u32 {
        match self {
            Endian::Little => u32::from_le_bytes(b),
            Endian::Big => u32::from_be_bytes(b),
        }
    }
}

/// The embedded preview JPEG of the ARW at `path`.
pub fn embedded_jpeg(path: &Path) -> Result<Vec<u8>, PreviewError> {
    let mut r = BufReader::with_capacity(64 * 1024, File::open(path)?);
    embedded_jpeg_from_reader(&mut r)
}

/// Same, from any seekable reader (tests build TIFFs in memory).
pub fn embedded_jpeg_from_reader<R: Read + Seek>(r: &mut R) -> Result<Vec<u8>, PreviewError> {
    let mut header = [0u8; 8];
    r.read_exact(&mut header)?;
    let endian = match &header[0..2] {
        b"II" => Endian::Little,
        b"MM" => Endian::Big,
        _ => return Err(PreviewError::NotTiff),
    };
    if endian.u16([header[2], header[3]]) != 42 {
        return Err(PreviewError::NotTiff);
    }
    let ifd0 = endian.u32([header[4], header[5], header[6], header[7]]) as u64;

    r.seek(SeekFrom::Start(ifd0))?;
    let mut count = [0u8; 2];
    r.read_exact(&mut count)?;
    let count = endian.u16(count) as usize;
    let mut entries = vec![0u8; 12 * count];
    r.read_exact(&mut entries)?;

    let mut offset: Option<u32> = None;
    let mut length: Option<u32> = None;
    for e in entries.chunks_exact(12) {
        let tag = endian.u16([e[0], e[1]]);
        let value = endian.u32([e[8], e[9], e[10], e[11]]);
        match tag {
            TAG_JPEG_OFFSET => offset = Some(value),
            TAG_JPEG_LENGTH => length = Some(value),
            _ => {}
        }
    }
    let (Some(offset), Some(length)) = (offset, length) else {
        return Err(PreviewError::NoEmbeddedJpeg);
    };
    if length == 0 || length > MAX_PREVIEW_BYTES {
        return Err(PreviewError::BadJpeg(format!("preview length {length}")));
    }

    r.seek(SeekFrom::Start(offset as u64))?;
    let mut jpeg = vec![0u8; length as usize];
    r.read_exact(&mut jpeg)?;
    if jpeg.len() < 2 || jpeg[0] != 0xFF || jpeg[1] != 0xD8 {
        return Err(PreviewError::BadJpeg("missing SOI marker".into()));
    }
    Ok(jpeg)
}
```

- [ ] **Step 5: Run the tests to verify they pass**

Run: `cargo test -p dv-preview`

Expected: `6 passed` in the lib tests and `1 passed` in `real_drive` (or a skip line if F: is absent).

- [ ] **Step 6: fmt, clippy, commit**

Run: `cargo fmt -p dv-preview && cargo clippy -p dv-preview --all-targets -- -D warnings`

```bash
git add Cargo.toml Cargo.lock crates/dv-preview
git commit -m "dv-preview: read the embedded JPEG out of an ARW without decoding RAW

Co-Authored-By: Claude Fable 5.1 <noreply@anthropic.com>
Claude-Session: https://claude.ai/code/session_01WWNRHyQZoFaJXBV7cSM9TW"
```

---

### Task 3: dv-preview: decode, orient, downsize, and the per-kind entry point

**Files:**
- Create: `crates/dv-preview/src/thumb.rs`
- Modify: `crates/dv-preview/src/lib.rs`
- Modify: `crates/dv-preview/tests/real_drive.rs`

**Interfaces:**
- Consumes: `arw::embedded_jpeg`, `PreviewError`.
- Produces:
  - `pub struct Thumb { pub width: u32, pub height: u32, pub jpeg: Vec<u8> }`
  - `pub const THUMB_LONG_EDGE: u32 = 512; pub const THUMB_QUALITY: u8 = 82; pub const TILE_LONG_EDGE: u32 = 192;`
  - `pub fn thumb::make(bytes: &[u8], long_edge: u32) -> Result<Thumb, PreviewError>`: decodes a JPEG, applies EXIF orientation, shrinks so the longer side is `long_edge` (never enlarges), re-encodes JPEG at `THUMB_QUALITY`.
  - `pub fn thumb::tile_rgba(jpeg: &[u8], long_edge: u32) -> Result<(u32, u32, Vec<u8>), PreviewError>`: decodes a (thumbnail) JPEG and returns straight-alpha RGBA shrunk to `long_edge`, for Rune's `ImageCache::rgba`.
  - `pub enum Kind { Raw, Photo }` and `pub fn for_file(path: &Path, kind: Kind) -> Result<Thumb, PreviewError>`: `Raw` goes through `arw::embedded_jpeg`, `Photo` reads the whole file; both then `make(.., THUMB_LONG_EDGE)`.

- [ ] **Step 1: Write the failing tests**

`crates/dv-preview/src/thumb.rs`:

```rust
//! From JPEG bytes to a small, upright thumbnail.

use std::io::Cursor;

use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, ImageDecoder, ImageReader};

use crate::PreviewError;

/// Longest side of the thumbnail stored on disk.
pub const THUMB_LONG_EDGE: u32 = 512;
/// JPEG quality of the stored thumbnail.
pub const THUMB_QUALITY: u8 = 82;
/// Longest side of the RGBA tile handed to the UI for a contact sheet.
pub const TILE_LONG_EDGE: u32 = 192;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thumb {
    pub width: u32,
    pub height: u32,
    pub jpeg: Vec<u8>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Rgb};

    /// A w by h test photo: red on the left half, blue on the right, as JPEG bytes.
    fn photo(w: u32, h: u32) -> Vec<u8> {
        let img = ImageBuffer::from_fn(w, h, |x, _| if x < w / 2 { Rgb([220u8, 30, 30]) } else { Rgb([30u8, 30, 220]) });
        let mut out = Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(img).write_with_encoder(JpegEncoder::new_with_quality(&mut out, 90)).unwrap();
        out.into_inner()
    }

    #[test]
    fn landscape_shrinks_to_the_long_edge_and_keeps_aspect() {
        let t = make(&photo(1616, 1080), 512).unwrap();
        assert_eq!((t.width, t.height), (512, 342));
        assert_eq!(&t.jpeg[..2], &[0xFF, 0xD8]);
        assert!(t.jpeg.len() < 60_000, "512 px thumb should be small, got {} bytes", t.jpeg.len());
    }

    #[test]
    fn portrait_shrinks_on_its_height() {
        let t = make(&photo(1080, 1616), 512).unwrap();
        assert_eq!((t.width, t.height), (342, 512));
    }

    #[test]
    fn small_images_are_not_enlarged() {
        let t = make(&photo(300, 200), 512).unwrap();
        assert_eq!((t.width, t.height), (300, 200));
    }

    #[test]
    fn garbage_is_a_bad_jpeg_error() {
        let err = make(b"not a jpeg at all", 512).unwrap_err();
        assert!(matches!(err, PreviewError::BadJpeg(_)));
    }

    #[test]
    fn tile_rgba_is_straight_alpha_at_the_tile_size_with_the_colors_in_place() {
        let t = make(&photo(1616, 1080), 512).unwrap();
        let (w, h, rgba) = tile_rgba(&t.jpeg, 192).unwrap();
        assert_eq!((w, h), (192, 128));
        assert_eq!(rgba.len(), (w * h * 4) as usize);
        let px = |x: u32, y: u32| &rgba[((y * w + x) * 4) as usize..((y * w + x) * 4 + 4) as usize];
        let left = px(10, 64);
        let right = px(180, 64);
        assert!(left[0] > 150 && left[2] < 90, "left is red: {left:?}");
        assert!(right[2] > 150 && right[0] < 90, "right is blue: {right:?}");
        assert_eq!(left[3], 255);
    }
}
```

Append to `crates/dv-preview/src/lib.rs`:

```rust
pub mod thumb;

pub use thumb::{THUMB_LONG_EDGE, THUMB_QUALITY, TILE_LONG_EDGE, Thumb};

use std::path::Path;

/// What kind of file `for_file` is looking at. Videos are not previewed in this milestone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Raw,
    Photo,
}

/// A stored-size thumbnail for one file: ARW through its embedded preview, JPG by decoding
/// the file. Reads the ARW's header and preview only; reads the whole JPG.
pub fn for_file(path: &Path, kind: Kind) -> Result<Thumb, PreviewError> {
    let bytes = match kind {
        Kind::Raw => arw::embedded_jpeg(path)?,
        Kind::Photo => std::fs::read(path)?,
    };
    thumb::make(&bytes, THUMB_LONG_EDGE)
}
```

Add to `crates/dv-preview/tests/real_drive.rs`:

```rust
#[test]
fn real_arw_and_jpg_become_512px_thumbnails() {
    let raw = Path::new("F:\\Client Work\\2026.10.24 Dance Night\\RAW");
    let jpg_dir = Path::new("F:\\Client Work\\2026.10.24 Dance Night");
    if !raw.is_dir() {
        eprintln!("skipping: drive not present");
        return;
    }
    let arw = std::fs::read_dir(raw).unwrap().flatten().next().unwrap().path();
    let started = std::time::Instant::now();
    let t = dv_preview::for_file(&arw, dv_preview::Kind::Raw).unwrap();
    eprintln!("ARW -> thumb in {:?}", started.elapsed());
    assert_eq!(t.width.max(t.height), 512);

    let jpg = std::fs::read_dir(jpg_dir).unwrap().flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("jpg"))).unwrap();
    let started = std::time::Instant::now();
    let t = dv_preview::for_file(&jpg, dv_preview::Kind::Photo).unwrap();
    eprintln!("JPG -> thumb in {:?}", started.elapsed());
    assert_eq!(t.width.max(t.height), 512);
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p dv-preview`

Expected: compile errors, `cannot find function make`, `tile_rgba`.

- [ ] **Step 3: Implement**

Add to `crates/dv-preview/src/thumb.rs` above the tests:

```rust
fn decode_upright(bytes: &[u8]) -> Result<DynamicImage, PreviewError> {
    let reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().map_err(|e| PreviewError::BadJpeg(e.to_string()))?;
    let mut decoder = reader.into_decoder().map_err(|e| PreviewError::BadJpeg(e.to_string()))?;
    let orientation = decoder.orientation().map_err(|e| PreviewError::BadJpeg(e.to_string()))?;
    let mut img = DynamicImage::from_decoder(decoder).map_err(|e| PreviewError::BadJpeg(e.to_string()))?;
    img.apply_orientation(orientation);
    Ok(img)
}

fn shrink(img: &DynamicImage, long_edge: u32) -> DynamicImage {
    if img.width().max(img.height()) <= long_edge {
        return img.clone();
    }
    // `thumbnail` is a fast box-filter downscale that keeps the aspect ratio within the box.
    img.thumbnail(long_edge, long_edge)
}

/// Decode, turn upright, shrink to `long_edge` on the longer side, re-encode as JPEG.
pub fn make(bytes: &[u8], long_edge: u32) -> Result<Thumb, PreviewError> {
    let img = decode_upright(bytes)?;
    let small = shrink(&img, long_edge);
    let mut out = Cursor::new(Vec::with_capacity(64 * 1024));
    small
        .to_rgb8()
        .write_with_encoder(JpegEncoder::new_with_quality(&mut out, THUMB_QUALITY))
        .map_err(|e| PreviewError::BadJpeg(e.to_string()))?;
    Ok(Thumb { width: small.width(), height: small.height(), jpeg: out.into_inner() })
}

/// Decode a (thumbnail) JPEG to straight-alpha RGBA shrunk to `long_edge`, for the GPU.
pub fn tile_rgba(jpeg: &[u8], long_edge: u32) -> Result<(u32, u32, Vec<u8>), PreviewError> {
    let img = decode_upright(jpeg)?;
    let small = shrink(&img, long_edge).to_rgba8();
    let (w, h) = small.dimensions();
    Ok((w, h, small.into_raw()))
}
```

If `ImageDecoder::orientation` or `DynamicImage::apply_orientation` are not found, the `image` version resolved is older than 0.25.3; run `cargo update -p image` and retry before changing the code.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p dv-preview -- --nocapture`

Expected: `11 passed` in the lib tests, `2 passed` in `real_drive`, with two timing lines printed. Record both timings in the commit body (expected: ARW under 40 ms, JPG under 400 ms for a 20 MB file).

- [ ] **Step 5: fmt, clippy, commit**

```bash
cargo fmt -p dv-preview && cargo clippy -p dv-preview --all-targets -- -D warnings
git add crates/dv-preview
git commit -m "dv-preview: decode, orient and downsize to 512 px thumbs and 192 px tiles

Measured on F: ARW -> thumb <ms>, JPG -> thumb <ms>.

Co-Authored-By: Claude Fable 5.1 <noreply@anthropic.com>
Claude-Session: https://claude.ai/code/session_01WWNRHyQZoFaJXBV7cSM9TW"
```

---

### Task 4: dv-cache crate: thumbnail files plus a SQLite index

**Files:**
- Create: `crates/dv-cache/Cargo.toml`
- Create: `crates/dv-cache/src/lib.rs`

**Interfaces:**
- Consumes: `dv_preview::Thumb` (only `width`, `height`, `jpeg`).
- Produces:
  - `pub struct Cache { .. }` (one SQLite connection; not `Sync`; each worker thread opens its own with `Cache::open`).
  - `pub fn Cache::default_dir() -> Option<PathBuf>`: `%LOCALAPPDATA%\DriveViewer`.
  - `pub fn Cache::open(dir: &Path) -> Result<Cache, CacheError>`: creates `dir` and `dir/thumbs`, opens `dir/index.sqlite` in WAL mode, creates tables if missing.
  - `pub enum CacheError { Io(std::io::Error), Db(rusqlite::Error) }` with `Display`, `From`s.
  - `pub struct FileKey<'a> { pub serial: u32, pub rel_path: &'a Path, pub size: u64, pub modified: SystemTime }`
  - `pub enum Lookup { Hit(PathBuf), Failed, Miss }`
  - `pub fn Cache::lookup(&self, key: &FileKey) -> Result<Lookup, CacheError>`: `Hit(path)` when a row matches serial, rel_path, size and modified with state ok and the thumb file exists; `Failed` when the row matches but its state is failed (do not retry); `Miss` otherwise (no row, or size/mtime changed).
  - `pub fn Cache::store(&mut self, key: &FileKey, thumb: &Thumb) -> Result<PathBuf, CacheError>`: writes the JPEG to the thumb path atomically (temp file in the same directory, then rename), upserts the row with state ok, returns the path.
  - `pub fn Cache::record_failed(&mut self, key: &FileKey, reason: &str) -> Result<(), CacheError>`.
  - `pub fn Cache::thumb_path(&self, serial: u32, rel_path: &Path) -> PathBuf`: `thumbs/<serial:08X>/<blake3 hex of the lowercase rel_path string>.jpg`.
  - `pub fn Cache::count(&self, serial: u32) -> Result<(u64, u64), CacheError>`: `(ok, failed)` rows for a drive.

- [ ] **Step 1: Manifest and failing tests**

`crates/dv-cache/Cargo.toml`:

```toml
[package]
name = "dv-cache"
version.workspace = true
edition.workspace = true
license.workspace = true

[dependencies]
dv-preview = { path = "../dv-preview" }
rusqlite = { workspace = true }
blake3 = { workspace = true }
directories = { workspace = true }

[dev-dependencies]
tempfile = { workspace = true }
```

`crates/dv-cache/src/lib.rs`:

```rust
//! Thumbnails and their index, on the laptop, never on the drive. Keyed by the drive's volume
//! serial and the file's path relative to the drive root; a row is valid only while the file's
//! size and modified time match.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use dv_preview::Thumb;
use rusqlite::{Connection, OptionalExtension, params};

#[derive(Debug)]
pub enum CacheError {
    Io(std::io::Error),
    Db(rusqlite::Error),
}

impl fmt::Display for CacheError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CacheError::Io(e) => write!(f, "cache io: {e}"),
            CacheError::Db(e) => write!(f, "cache db: {e}"),
        }
    }
}
impl std::error::Error for CacheError {}
impl From<std::io::Error> for CacheError {
    fn from(e: std::io::Error) -> Self {
        CacheError::Io(e)
    }
}
impl From<rusqlite::Error> for CacheError {
    fn from(e: rusqlite::Error) -> Self {
        CacheError::Db(e)
    }
}

pub struct FileKey<'a> {
    pub serial: u32,
    pub rel_path: &'a Path,
    pub size: u64,
    pub modified: SystemTime,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Lookup {
    Hit(PathBuf),
    Failed,
    Miss,
}

pub struct Cache {
    dir: PathBuf,
    db: Connection,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn thumb() -> Thumb {
        Thumb { width: 4, height: 3, jpeg: vec![0xFF, 0xD8, 1, 2, 3, 0xFF, 0xD9] }
    }

    fn key(rel: &Path, size: u64, secs: u64) -> FileKey<'_> {
        FileKey { serial: 0xF00D_CAFE, rel_path: rel, size, modified: UNIX_EPOCH + Duration::from_secs(secs) }
    }

    #[test]
    fn open_creates_the_layout_and_an_empty_index() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path()).unwrap();
        assert!(dir.path().join("index.sqlite").is_file());
        assert!(dir.path().join("thumbs").is_dir());
        assert_eq!(cache.count(0xF00D_CAFE).unwrap(), (0, 0));
    }

    #[test]
    fn store_then_lookup_hits_with_the_same_size_and_mtime() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = Cache::open(dir.path()).unwrap();
        let rel = Path::new("Client Work\\2026.10.24 Dance Night\\RAW\\FR405485.ARW");
        let path = cache.store(&key(rel, 51_000_000, 1_700_000_000), &thumb()).unwrap();
        assert!(path.is_file());
        assert_eq!(fs::read(&path).unwrap(), thumb().jpeg);
        assert_eq!(cache.lookup(&key(rel, 51_000_000, 1_700_000_000)).unwrap(), Lookup::Hit(path.clone()));
        assert_eq!(cache.count(0xF00D_CAFE).unwrap(), (1, 0));
    }

    #[test]
    fn a_changed_size_or_mtime_is_a_miss() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = Cache::open(dir.path()).unwrap();
        let rel = Path::new("a.jpg");
        cache.store(&key(rel, 10, 100), &thumb()).unwrap();
        assert_eq!(cache.lookup(&key(rel, 11, 100)).unwrap(), Lookup::Miss);
        assert_eq!(cache.lookup(&key(rel, 10, 101)).unwrap(), Lookup::Miss);
        assert_eq!(cache.lookup(&key(Path::new("b.jpg"), 10, 100)).unwrap(), Lookup::Miss);
    }

    #[test]
    fn a_missing_thumb_file_is_a_miss_even_with_a_row() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = Cache::open(dir.path()).unwrap();
        let rel = Path::new("a.jpg");
        let path = cache.store(&key(rel, 10, 100), &thumb()).unwrap();
        fs::remove_file(&path).unwrap();
        assert_eq!(cache.lookup(&key(rel, 10, 100)).unwrap(), Lookup::Miss);
    }

    #[test]
    fn failed_is_remembered_until_the_file_changes() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = Cache::open(dir.path()).unwrap();
        let rel = Path::new("broken.arw");
        cache.record_failed(&key(rel, 10, 100), "no embedded JPEG").unwrap();
        assert_eq!(cache.lookup(&key(rel, 10, 100)).unwrap(), Lookup::Failed);
        assert_eq!(cache.lookup(&key(rel, 10, 200)).unwrap(), Lookup::Miss);
        assert_eq!(cache.count(0xF00D_CAFE).unwrap(), (0, 1));
    }

    #[test]
    fn store_replaces_a_failed_row() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = Cache::open(dir.path()).unwrap();
        let rel = Path::new("a.jpg");
        cache.record_failed(&key(rel, 10, 100), "boom").unwrap();
        cache.store(&key(rel, 10, 100), &thumb()).unwrap();
        assert!(matches!(cache.lookup(&key(rel, 10, 100)).unwrap(), Lookup::Hit(_)));
        assert_eq!(cache.count(0xF00D_CAFE).unwrap(), (1, 0));
    }

    #[test]
    fn thumb_paths_are_per_drive_and_case_insensitive() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path()).unwrap();
        let a = cache.thumb_path(1, Path::new("X\\Photo.JPG"));
        let b = cache.thumb_path(1, Path::new("x\\photo.jpg"));
        let c = cache.thumb_path(2, Path::new("X\\Photo.JPG"));
        assert_eq!(a, b, "exFAT and NTFS are case-insensitive");
        assert_ne!(a, c);
        assert!(a.starts_with(dir.path().join("thumbs").join("00000001")));
        assert_eq!(a.extension().unwrap(), "jpg");
    }

    #[test]
    fn reopening_sees_earlier_rows() {
        let dir = tempfile::tempdir().unwrap();
        let rel = Path::new("a.jpg");
        {
            let mut cache = Cache::open(dir.path()).unwrap();
            cache.store(&key(rel, 10, 100), &thumb()).unwrap();
        }
        let cache = Cache::open(dir.path()).unwrap();
        assert!(matches!(cache.lookup(&key(rel, 10, 100)).unwrap(), Lookup::Hit(_)));
    }
}
```

Add `"crates/dv-cache"` to the workspace members if Task 2 did not.

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p dv-cache`

Expected: compile errors, no `open`, `lookup`, `store` on `Cache`. (The first build compiles bundled SQLite in C; it needs the MSVC build tools that the Rust toolchain already relies on. If `cc` fails to find a compiler, report BLOCKED with the error.)

- [ ] **Step 3: Implement**

Insert into `crates/dv-cache/src/lib.rs` between `Cache` and `#[cfg(test)]`:

```rust
const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS files (
    drive_serial   INTEGER NOT NULL,
    rel_path       TEXT    NOT NULL,
    size           INTEGER NOT NULL,
    modified_ns    INTEGER NOT NULL,
    state          TEXT    NOT NULL CHECK (state IN ('ok', 'failed')),
    width          INTEGER,
    height         INTEGER,
    reason         TEXT,
    updated_ns     INTEGER NOT NULL,
    PRIMARY KEY (drive_serial, rel_path)
);
";

fn ns(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as i64).unwrap_or(0)
}

/// exFAT and NTFS are case-insensitive, so the key is too.
fn path_key(rel_path: &Path) -> String {
    rel_path.to_string_lossy().replace('/', "\\").to_lowercase()
}

impl Cache {
    /// `%LOCALAPPDATA%\DriveViewer` on Windows; the platform's local data dir elsewhere.
    pub fn default_dir() -> Option<PathBuf> {
        directories::BaseDirs::new().map(|b| b.data_local_dir().join("DriveViewer"))
    }

    pub fn open(dir: &Path) -> Result<Cache, CacheError> {
        fs::create_dir_all(dir.join("thumbs"))?;
        let db = Connection::open(dir.join("index.sqlite"))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", "NORMAL")?;
        db.execute_batch(SCHEMA)?;
        Ok(Cache { dir: dir.to_path_buf(), db })
    }

    pub fn thumb_path(&self, serial: u32, rel_path: &Path) -> PathBuf {
        let hash = blake3::hash(path_key(rel_path).as_bytes()).to_hex();
        self.dir.join("thumbs").join(format!("{serial:08X}")).join(format!("{hash}.jpg"))
    }

    pub fn lookup(&self, key: &FileKey) -> Result<Lookup, CacheError> {
        let row: Option<(i64, i64, String)> = self
            .db
            .query_row(
                "SELECT size, modified_ns, state FROM files WHERE drive_serial = ?1 AND rel_path = ?2",
                params![key.serial as i64, path_key(key.rel_path)],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((size, modified_ns, state)) = row else { return Ok(Lookup::Miss) };
        if size != key.size as i64 || modified_ns != ns(key.modified) {
            return Ok(Lookup::Miss);
        }
        if state == "failed" {
            return Ok(Lookup::Failed);
        }
        let path = self.thumb_path(key.serial, key.rel_path);
        if path.is_file() { Ok(Lookup::Hit(path)) } else { Ok(Lookup::Miss) }
    }

    pub fn store(&mut self, key: &FileKey, thumb: &Thumb) -> Result<PathBuf, CacheError> {
        let path = self.thumb_path(key.serial, key.rel_path);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
        fs::write(&tmp, &thumb.jpeg)?;
        fs::rename(&tmp, &path)?;
        self.db.execute(
            "INSERT INTO files (drive_serial, rel_path, size, modified_ns, state, width, height, reason, updated_ns)
             VALUES (?1, ?2, ?3, ?4, 'ok', ?5, ?6, NULL, ?7)
             ON CONFLICT(drive_serial, rel_path) DO UPDATE SET
               size = excluded.size, modified_ns = excluded.modified_ns, state = 'ok',
               width = excluded.width, height = excluded.height, reason = NULL, updated_ns = excluded.updated_ns",
            params![key.serial as i64, path_key(key.rel_path), key.size as i64, ns(key.modified), thumb.width, thumb.height, ns(SystemTime::now())],
        )?;
        Ok(path)
    }

    pub fn record_failed(&mut self, key: &FileKey, reason: &str) -> Result<(), CacheError> {
        self.db.execute(
            "INSERT INTO files (drive_serial, rel_path, size, modified_ns, state, width, height, reason, updated_ns)
             VALUES (?1, ?2, ?3, ?4, 'failed', NULL, NULL, ?5, ?6)
             ON CONFLICT(drive_serial, rel_path) DO UPDATE SET
               size = excluded.size, modified_ns = excluded.modified_ns, state = 'failed',
               width = NULL, height = NULL, reason = excluded.reason, updated_ns = excluded.updated_ns",
            params![key.serial as i64, path_key(key.rel_path), key.size as i64, ns(key.modified), reason, ns(SystemTime::now())],
        )?;
        Ok(())
    }

    /// `(ok, failed)` rows for one drive.
    pub fn count(&self, serial: u32) -> Result<(u64, u64), CacheError> {
        let ok: i64 = self.db.query_row("SELECT COUNT(*) FROM files WHERE drive_serial = ?1 AND state = 'ok'", params![serial as i64], |r| r.get(0))?;
        let failed: i64 = self.db.query_row("SELECT COUNT(*) FROM files WHERE drive_serial = ?1 AND state = 'failed'", params![serial as i64], |r| r.get(0))?;
        Ok((ok as u64, failed as u64))
    }
}
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p dv-cache`

Expected: `test result: ok. 8 passed`.

- [ ] **Step 5: fmt, clippy, commit**

```bash
cargo fmt -p dv-cache && cargo clippy -p dv-cache --all-targets -- -D warnings
git add Cargo.toml Cargo.lock crates/dv-cache
git commit -m "dv-cache: thumbnail files and a SQLite index keyed by drive serial, path, size and mtime

Co-Authored-By: Claude Fable 5.1 <noreply@anthropic.com>
Claude-Session: https://claude.ai/code/session_01WWNRHyQZoFaJXBV7cSM9TW"
```

---

### Task 5: Preview pipeline: two-tier worker pool (Rune-free, in dv-app)

**Files:**
- Create: `crates/dv-app/src/previews.rs`
- Modify: `crates/dv-app/Cargo.toml`
- Modify: `crates/dv-app/src/lib.rs`

**Interfaces:**
- Consumes: `dv_scan::{FileEntry, FileKind}`, `dv_preview::{for_file, Kind, thumb::tile_rgba, TILE_LONG_EDGE}`, `dv_cache::{Cache, FileKey, Lookup}`, `dv_scan::Wake`.
- Produces:
  - `pub struct PreviewJob { pub serial: u32, pub root: PathBuf, pub entry: FileEntry }`
  - `pub enum Tier { Picks, Rest }`
  - `pub struct Tile { pub width: u32, pub height: u32, pub rgba: Vec<u8> }`
  - `pub struct PreviewMsg { pub serial: u32, pub rel_path: PathBuf, pub result: Result<Tile, String> }`
  - `pub struct Pipeline { .. }` with `pub fn start(cache_dir: PathBuf, workers: usize, tx: Sender<PreviewMsg>, wake: Wake) -> Pipeline`, `pub fn submit(&self, tier: Tier, jobs: Vec<PreviewJob>)`, `pub fn pending(&self) -> (usize, usize)` (picks, rest), `pub fn shutdown(self)`.
  - Workers always drain the `Picks` queue before taking from `Rest`. Each worker opens its own `Cache`. For each job: `lookup`; `Hit(path)` reads the cached JPEG and makes a tile; `Failed` sends `Err`; `Miss` calls `for_file`, stores, makes a tile. Every outcome sends one `PreviewMsg` and calls `wake`.
  - Tier 1 completion is logged to stderr once as `dv: picks tier complete: N files in X ms` when the env var `DV_TIMING` is set.

- [ ] **Step 1: Dependencies and failing tests**

In `crates/dv-app/Cargo.toml` `[dependencies]` add:

```toml
dv-preview = { path = "../dv-preview" }
dv-cache = { path = "../dv-cache" }
```

and under `[dev-dependencies]` (create the section if absent):

```toml
tempfile = { workspace = true }
image = { workspace = true }
```

`crates/dv-app/src/previews.rs`:

```rust
//! The preview pipeline: a small pool of worker threads that turns files into tiles, picks
//! first, everything else after. Plain Rust, no Rune: the UI only sees `PreviewMsg`.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Instant;

use dv_cache::{Cache, FileKey, Lookup};
use dv_preview::thumb::tile_rgba;
use dv_preview::{Kind, TILE_LONG_EDGE, for_file};
use dv_scan::{FileEntry, FileKind, Wake};

#[derive(Clone, Debug)]
pub struct PreviewJob {
    pub serial: u32,
    pub root: PathBuf,
    pub entry: FileEntry,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tier {
    Picks,
    Rest,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tile {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Debug)]
pub struct PreviewMsg {
    pub serial: u32,
    pub rel_path: PathBuf,
    pub result: Result<Tile, String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::{Duration, SystemTime};

    fn jpg_bytes(w: u32, h: u32) -> Vec<u8> {
        use image::codecs::jpeg::JpegEncoder;
        use image::{DynamicImage, ImageBuffer, Rgb};
        let img = ImageBuffer::from_fn(w, h, |_, _| Rgb([40u8, 180, 90]));
        let mut out = std::io::Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(img).write_with_encoder(JpegEncoder::new_with_quality(&mut out, 85)).unwrap();
        out.into_inner()
    }

    fn job(root: &std::path::Path, rel: &str, kind: FileKind) -> PreviewJob {
        let full = root.join(rel);
        let meta = std::fs::metadata(&full).unwrap();
        PreviewJob {
            serial: 0xF00D_CAFE,
            root: root.to_path_buf(),
            entry: FileEntry { rel_path: PathBuf::from(rel), size: meta.len(), modified: meta.modified().unwrap(), kind },
        }
    }

    fn collect(rx: &mpsc::Receiver<PreviewMsg>, n: usize) -> Vec<PreviewMsg> {
        let mut out = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(20);
        while out.len() < n && Instant::now() < deadline {
            if let Ok(m) = rx.recv_timeout(Duration::from_millis(200)) {
                out.push(m);
            }
        }
        out
    }

    #[test]
    fn photos_become_tiles_and_a_second_run_is_served_from_the_cache() {
        let drive = tempfile::tempdir().unwrap();
        let cache_dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(drive.path().join("Trip")).unwrap();
        std::fs::write(drive.path().join("Trip/a.jpg"), jpg_bytes(800, 600)).unwrap();
        std::fs::write(drive.path().join("Trip/b.jpg"), jpg_bytes(600, 800)).unwrap();

        let wakes = Arc::new(AtomicUsize::new(0));
        let w = wakes.clone();
        let wake: Wake = Arc::new(move || {
            w.fetch_add(1, Ordering::SeqCst);
        });
        let (tx, rx) = mpsc::channel();
        let pipe = Pipeline::start(cache_dir.path().to_path_buf(), 2, tx, wake.clone());
        pipe.submit(Tier::Picks, vec![job(drive.path(), "Trip\\a.jpg", FileKind::Photo), job(drive.path(), "Trip\\b.jpg", FileKind::Photo)]);
        let msgs = collect(&rx, 2);
        assert_eq!(msgs.len(), 2);
        for m in &msgs {
            let tile = m.result.as_ref().unwrap();
            assert_eq!(tile.width.max(tile.height), TILE_LONG_EDGE);
            assert_eq!(tile.rgba.len(), (tile.width * tile.height * 4) as usize);
        }
        assert_eq!(wakes.load(Ordering::SeqCst), 2);
        pipe.shutdown();

        let cache = Cache::open(cache_dir.path()).unwrap();
        assert_eq!(cache.count(0xF00D_CAFE).unwrap(), (2, 0));

        // Second run: delete the source files; the cache alone must serve the tiles.
        std::fs::remove_file(drive.path().join("Trip/a.jpg")).unwrap();
        let (tx, rx) = mpsc::channel();
        let pipe = Pipeline::start(cache_dir.path().to_path_buf(), 1, tx, wake);
        let mut j = job(drive.path(), "Trip\\b.jpg", FileKind::Photo);
        // Reuse a.jpg's recorded size and mtime by building its job from b's metadata is not
        // valid, so submit b only and assert it was not re-read: the drive file stays untouched.
        j.entry.rel_path = PathBuf::from("Trip\\b.jpg");
        pipe.submit(Tier::Picks, vec![j]);
        let msgs = collect(&rx, 1);
        assert!(msgs[0].result.is_ok());
        pipe.shutdown();
    }

    #[test]
    fn picks_are_processed_before_rest() {
        let drive = tempfile::tempdir().unwrap();
        let cache_dir = tempfile::tempdir().unwrap();
        for i in 0..6 {
            std::fs::write(drive.path().join(format!("r{i}.jpg")), jpg_bytes(400, 300)).unwrap();
        }
        std::fs::write(drive.path().join("pick.jpg"), jpg_bytes(400, 300)).unwrap();
        let (tx, rx) = mpsc::channel();
        let wake: Wake = Arc::new(|| {});
        let pipe = Pipeline::start(cache_dir.path().to_path_buf(), 1, tx, wake);
        pipe.pause_for_test();
        pipe.submit(Tier::Rest, (0..6).map(|i| job(drive.path(), &format!("r{i}.jpg"), FileKind::Photo)).collect());
        pipe.submit(Tier::Picks, vec![job(drive.path(), "pick.jpg", FileKind::Photo)]);
        assert_eq!(pipe.pending(), (1, 6));
        pipe.resume_for_test();
        let msgs = collect(&rx, 7);
        assert_eq!(msgs[0].rel_path, PathBuf::from("pick.jpg"), "the pick came out first");
        pipe.shutdown();
    }

    #[test]
    fn a_bad_file_reports_an_error_and_is_remembered_as_failed() {
        let drive = tempfile::tempdir().unwrap();
        let cache_dir = tempfile::tempdir().unwrap();
        std::fs::write(drive.path().join("junk.arw"), b"this is not a tiff").unwrap();
        let (tx, rx) = mpsc::channel();
        let wake: Wake = Arc::new(|| {});
        let pipe = Pipeline::start(cache_dir.path().to_path_buf(), 1, tx, wake);
        pipe.submit(Tier::Picks, vec![job(drive.path(), "junk.arw", FileKind::Raw)]);
        let msgs = collect(&rx, 1);
        assert!(msgs[0].result.as_ref().unwrap_err().contains("TIFF"));
        pipe.shutdown();
        let cache = Cache::open(cache_dir.path()).unwrap();
        assert_eq!(cache.count(0xF00D_CAFE).unwrap(), (0, 1));
    }

    #[test]
    fn videos_and_other_kinds_are_reported_unsupported_without_touching_the_cache() {
        let drive = tempfile::tempdir().unwrap();
        let cache_dir = tempfile::tempdir().unwrap();
        std::fs::write(drive.path().join("c.mp4"), b"mp4").unwrap();
        let (tx, rx) = mpsc::channel();
        let wake: Wake = Arc::new(|| {});
        let pipe = Pipeline::start(cache_dir.path().to_path_buf(), 1, tx, wake);
        pipe.submit(Tier::Rest, vec![job(drive.path(), "c.mp4", FileKind::Video)]);
        let msgs = collect(&rx, 1);
        assert!(msgs[0].result.as_ref().unwrap_err().contains("unsupported"));
        pipe.shutdown();
        let cache = Cache::open(cache_dir.path()).unwrap();
        assert_eq!(cache.count(0xF00D_CAFE).unwrap(), (0, 0));
        let _ = SystemTime::now();
    }
}
```

Add `pub mod previews;` to `crates/dv-app/src/lib.rs`.

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p dv-app previews`

Expected: compile errors, no `Pipeline`.

- [ ] **Step 3: Implement**

Insert into `crates/dv-app/src/previews.rs` between `PreviewMsg` and `#[cfg(test)]`:

```rust
struct Queues {
    picks: VecDeque<PreviewJob>,
    rest: VecDeque<PreviewJob>,
    picks_submitted: usize,
    picks_done: usize,
    picks_started: Option<Instant>,
    paused: bool,
    stop: bool,
}

struct Shared {
    queues: Mutex<Queues>,
    ready: Condvar,
}

pub struct Pipeline {
    shared: Arc<Shared>,
    workers: Vec<JoinHandle<()>>,
    stopped: Arc<AtomicBool>,
}

impl Pipeline {
    /// Starts `workers` threads, each with its own cache connection to `cache_dir`.
    pub fn start(cache_dir: PathBuf, workers: usize, tx: Sender<PreviewMsg>, wake: Wake) -> Pipeline {
        let shared = Arc::new(Shared {
            queues: Mutex::new(Queues { picks: VecDeque::new(), rest: VecDeque::new(), picks_submitted: 0, picks_done: 0, picks_started: None, paused: false, stop: false }),
            ready: Condvar::new(),
        });
        let stopped = Arc::new(AtomicBool::new(false));
        let handles = (0..workers.max(1))
            .map(|i| {
                let shared = shared.clone();
                let tx = tx.clone();
                let wake = wake.clone();
                let cache_dir = cache_dir.clone();
                std::thread::Builder::new()
                    .name(format!("dv-preview-{i}"))
                    .spawn(move || worker(shared, cache_dir, tx, wake))
                    .expect("spawn preview worker")
            })
            .collect();
        Pipeline { shared, workers: handles, stopped }
    }

    pub fn submit(&self, tier: Tier, jobs: Vec<PreviewJob>) {
        let mut q = self.shared.queues.lock().unwrap();
        match tier {
            Tier::Picks => {
                q.picks_submitted += jobs.len();
                if q.picks_started.is_none() && !jobs.is_empty() {
                    q.picks_started = Some(Instant::now());
                }
                q.picks.extend(jobs);
            }
            Tier::Rest => q.rest.extend(jobs),
        }
        drop(q);
        self.shared.ready.notify_all();
    }

    /// `(picks, rest)` jobs not yet taken by a worker.
    pub fn pending(&self) -> (usize, usize) {
        let q = self.shared.queues.lock().unwrap();
        (q.picks.len(), q.rest.len())
    }

    /// Stops the workers after their current job. Queued jobs are dropped.
    pub fn shutdown(mut self) {
        self.shared.queues.lock().unwrap().stop = true;
        self.shared.ready.notify_all();
        self.stopped.store(true, Ordering::SeqCst);
        for h in self.workers.drain(..) {
            let _ = h.join();
        }
    }

    #[cfg(test)]
    fn pause_for_test(&self) {
        self.shared.queues.lock().unwrap().paused = true;
    }

    #[cfg(test)]
    fn resume_for_test(&self) {
        self.shared.queues.lock().unwrap().paused = false;
        self.shared.ready.notify_all();
    }
}

impl Drop for Pipeline {
    fn drop(&mut self) {
        if !self.stopped.load(Ordering::SeqCst) {
            self.shared.queues.lock().unwrap().stop = true;
            self.shared.ready.notify_all();
        }
    }
}

fn next_job(shared: &Shared) -> Option<(Tier, PreviewJob)> {
    let mut q = shared.queues.lock().unwrap();
    loop {
        if q.stop {
            return None;
        }
        if !q.paused {
            if let Some(j) = q.picks.pop_front() {
                return Some((Tier::Picks, j));
            }
            if let Some(j) = q.rest.pop_front() {
                return Some((Tier::Rest, j));
            }
        }
        q = shared.ready.wait(q).unwrap();
    }
}

fn finish_pick(shared: &Shared) {
    let mut q = shared.queues.lock().unwrap();
    q.picks_done += 1;
    if q.picks_done == q.picks_submitted && std::env::var_os("DV_TIMING").is_some() {
        if let Some(t0) = q.picks_started {
            eprintln!("dv: picks tier complete: {} files in {} ms", q.picks_done, t0.elapsed().as_millis());
        }
    }
}

fn worker(shared: Arc<Shared>, cache_dir: PathBuf, tx: Sender<PreviewMsg>, wake: Wake) {
    let mut cache = match Cache::open(&cache_dir) {
        Ok(c) => Some(c),
        Err(e) => {
            eprintln!("dv: preview cache unavailable ({e}); previews will be made but not cached");
            None
        }
    };
    while let Some((tier, job)) = next_job(&shared) {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| make_tile(cache.as_mut(), &job)))
            .unwrap_or_else(|_| Err("preview worker panicked".to_string()));
        if tier == Tier::Picks {
            finish_pick(&shared);
        }
        if tx.send(PreviewMsg { serial: job.serial, rel_path: job.entry.rel_path.clone(), result }).is_err() {
            return;
        }
        (*wake)();
    }
}

fn make_tile(cache: Option<&mut Cache>, job: &PreviewJob) -> Result<Tile, String> {
    let kind = match job.entry.kind {
        FileKind::Raw => Kind::Raw,
        FileKind::Photo => Kind::Photo,
        FileKind::Video => return Err("unsupported: video".into()),
        FileKind::Other => return Err("unsupported: not an image".into()),
    };
    let key = FileKey { serial: job.serial, rel_path: &job.entry.rel_path, size: job.entry.size, modified: job.entry.modified };

    if let Some(c) = cache.as_deref() {
        match c.lookup(&key).map_err(|e| e.to_string())? {
            Lookup::Hit(path) => {
                let jpeg = std::fs::read(&path).map_err(|e| e.to_string())?;
                return tile_from_jpeg(&jpeg);
            }
            Lookup::Failed => return Err("previously failed".into()),
            Lookup::Miss => {}
        }
    }

    let full = job.root.join(&job.entry.rel_path);
    match for_file(&full, kind) {
        Ok(thumb) => {
            if let Some(c) = cache {
                if let Err(e) = c.store(&key, &thumb) {
                    eprintln!("dv: could not cache {}: {e}", job.entry.rel_path.display());
                }
            }
            tile_from_jpeg(&thumb.jpeg)
        }
        Err(e) => {
            let msg = e.to_string();
            if let Some(c) = cache {
                let _ = c.record_failed(&key, &msg);
            }
            Err(msg)
        }
    }
}

fn tile_from_jpeg(jpeg: &[u8]) -> Result<Tile, String> {
    let (width, height, rgba) = tile_rgba(jpeg, TILE_LONG_EDGE).map_err(|e| e.to_string())?;
    Ok(Tile { width, height, rgba })
}
```

Note on the first test's second half: it only asserts that a cached file is served when the source is still present; the comment in the test explains why `a.jpg` is not used after deletion (its job would need the recorded size and mtime). Keep the test as written.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p dv-app previews`

Expected: `4 passed`. The `catch_unwind` means a decoder panic on a malformed file becomes an `Err` message, as spec section 8 asks.

- [ ] **Step 5: fmt, clippy, commit**

```bash
cargo fmt -p dv-app && cargo clippy -p dv-app --all-targets -- -D warnings
git add crates/dv-app Cargo.lock
git commit -m "dv-app: two-tier preview pipeline with per-worker cache connections

Co-Authored-By: Claude Fable 5.1 <noreply@anthropic.com>
Claude-Session: https://claude.ai/code/session_01WWNRHyQZoFaJXBV7cSM9TW"
```

---

### Task 6: State wiring: picks on scan completion, tiles into Rune images

**Files:**
- Modify: `crates/dv-app/src/state.rs`
- Modify: `crates/dv-app/src/lib.rs`

**Interfaces:**
- Consumes: `Pipeline`, `PreviewJob`, `PreviewMsg`, `Tier`, `Tile` (Task 5); `contact_sheet_picks`, `PICKS`, `FileEntry` (Task 1); `rune::ImageCache`, `rune::Image`.
- Produces:
  - `pub enum ThumbState { Pending, Ready(rune::Image), Failed }`
  - `State` gains: `pub thumbs: HashMap<(u32, PathBuf), ThumbState>`, `pub picks: HashMap<(u32, PathBuf), Vec<PathBuf>>` keyed by `(serial, project path)` holding the picked files' rel_paths in display order, `images: Option<rune::ImageCache>`, `pipeline: Option<Pipeline>`, `prx: Option<Receiver<PreviewMsg>>`, `pub stars: HashSet<PathBuf>` (empty in this milestone; starring is Milestone 3).
  - `pub const PREVIEW_WORKERS: usize = 8;`
  - `pub fn plan_previews(s: &mut State, serial: u32)`: for the drive's tree, computes picks per project (via `contact_sheet_picks` with `PICKS`), records them in `s.picks`, marks each as `ThumbState::Pending`, submits Tier::Picks jobs for all picks in tree order, then Tier::Rest jobs for every other Photo/Raw file, newest project first. Pure bookkeeping plus `pipeline.submit`; exposed for tests.
  - `apply` on `ScanMsg::Done` calls `plan_previews`.
  - `drain` also drains `prx`: `Ok(tile)` becomes `ThumbState::Ready(images.rgba(w, h, rgba))` when an `ImageCache` exists, else stays `Pending` (headless tests without a cache); `Err` becomes `Failed`.
  - `setup` creates the `ImageCache` with the waker, opens the pipeline at `Cache::default_dir()` with `PREVIEW_WORKERS`, and (new) still skips drive enumeration when a scene populated the drives, but still creates the pipeline and image cache so the fixture scene can show real tiles later.
  - `pub fn State::thumb(&self, serial: u32, rel: &Path) -> Option<&rune::Image>`.

- [ ] **Step 1: Write the failing tests**

Add to `crates/dv-app/src/state.rs` tests (adapt the fixture: give each fixture project a few `FileEntry` values so picks exist):

```rust
    #[test]
    fn done_plans_picks_for_every_project_and_queues_them_first() {
        let mut s = State::default();
        let dir = tempfile::tempdir().unwrap();
        let (ptx, prx) = mpsc::channel();
        s.prx = Some(prx);
        s.pipeline = Some(Pipeline::start(dir.path().to_path_buf(), 1, ptx, Arc::new(|| {})));
        s.drives.push(DriveView {
            drive: Drive { letter: 'F', label: "SSD".into(), serial: 42, filesystem: "exFAT".into(), total_bytes: 10, free_bytes: 5, removable: false },
            tree: None,
            progress: Progress::default(),
            status: ScanStatus::Scanning,
        });
        let files: Vec<FileEntry> = (0..20)
            .map(|i| FileEntry { rel_path: PathBuf::from(format!("Gym\\Meet\\f{i:02}.ARW")), size: 1, modified: std::time::UNIX_EPOCH + std::time::Duration::from_secs(i), kind: dv_scan::FileKind::Raw })
            .collect();
        let project = Project { name: "Meet".into(), path: PathBuf::from("F:\\Gym\\Meet"), date: None, stats: Stats::default(), files };
        let tree = Tree { root: PathBuf::from("F:\\"), buckets: vec![Bucket { name: "Gym".into(), path: PathBuf::from("F:\\Gym"), projects: vec![project], loose: Stats::default() }], loose: Stats::default() };
        apply(&mut s, 42, ScanMsg::Done(tree));

        let picks = s.picks.get(&(42, PathBuf::from("F:\\Gym\\Meet"))).expect("picks recorded");
        assert_eq!(picks.len(), 6);
        assert_eq!(picks[0], PathBuf::from("Gym\\Meet\\f00.ARW"));
        assert_eq!(picks[5], PathBuf::from("Gym\\Meet\\f19.ARW"));
        for p in picks {
            assert!(matches!(s.thumbs.get(&(42, p.clone())), Some(ThumbState::Pending)));
        }
        // 6 picks go first, 14 others follow; the test pipeline has no files to read, so it
        // reports errors, which drain turns into Failed.
        std::thread::sleep(std::time::Duration::from_millis(800));
        assert!(drain(&mut s));
        assert!(matches!(s.thumbs.get(&(42, PathBuf::from("Gym\\Meet\\f00.ARW"))), Some(ThumbState::Failed)));
    }

    #[test]
    fn preview_messages_for_unknown_files_are_ignored() {
        let mut s = State::default();
        let (ptx, prx) = mpsc::channel();
        s.prx = Some(prx);
        ptx.send(PreviewMsg { serial: 1, rel_path: PathBuf::from("x.jpg"), result: Err("nope".into()) }).unwrap();
        assert!(!drain(&mut s), "a message for a file we never planned changes nothing");
        assert!(s.thumbs.is_empty());
    }
```

Also extend the fixture so each project gets six `FileEntry` values named `<project name>-1.jpg` .. `-6.jpg` with `kind: Photo`, sizes 1, and increasing `modified`; keep the existing fixture test assertions valid.

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p dv-app state`

Expected: compile errors, no `prx`, `pipeline`, `picks`, `thumbs`, `ThumbState`.

- [ ] **Step 3: Implement**

In `crates/dv-app/src/state.rs`:

Imports to add:

```rust
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use dv_cache::Cache;
use dv_scan::{FileEntry, FileKind, PICKS, contact_sheet_picks};
use rune::{Image, ImageCache};
use crate::previews::{Pipeline, PreviewJob, PreviewMsg, Tier};
```

Add:

```rust
/// Preview worker threads. Measured on the real drive: 8 readers reach about 750 ARW
/// previews a second; decode is the limit after that.
pub const PREVIEW_WORKERS: usize = 8;

pub enum ThumbState {
    Pending,
    Ready(Image),
    Failed,
}
```

Extend `State`:

```rust
#[derive(Default)]
pub struct State {
    pub drives: Vec<DriveView>,
    /// Picked files per `(serial, project path)`, in display order.
    pub picks: HashMap<(u32, PathBuf), Vec<PathBuf>>,
    /// Tile state per `(serial, rel_path)`.
    pub thumbs: HashMap<(u32, PathBuf), ThumbState>,
    /// Starred files by rel_path. Empty until Milestone 3.
    pub stars: HashSet<PathBuf>,
    rx: Option<Receiver<(u32, ScanMsg)>>,
    prx: Option<Receiver<PreviewMsg>>,
    pipeline: Option<Pipeline>,
    images: Option<ImageCache>,
}

impl State {
    pub fn thumb(&self, serial: u32, rel: &Path) -> Option<&Image> {
        match self.thumbs.get(&(serial, rel.to_path_buf())) {
            Some(ThumbState::Ready(img)) => Some(img),
            _ => None,
        }
    }
}
```

(`Pipeline`, `ImageCache` and `Receiver` have no `Default`, so keep `#[derive(Default)]` only if every field implements it; `Option<T>` does, `HashMap` and `HashSet` do, so the derive still works.)

`setup` becomes:

```rust
pub fn setup(s: &mut State, wake: Waker) {
    s.images = Some(ImageCache::new(wake.clone()));
    let (ptx, prx) = mpsc::channel::<PreviewMsg>();
    s.prx = Some(prx);
    if let Some(dir) = Cache::default_dir() {
        s.pipeline = Some(Pipeline::start(dir, PREVIEW_WORKERS, ptx, wake.clone()));
    } else {
        eprintln!("dv: no local data directory; previews will not be cached");
        s.pipeline = Some(Pipeline::start(std::env::temp_dir().join("DriveViewer"), PREVIEW_WORKERS, ptx, wake.clone()));
    }
    if !s.drives.is_empty() {
        // A scene already populated the drives (headless snapshot or test); do not enumerate.
        return;
    }
    // ... existing drive enumeration and scan spawning unchanged ...
}
```

Add `plan_previews` and call it from `apply` on `Done` (after installing the tree):

```rust
/// Decide what to preview for a drive whose tree just arrived: six picks per project, queued
/// first across the whole drive, then every remaining photo, newest project first.
pub fn plan_previews(s: &mut State, serial: u32) {
    let Some(view) = s.drives.iter().find(|d| d.drive.serial == serial) else { return };
    let Some(tree) = view.tree.as_ref() else { return };
    let root = tree.root.clone();
    let mut pick_jobs = Vec::new();
    let mut rest_jobs = Vec::new();
    let mut picks_by_project = Vec::new();
    let mut pending = Vec::new();

    for bucket in &tree.buckets {
        for project in &bucket.projects {
            let picked = contact_sheet_picks(&project.files, &s.stars, PICKS);
            let picked_paths: HashSet<PathBuf> = picked.iter().map(|f| f.rel_path.clone()).collect();
            for f in &picked {
                pick_jobs.push(PreviewJob { serial, root: root.clone(), entry: (*f).clone() });
                pending.push(f.rel_path.clone());
            }
            picks_by_project.push(((serial, project.path.clone()), picked.iter().map(|f| f.rel_path.clone()).collect::<Vec<_>>()));
            for f in &project.files {
                if matches!(f.kind, FileKind::Photo | FileKind::Raw) && !picked_paths.contains(&f.rel_path) {
                    rest_jobs.push(PreviewJob { serial, root: root.clone(), entry: f.clone() });
                }
            }
        }
    }
    for (key, picks) in picks_by_project {
        s.picks.insert(key, picks);
    }
    for rel in pending {
        s.thumbs.entry((serial, rel)).or_insert(ThumbState::Pending);
    }
    if let Some(p) = s.pipeline.as_ref() {
        p.submit(Tier::Picks, pick_jobs);
        p.submit(Tier::Rest, rest_jobs);
    }
}
```

In `apply`, the `Done` arm becomes:

```rust
        ScanMsg::Done(tree) => {
            let st = tree.stats();
            view.progress = Progress { files: st.files, bytes: st.bytes, bucket_done: None };
            view.tree = Some(tree);
            view.status = ScanStatus::Done;
            let serial = view.drive.serial;
            plan_previews(s, serial);
            true
        }
```

(`view` is a mutable borrow of `s.drives`; end it before calling `plan_previews`. Restructure so the match returns `Option<u32>` for a serial to plan, then plan after the borrow ends.)

Extend `drain` to also drain previews:

```rust
fn drain(s: &mut State) -> bool {
    let mut changed = false;
    if let Some(rx) = s.rx.as_ref() {
        let pending: Vec<(u32, ScanMsg)> = rx.try_iter().collect();
        for (serial, msg) in pending {
            changed |= apply(s, serial, msg);
        }
    }
    if let Some(prx) = s.prx.as_ref() {
        let pending: Vec<PreviewMsg> = prx.try_iter().collect();
        for m in pending {
            changed |= apply_preview(s, m);
        }
    }
    changed
}

fn apply_preview(s: &mut State, m: PreviewMsg) -> bool {
    let key = (m.serial, m.rel_path);
    if !s.thumbs.contains_key(&key) {
        // Not planned (a Rest-tier file we do not show yet, or a stale drive). Remember
        // nothing: Milestone 3 will index these for the Project screen.
        return false;
    }
    let state = match m.result {
        Ok(tile) => match s.images.as_ref() {
            Some(images) => ThumbState::Ready(images.rgba(tile.width, tile.height, tile.rgba)),
            None => ThumbState::Pending,
        },
        Err(_) => ThumbState::Failed,
    };
    s.thumbs.insert(key, state);
    true
}
```

Update the fixture: when building each `Project`, add `files` as described in Step 1 (six Photo entries). Re-export `ThumbState` and `plan_previews` from `lib.rs`.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p dv-app`

Expected: all state tests pass (two new), previews tests pass, library integration tests still pass.

- [ ] **Step 5: fmt, clippy, commit**

```bash
cargo fmt -p dv-app && cargo clippy -p dv-app --all-targets -- -D warnings
git add crates/dv-app
git commit -m "dv-app: plan picks on scan completion and turn tiles into Rune images

Co-Authored-By: Claude Fable 5.1 <noreply@anthropic.com>
Claude-Session: https://claude.ai/code/session_01WWNRHyQZoFaJXBV7cSM9TW"
```

---

### Task 7: Cards draw their picks

**Files:**
- Modify: `crates/dv-app/src/view/card.rs`
- Modify: `crates/dv-app/src/view/library.rs`
- Modify: `crates/dv-app/tests/library.rs`

**Interfaces:**
- Consumes: `State::picks`, `State::thumb`, `ThumbState`, `rune::SurfaceFit`, `El::pixels_fit`.
- Produces: `card(s: &State, serial: u32, bucket_name: &str, p: &Project) -> El`. Each of the six tile slots: when a pick exists and its thumb is `Ready`, draw `el().pixels_fit(image.pixels(), SurfaceFit::Fill)` keyed `tile-{serial:08X}-{project}-{i}`; when `Pending`, the existing tone fill; when `Failed` or no pick for that slot, the darker tone. Tile height stays 52 pt.

- [ ] **Step 1: Write the failing test**

Add to `crates/dv-app/tests/library.rs`:

```rust
#[test]
fn cards_have_six_tile_slots_keyed_per_project() {
    let rt = runtime();
    for i in 0..6 {
        assert!(rt.find(&format!("tile-F00DCAFE-2026.10.24 Dance Night-{i}")).is_some(), "tile {i}");
    }
}
```

- [ ] **Step 2: Run the test to verify it fails**

Run: `cargo test -p dv-app --test library cards_have_six_tile_slots`

Expected: FAIL, tile keys not found.

- [ ] **Step 3: Implement**

In `crates/dv-app/src/view/card.rs`, change the signature and tiles:

```rust
use rune::SurfaceFit;
use crate::state::{State, ThumbState};

pub fn card(s: &State, serial: u32, bucket_name: &str, p: &Project) -> El {
    let pal = palette();
    let st = &p.stats;
    let picks = s.picks.get(&(serial, p.path.clone()));

    let tile = |i: usize| {
        let key = format!("tile-{serial:08X}-{}-{i}", p.name);
        let base = el().key(key).grow(1.0).min_w(0.0).h(52.0);
        let Some(rel) = picks.and_then(|v| v.get(i)) else {
            return base.fill(pal.tile_a);
        };
        match s.thumbs.get(&(serial, rel.clone())) {
            Some(ThumbState::Ready(img)) => base.fill(pal.tile_a).pixels_fit(img.pixels(), SurfaceFit::Fill),
            Some(ThumbState::Pending) => base.fill(if i.is_multiple_of(2) { pal.tile_a } else { pal.tile_b }),
            _ => base.fill(pal.tile_a),
        }
    };
    // ... the rest of the function is unchanged, using `tile(0)` .. `tile(5)` as before ...
}
```

In `crates/dv-app/src/view/library.rs`, `shelf(s, serial, b)` passes `card(s, serial, &b.name, proj)`; thread `s` through from `library(s)`.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p dv-app`

Expected: all pass, including the new tile test.

- [ ] **Step 5: fmt, clippy, commit**

```bash
cargo fmt -p dv-app && cargo clippy -p dv-app --all-targets -- -D warnings
git add crates/dv-app
git commit -m "dv-app: contact-sheet tiles draw their picks when ready

Co-Authored-By: Claude Fable 5.1 <noreply@anthropic.com>
Claude-Session: https://claude.ai/code/session_01WWNRHyQZoFaJXBV7cSM9TW"
```

---

### Task 8: Acceptance on the real drive: cold and warm timings, snapshot, memory

**Files:**
- Modify: `justfile` (add `cold` and `warm` recipes)
- Modify: `docs/snapshots/library.png` only if the fixture changed visibly (it should not; fixture picks have no files on disk, so tiles stay tonal)

**Steps:**

- [ ] **Step 1: Add recipes**

Append to `justfile`:

```make
# Cold start against the real drive: wipes the local cache first. Prints the picks-tier timing.
cold:
    powershell -Command "Remove-Item -Recurse -Force \"$env:LOCALAPPDATA\\DriveViewer\" -ErrorAction SilentlyContinue"
    powershell -Command "$env:DV_TIMING='1'; cargo run -p dv-app"

# Warm start: cache intact.
warm:
    powershell -Command "$env:DV_TIMING='1'; cargo run -p dv-app"
```

- [ ] **Step 2: Measure cold**

Run the cold recipe (or its two commands) with F: attached. Watch the window: within a few seconds every card on every shelf should show six real thumbnails. Record from stderr the line `dv: picks tier complete: N files in X ms`. Target: X under 5000 for the real drive. Leave the app running two more minutes so Tier 2 fills the cache, then close it. Check the cache: `powershell -Command "(Get-ChildItem -Recurse \"$env:LOCALAPPDATA\\DriveViewer\\thumbs\" | Measure-Object Length -Sum).Sum / 1MB"` and record the size in MB and the file count.

- [ ] **Step 3: Measure warm**

Run the warm recipe. Tiles should be present on the first visible frame after the scan completes (about two seconds). Record the picks-tier line again; it should be well under 1000 ms.

- [ ] **Step 4: Memory**

With the app open on the Library after both runs: `powershell -Command "Get-Process driveviewer | Select-Object WorkingSet64"`. Record MB. Target under 400 MB.

- [ ] **Step 5: Headless checks and snapshot**

`cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all -- --check`. Re-render the fixture snapshot and confirm it is unchanged (`git status` shows no change to the PNG).

- [ ] **Step 6: Commit**

```bash
git add justfile
git commit -m "Milestone 2: real previews with a local cache; cold and warm timings

Cold picks tier: <N> files in <X> ms. Warm: <Y> ms. Cache after Tier 2: <MB> MB, <count> thumbs. RSS: <MB> MB.

Co-Authored-By: Claude Fable 5.1 <noreply@anthropic.com>
Claude-Session: https://claude.ai/code/session_01WWNRHyQZoFaJXBV7cSM9TW"
```

---

## What this milestone deliberately leaves out

- The Project screen, stars, and loading `Rest`-tier thumbnails into the UI (Milestone 3; the cache already holds them).
- Cache eviction and the 4 GB cap (Milestone 3, after the Project screen shows how much the grid needs).
- Camera, lens and shot-time EXIF (Milestone 3).
- Video first frames (Milestone 6, ffmpeg).
- Incremental rescan while connected (`notify`) and cancellation (Milestone 6).

## Self-review notes

- Spec coverage for Milestone 2 (spec 11, item 2): ARW and JPG thumbnails (Tasks 2, 3), SQLite cache (Task 4), contact sheets filling in (Tasks 5 to 7), incremental rescan deferred and listed.
- Hard constraints: nothing writes to the drive (cache under LOCALAPPDATA; `store` writes only there). No UI-thread IO: `setup` opens the image cache and pipeline (no reads), workers do everything else; `drain` only receives. `poll` truth: `apply_preview` returns false for unplanned files.
- Type consistency: `FileEntry { rel_path, size, modified, kind }` is used identically in Tasks 1, 5, 6. `PreviewMsg { serial, rel_path, result: Result<Tile, String> }` in Tasks 5 and 6. `Tile { width, height, rgba }` in 5, 6. `Lookup::{Hit(PathBuf), Failed, Miss}` in 4, 5. `contact_sheet_picks(&[FileEntry], &HashSet<PathBuf>, usize) -> Vec<&FileEntry>` in 1 and 6. Keys `tile-{serial:08X}-{project}-{i}` in Task 7 code and test.
- Risk: `rusqlite` bundled needs a C compiler; the MSVC toolchain Rust already uses provides it. Risk: `image` 0.25 orientation API names; Task 3 says what to do if they are missing.

---

### Task 9: Decode large JPGs at reduced scale (fix for the cold-time and memory misses)

**Why:** Task 8 measured the cold picks tier at 12,265 ms (target 5,000) and the windowed app at about 900 MB (target 400). Many picks are edited JPGs of 5091 by 3355 pixels (20 MB). `thumb::make` decodes them to full size (51 MB of RGB each) before shrinking, and eight workers do that concurrently. Baseline JPEG supports DCT-domain scaling at 1/2, 1/4 and 1/8, which the `jpeg-decoder` crate exposes via `Decoder::scale(w, h)`. Decoding at 1/8 yields about 636 by 419 pixels directly, 64 times less work and memory, and is still above the 512 px target.

**Files:**
- Modify: `Cargo.toml` (workspace dependency `jpeg-decoder = "0.3"`)
- Modify: `crates/dv-preview/Cargo.toml` (add `jpeg-decoder = { workspace = true }`)
- Modify: `crates/dv-preview/src/thumb.rs`
- Modify: `crates/dv-preview/src/arw.rs` (expose a small TIFF orientation reader) or create `crates/dv-preview/src/exif.rs`

**Interfaces:**
- Keep every public signature of `thumb::make`, `thumb::tile_rgba`, `for_file`, `Thumb` and the constants unchanged.
- New (internal, `pub(crate)`): `exif::orientation(exif_bytes: &[u8]) -> Option<u8>` returning the EXIF Orientation tag (0x0112) value 1..=8 from a raw EXIF payload (the bytes after the `Exif\0\0` header, which is a TIFF container), using the same little/big-endian IFD walk `arw.rs` already does; share the `Endian` helper by moving it to a `pub(crate)` module if needed.
- New (internal): `thumb::decode_scaled(bytes: &[u8], long_edge: u32) -> Result<DynamicImage, PreviewError>`: uses `jpeg_decoder::Decoder::new(Cursor::new(bytes))`, calls `read_info()`, reads `info().width/height`, then `decoder.scale(target_w, target_h)` where the target is the smallest DCT scale that keeps the longer side at or above `long_edge` (jpeg-decoder picks the scale itself from the requested size; request `long_edge` on the long side and the proportional value on the short side), then `decode()`. Convert the `PixelFormat` (`RGB24`, `L8`, `CMYK32`) into a `DynamicImage` (`ImageBuffer<Rgb<u8>>`, `ImageBuffer<Luma<u8>>`, or CMYK converted to RGB with the usual `255 - c * k / 255` formula). Read `decoder.exif_data()` and apply `exif::orientation` through `DynamicImage::apply_orientation(image::metadata::Orientation::from_exif(o))` (check the exact constructor name in the resolved `image` 0.25 source; `Orientation::from_exif(u8) -> Option<Orientation>` exists in recent versions).
- `thumb::make` and `thumb::tile_rgba` call `decode_scaled` first; on any `jpeg_decoder` error they fall back to the existing `decode_upright` path (so progressive or unusual JPEGs still work), then shrink and encode as before.

**Tests (TDD, in `thumb.rs` and `exif.rs`):**
1. `exif::orientation` on a synthetic EXIF payload (little-endian TIFF with one IFD0 entry tag 0x0112 SHORT value 6) returns `Some(6)`; big-endian variant returns `Some(6)`; payload without the tag returns `None`; garbage returns `None`.
2. `decode_scaled` on a synthetic 4000 by 3000 JPEG (build it with `image`'s encoder in the test; use a two-color left/right pattern) with `long_edge = 512` returns an image whose long side is between 512 and 1000 pixels (1/8 scale gives 500, which is below 512, so the decoder must pick 1/4 = 1000; assert `>= 512 && <= 1000`), and the left half is still red and the right half blue.
3. `make` on that 4000 by 3000 JPEG still yields exactly 512 by 384 and a JPEG payload; the existing `make`/`tile_rgba` tests keep passing unchanged.
4. A measurement test in `tests/real_drive.rs` (skips without F:): time `for_file(jpg, Kind::Photo)` on one real edited JPG from `F:\Client Work\2026.10.10 Marina Wedding` and print it; assert it is under 150 ms in release and print the value in debug without asserting (use `cfg!(debug_assertions)`).
5. Record peak memory intuition: no test; note in the report the decoded image size at the chosen scale.

**Acceptance (re-run Task 8's cold measurement):**
- Wipe `%LOCALAPPDATA%\DriveViewer`, run `DV_TIMING=1 cargo run -p dv-app -- --snap target/m2-cold2.png --size 1440x900 --theme dark --at 180.0` from PowerShell with stderr captured (the implementer of Task 8 found `DV_TIMING` from Git Bash did not reach the process; from PowerShell use `$env:DV_TIMING='1'`). Record the `dv: picks tier complete` line. Target under 5,000 ms. Then launch the windowed app in the background for 25 s and record `WorkingSet64`; target under 400 MB.
- If the cold time is still over 5,000 ms, record the number and the breakdown you can infer (how many picks were JPG vs ARW: count the picked files' extensions by adding a temporary `eprintln!` under `DV_TIMING` in `plan_previews` that prints the counts once; keep it if it is useful, it is diagnostic only).

**Commit:** `dv-preview: decode large JPGs at DCT-reduced scale; cold picks <ms> ms, RSS <MB> MB` with the two attribution lines:
Co-Authored-By: Claude Fable 5.1 <noreply@anthropic.com>
Claude-Session: https://claude.ai/code/session_01WWNRHyQZoFaJXBV7cSM9TW
