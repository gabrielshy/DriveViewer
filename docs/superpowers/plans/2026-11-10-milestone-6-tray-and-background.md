# DriveViewer Milestone 6: Tray, Background Start and Device Events Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** DriveViewer lives in the tray, starts with Windows if asked, and raises its window the moment a drive is plugged in, reacting to the OS device notification rather than a poll. Closing the window keeps it running; Quit is in the tray menu. Housekeeping the spec asked for lands too: the cache size cap, a log file, the stars safety copy, a settings panel.

**Architecture:** `dv-drives` gains an event-driven watcher: a message-only window on its own thread receives `WM_DEVICECHANGE` volume arrivals and removals and runs the existing `diff`; polling stays as a slow fallback. `dv-app` gains a `Settings` record persisted in the cache's `settings` table, a Start-with-Windows registry toggle, `rune::single_instance`, a tray built with Rune's `Tray` API, a `--background` launch mode using `App::windowless().keep_running()`, raise-on-arrival through a process-wide `AppHandle`, a log file, a `stars.json` export after each star change, and cache eviction under a size cap. A small Settings view hangs off a gear in the rail.

**Tech Stack:** Rust 1.99.1, Rune pinned (`Tray`, `TraySpec`, `TrayIcon`, `TrayItem`, `TrayEvent`, `App::windowless`, `keep_running`, `AppHandle::{open, hide, quit, is_visible}`, `single_instance`), `windows-sys` (`Win32_UI_WindowsAndMessaging`, `Win32_System_SystemServices` for `DBT_*`, `Win32_System_Registry`), `rusqlite`.

## Global Constraints

- Never write to a viewed drive. The registry Run key, the log file, `stars.json` and the cache all live on the laptop.
- No file IO on the UI thread: the device window runs on its own thread; registry and settings writes go through cache ops or a thread; log writes are buffered on a thread.
- Arrival to window raised: under 500 ms with the device notification path; the poll fallback keeps the 2 s behavior when the message window cannot be created.
- Closing the window hides it (app keeps running) only when the "Keep running in the tray" setting is on (default on). Quit always quits.
- Start with Windows is opt-in; the registry value is `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\DriveViewer = "<exe path>" --background`, written only when the user turns it on, removed when turned off.
- Visual system unchanged. Keys: `nav-settings` (gear), `settings-view`, `set-autostart`, `set-tray`, `set-clear-cache`, `set-ffmpeg`.
- Rust edition `2024`. Pristine tests and clippy. Every commit message ends with the two attribution lines given in the session's attribution reminder.

## File structure

```
crates/dv-drives/src/
  lib.rs            + watch_events(): event-driven with poll fallback; DeviceNotice parsing (pure)
  device_window.rs  NEW (cfg windows): message-only window thread
crates/dv-cache/src/lib.rs   + settings get/set; evict_to(bytes); thumbs_bytes()
crates/dv-app/src/
  settings.rs       NEW: Settings { autostart, keep_in_tray, cache_cap_gb }, load/save via cache ops, registry toggle
  tray.rs           NEW: build the tray, icon bytes, menu, event routing to AppHandle
  logging.rs        NEW: log file writer thread, panic hook
  cache_ops.rs      + SaveSettings, LoadSettings, ExportStars, Evict
  state.rs          + settings, raise-on-arrival, close-to-tray decision, NoDecoder glyph state
  main.rs           --background flag, single_instance, App::windowless, tray, AppHandle global
  view/settings.rs  NEW; view/rail.rs gear; view/card.rs film-strip glyph for NoDecoder tiles
docs/handover-checklist.md   NEW: the manual checks for Francis
```

---

### Task 1: Event-driven drive watcher

**Files:** Modify `crates/dv-drives/src/lib.rs`; create `crates/dv-drives/src/device_window.rs`.

**Interfaces:**
- `pub fn watch_events(initial: Vec<Drive>, tx: Sender<DriveEvent>, wake: Wake) -> WatchHandle`: on Windows, starts a thread `dv-drives-events` that registers a window class and creates a message-only window (`HWND_MESSAGE` parent), runs `GetMessageW` loop; on `WM_DEVICECHANGE` with `wParam` `DBT_DEVICEARRIVAL` (0x8000) or `DBT_DEVICEREMOVECOMPLETE` (0x8004) and `lParam` pointing at a `DEV_BROADCAST_HDR` with `dbch_devicetype == DBT_DEVTYP_VOLUME` (2), waits 300 ms (volumes mount a moment after the notice), calls `candidates()`, diffs against the last list, sends events and wakes; the handle's `stop()` posts `WM_QUIT` to the thread. The poll watcher from Milestone 2b keeps running at a 10 s interval as a safety net when the message window exists, and at 2 s when it could not be created (log once).
- Pure: `pub fn parse_device_notice(wparam: usize, devicetype: u32) -> Option<DeviceNotice>` with `pub enum DeviceNotice { VolumeArrived, VolumeRemoved }`; tests for the four combinations.
- Tests: the pure parser; `watch_events` smoke test that starts and stops cleanly within 2 s on Windows.
- Commit `dv-drives: WM_DEVICECHANGE watcher with poll fallback`.

---

### Task 2: Settings, autostart, single instance, log file, stars export

**Files:** `crates/dv-cache/src/lib.rs` (settings + `thumbs_bytes`), `crates/dv-app/src/settings.rs`, `logging.rs`, `cache_ops.rs`, `state.rs`, `main.rs`.

**Interfaces:**
- Cache: `setting_get(&self, key) -> Option<String>`, `setting_set(&mut self, key, value)`; `thumbs_bytes(&self) -> u64` (walks the thumbs dir).
- `settings.rs`: `pub struct Settings { pub autostart: bool, pub keep_in_tray: bool, pub cache_cap_gb: u32 }` (defaults false, true, 4); `to_pairs`/`from_pairs`; `pub fn set_autostart(on: bool) -> io::Result<()>` writes or deletes the Run value with `windows-sys` registry calls (`RegCreateKeyExW`, `RegSetValueExW`, `RegDeleteValueW`), value `"<current_exe>" --background`; `pub fn autostart_registered() -> bool` reads it back. Pure helper `pub fn run_value(exe: &Path) -> String` tested.
- Cache ops: `LoadSettings` → `SettingsMsg::Loaded(Settings)`; `SaveSettings(Settings)`; `ExportStars` writes `%LOCALAPPDATA%\DriveViewer\stars.json` (`[{ "serial": 1, "path": "..." }, ...]`, pretty) after every `SetStar` (debounced 1 s inside the cache thread).
- `logging.rs`: `pub fn init(dir: &Path)`: a `dv-log` thread receiving lines over a channel and appending to `log.txt` (rotate at 2 MB to `log.1.txt`); `pub fn log(line: impl Into<String>)` used instead of bare `eprintln!` for errors in the pipeline, cache ops and drive watchers (keep `DV_TIMING` eprintln as is); a panic hook that logs the panic payload and location.
- `main.rs`: `rune::single_instance("com.driveviewer.app")` first; if it returns false, exit (the running instance is brought forward by Rune).
- Tests: settings pairs round trip; `run_value` quoting; cache settings round trip; the stars export file content after a `SetStar` (temp dir, deadline polling); log rotation unit test on a temp dir.
- Commit `Settings persisted, Start-with-Windows toggle, single instance, log file, stars export`.

---

### Task 3: Tray, background launch, raise on arrival, close to tray

**Files:** `crates/dv-app/src/tray.rs`, `main.rs`, `state.rs`, `lib.rs`.

**Interfaces:**
- `tray.rs`: `pub fn icon() -> TrayIcon` (a 32 by 32 RGBA drawn procedurally: a rounded dark square with an amber dot, no asset file), `pub fn start(handle: AppHandle<State>) -> Result<rune::Tray, TrayError>` with menu items `open` ("Open DriveViewer"), `pause` placeholder omitted, `quit` ("Quit"); events: a left click or `open` → `handle.open()`; `quit` → `handle.quit()`. Check `TrayEvent`'s exact variants in the pinned source.
- `main.rs`: parse `--background` from `std::env::args()` (Rune's own flags are parsed by the framework; pass through); build `App::new(spec)`, `.keep_running()`, `.windowless()` only in background mode, `.on_close(on_close)` where `on_close` hides when `settings.keep_in_tray`, else `tx.quit()`; stash `app.handle()` in a `static APP: OnceLock<AppHandle<State>>` (in `state.rs` as `pub fn app_handle() -> Option<&'static AppHandle<State>>`); start the tray before `run()` (keep the `Tray` alive in a `static`/`OnceLock` too).
- Raise on arrival: in `apply_drive(Arrived)` when the drive is new (not a re-arrival) and the window is hidden (`app_handle().is_some_and(|h| !h.is_visible())`), call `h.open()` from the handler (a handle call just wakes the loop; allowed from the UI thread). Spec note: the window raises on the first plug-in of a session; a re-arrival of the same serial does not steal focus.
- Headless safety: `app_handle()` is `None` in tests and headless runs; nothing panics.
- Tests: `on_close` decision logic as a pure function `close_action(settings) -> CloseAction::{Hide, Quit}`; tray icon size/length assertions; an integration test that `apply_drive(Arrived)` with no app handle returns true without panicking.
- Commit `Tray icon and menu, background launch, close to tray, raise on arrival`.

---

### Task 4: Cache cap and eviction, Settings view, video glyph

**Files:** `crates/dv-cache/src/lib.rs`, `crates/dv-app/src/cache_ops.rs`, `view/settings.rs`, `view/rail.rs`, `view/card.rs`, `view/project.rs`, `state.rs`.

**Interfaces:**
- Cache: `evict_to(&mut self, cap_bytes: u64) -> Result<u64 freed>`: while `thumbs_bytes() > cap`, delete thumb files (and their rows) for the least recently updated rows (`updated_ns` ascending) in batches of 500; never evicts rows for drives seen in the last 24 hours when a smaller set suffices (prefer drives absent longest: use `drives(serial, last_seen_ns)` table, inserted on every `Done`).
- Cache ops: `Evict { cap }` sent after each drive's Rest tier completes (state knows via `pending()` reaching zero in `poll`; send once per drive scan).
- Settings view (`settings-view`, reached from a gear `nav-settings` at the bottom of the rail): "Start with Windows" switch (`set-autostart`, drawn like the hello example's switch with the amber accent), "Keep running in the tray when the window closes" switch (`set-tray`), cache size line "Previews cached: X GB of Y GB cap" with "Clear previews" (`set-clear-cache`, sends `Evict { cap: 0 }` after a confirm text "Press again to confirm" pattern), "Video frames: ffmpeg found at <path>" or "ffmpeg not found. Videos show a film strip until it is installed" (`set-ffmpeg`), and the log file path with an "Open log" button (explorer `/select`).
- Video tiles whose preview failed with `NoDecoder` draw a film-strip glyph: two vertical rows of small squares on `tile_a` (three `el()` squares per side), so the user sees "video, no frame" rather than a blank. Extend `ThumbState::Failed` to `Failed(FailKind::{NoDecoder, Other})` with `apply_preview` mapping the error text prefix `no decoder:`; cards and Project tiles branch on it.
- Tests: `evict_to` on a temp cache with fake thumb files and rows of different `updated_ns`; settings view keys present headless; `FailKind` mapping unit test.
- Commit `Cache cap with eviction, Settings screen, film-strip glyph for undecodable videos`.

---

### Task 5: Acceptance and the handover checklist

**Files:** `tests/acceptance/background.ps1`, `docs/handover-checklist.md`, `justfile`.

- Scriptable: build; run `driveviewer.exe --background` as a real (non-headless) process for 20 s and assert via `Get-Process` that it is alive and has no visible main window (`MainWindowHandle` is 0); then `subst` a drive and assert within 3 s that `MainWindowHandle` is non-zero (the window raised); `subst /D`; stop the process; assert `log.txt` exists and contains no `panicked`. Record arrival-to-window ms.
- Unit-level: `cargo test --workspace`, clippy, fmt.
- `docs/handover-checklist.md`: the manual checks only a person can do, written for Francis: tray icon visible and its menu; close hides, tray Open restores; Quit exits; Start with Windows toggle (sign out and in, or check the Run key in Task Manager's Startup tab); plug in SD card, CFexpress and SSD together; drag a photo and the collage tray into Canva, Photoshop, Resolve and Explorer; Copy paths into Lightroom's import dialog; Escape and double-click behaviors; video tiles for 10-bit footage show frames (ffmpeg present).
- Commit with the measured numbers.

## What this milestone leaves out
- A proper icon asset and an installer (MSI); Start-with-Windows via Task Scheduler instead of the Run key; notifications/toasts.

## Self-review notes
- Spec 4 constraint 4 (launches on plug-in, tray, opt-in autostart), 6.7 (windowless/keep_running), 7 step 2 (raise), 8 (log file, stars.json, cache cap) covered.
- Hard constraints: registry and files on the laptop only; no UI-thread IO (device window thread, cache ops, log thread).
- Type consistency: `WatchHandle` reused from 2b; `Settings` in Tasks 2, 3, 4; `app_handle()` in Task 3 used by raise-on-arrival; `FailKind` in Task 4 only.
