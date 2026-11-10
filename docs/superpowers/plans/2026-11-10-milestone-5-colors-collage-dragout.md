# DriveViewer Milestone 5: Colors, Collage Tray and Drag-Out Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Pick a color and see every photo on every connected drive where it leads, instantly; collect photos into a tray; drag the tray or any single photo into Canva, Photoshop, Resolve or Explorer; Copy paths as a fallback.

**Architecture:** `dv-preview` gains a small OKLab k-means that turns a thumbnail into five weighted color centers. The preview pipeline computes centers whenever it produces or re-reads a thumbnail and stores them in a new `colors` table; results also travel to the UI in `PreviewMsg`, so a `ColorIndex` in state grows as previews land and is complete once the Rest tier finishes. Queries run in memory over the index (about 135k slots for 27k files, a few milliseconds). A drive palette (14 colors) is clustered on a worker when the index settles. A new `dv-dragout` crate implements an OLE drag source (`IDataObject` with `CF_HDROP`, `IDropSource`) and starts the drag from a dedicated STA thread that pumps messages; the Rune `on_drag` handler only hands it the file list once the pointer passes the drag threshold. The Colors screen and the collage tray are new views.

**Tech Stack:** Rust 1.99.1, Rune pinned (`on_drag`, `text_input`/`TextEdit`, `Tx::copy`), `windows` crate 0.62 (`Win32_System_Ole`, `Win32_System_Com`, `Win32_UI_Shell`, `Win32_System_Memory`), `rusqlite`, `tempfile`.

## Global Constraints

- The app never writes to a viewed drive; drag-out offers files as copies only (`DROPEFFECT_COPY`), never moves.
- No file IO, SQLite or COM on the UI thread: color extraction runs in preview workers; the OLE drag runs on its own STA thread; Copy paths is a clipboard write through `Tx::copy`.
- Color search over a full drive index returns in under 50 ms; the index memory stays under 10 MB for 27k files.
- Visual system unchanged. The chosen color shows only in the picker swatch and in search-result highlights; UI chrome stays amber-only.
- Keys: `nav-colors`, `colors-view`, `color-hex` (text field), `color-swatch`, `tol-{n}` (tolerance segments 1..10), `mode-main`, `mode-any`, `pal-{i}` (palette swatches), `cres-{serial:08X}-{id}` result tiles, `cadd-{serial:08X}-{id}` add-to-collage buttons, `tray`, `tray-drag`, `tray-copy`, `tray-clear`, `tray-item-{i}`.
- Rust edition `2024`. Pristine tests and clippy. Every commit message ends with the two attribution lines given in the session's attribution reminder.

## File structure

```
crates/dv-preview/src/color.rs        NEW: ColorSlot, dominant_colors(), oklab helpers
crates/dv-cache/src/lib.rs            + colors table: colors_store, colors_for_drive
crates/dv-app/src/previews.rs         + colors in PreviewMsg; workers compute and store
crates/dv-app/src/colors.rs           NEW: ColorIndex, query(), palette clustering, ColorQuery
crates/dv-app/src/collage.rs          NEW: Collage (ordered set), paths, add/remove/clear
crates/dv-dragout/                    NEW crate: DataObject (CF_HDROP), DropSource, drag_files(paths) on an STA thread
crates/dv-app/src/state.rs            + View::Colors, color index wiring, query state, collage, drag start
crates/dv-app/src/view/colors.rs      NEW: picker, palette, results, tray
crates/dv-app/src/view/mod.rs, rail.rs
crates/dv-app/examples/dragout.rs     NEW: a one-button window for manual drag verification
tests/acceptance/colors.ps1
```

---

### Task 1: Dominant colors in OKLab (pure)

**Files:** Create `crates/dv-preview/src/color.rs`; modify `lib.rs`.

**Interfaces:**
- `pub struct ColorSlot { pub l: f32, pub a: f32, pub b: f32, pub weight: f32 }` (Clone, Copy, Debug, PartialEq).
- `pub const SLOTS: usize = 5;`
- `pub fn srgb_to_oklab(r: u8, g: u8, b: u8) -> [f32; 3]` and `pub fn oklab_to_srgb([l, a, b]) -> [u8; 3]` (standard Björn Ottosson formulas; clamp).
- `pub fn dominant_colors(rgba: &[u8], width: u32, height: u32) -> [ColorSlot; SLOTS]`: subsample to at most 4,096 pixels (stride), convert to OKLab, run k-means with k = 5 for 8 iterations from seeds spread by luminance (quantiles), drop empty clusters (weight 0), sort by weight descending, weights sum to 1. Deterministic for the same input.
- `pub fn distance(a: &ColorSlot, lab: [f32; 3]) -> f32` (Euclidean in OKLab).
- Tests: a half-red half-blue image yields two slots with weights about 0.5 each and centers near red and blue; a flat gray image yields one slot of weight 1 (others 0); determinism (two runs equal); `srgb_to_oklab(255,255,255).l` about 1.0 and black about 0.0; round-trip within 2/255 for a few colors.
- Commit `dv-preview: dominant colors in OKLab`.

---

### Task 2: Colors through the pipeline and into the cache and state

**Files:** Modify `crates/dv-cache/src/lib.rs`, `crates/dv-app/src/previews.rs`, `crates/dv-app/src/state.rs`; create `crates/dv-app/src/colors.rs`.

**Interfaces:**
- Cache: table `colors (drive_serial, rel_key, size, modified_ns, slot, l, a, b, weight, PRIMARY KEY (drive_serial, rel_key, slot))`; `colors_store(&mut self, serial, rel_path, size, modified, &[ColorSlot; 5])` (replace all five), `colors_lookup(&self, serial, rel_path, size, modified) -> Option<[ColorSlot; 5]>`, `colors_for_drive(&self, serial) -> Vec<(PathBuf, [ColorSlot; 5])>` (only rows whose size and mtime still match is not checkable here; return all, the state filters by the current tree).
- Pipeline: `PreviewMsg` gains `pub colors: Option<[ColorSlot; SLOTS]>`. In `make_tile`, after a thumb is produced or a cached thumb is read, compute colors from a 64 px decode of the thumb JPEG (`decode_scaled` to 64) unless `colors_lookup` already has them, store them, and attach them to the message (for all tiers, including Rest, which otherwise carries no tile).
- `colors.rs`: `pub struct ColorIndex { entries: Vec<(u32, PathBuf, [ColorSlot; 5])> , by_key: HashMap<(u32, String), usize> }` with `insert`, `remove_drive(serial)`, `len`; `pub struct ColorQuery { pub lab: [f32; 3], pub tolerance: f32 (0.05..0.40, default 0.18), pub main_only: bool }`; `pub struct Hit { pub serial: u32, pub rel_path: PathBuf, pub score: f32 }`; `pub fn query(index: &ColorIndex, q: &ColorQuery, limit: usize) -> Vec<Hit>`: for each entry, the best slot by distance; include when `distance <= tolerance` and (`!main_only` or that slot is the entry's first slot with weight at least 0.35); score `weight / (1 + distance)`; sorted by score descending; `limit` applied.
- `pub fn palette(index: &ColorIndex, k: usize) -> Vec<[f32; 3]>`: k-means over every entry's slots weighted, k = 14, 10 iterations, deterministic seeds; returns centers sorted by luminance.
- State: `color_index: ColorIndex`, `palette: Vec<[f32;3]>`, `palette_dirty: bool`; `apply_preview` inserts colors from messages; on `Done` for a drive, `LoadColors { serial }` through cache ops returns `ColorsMsg::Loaded { serial, rows }` to seed the index from the cache for files present in the tree; a palette worker (`colors::spawn_palette(index snapshot, tx, wake)`) runs when the index grew by more than 500 entries since the last run or when the Rest tier finishes (debounced by `poll` time, at most every 10 s).
- Tests: pure `query` and `palette` on a synthetic index; cache round trip; pipeline test asserting `colors` is `Some` for a photo result; state test that a `Loaded` seeds the index only for files in the tree.
- Commit `Colors indexed from previews, cached, queried in memory`.

---

### Task 3: dv-dragout spike and crate

**Files:** Create `crates/dv-dragout/{Cargo.toml,src/lib.rs,src/data_object.rs,src/drop_source.rs}`; create `crates/dv-app/examples/dragout.rs`.

**Interfaces:**
- `pub fn drag_files(paths: Vec<PathBuf>) -> DragOutcome` where `pub enum DragOutcome { Copied, Cancelled, Failed(String) }`: spawns a thread named `dv-dragout`, which `CoInitializeEx(COINIT_APARTMENTTHREADED)`, builds an `IDataObject` offering `CF_HDROP` (a `DROPFILES` header with `fWide = 1` followed by the NUL-separated wide paths and a double NUL, in global memory via `GlobalAlloc(GMEM_MOVEABLE)`) and an `IDropSource` whose `QueryContinueDrag` cancels on Escape and drops on left-button release and whose `GiveFeedback` returns `DRAGDROP_S_USEDEFAULTCURSORS`, then calls `DoDragDrop(data, source, DROPEFFECT_COPY)` and maps the result; the calling (UI) thread does not block: `drag_files` returns immediately with `DragOutcome::Started` is wrong, so instead make the signature `pub fn drag_files(paths, on_done: impl FnOnce(DragOutcome) + Send + 'static)` and let the state receive the outcome through a channel plus wake.
- Implement the COM objects with the `windows` crate `implement` macro (`#[implement(IDataObject)]`, `#[implement(IDropSource)]`); `windows` features: `Win32_System_Com`, `Win32_System_Ole`, `Win32_System_Memory`, `Win32_System_SystemServices` (for `DROPEFFECT_*` if they live there), `Win32_UI_Shell` (for `DROPFILES`), `Win32_Foundation`, `implement`. Confirm item paths in the resolved crate source before writing code.
- Pure, testable part: `pub fn hdrop_bytes(paths: &[PathBuf]) -> Vec<u8>` building the `DROPFILES` block; tests check the header size (20 bytes), `fWide`, the offset field, the wide path encoding and the terminating double NUL.
- Manual verification harness: `cargo run -p dv-app --example dragout` opens a 400 by 200 Rune window with one element labelled "Drag me to Explorer" wired with `on_drag`: when `drag.phase` first reports movement beyond 6 pt (track the first `Phase::Move`-like phase after the press; read the `Phase` enum in the pinned source), call `drag_files(vec![a temp file created at startup])` once per press (guard with a flag reset on the end phase). Dropping on an Explorer window must copy the temp file there. This is the one behavior that cannot be verified headless; the implementer runs it and drops into Explorer, then reports exactly what happened. If the STA-thread approach fails (drag never starts, or Windows ignores the mouse capture), fall back to running `DoDragDrop` on the UI thread from a message posted to the window: obtain the HWND with `App::on_window` plus `WindowHandle::with_raw_handle`, subclass the window with `SetWindowSubclass` (`Win32_UI_Shell`, comctl32) to handle a `WM_APP + 1` message that runs the drag, and `PostMessageW` from the handler. Document which approach shipped.
- Commit `dv-dragout: OLE drag source with CF_HDROP; manual harness`.

---

### Task 4: Collage model, Colors screen, tray, drag handle

**Files:** Create `crates/dv-app/src/collage.rs`, `crates/dv-app/src/view/colors.rs`; modify `state.rs`, `view/mod.rs`, `view/rail.rs`, `view/project.rs` (per-tile "add to collage" and drag), `lib.rs`.

**Behavior (follow the canvas artboard "5 · Colors, collage tray, multiple drives"):**
- `View::Colors`; `nav-colors` item between Starred and Storage in the rail.
- `collage.rs`: `pub struct Collage { items: Vec<(u32, PathBuf)> }` with `add`, `remove`, `toggle`, `clear`, `contains`, `len`, `bytes(&State)`, `absolute_paths(&State) -> Vec<PathBuf>` (root joined with rel_path for connected drives only). Kept in `State.collage`.
- Colors screen: header "Colors" (`H1`) and the one-sentence explanation from the canvas; picker row: swatch (`color-swatch`, 56 pt, the chosen color), hex field (`color-hex`, a `text_input` bound to `State.color_hex: TextEdit`; `on_submit` and `on_edit` parse `#rrggbb` into `ColorQuery.lab` and re-run the query), tolerance as ten small segments `tol-1..10` (press sets `tolerance = n * 0.04`), mode buttons `mode-main`/`mode-any`, and "Pick from a photo" omitted this milestone; a "What your drives look like" strip of 14 `pal-{i}` swatches from `State.palette` (press sets the query color); results header "`<name>` leads in N photos" (name the color by nearest of a small named-hue table: red, orange, amber, yellow, green, teal, blue, indigo, violet, pink, brown, gray, black, white, by OKLab hue and lightness) with "Across F:, E: and G:, closest first"; results grid (columns from the measured width as in Project) of up to 60 `cres-*` tiles with an overlay add button `cadd-*` (plus glyph; amber when in the collage), filename and `bucket / project` captions; "Show all N" extends to 240; tiles request Demand previews like the Project screen.
- Tray (bottom of the Colors screen and also shown at the bottom of the Project screen when non-empty): "Collage" title, `count photos · bytes` (`MONO`), a row of up to 12 `tray-item-{i}` thumbnails (64 by 44), the drag handle `tray-drag` ("Drag into Canva, Photoshop or Resolve" with the six-dot grip glyph drawn as text "⋮⋮" or three small `el()` squares) wired with `on_drag` to start `drag_files(collage.absolute_paths())` once per press after 6 pt of travel; `tray-copy` ("Copy paths", `tx.copy` of newline-joined absolute paths); `tray-clear`; the helper sentence "Files are handed over as copies, never moved." Every result tile and every Project tile also gets `on_drag` starting a single-file drag.
- Drag outcome: `State.last_drag: Option<DragOutcome>` set through a channel drained in `drain`; the tray shows "Copied" for 2 s after a `Copied` outcome (use `tx.wake_after`).
- Tests (headless, fixture plus a synthetic color index): `nav-colors` shows `colors-view`; pressing `pal-0` runs a query and shows at least one `cres-*` when the synthetic index contains a matching file; pressing `cadd-*` adds to the collage and the tray shows `tray-item-0`; `tray-clear` empties it; `tray-copy` sets the clipboard request (assert through `rt.state` that `collage.len() > 0` and that the handler ran; clipboard content itself is not observable headless, so test `absolute_paths` as a unit test instead); hex parsing unit tests.
- Snapshot `docs/snapshots/colors.png` via a `fixture-colors` scene (fixture, synthetic index with a few entries, one tray item).
- Commit `dv-app: Colors screen, collage tray, drag handles, Copy paths`.

---

### Task 5: Acceptance on the real drive

**Files:** `tests/acceptance/colors.ps1`, `justfile`.

- Cold-index timing: with the cache wiped, run headless `--at 240` with `DV_TIMING` and record when the color index reaches the drive's photo count (add a `dv: color index <n> entries` line every 5,000 entries and at Rest completion) and the palette worker time.
- Warm run: tap `nav-colors` at t=8, tap `pal-3` at t=10, snap and `--tree` at t=14: assert `cres-*` results exist and the header text contains "leads in"; tap the first `cadd-*` at t=15 and assert `tray-item-0` exists; tap `tray-copy` (no assertion possible on clipboard headless; assert no panic). Record query time from a `dv: color query <n> hits in <ms>` line (target under 50 ms).
- Drag-out: not headless. The report states that `cargo run -p dv-app --example dragout` was run and what happened when dropping onto Explorer (this is the manual check the user will also do at handover).
- Commit with the numbers.

## What this milestone leaves out
- "Pick from a photo" (eyedropper over a tile). Named-color search by text. Saving collages.

## Self-review notes
- Spec 2 (color search, collage, drag to Canva/Photoshop/Resolve, Copy paths) and 6.6 (dv-dragout, `DROPEFFECT_COPY` only) covered; spec 6.5 (five OKLab centers, main-color threshold 0.35, drive palette k=14) matches Task 1 and 2.
- The STA-thread drag approach is a spike with a documented fallback; Task 3 must report the outcome plainly.
- Type consistency: `ColorSlot`/`SLOTS` from Task 1 in Tasks 2 and 4; `ColorQuery`/`Hit`/`query`/`palette` from Task 2 in Task 4; `drag_files(paths, on_done)` from Task 3 in Task 4; keys from Global Constraints in Tasks 4 and 5.
