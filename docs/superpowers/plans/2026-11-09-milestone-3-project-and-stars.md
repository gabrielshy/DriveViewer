# DriveViewer Milestone 3: Project Screen and Stars Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Clicking a card opens the project: a starred strip, the folder's files in groups (Edits, RAW, Video, or by subfolder) as thumbnail grids, and a details rail with shot dates, camera, lens and what is inside. Stars persist on the laptop, lead the contact sheet, and a Starred view collects them across drives.

**Architecture:** `dv-cache` gains a `stars` table and the shared path-key rule. `dv-preview` gains a small EXIF reader for camera, lens and software from an ARW's TIFF or a JPG's APP1. The preview pipeline gains a `Demand` tier that jumps the queue for tiles a screen is showing right now. `dv-app` gains a `View` enum (Library, Project, Starred), a project model (groups, pages of shown files, on-demand tile requests), a cache-writer thread for stars, a project-info worker, and the Project and Starred views with click-to-open, star toggles, Open folder and Copy path.

**Tech Stack:** Rust 1.99.1, Rune pinned (`on_press`, `on_press_tx`, `on_double_press`, `hover_group`, `group_opacity`, `Tx::copy`, `Tx::open_url`, headless `Runtime::pointer_down/up`), `rusqlite`, `tempfile`.

## Global Constraints

- The app never writes to a viewed drive. Stars live in the laptop cache database only.
- No file IO or SQLite on the UI thread: star writes and loads go through a cache-writer thread; EXIF reads run on a worker; `explorer` is spawned from a thread.
- `poll` returns true only when state changed. Demand tiles arrive through the existing preview channel.
- Visual system unchanged: palette, radius 3 and 6, Plex Sans and Mono, amber only for selection, stars, current nav. Stars are drawn with the existing star glyph in `theme::palette().accent`.
- Element keys: `nav-*` unchanged; `project-title`, `project-back`, `project-open`, `project-copy`, `group-{name}`, `ptile-{serial:08X}-{rel_path}`, `star-{serial:08X}-{rel_path}`, `starred-strip`, `starred-view`, `rail-info`. Paths in keys use the file name only when the full relative path would exceed 120 characters (keys must stay unique; use `blake3` short hex of the rel_path in that case).
- Project open to first visible tiles from a warm cache: under 300 ms for a 3,000-file folder. Only the shown page of each group requests tiles (60 per group initially, `Show more` adds 120), so memory stays bounded.
- Rust edition `2024`. Pristine tests and clippy. Every commit message ends with the two attribution lines given in the session's attribution reminder.

## File structure

```
crates/dv-cache/src/lib.rs          + path_key() pub, stars table, set_star, stars_for, star_count
crates/dv-preview/src/exif.rs       + CameraInfo, camera_info_from_tiff, camera_info_from_jpeg
crates/dv-preview/src/lib.rs        + camera_info(path, kind)
crates/dv-app/src/previews.rs       + Tier::Demand
crates/dv-app/src/cache_ops.rs      NEW: CacheOps thread (SetStar, LoadStars) and StarsMsg
crates/dv-app/src/project.rs        NEW: View, Group, ProjectModel, grouping and paging (pure)
crates/dv-app/src/info.rs           NEW: ProjectInfo worker (shot range, camera, lens, software, bytes by group)
crates/dv-app/src/state.rs          + view, stars per serial, open_project, toggle_star, demand requests, info
crates/dv-app/src/view/mod.rs       routes by View
crates/dv-app/src/view/project.rs   NEW
crates/dv-app/src/view/starred.rs   NEW
crates/dv-app/src/view/card.rs      card click opens the project
crates/dv-app/src/view/rail.rs      nav items switch views; Starred count
crates/dv-app/tests/project.rs      NEW: headless click flows
tests/acceptance/project-stars.ps1  NEW
```

---

### Task 1: dv-cache stars

**Files:** Modify `crates/dv-cache/src/lib.rs`.

**Interfaces:**
- `pub fn path_key(rel_path: &Path) -> String` (now public; lowercase, backslashes).
- Schema: `CREATE TABLE IF NOT EXISTS stars (drive_serial INTEGER NOT NULL, rel_key TEXT NOT NULL, rel_path TEXT NOT NULL, starred_ns INTEGER NOT NULL, PRIMARY KEY (drive_serial, rel_key))`. `SCHEMA_VERSION` stays 2 (additive table; no wipe).
- `pub fn set_star(&mut self, serial: u32, rel_path: &Path, on: bool) -> Result<(), CacheError>`: insert or ignore when `on`, delete when `!on`.
- `pub fn stars_for(&self, serial: u32) -> Result<Vec<PathBuf>, CacheError>`: original-case `rel_path`s, ordered by `starred_ns` descending.
- `pub fn star_count(&self, serial: u32) -> Result<u64, CacheError>`.
- `pub fn all_stars(&self) -> Result<Vec<(u32, PathBuf)>, CacheError>` for the Starred view.

- [ ] **Step 1: Failing tests**

```rust
    #[test]
    fn stars_round_trip_case_insensitively_and_keep_original_case() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = Cache::open(dir.path()).unwrap();
        cache.set_star(7, Path::new("Client Work\\Dance Night\\RAW\\FR1.ARW"), true).unwrap();
        cache.set_star(7, Path::new("client work\\dance night\\raw\\fr1.arw"), true).unwrap();
        cache.set_star(7, Path::new("Gym\\a.jpg"), true).unwrap();
        cache.set_star(8, Path::new("x.jpg"), true).unwrap();
        assert_eq!(cache.star_count(7).unwrap(), 2);
        let stars = cache.stars_for(7).unwrap();
        assert_eq!(stars.len(), 2);
        assert!(stars.contains(&PathBuf::from("Client Work\\Dance Night\\RAW\\FR1.ARW")));
        cache.set_star(7, Path::new("GYM\\A.JPG"), false).unwrap();
        assert_eq!(cache.star_count(7).unwrap(), 1);
        assert_eq!(cache.all_stars().unwrap().len(), 2);
    }

    #[test]
    fn stars_survive_reopen() {
        let dir = tempfile::tempdir().unwrap();
        {
            let mut cache = Cache::open(dir.path()).unwrap();
            cache.set_star(7, Path::new("a.jpg"), true).unwrap();
        }
        let cache = Cache::open(dir.path()).unwrap();
        assert_eq!(cache.stars_for(7).unwrap(), vec![PathBuf::from("a.jpg")]);
    }
```

- [ ] **Step 2: RED** `cargo test -p dv-cache`
- [ ] **Step 3: Implement** the table in `SCHEMA`, the four methods with `params!`, `path_key` made `pub`.
- [ ] **Step 4: GREEN**, fmt, clippy, commit `dv-cache: stars table and queries`.

---

### Task 2: dv-preview camera info

**Files:** Modify `crates/dv-preview/src/exif.rs`, `crates/dv-preview/src/lib.rs`, `tests/real_drive.rs`.

**Interfaces:**
- `pub struct CameraInfo { pub make: Option<String>, pub model: Option<String>, pub lens: Option<String>, pub software: Option<String> }` (Clone, Debug, Default, PartialEq, Eq).
- `pub fn exif::camera_info_from_tiff(tiff: &[u8]) -> CameraInfo`: IFD0 tags 0x010F Make, 0x0110 Model, 0x0131 Software (ASCII; value inline when count <= 4, else at offset); follows 0x8769 (EXIF sub-IFD) for 0xA434 LensModel. Bounds-checked, never panics, trims trailing NULs and spaces.
- `pub fn exif::camera_info_from_jpeg(jpeg: &[u8]) -> CameraInfo`: finds the APP1 segment starting `Exif\0\0` and calls `camera_info_from_tiff` on the payload.
- `pub fn camera_info(path: &Path, kind: Kind) -> Result<CameraInfo, PreviewError>`: Raw reads the first 1 MiB of the ARW and parses it as TIFF (IFD0 and the EXIF sub-IFD sit in the header on Sony files); Photo reads the first 256 KiB of the JPG; Video returns `Ok(CameraInfo::default())`.

- [ ] **Step 1: Failing tests** in `exif.rs`: a synthetic little-endian TIFF with Make "SONY", Model "ILCE-7M4", Software "Lightroom", and an EXIF sub-IFD holding LensModel "FE 70-200mm F2.8 GM OSS II" (ASCII values stored at offsets after the IFDs); assert all four fields; a TIFF with no EXIF pointer yields `lens: None`; garbage yields `CameraInfo::default()`. A JPEG test splices an APP1 with that TIFF after SOI (reuse the splice helper from the orientation test) and asserts the same fields. Real-drive test: `camera_info` on `F:\Client Work\2026.10.24 Dance Night\RAW\FR405485.ARW` has model `ILCE-7M4` and lens `FE 70-200mm F2.8 GM OSS II`; on an edited JPG in that folder, software starts with `Adobe Photoshop Lightroom`.
- [ ] **Step 2: RED**, **Step 3: Implement** (extend the IFD walker: a helper `read_ascii(tiff, endian, entry) -> Option<String>` handling inline and offset values; a helper `ifd_entries(tiff, endian, offset) -> Vec<(tag, type, count, value_field)>`), **Step 4: GREEN**, fmt, clippy, commit `dv-preview: camera, lens and software from EXIF`.

---

### Task 3: Demand tier, cache-writer thread, stars in state

**Files:** Modify `crates/dv-app/src/previews.rs`, create `crates/dv-app/src/cache_ops.rs`, modify `crates/dv-app/src/state.rs`, `lib.rs`.

**Interfaces:**
- `Tier::Demand`: a third queue drained before `Picks`. `submit(Tier::Demand, jobs)`; `pending()` becomes `(demand, picks, rest)`; `cancel` clears all three. Demand jobs return `Ok(Some(tile))` like Picks. Demand jobs are deduplicated: a job whose `(serial, rel_path)` is already queued in any tier is not queued again (keep a `HashSet` of queued keys, removed when a worker takes the job).
- `cache_ops.rs`: `pub enum CacheCmd { SetStar { serial: u32, rel_path: PathBuf, on: bool }, LoadStars { serial: u32 } }`, `pub enum StarsMsg { Loaded { serial: u32, stars: Vec<PathBuf> } }`, `pub struct CacheOps { .. }` with `start(cache_dir, tx: Sender<StarsMsg>, wake) -> CacheOps`, `send(&self, CacheCmd)`; one thread, one `Cache` connection, logs errors once.
- `State`: `pub stars: HashMap<u32, HashSet<String>>` keyed by `dv_cache::path_key`; `srx: Option<Receiver<StarsMsg>>`, `cache_ops: Option<CacheOps>`.
- `pub fn is_starred(&self, serial, rel_path: &Path) -> bool`.
- `pub fn toggle_star(s: &mut State, serial: u32, rel_path: &Path) -> bool`: flips the in-memory set, sends `SetStar`, recomputes picks for the project that contains `rel_path` (find the project whose `files` contains it), marks new picks `Pending` and submits them as `Demand` jobs, returns true.
- `plan_previews` uses the per-serial star set: convert to `HashSet<PathBuf>` of original-case paths by matching project files whose `path_key` is in the set (so `contact_sheet_picks` keeps its signature).
- `setup` starts `CacheOps` and sends `LoadStars` for each drive; `apply_drive(Arrived)` sends `LoadStars`; `drain` drains `srx` and, on `Loaded`, installs the set and re-plans picks for that drive if its tree exists.

- [ ] **Tests:** `previews.rs`: `demand_jobs_run_before_picks_and_are_deduplicated` (pause, submit Picks a, Demand b, Demand b again; pending is (1,1,0); resume; first result is b). `cache_ops.rs`: `set_star_then_load_stars_round_trips` with a temp cache dir and deadline polling. `state.rs`: `toggle_star_updates_the_set_and_moves_the_file_to_the_front_of_picks` (fixture, no pipeline needed: `toggle_star` on the 6th file of a fixture project makes it `picks[0]`); `loaded_stars_replan_picks` (`apply_stars(s, StarsMsg::Loaded {..})` then picks lead with the loaded file); `stars_match_case_insensitively`.
- [ ] RED, implement, GREEN, fmt, clippy, commit `dv-app: demand tier, cache-writer thread, persistent stars that lead the picks`.

---

### Task 4: Project model and project info (pure logic plus one worker)

**Files:** Create `crates/dv-app/src/project.rs`, `crates/dv-app/src/info.rs`; modify `state.rs`, `lib.rs`.

**Interfaces:**
- `pub enum View { Library, Project { serial: u32, path: PathBuf }, Starred }`; `State.view: View` (default Library).
- `pub struct Group { pub name: String, pub files: Vec<FileEntry>, pub bytes: u64, pub shown: usize }`.
- `pub fn group_files(project: &Project) -> Vec<Group>`: files directly in the project root form the first group, named `Edits` if any subfolder group contains a Raw file, else `Files`; each immediate subfolder is a group named after it (case kept), in the order Edits/Files, then folders containing Raw, then folders containing Video, then the rest alphabetically; empty root group omitted; `shown = files.len().min(60)`; files within a group sorted by `modified` ascending then name.
- `pub const PAGE: usize = 120;` `pub fn show_more(group: &mut Group)` adds `PAGE`.
- `pub fn shot_range(files: &[FileEntry]) -> Option<(SystemTime, SystemTime)>` over Photo, Raw and Video files.
- `pub struct ProjectInfo { pub camera: Option<String>, pub lens: Option<String>, pub software: Option<String> }` computed by `info::spawn(serial, root, samples: Vec<FileEntry>, tx: Sender<InfoMsg>, wake)` which reads `camera_info` from up to three Raw files else three Photo files and merges (first non-empty wins); `InfoMsg::Ready { serial, path: PathBuf, info: ProjectInfo }`.
- `State`: `pub project: Option<ProjectModel { serial, path, groups: Vec<Group>, info: Option<ProjectInfo> }>`; `irx`, `pub fn open_project(s, serial, path)`: sets `view`, builds `ProjectModel` from the tree, submits `Demand` tiles for the shown slice of every group and for all starred files in the project, spawns the info worker; `pub fn close_project(s)` sets `view = Library` and clears `project` (tiles stay cached in `thumbs`; cap `thumbs` for non-pick keys at 600 entries, evicting oldest insertion order via a `VecDeque<(u32, PathBuf)>` of demand keys); `pub fn show_more_in(s, group_index)` extends `shown` and requests the new tiles.
- `drain` drains `irx`.

- [ ] **Tests** (pure, no threads): grouping on a synthetic project with root JPGs, a `RAW` folder and a `Video` folder gives `["Edits", "RAW", "Video"]` with the right counts and `shown` 60 cap; a project with only root files gives one `Files` group; `shot_range`; `open_project` on the fixture sets `view` and builds groups; `close_project` returns to Library; the demand cap evicts.
- [ ] RED, implement, GREEN, fmt, clippy, commit `dv-app: project model, grouping, paging, project info worker`.

---

### Task 5: Project and Starred views, navigation, star toggles

**Files:** Create `crates/dv-app/src/view/project.rs`, `view/starred.rs`; modify `view/mod.rs`, `view/card.rs`, `view/rail.rs`, `view/library.rs`; create `crates/dv-app/tests/project.rs`.

**Behavior (follow the canvas artboard "3 · Project"):**
- `view::view` routes on `s.view`: Library (existing), Project (`project::project(s)`), Starred (`starred::starred(s)`). The rail stays; nav items get `on_press` handlers that set `s.view` (`nav-library` closes the project; `nav-starred` opens Starred); the active nav item follows `s.view`.
- Card: `.on_press(move |s| open_project(s, serial, path.clone()))`.
- Project screen, inside the existing scroll area: breadcrumb row (`project-back` text "Library" with `on_press` close, then the bucket name); title `project-title` in `theme::H1` with `display_name`; meta line: `Shot <Mon D to Mon D, YYYY>` (same month collapses to `Shot Oct 24 to 25, 2026`), `N files · size`; actions row: `project-open` button "Open folder" (`on_press_tx` spawns a thread running `explorer` with the project path) and `project-copy` button "Copy path" (`tx.copy(path)`); a `starred-strip` section when the project has starred files: title "Starred" with the count in amber, a grid of their tiles at 132 pt min width; one section per group keyed `group-{name}`: header with name and `count · bytes`, a grid of `ptile-*` tiles at 150 pt min width (fixed rows of N computed from the content width: `((width - 32) / 160).max(2)`; use `Cx::layout_size("content")` if available else 5), each tile: image via `pixels_fit` when Ready, tonal when Pending, and an overlay star button `star-*` top-right (26 by 26, dark translucent, star glyph; `hover_group` on the tile and `group_opacity(0.0, 1.0)` on the button, forced to opacity 1 and amber when starred), filename in `MONO_SMALL` below; `on_press` on the star toggles; `on_double_press` on the tile opens the file with `tx.open_url(&format!("file:///{}", full_path))`; a "Show more (N left)" text button when `shown < files.len()` calling `show_more_in`.
- Info rail (right, 280 pt, keyed `rail-info`): "This folder" rows: Files, Size, Shot, Camera, Lens, Edited in (rows omitted while `info` is `None` except Files and Size); "Inside": a proportional bar of group bytes in the gray steps from the Milestone 1 rail bar (amber for the Edits group when present) and one row per group; "Path" in a mono code block.
- Starred view: title "Starred", a grid of all starred files across drives (`all_stars` order), each tile captioned with `bucket / project`; empty state "Nothing starred yet. Hover a photo in a project and press its star."
- Escape key: `on_key` in `spec()` closes the project or Starred (returns to Library).

- [ ] **Tests** (`tests/project.rs`, headless with the fixture): `clicking_a_card_opens_the_project` (find `card-F00DCAFE-Client Work-2026.10.24 Dance Night`, `pointer_down/up` at its center, frame, assert `project-title` exists and text "Dance Night" present, `group-Edits` or `group-Files` exists with six `ptile-*`); `back_returns_to_library`; `star_button_toggles_and_persists_in_state` (press a `star-*`, assert `is_starred`, press again, assert not); `nav_starred_shows_starred_items`; `escape_closes_project` via `rt.key(..)` if available else skip with a comment.
- [ ] RED, implement, GREEN, fmt, clippy, re-render the fixture snapshot, add a second committed snapshot `docs/snapshots/project.png` rendered with a scene `fixture-project` (add it to `scenes`: fixture plus `open_project` on Dance Night), commit `dv-app: Project and Starred screens, navigation, star toggles`.

---

### Task 6: Scripted acceptance on the real drive

**Files:** Create `tests/acceptance/project-stars.ps1`; modify `justfile`.

**What it does:** builds; runs headless with a Rune script (`tests/acceptance/project-stars.json`) that at t=6 taps `card-<serial>-Client Work-2026.10.24 Dance Night` (the serial is the real drive's; the script resolves it by first running `--tree` and finding the key), at t=8 snaps `project-real.png`, at t=9 taps the star buttons of the first two `ptile-*` in the RAW group, at t=10 snaps `project-starred.png`; then a second run that starts fresh and at t=6 dumps `--tree` and asserts the Dance Night card's first two tiles correspond to the starred files (use the `DV_TIMING` picks log, which should print the ordered picks per project when the drive plans). Measures project open to first tiles by timestamps in the `DV_TIMING` log (`dv: project opened <ms> after press, first demand tile <ms>`; add these two log lines in `open_project` and `apply_preview`). Target under 300 ms warm.

- [ ] Write, run until green, record numbers in the commit body, commit `Milestone 3: project and stars acceptance on the real drive`.

## What this milestone leaves out
- Storage, duplicates, housekeeping (M4). Colors, collage, drag-out (M5). Tray, hidden start, device messages, stars.json export, cache eviction and size cap (M6).

## Self-review notes
- Spec coverage: spec 6.7 (views, visible-row handles) is satisfied by page-based demand tiles rather than virtualization; spec section 2 "star photos and videos" and "starred items lead their folder's contact sheet" are Tasks 3 and 5; "Project screen with groups, starring, picks leading the contact sheet" is the whole milestone.
- Hard constraints: stars written by the cache-writer thread; `explorer` spawned from a thread; EXIF on a worker; UI thread never opens a file.
- Type consistency: `Tier::Demand` in Tasks 3 and 4; `View` and `ProjectModel` in Tasks 4 and 5; `is_starred`/`toggle_star` in Tasks 3 and 5; keys listed in Global Constraints used in Tasks 5 and 6.

## Addenda from the Milestone 2b final review
- `Pipeline::cancel(serial)` must also clear Demand jobs for that serial (Task 3).
- The Project screen refuses to submit Demand tiles while the drive is `Disconnected` and shows the word "Disconnected" in the header; tiles already in `thumbs` keep rendering (Task 4 and 5).
- Workers with index at or above the ffmpeg cap skip video jobs (done in 2b), so Demand tiles for photos never wait behind a video burst; Demand video tiles still take an ffmpeg slot.
