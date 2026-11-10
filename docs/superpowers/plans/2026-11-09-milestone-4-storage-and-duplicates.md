# DriveViewer Milestone 4: Storage, Duplicates and Housekeeping Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A Storage screen that shows where the bytes are (a treemap by folder and project), which card-dump days are already copied into a project, which files are duplicates and how much deleting the extra copies would free, and a short housekeeping list. The app reports; the user deletes in Explorer.

**Architecture:** `dv-scan` grows pure analysis functions over the existing `Tree`: dump-day detection, name-and-size comparison, tier-1 duplicate groups, and housekeeping flags (the walker now also records empty directories and loose files). A new `dv-dupes` crate hashes the first and last mebibyte of same-size candidates on a small thread pool, with results cached in a new `hashes` table, and emits verified duplicate groups. `dv-app` gains `View::Storage`, a storage model that merges tier-1 and tier-2 groups, and the Storage view: treemap, largest folders, dump overlap with an inline Compare panel, Reclaim list, Housekeeping list, all with Open in Explorer.

**Tech Stack:** Rust 1.99.1, Rune pinned, `blake3`, `rusqlite`, `tempfile`.

## Global Constraints

- The app never writes to a viewed drive and never deletes anything. Every list offers "Open in Explorer" (spawned from a thread) and nothing else destructive.
- No file IO on the UI thread. Hashing runs on a pool of 4 threads at most, after the preview Rest tier would otherwise run (start hashing only when `plan_previews` has finished submitting; hashing threads are separate from preview workers so they never delay tiles).
- Tier 1 (same name and size) is instant from the tree. Tier 2 reads 2 MiB per candidate and caches `(serial, rel_key, size, modified_ns) -> hash`.
- Numbers shown are measured bytes from the scan (`format::bytes`). Reclaimable bytes for a group are `size * (copies - 1)`.
- Visual system unchanged. Treemap cells use the six gray steps from the rail capacity bar; matched dump cells get the amber-tinted fill `#4A4038` with a 1 px `#7A5A2A` outline as on the design canvas; nothing else is colored.
- Keys: `nav-storage` (existing), `storage-view`, `tm-{serial:08X}-{bucket}-{project}`, `overlap-{serial:08X}-{date}`, `compare-{serial:08X}-{date}`, `dup-{index}`, `hk-{kind}-{index}`, `open-{hash8}` for Explorer buttons.
- Rust edition `2024`. Pristine tests and clippy. Every commit message ends with the two attribution lines given in the session's attribution reminder.

## File structure

```
crates/dv-scan/src/
  tree.rs           + Tree.empty_dirs, Bucket.loose_files, Tree.loose_files, Project depth info
  analyze.rs        NEW: DumpDay, dump_days(), dump_overlap(), compare(), DupGroup, name_size_groups(), Housekeeping, housekeeping()
crates/dv-dupes/    NEW crate
  src/lib.rs        head_tail_hash(path) -> [u8; 32]; Hasher pool: start(cache_dir, workers, tx, wake), submit(serial, root, candidates), HashMsg
crates/dv-cache/src/lib.rs   + hashes table: hash_lookup, hash_store
crates/dv-app/src/
  storage.rs        NEW: StorageModel (per drive): treemap layout, largest, overlaps, groups (tier 1 merged with verified tier 2), housekeeping, compare state
  state.rs          + View::Storage, storage models, hasher wiring, open_storage(), run_compare(), start_hashing()
  view/storage.rs   NEW
  view/mod.rs       route
  view/rail.rs      nav-storage handler
tests/acceptance/storage.ps1
```

---

### Task 1: dv-scan records empty directories and loose file lists; pure analysis module

**Files:** Modify `crates/dv-scan/src/tree.rs`; create `crates/dv-scan/src/analyze.rs`; modify `lib.rs`.

**Interfaces:**
- `Tree.empty_dirs: Vec<PathBuf>` (relative to root; a directory with no files anywhere beneath it, excluding `SKIP_DIRS`), `Bucket.loose_files: Vec<FileEntry>`, `Tree.loose_files: Vec<FileEntry>` (stats fields stay).
- `pub const DUMP_BUCKET: &str = "Dump";`
- `pub struct DumpDay { pub date: Date, pub dir: PathBuf, pub files: Vec<FileEntry>, pub bytes: u64 }`; `pub fn dump_days(tree: &Tree) -> Vec<DumpDay>`: for every file under the bucket named `DUMP_BUCKET`, the deepest path component that parses with `date_in_name` is its day; files with no dated component are grouped under the `Dump` project they belong to using the project's own date if it has one, else skipped. Sorted by date descending.
- `pub struct Overlap { pub day: DumpDay, pub project_path: PathBuf, pub project_name: String, pub bucket: String }`; `pub fn dump_overlap(tree: &Tree) -> Vec<Overlap>`: dump days whose date equals a dated project's date in any bucket other than Dump; one entry per (day, project); sorted by `day.bytes` descending.
- `pub struct Compare { pub matched: Vec<(FileEntry, FileEntry)>, pub matched_bytes: u64, pub dump_only: Vec<FileEntry>, pub project_only: Vec<FileEntry> }`; `pub fn compare(day: &[FileEntry], project: &[FileEntry]) -> Compare`: match by lowercase file name and equal size.
- `pub struct DupGroup { pub size: u64, pub files: Vec<FileEntry>, pub verified: bool }` with `pub fn reclaimable(&self) -> u64`; `pub fn name_size_groups(tree: &Tree) -> Vec<DupGroup>`: all files (projects, loose, dump) keyed by `(lowercase file name, size)`, groups of two or more, `verified: false`, sorted by reclaimable descending; files under 64 KiB ignored.
- `pub fn size_only_candidates(tree: &Tree) -> Vec<Vec<FileEntry>>`: same size, at least two files, not already in the same name-size group (different names), size at least 1 MiB; these go to tier 2.
- `pub struct Housekeeping { pub empty_dirs: Vec<PathBuf>, pub orphan_sidecars: Vec<FileEntry>, pub loose_files: Vec<FileEntry>, pub raw_without_edits: Vec<(String, PathBuf)> }`; `pub fn housekeeping(tree: &Tree) -> Housekeeping`: sidecar extensions `xml`, `xmp`, `thm`, `lrf`; a sidecar is orphan when no sibling file shares its stem after stripping a trailing `M01` (Sony `C0174M01.XML` pairs with `C0174.MP4`); `raw_without_edits` lists projects with `raws > 0 && photos == 0` as `(bucket/name, path)`.
- Tests: a synthetic tree built in memory (construct `Tree` literals, no disk) covering: dump days from `Dump\2026\2026-08-14\x.ARW` and `Dump\CFEXPRESS BACKUP DUMP October 24\y.MP4` (undated, skipped) and a dated Dump project `Dump\2025-10-05 Card\z.ARW`; overlap with `Kyra + Me\2026.08.14 Dauphin Island`; compare with one match, one dump-only, one project-only; name-size groups across buckets with the 64 KiB floor and ordering; size-only candidates exclude same-name files; housekeeping with an empty dir, an orphan `C0174M01.XML`, a paired `C0175M01.XML`, loose files, and a raw-only project. Plus a disk test for `empty_dirs` using the existing temp fixture with an added empty folder.
- Commit `dv-scan: dump days, overlap, compare, duplicate groups, housekeeping`.

---

### Task 2: dv-cache hashes table and the dv-dupes hashing pool

**Files:** Modify `crates/dv-cache/src/lib.rs`; create `crates/dv-dupes/{Cargo.toml,src/lib.rs}`; workspace members.

**Interfaces:**
- Cache: table `hashes (drive_serial, rel_key, size, modified_ns, hash BLOB, PRIMARY KEY (drive_serial, rel_key))`; `hash_lookup(&self, serial, rel_path, size, modified) -> Result<Option<[u8; 32]>>` (only when size and mtime match); `hash_store(&mut self, serial, rel_path, size, modified, hash)`.
- `dv_dupes::head_tail_hash(path: &Path, size: u64) -> io::Result<[u8; 32]>`: BLAKE3 over the first 1 MiB, the last 1 MiB (whole file when under 2 MiB, read once), and the 8-byte little-endian size.
- `pub struct HashJob { pub serial: u32, pub root: PathBuf, pub entry: FileEntry }`, `pub struct HashMsg { pub serial: u32, pub rel_path: PathBuf, pub result: Result<[u8; 32], String> }`, `pub struct Hasher` with `start(cache_dir, workers: usize, tx, wake) -> Hasher`, `submit(&self, jobs: Vec<HashJob>)`, `cancel(&self, serial)`, `pending(&self) -> usize`, `shutdown(self)`; each worker opens its own `Cache`, checks `hash_lookup` first, computes and stores on miss, sends one message per job and wakes; `Io` errors are reported but not stored; a `catch_unwind` guard as in the preview pipeline.
- Tests: `head_tail_hash` equal for identical content under different names, different for a one-byte change in the middle? (No: the middle is not read; test that a change in the first MiB or last MiB or size changes the hash, and document that middle-only changes with equal size are not detected, which is why the result is labelled "verified by head, tail and size".) Pool test on temp files with a temp cache: two identical files hash equal, a second run is served from the cache (delete the sources first).
- Commit `dv-dupes: head-and-tail hashing pool with cached results`.

---

### Task 3: Storage model and state wiring

**Files:** Create `crates/dv-app/src/storage.rs`; modify `state.rs`, `lib.rs`.

**Interfaces:**
- `View::Storage { serial: u32 }` (the drive shown; default the first connected drive).
- `pub struct TreemapCell { pub bucket: String, pub project: Option<String>, pub path: PathBuf, pub bytes: u64, pub share: f32, pub matched_dump: bool }` and `pub struct TreemapColumn { pub bucket: String, pub bytes: u64, pub share: f32, pub cells: Vec<TreemapCell> }`; `pub fn treemap(tree: &Tree, overlaps: &[Overlap]) -> Vec<TreemapColumn>`: columns are buckets by bytes descending; cells are projects by bytes descending; projects under 1 percent of the drive are merged into one cell named "N smaller" per bucket; dump cells whose project path is a matched dump day are `matched_dump`.
- `pub struct StorageModel { pub serial: u32, pub total: u64, pub used: u64, pub columns: Vec<TreemapColumn>, pub largest: Vec<(String, PathBuf, u64)>, pub overlaps: Vec<Overlap>, pub compare: Option<(Date, Compare)>, pub groups: Vec<DupGroup>, pub candidates_pending: usize, pub housekeeping: Housekeeping }` built by `StorageModel::build(drive: &DriveView)`; `groups` starts as tier 1.
- `State.storage: HashMap<u32, StorageModel>`, `hasher: Option<Hasher>`, `hrx`.
- `open_storage(s, serial)`: builds the model if absent and sets the view; `run_compare(s, serial, date)`: computes `compare` for that overlap (pure) and stores it; `start_hashing(s, serial)`: called when a drive's scan completes (after `plan_previews`), submits `size_only_candidates` as `HashJob`s and records `candidates_pending`; `apply_hash(s, HashMsg)`: stores results per `(serial, rel_path)`; when all members of a candidate set have hashes, groups them by hash into verified `DupGroup`s merged into `groups` (re-sorted); decrements `candidates_pending`. Removal of a drive cancels its hashing.
- Tests: treemap shares sum to about 1 per column and overall; "smaller" merge; `StorageModel::build` on the fixture (add a `Dump` bucket with a dated day to the fixture so overlap and compare are exercised); `apply_hash` grouping with synthetic messages (two equal hashes become a verified group, a lone hash does not).
- Commit `dv-app: storage model, treemap layout, hashing wired to scan completion`.

---

### Task 4: Storage view

**Files:** Create `crates/dv-app/src/view/storage.rs`; modify `view/mod.rs`, `view/rail.rs`; tests in `crates/dv-app/tests/storage.rs`.

**Behavior (follow the canvas artboard "4 · Storage map" plus the Reclaim additions):**
- Header: "Storage" (`H1`), `used of total` mono, "N folders, M projects, K files"; when more than one drive is connected, a row of drive chips to switch `View::Storage { serial }`.
- Treemap: a `row()` of columns each `.grow(share)`, inside each a `col()` of cells `.grow(share)`, cell fill from the gray steps by column index, matched dump cells amber-tinted with the outline; label (name, `UI_MED`) and bytes (`MONO`) shown when the cell's share of the whole is at least 1.5 percent, hidden otherwise; whole treemap height 560 pt; a legend line under it. Cells are `role("button")` with `on_press` opening the project (Library's `open_project`) or, for Dump days, running `run_compare` and scrolling the Compare panel into view (`tx.scroll_into_view("compare-...")`).
- Right column (320 pt): "Largest folders" (top 8, name, thin inline bar without a track, bytes); "Dump days that match a project" card with the explanatory sentence, one row per overlap (date mono, project name, bytes) each with a "Compare" text button; when `compare` is set for a date, an inline panel under that row: "N files match by name and size (X GB), D only in the dump, P only in the project", two "Open in Explorer" buttons (dump day dir, project dir); "Reclaim" card: "Duplicates: N groups, X GB recoverable" then up to 12 groups sorted by reclaimable, each showing the file name, size, the copies as `bucket / project` lines with an "Open" button each (Explorer with `/select,`), a "verified" tag for tier 2 groups; while `candidates_pending > 0` a line "Verifying N more candidates by content"; "Housekeeping" card: counts and the first 5 of each flag kind with Open buttons, "Show all" expanding.
- Disconnected drive: header shows "Disconnected"; Open buttons disabled (`.disabled(true)`).
- Escape returns to Library (reuse the M3 handler).
- Tests: with the fixture (extended with Dump), `nav-storage` press shows `storage-view`; treemap has one `tm-*` per fixture project plus the merged cell when applicable; the overlap row exists and pressing its Compare button yields the compare text; the Reclaim card lists the fixture's duplicate group (add two same-name same-size files in two fixture projects); housekeeping shows the fixture's loose file.
- Snapshot `docs/snapshots/storage.png` via a `fixture-storage` scene. Commit `dv-app: Storage screen with treemap, dump overlap and compare, reclaim list, housekeeping`.

---

### Task 5: Scripted acceptance on the real drive

**Files:** `tests/acceptance/storage.ps1`, `justfile`.

- Headless run against F: with a Rune script that taps `nav-storage` at t=8 and snaps at t=12 (`--at 120` for enough wall time); `--tree` assertions: `storage-view` exists; at least 8 `overlap-*` rows (the eight known dump days: 2026-08-14, 08-12, 05-07, 08-15, 08-10, 04-18, 08-09, 06-27); the treemap has a column for each of the six buckets; the Reclaim card exists. Tap the first Compare and snap; assert the compare text appears and prints its numbers.
- Record the tier-2 hashing time to completion for the real drive from a `DV_TIMING` line (`dv: hashing N candidates complete in X ms`) and the number of verified groups and total recoverable bytes.
- Commit with the numbers.

## What this milestone leaves out
- By-month and by-file-type treemap modes (the canvas buttons): removed from the view until they exist.
- Full-content hash on demand; the cache size cap (M6).

## Self-review notes
- Spec 6.8 is covered end to end (tiers, reclaim, housekeeping, never deletes). Spec 11 item 4 covered.
- Hard constraints: hashing on its own pool, results cached, no UI-thread IO; Explorer from a thread.
- Type consistency: `DumpDay`, `Overlap`, `Compare`, `DupGroup`, `Housekeeping` from Task 1 used in Tasks 3 and 4; `HashJob`/`HashMsg` from Task 2 used in Task 3; keys from Global Constraints used in Tasks 4 and 5.
