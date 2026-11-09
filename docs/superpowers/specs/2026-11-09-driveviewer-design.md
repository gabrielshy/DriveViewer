# DriveViewer design

Date: 2026-11-09
Status: approved direction, spec for review
Vision canvas: https://claude.ai/artifact/Lsqb2EZzX8RikHn3jJPz1T

## 1. What it is

DriveViewer is a Windows desktop app for a photographer and video editor. When a drive is plugged in, the app opens by itself and shows every folder on it as a contact sheet, so the whole drive can be understood without opening folders one by one. It also shows how the space is used, lets photos be starred, finds photos by color, and lets files be dragged straight into other creative apps.

It is a viewer. It never writes to the drive.

Built with Rune (https://github.com/anomalyco/rune), a pre-release Rust GPU-rendered UI framework, chosen deliberately to explore it.

## 2. Goals

- Open within a second of a drive being plugged in, already showing folder names, counts and sizes.
- Show every project folder as a contact sheet of six previews with counts, size and date, grouped into shelves per top-level folder, with one shelf set per connected drive.
- Star photos and videos. Starred items lead their folder's contact sheet.
- Show a storage map of each drive by folder and project, sized by bytes, and point out card-dump days that share a date with a project folder.
- Find duplicate files across the drive and show how many bytes each duplicate group would free, with the project copy and the dump copy told apart. Flag housekeeping items the scan already knows: empty folders, orphan sidecar files, loose files outside any project, projects with RAW but no edits.
- Find photos by color across every connected drive, collect picks into a tray, and drag the tray or any single photo into Canva, Photoshop, DaVinci Resolve, Lightroom or Explorer.
- Handle several drives at once: SSD, SD card, CFexpress.
- Feel fast at all times. The UI thread never waits on disk.

## 3. Non-goals

- Editing, rating beyond a single star, tagging, renaming, moving or deleting files. Duplicate detection reports; the user deletes in Explorer.
- Full RAW decoding. Previews come from the JPEG embedded in each ARW.
- In-app video playback. Rune has none on Windows. Videos open in the default player.
- Cloud sync, sharing, or multi-user anything.
- macOS or Linux builds in version one. Rune supports them, and nothing here prevents it, but the drag-out and drive-arrival code is Windows-specific.

## 4. Hard constraints

1. **No writes to any removable drive.** No sidecar files, no thumbnail folders, no index. Everything the app remembers lives under `%LOCALAPPDATA%\DriveViewer\`.
2. **Fast.** Directory listing for 25,000 files in about a second over USB. First paint under 300 ms after the window is raised. All file IO on worker threads. Rows virtualized.
3. **Multiple drives.** Any number of removable volumes, each identified by its volume serial number so a drive letter change does not lose its stars or cache.
4. **Launches on plug-in.** Runs hidden in the tray, raises its window when a removable drive arrives. Starting with Windows is an opt-in setting.

## 5. Visual design

Settled on the canvas. Summary so implementation can follow it without the canvas open:

- Dark, neutral ground. Base `#161616`, panels `#191919` to `#1C1C1C`, raised `#222222`, borders `#262626`. Text `#ECEAE6`, secondary `#A9A6A0`, muted `#8A8782` (the lightest gray that still passes 4.5:1 on the base).
- One accent, safelight amber `#E0A043`, used only for selection, stars, scan progress and the current nav item. Nothing decorative is colored.
- Type: IBM Plex Sans 400/500/600 for UI. IBM Plex Mono with tabular figures for counts, sizes, file names and camera data. Sizes 11 to 28 px on a tight product-UI scale. Both fonts are embedded in the binary via `AppSpec::fonts`.
- Radius 3 px on controls and thumbnails, 6 px on cards and panels. No glass, gradients or glows.
- Motion: one authored moment, contact sheets filling in as the scan runs (Rune springs). Everything else is a 150 to 200 ms state change. Honors reduced-motion.
- Window: custom title bar via Rune `Titlebar`, dark. Left rail 240 px with drives, nav and folder list. Content fills the rest.

Screens: Library, Plug-in moment, Project, Storage, Colors. Each is drawn on the canvas with real data from the F: drive.

## 6. Architecture

A Cargo workspace. Rune only ever touches `dv-app`; every other crate is plain Rust with its own tests.

```
driveviewer/
  Cargo.toml                 workspace
  crates/
    dv-app/                  Rune UI: state, views, handlers, tray, drag-out glue
    dv-drives/               volume enumeration, identity, arrival and removal events (Windows)
    dv-scan/                 directory walk, folder model, date parsing, dump-overlap detection
    dv-preview/              ARW embedded-JPEG extraction, JPEG downscale, MP4 first frame
    dv-cache/                SQLite index and thumbnail store under %LOCALAPPDATA%
    dv-color/                dominant-color extraction and nearest-color queries in OKLab
    dv-dragout/              Windows OLE drag source (IDataObject + IDropSource, CF_HDROP)
  assets/fonts/              IBM Plex Sans, IBM Plex Mono (OFL)
  docs/superpowers/specs/
```

### 6.1 dv-drives

- Enumerates volumes with `GetLogicalDrives`, `GetDriveTypeW` and `GetVolumeInformationW`. A drive is a `Drive { letter, label, serial: u32, filesystem, total_bytes, free_bytes, removable: bool }`.
- Arrival and removal: a hidden message-only window receives `WM_DEVICECHANGE` with `DBT_DEVICEARRIVAL` and `DBT_DEVICEREMOVECOMPLETE` for `DBT_DEVTYP_VOLUME`. Falls back to polling every 2 s if the window cannot be created.
- Emits `DriveEvent::{Arrived(Drive), Removed(serial)}` on a channel. No Rune types.

### 6.2 dv-scan

- Walks a drive with `std::fs::read_dir` on a worker thread, breadth-first, skipping `$RECYCLE.BIN`, `System Volume Information`, `.Spotlight-V100`, `.fseventsd`, `.Trashes`.
- Produces a `Tree`: top-level folders ("buckets"), each with project folders, each with files. A file is `FileEntry { rel_path, size, modified, kind: Photo | Raw | Video | Other }` by extension (jpg jpeg png heic → Photo; arw dng cr3 nef raf → Raw; mp4 mov mxf → Video).
- Parses a leading `YYYY.MM.DD` or `YYYY-MM-DD` from folder names into a date. Folders without one keep `None` and sort last.
- Reports progress every 500 entries as `ScanProgress { files_seen, bytes_seen, folder_done: Option<path> }` so the UI can fill shelves as they complete.
- Dump overlap: for a bucket whose name is `Dump` (configurable later), lists dated subfolders whose date equals a dated project folder elsewhere on the same drive. Pure function over the `Tree`, unit-testable.
- Contact-sheet picks: given a folder's files and its starred set, returns six entries: starred first (newest first), then evenly spaced through the remaining files by modified time. Pure function.

### 6.3 dv-preview

- ARW is TIFF-based. Parse IFD0 and SubIFDs for `JPEGInterchangeFormat` / `JPEGInterchangeFormatLength` and take the largest embedded JPEG (Sony a7 IV embeds a 1616 px preview). Read only the byte ranges needed, never the whole 50 MB file. Also read `Make`, `Model`, `LensModel`, `DateTimeOriginal` from EXIF while there.
- JPG: read EXIF for the same fields, and honor orientation.
- Decode with `zune-jpeg` or `turbojpeg` at reduced scale, downscale to the longest edge 512 px, re-encode as JPEG quality 82 for the cache. Also produce a 64 px version for color extraction.
- MP4: if `ffmpeg` is on PATH or beside the executable, extract one frame at 1 s; otherwise mark the preview as unavailable and the UI shows a labelled video tile. ffmpeg is never required.
- Everything returns `Result`; a bad file never stops the scan, it is recorded as `PreviewError` and shown as a neutral tile.

### 6.4 dv-cache

- SQLite via `rusqlite` with the bundled feature, at `%LOCALAPPDATA%\DriveViewer\index.sqlite`. WAL mode.
- Tables: `drives(serial, label, last_seen, total_bytes)`, `files(drive_serial, rel_path, size, modified, kind, preview_state, camera, lens, shot_at, PRIMARY KEY(drive_serial, rel_path))`, `stars(drive_serial, rel_path, starred_at)`, `colors(drive_serial, rel_path, slot, l, a, b, weight)`, `settings(key, value)`.
- Thumbnails as files: `%LOCALAPPDATA%\DriveViewer\thumbs\<serial>\<blake3(rel_path)>.jpg`. Simpler to stream into Rune's `ImageCache::file`, and the OS file cache does the rest.
- On rescan, a file whose `(size, modified)` matches the row is skipped. Changed or new files are re-read. Rows for files no longer present are deleted, stars kept for 90 days in case the file comes back on another drive letter.
- A size cap on the thumbnail folder (default 4 GB) with least-recently-seen eviction, run after a scan completes.

### 6.5 dv-color

- From the 64 px preview, cluster pixels in OKLab with a small fixed k-means (k = 5, 8 iterations). Store the five centers with weights. Deterministic given the same input.
- Query: for a target color and tolerance, return files whose nearest center is within distance `d` of the target, ranked by `weight / (1 + distance)`. "Main color" mode requires the matching center's weight ≥ 0.35; "anywhere" mode has no weight floor.
- Drive palette: cluster all files' top centers again (k = 14) to produce the "what your drives look like" strip.

### 6.6 dv-dragout

- Implements an OLE drag source with the `windows` crate: an `IDataObject` offering `CF_HDROP` (a `DROPFILES` block listing absolute paths) plus `IDropSource`, started with `DoDragDrop` with `DROPEFFECT_COPY` only. Files are never offered as a move.
- Entry point: `drag_files(hwnd, paths: &[PathBuf]) -> DragOutcome`. Runs on the UI thread, but must not be called from inside a winit handler. `dv-app` posts a custom window message after the Rune press handler returns and calls it from there, matching how Rune itself opens Windows popup menus.
- This is the one piece Rune does not provide on Windows (its `drag_out` is macOS-only for now). It is isolated here so that if Rune adds Windows support, the crate is deleted.

### 6.7 dv-app (Rune)

- `State` holds: drives (with scan status), the folder tree per drive, selected view, selected folder, filters, the star set, the collage tray, the color query and results, toast messages, and `Arc<Pixels>` handles for visible thumbnails only.
- Runs with `App::new(spec).windowless().keep_running()`, a tray icon (Rune `TraySpec` if it works on Windows, otherwise the `tray-icon` crate), and a `single_instance` guard.
- Worker threads for scanning, previews and color. They send typed messages over a channel; `poll` drains the channel before each frame and mutates `State`. The UI thread never reads a file.
- Thumbnails: `ImageCache::file(path)` for cached thumbs. Only rows within one screen height of the viewport hold image handles. Handles for rows that scroll away are dropped so the cache releases them.
- Views: one module per screen. Rune `.virtualize()` on every grid of cards or thumbnails, with thumbnails laid out as rows of N.
- Fonts registered from `assets/fonts` with `families: ("IBM Plex Sans", "IBM Plex Mono")`, `'tnum' 1` for numeric columns.
- Headless snapshots via Rune's `--snap` and `--tree` flags are the UI test surface.

### 6.8 dv-dupes (added 2026-11-09)

- Tier 1, instant: groups of files with equal size and equal file name anywhere on the drive, from the scan tree alone. No reads.
- Tier 2, verified: files with equal size but different names are candidates; each candidate's first and last 1 MiB are hashed with BLAKE3 together with its size. Equal hashes mean a duplicate for photos and video in practice. About 2 MiB of reading per candidate, run on the preview worker pool at `Rest` priority after previews, results stored in the cache (`hashes(drive_serial, rel_path, size, modified_ns, head_tail_hash)`).
- Optional full-content hash on demand for one group, from the Storage screen.
- Output: `DupGroup { bytes_each, files: Vec<(bucket, rel_path)>, reclaimable: bytes_each * (files.len() - 1) }`, sorted by `reclaimable` descending. A group marks which copy sits under a project folder and which under Dump.
- Housekeeping flags, pure functions over the tree: `empty_folders`, `orphan_sidecars` (XML or THM whose media file is missing), `loose_files` (bucket or drive root), `raw_without_edits` (a project with RAW and zero JPG).
- The Storage screen gains a Reclaim list: duplicate groups by bytes recoverable with Open in Explorer on each copy, and a Housekeeping list. The app never deletes.

## 7. Data flow

1. App starts hidden. `dv-drives` enumerates volumes. Known serials load their tree from `dv-cache` immediately.
2. A drive arrives. `dv-drives` sends `Arrived`. `dv-app` raises the window (`AppHandle::open`) and shows the drive with cached data, or an empty shelf set with the drive name.
3. `dv-scan` walks the drive on a worker. Progress messages fill folder names and counts within about a second. The Library shows each shelf as its folder completes.
4. For each file not in the cache or changed, `dv-preview` produces a thumbnail and metadata, `dv-color` produces centers, and `dv-cache` stores both. Newest folders first. The contact sheets fill in as thumbnails land.
5. The user stars a file: `State` updates immediately, `dv-cache` writes on a worker. Contact-sheet picks recompute for that folder.
6. The user drags a thumbnail or the collage tray: `dv-app` resolves absolute paths and calls `dv-dragout`. The receiving app copies the files. Lightroom imports from the dropped paths.
7. The drive is removed: its shelves collapse into a "last seen" state with cached thumbnails still visible, greyed. Nothing is lost.
8. While connected, a `notify` watcher on the drive root triggers an incremental rescan of changed folders.

## 8. Error handling

- A drive that disappears mid-scan: the scan stops, partial results stay, the drive shows as disconnected. No error dialog.
- A file that cannot be read or parsed: neutral tile, recorded once in the cache as `preview_state = failed`, retried only if size or date changes.
- Cache corruption or schema mismatch: rename the database aside and start fresh. The drive is rescanned. Stars are lost in this case, and the app says so in a toast. (Stars are additionally exported to `%LOCALAPPDATA%\DriveViewer\stars.json` after each change as a plain-text safety copy.)
- ffmpeg missing: video tiles show a film-strip glyph and the folder still counts and sizes its videos. A one-line note in Settings explains how to add ffmpeg.
- Drag-out refused by the target app: `DragOutcome::Cancelled`, no message. The tray's "Copy paths" is always available as a fallback.
- Panics in workers are caught per task and logged to `%LOCALAPPDATA%\DriveViewer\log.txt`; the UI thread keeps running.

## 9. Performance targets

| Measure | Target |
|---|---|
| Window raised after drive arrival | under 300 ms |
| Names, counts and sizes for 25,000 files | under 2 s over USB 3 |
| Thumbnails for 18,000 ARW, first time | 2 to 4 minutes, in the background, newest folders first |
| Thumbnails on a later plug-in | zero disk reads for unchanged files |
| Color query over 25,000 files | under 50 ms |
| Memory with the Library open | under 400 MB, bounded by visible rows |

## 10. Testing

- `dv-scan`, `dv-color`, `dv-cache`: unit tests on temp directories and synthetic data. Dump overlap, date parsing and contact-sheet picks are pure functions with table tests.
- `dv-preview`: unit tests on small synthetic TIFF files with an embedded JPEG. An integration test that runs only when `F:` is present reads ten real ARW files and asserts a preview and the camera string `ILCE-7M4`.
- `dv-dragout`: a manual test checklist (drop into Explorer, Photoshop, Canva in a browser, Resolve media pool, Lightroom import) because OLE drag needs a live target.
- `dv-app`: Rune headless `--snap` per screen against a fixture tree, checked into `tests/snapshots/`, reviewed by eye on change. `--tree` output asserted for key labels so accessibility names exist.
- A `justfile` or `cargo xtask` target runs all of it.

## 11. Milestones

1. **Shell and scan.** Rune window with the rail and Library, real folder names, counts and sizes from a connected drive, no thumbnails. Custom title bar, fonts, dark theme.
2. **Previews and cache.** ARW and JPG thumbnails, SQLite cache, contact sheets filling in, incremental rescan.
3. **Project and stars.** Project screen with groups, starring, picks leading the contact sheet.
4. **Storage.** Treemap by folder and project, dump-overlap list, "Compare" that lists matching file names between a dump day and its project. Duplicate detection (tier 1 and tier 2) with the Reclaim list, and the Housekeeping flags.
5. **Colors, tray and drag-out.** Color extraction, the Colors screen with the collage tray, OLE drag-out, Copy paths.
6. **Background and multiple drives.** Tray icon, hidden start, raise on arrival, several drives as separate shelf sets, Start-with-Windows setting, MP4 first frames when ffmpeg exists.

## 12. Decisions taken on the canvas

- Contact-sheet picks: starred first, then evenly spaced through the shoot.
- Other drives (SD, CFexpress) appear as their own shelf sets in the Library, and in the drive list.
- Drag-out ships in version one, built on Windows OLE since Rune lacks it there.
- The name stays DriveViewer for now.

## 13. Risks

- Rune is pre-release and macOS-first. We pin a `dev` revision and upgrade on purpose. Windows bugs get filed as issues; the project does not take pull requests.
- Rune's tray API may not cover Windows. Fallback is the `tray-icon` crate.
- Rune's `ImageCache` decodes on a single worker and has no memory cap. We pre-decode and downscale in our own pool and feed it small cached JPEGs, and we drop handles for off-screen rows.
- USB read speed varies. The first-time thumbnail pass for a full 4 TB drive could take longer than the target. It runs in the background and the app is useful before it finishes.
