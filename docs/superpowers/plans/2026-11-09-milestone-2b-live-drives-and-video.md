# DriveViewer Milestone 2b: Live Drives and Video Thumbnails Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A drive plugged in while the app is open appears within two seconds with its own shelves and starts scanning; an unplugged drive stays visible, greyed, and never crashes or poisons the cache. Video files get thumbnails like photos do.

**Architecture:** `dv-drives` gains a watcher thread that polls the volume list every two seconds and emits arrival and removal events over a channel (a pure `diff` function does the comparison). `dv-app` handles those events next to scan and preview messages: arrival creates a `DriveView` and starts a scan; removal marks the drive `Disconnected`, cancels its queued preview jobs and keeps its shelves greyed. The Library gets a header row per drive. `dv-preview` gains a `video` module: the Windows Shell thumbnail service (`IShellItemImageFactory`, the same images Explorer shows) with an `ffmpeg` fallback when it is on the PATH. Picks include videos so video folders get real tiles.

**Tech Stack:** Rust 1.99.1, Rune pinned, `windows` 0.62 crate (COM, Shell, GDI) in `dv-preview` under `cfg(windows)`, `ffmpeg` as an optional external program, `tempfile`.

## Global Constraints

- The app never writes to any drive it views. `subst` test drives point at temp directories under the system drive.
- All file IO and all Win32 Shell calls on worker threads; the UI thread never opens a file or calls COM. `poll` returns true only when state changed.
- Arrival to first shelf header: under 2.5 seconds (two-second poll plus one frame). Removal: no panic, no lost scan or preview results for other drives, no `failed` rows written for the removed drive.
- Existing interfaces from Milestones 1 and 2 stay as they are unless a task says otherwise. Element keys keep the `{serial:08X}` prefixes.
- Colors, radii, fonts unchanged. A disconnected drive's shelves draw at opacity 0.45 with the word "Disconnected" in the drive header.
- Rust edition `2024`. Pristine tests and clippy. Every commit message ends with the two attribution lines given in the session's attribution reminder.

## File structure

```
crates/dv-drives/src/
  lib.rs            + DriveEvent, diff(), watch()
crates/dv-preview/
  Cargo.toml        + windows crate (cfg windows), features
  src/lib.rs        + Kind::Video, for_file(Video)
  src/video.rs      NEW: shell_thumbnail(), ffmpeg_frame(), thumbnail()
  tests/real_drive.rs  + video test
crates/dv-scan/src/picks.rs   picks include Video
crates/dv-app/src/
  previews.rs       + Pipeline::cancel(serial)
  state.rs          + DriveMsg channel, Disconnected, arrival and removal handling
  view/library.rs   + drive header per drive, greyed shelves, waiting state
  view/rail.rs      disconnected drive card style
tests/acceptance/subst-arrival.ps1   NEW: scripted headless arrival and removal check
justfile           + accept recipe
```

---

### Task 1: dv-drives watcher with a pure diff

**Files:**
- Modify: `crates/dv-drives/src/lib.rs`

**Interfaces:**
- `pub enum DriveEvent { Arrived(Drive), Removed(u32) }` (Clone, Debug, PartialEq, Eq).
- `pub fn diff(before: &[Drive], after: &[Drive]) -> Vec<DriveEvent>`: removals first (serials in `before` not in `after`), then arrivals (serials in `after` not in `before`), each list in letter order. A drive whose letter changed but serial stayed is neither.
- `pub type Wake = std::sync::Arc<dyn Fn() + Send + Sync>;` (same shape as `dv_scan::Wake`).
- `pub fn watch(interval: std::time::Duration, initial: Vec<Drive>, tx: std::sync::mpsc::Sender<DriveEvent>, wake: Wake) -> std::thread::JoinHandle<()>`: every `interval`, calls `candidates()`, diffs against the last list, sends each event and wakes after each send; exits when `tx.send` fails (receiver dropped). Thread name `dv-drives-watch`.

- [ ] **Step 1: Write the failing tests**

Add to `crates/dv-drives/src/lib.rs` tests:

```rust
    fn drive(letter: char, serial: u32) -> Drive {
        Drive { letter, label: format!("Drive {letter}"), serial, filesystem: "exFAT".into(), total_bytes: 100, free_bytes: 50, removable: true }
    }

    #[test]
    fn diff_reports_removals_then_arrivals_by_serial() {
        let before = vec![drive('E', 1), drive('F', 2)];
        let after = vec![drive('F', 2), drive('G', 3), drive('H', 4)];
        assert_eq!(
            diff(&before, &after),
            vec![DriveEvent::Removed(1), DriveEvent::Arrived(drive('G', 3)), DriveEvent::Arrived(drive('H', 4))]
        );
    }

    #[test]
    fn diff_ignores_a_letter_change_for_the_same_serial() {
        let before = vec![drive('F', 2)];
        let after = vec![drive('G', 2)];
        assert!(diff(&before, &after).is_empty());
    }

    #[test]
    fn diff_of_identical_lists_is_empty() {
        let d = vec![drive('F', 2), drive('E', 1)];
        assert!(diff(&d, &d).is_empty());
    }

    #[test]
    fn watch_exits_when_the_receiver_is_dropped() {
        let (tx, rx) = std::sync::mpsc::channel();
        let wake: Wake = std::sync::Arc::new(|| {});
        let h = watch(std::time::Duration::from_millis(20), list(), tx, wake);
        drop(rx);
        // The thread notices on its next send attempt; with no drive changes it would never send,
        // so the loop must also check `tx` liveness each tick. Give it a few ticks.
        let start = std::time::Instant::now();
        while !h.is_finished() {
            assert!(start.elapsed() < std::time::Duration::from_secs(5), "watcher did not exit");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
```

- [ ] **Step 2: Run to verify failure**

Run: `cargo test -p dv-drives`
Expected: compile errors, no `DriveEvent`, `diff`, `watch`, `Wake`.

- [ ] **Step 3: Implement**

Add to `crates/dv-drives/src/lib.rs`:

```rust
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::thread::JoinHandle;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DriveEvent {
    Arrived(Drive),
    Removed(u32),
}

pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// Removals (by serial) first, then arrivals, each in drive-letter order.
pub fn diff(before: &[Drive], after: &[Drive]) -> Vec<DriveEvent> {
    let mut events = Vec::new();
    let mut gone: Vec<&Drive> = before.iter().filter(|b| !after.iter().any(|a| a.serial == b.serial)).collect();
    gone.sort_by_key(|d| d.letter);
    events.extend(gone.into_iter().map(|d| DriveEvent::Removed(d.serial)));
    let mut new: Vec<&Drive> = after.iter().filter(|a| !before.iter().any(|b| b.serial == a.serial)).collect();
    new.sort_by_key(|d| d.letter);
    events.extend(new.into_iter().map(|d| DriveEvent::Arrived(d.clone())));
    events
}

/// Polls the volume list every `interval` and reports changes. Exits when the receiver is gone.
pub fn watch(interval: Duration, initial: Vec<Drive>, tx: Sender<DriveEvent>, wake: Wake) -> JoinHandle<()> {
    std::thread::Builder::new()
        .name("dv-drives-watch".into())
        .spawn(move || {
            let (probe_tx, probe_rx) = std::sync::mpsc::channel::<()>();
            drop(probe_tx);
            let _ = probe_rx; // placeholder to keep the shape simple; liveness is checked below
            let mut last = initial;
            loop {
                std::thread::sleep(interval);
                // Liveness: a disconnected receiver makes any send fail. Probe cheaply by
                // sending nothing unless there is a change; detect disconnection via a
                // zero-cost check on the channel: `Sender` has no is_closed, so we keep a
                // tiny heartbeat event only when needed. Simplest correct approach: try a
                // diff; if there are no events, test the channel with `tx.send` of a
                // synthetic event is wrong (it would be observed). Instead, exit when the
                // wake closure's strong count shows the app is gone is also wrong.
                // So: check receiver liveness by cloning nothing and relying on the fact that
                // `Sender::send` returns Err only on disconnect. We therefore send events as
                // they happen and additionally exit if `tx` is disconnected, detected with
                // the standard trick of a scoped `sync_channel(0)` is overkill; use
                // `std::sync::mpsc::Sender` behaviour: a disconnected sender's `send` fails.
                let now = candidates();
                let events = diff(&last, &now);
                last = now;
                for e in events {
                    if tx.send(e).is_err() {
                        return;
                    }
                    (*wake)();
                }
                if wake_is_dead(&wake) {
                    return;
                }
            }
        })
        .expect("spawn drive watcher")
}

/// The app drops its waker when it shuts down; a watcher holding the last reference exits.
fn wake_is_dead(wake: &Wake) -> bool {
    Arc::strong_count(wake) == 1
}
```

Then simplify: delete the probe lines and the long comment block; the final body is: sleep, `candidates()`, `diff`, send each (return on `Err`), wake, then `if Arc::strong_count(&wake) == 1 { return; }`. The test passes its own `Arc` and drops `rx`; make the test also `drop(wake)` after spawning so the strong count falls to one. Update the test accordingly:

```rust
        let h = watch(std::time::Duration::from_millis(20), list(), tx, wake.clone());
        drop(rx);
        drop(wake);
```

(The real app keeps its `Waker` alive for the process lifetime, so the watcher runs until exit; on exit the process ends anyway. The liveness rule exists so tests do not leak threads.)

- [ ] **Step 4: Run to verify pass**

Run: `cargo test -p dv-drives`
Expected: all pass (the Windows-only tests included).

- [ ] **Step 5: fmt, clippy, commit**

```bash
cargo fmt -p dv-drives && cargo clippy -p dv-drives --all-targets -- -D warnings
git add crates/dv-drives
git commit -m "dv-drives: volume watcher with a pure arrival and removal diff

Co-Authored-By: Claude Fable 5.1 <noreply@anthropic.com>
Claude-Session: https://claude.ai/code/session_01WWNRHyQZoFaJXBV7cSM9TW"
```

---

### Task 2: Pipeline cancellation and drive events in state

**Files:**
- Modify: `crates/dv-app/src/previews.rs`
- Modify: `crates/dv-app/src/state.rs`

**Interfaces:**
- `Pipeline::cancel(&self, serial: u32)`: removes every queued job (both tiers) whose `serial` matches; jobs already running finish normally. Adjusts `picks_submitted` down by the number of removed Picks jobs so the tier-complete bookkeeping still balances.
- `ScanStatus` gains `Disconnected`.
- `State` gains `drx: Option<Receiver<DriveEvent>>` and `watcher: Option<JoinHandle<()>>`.
- `setup`: after the initial enumeration and scan spawns, starts `dv_drives::watch(Duration::from_secs(2), initial_list, dtx, wake.clone())`. Not started when a scene populated the drives (headless tests).
- `pub fn apply_drive(s: &mut State, e: DriveEvent) -> bool` (exposed for tests): `Arrived(d)`: if a view with that serial exists and is `Disconnected`, set it back to `Scanning`, update `drive`, start a fresh scan, and clear its old `picks` and `thumbs` entries; otherwise push a new `DriveView` and start a scan. `Removed(serial)`: mark `Disconnected`, call `pipeline.cancel(serial)`, keep `tree`, `picks`, `thumbs`. Returns true when state changed.
- `apply` ignores `ScanMsg::Done` and `Progress` for a drive that is `Disconnected` (returns false), so a partial tree from a yanked drive never replaces the last good one.
- `drain` also drains `drx`.
- `start_scan(s, serial)` extracted from `setup` so arrival reuses it (channel relay with the serial tag and wake, as today).

- [ ] **Step 1: Write the failing tests**

`previews.rs` tests:

```rust
    #[test]
    fn cancel_removes_queued_jobs_for_one_serial_only() {
        let drive = tempfile::tempdir().unwrap();
        let cache_dir = tempfile::tempdir().unwrap();
        for i in 0..4 {
            std::fs::write(drive.path().join(format!("f{i}.jpg")), jpg_bytes(200, 100)).unwrap();
        }
        let (tx, _rx) = mpsc::channel();
        let wake: Wake = Arc::new(|| {});
        let pipe = Pipeline::start(cache_dir.path().to_path_buf(), 1, tx, wake);
        pipe.pause_for_test();
        let mut a = job(drive.path(), "f0.jpg", FileKind::Photo);
        a.serial = 1;
        let mut b = job(drive.path(), "f1.jpg", FileKind::Photo);
        b.serial = 2;
        let mut c = job(drive.path(), "f2.jpg", FileKind::Photo);
        c.serial = 1;
        pipe.submit(Tier::Picks, vec![a, b]);
        pipe.submit(Tier::Rest, vec![c]);
        assert_eq!(pipe.pending(), (2, 1));
        pipe.cancel(1);
        assert_eq!(pipe.pending(), (1, 0));
        pipe.resume_for_test();
        pipe.shutdown();
    }
```

`state.rs` tests (reuse the existing helpers; `Drive` literal as in earlier tests):

```rust
    #[test]
    fn removal_marks_disconnected_keeps_the_tree_and_ignores_late_scan_results() {
        let mut s = State::default();
        fixture(&mut s);
        let serial = s.drives[0].drive.serial;
        assert!(apply_drive(&mut s, DriveEvent::Removed(serial)));
        assert_eq!(s.drives[0].status, ScanStatus::Disconnected);
        assert!(s.drives[0].tree.is_some());
        let empty = Tree { root: PathBuf::from("F:\\"), buckets: vec![], loose: Stats::default() };
        assert!(!apply(&mut s, serial, ScanMsg::Done(empty)));
        assert_eq!(s.drives[0].tree.as_ref().unwrap().buckets.len(), 2, "last good tree kept");
    }

    #[test]
    fn arrival_of_a_new_serial_adds_a_scanning_drive() {
        let mut s = State::default();
        let d = Drive { letter: 'X', label: "Card".into(), serial: 99, filesystem: "exFAT".into(), total_bytes: 10, free_bytes: 5, removable: true };
        assert!(apply_drive(&mut s, DriveEvent::Arrived(d.clone())));
        assert_eq!(s.drives.len(), 1);
        assert_eq!(s.drives[0].status, ScanStatus::Scanning);
        assert_eq!(s.drives[0].drive, d);
    }

    #[test]
    fn re_arrival_of_a_disconnected_drive_rescans_in_place() {
        let mut s = State::default();
        fixture(&mut s);
        let d = s.drives[0].drive.clone();
        apply_drive(&mut s, DriveEvent::Removed(d.serial));
        assert!(apply_drive(&mut s, DriveEvent::Arrived(d.clone())));
        assert_eq!(s.drives.len(), 1);
        assert_eq!(s.drives[0].status, ScanStatus::Scanning);
    }

    #[test]
    fn removing_an_unknown_serial_changes_nothing() {
        let mut s = State::default();
        assert!(!apply_drive(&mut s, DriveEvent::Removed(12345)));
    }
```

Note: `arrival_of_a_new_serial_adds_a_scanning_drive` starts a real scan thread on `X:\`, which does not exist; the worker sends `Failed`, which is never drained in this test. That is fine; the thread exits.

- [ ] **Step 2: Run to verify failure**

Run: `cargo test -p dv-app previews state`
Expected: compile errors for `cancel`, `apply_drive`, `Disconnected`.

- [ ] **Step 3: Implement**

`previews.rs`:

```rust
    /// Drops every queued job for `serial`. Running jobs finish; their results arrive and the
    /// state layer decides what to do with them.
    pub fn cancel(&self, serial: u32) {
        let mut q = self.shared.queues.lock().unwrap();
        let before = q.picks.len();
        q.picks.retain(|j| j.serial != serial);
        let removed_picks = before - q.picks.len();
        q.picks_submitted = q.picks_submitted.saturating_sub(removed_picks);
        q.rest.retain(|j| j.serial != serial);
        if q.picks_submitted == q.picks_done {
            q.picks_submitted = 0;
            q.picks_done = 0;
            q.picks_started = None;
        }
    }
```

`state.rs`: add `Disconnected` to `ScanStatus`; fields `drx`, `watcher`; extract `start_scan(s: &mut State, serial: u32, root: PathBuf)` from `setup` (creates the per-drive channel, relay thread with wake-after-forward, and `scan_in_background`; on spawn error sets the drive `Failed`); in `setup` after the loop:

```rust
    if let Some(wake) = s.wake_for_watcher.clone() { /* see below */ }
```

Simpler: `setup` already has `wake`; after enumerating `initial = dv_drives::candidates()` and spawning scans, do:

```rust
    let (dtx, drx) = mpsc::channel::<DriveEvent>();
    s.drx = Some(drx);
    s.watcher = Some(dv_drives::watch(Duration::from_secs(2), initial.clone(), dtx, wake.clone()));
```

`apply_drive`:

```rust
pub fn apply_drive(s: &mut State, e: DriveEvent) -> bool {
    match e {
        DriveEvent::Arrived(d) => {
            let serial = d.serial;
            let root = d.root();
            if let Some(v) = s.drives.iter_mut().find(|v| v.drive.serial == serial) {
                v.drive = d;
                v.status = ScanStatus::Scanning;
                v.progress = Progress::default();
            } else {
                s.drives.push(DriveView { drive: d, tree: None, progress: Progress::default(), status: ScanStatus::Scanning });
            }
            s.picks.retain(|(ser, _), _| *ser != serial);
            s.thumbs.retain(|(ser, _), _| *ser != serial);
            start_scan(s, serial, root);
            true
        }
        DriveEvent::Removed(serial) => {
            let Some(v) = s.drives.iter_mut().find(|v| v.drive.serial == serial) else { return false };
            v.status = ScanStatus::Disconnected;
            if let Some(p) = s.pipeline.as_ref() {
                p.cancel(serial);
            }
            true
        }
    }
}
```

In `apply`, before matching the message: `if view.status == ScanStatus::Disconnected { return false; }`. In `drain`, add a block draining `s.drx` into `apply_drive`.

- [ ] **Step 4: Run to verify pass**

Run: `cargo test -p dv-app`
Expected: all pass, including the integration tests.

- [ ] **Step 5: fmt, clippy, commit**

```bash
cargo fmt -p dv-app && cargo clippy -p dv-app --all-targets -- -D warnings
git add crates/dv-app
git commit -m "dv-app: drive arrival and removal in state; pipeline cancel per drive

Co-Authored-By: Claude Fable 5.1 <noreply@anthropic.com>
Claude-Session: https://claude.ai/code/session_01WWNRHyQZoFaJXBV7cSM9TW"
```

---

### Task 3: Library shows a header per drive, greys disconnected drives, waits for a drive

**Files:**
- Modify: `crates/dv-app/src/view/library.rs`
- Modify: `crates/dv-app/src/view/rail.rs`
- Modify: `crates/dv-app/tests/library.rs`

**Interfaces:**
- Each drive's shelves are preceded by a header row keyed `drive-head-{serial:08X}`: label (`theme::TITLE`), letter in mono, `used of total` in mono, and a status word in `theme::UI` (`Scanning`, `Disconnected`, or nothing when done). The header and its shelves sit in a `col` keyed `drive-set-{serial:08X}`; when the drive is `Disconnected` that col has `.opacity(0.45)` and the status reads "Disconnected".
- Empty Library (no drives at all) says "Waiting for a drive" with the sentence "Plug in a card or an SSD. It appears here within a couple of seconds."
- The rail's drive card for a disconnected drive shows "Disconnected" in `p.muted` where the free-space figure was.

- [ ] **Step 1: Write the failing tests**

Add to `tests/library.rs`:

```rust
#[test]
fn each_drive_has_a_header_and_a_set_key() {
    let rt = runtime();
    assert!(rt.find("drive-head-F00DCAFE").is_some());
    assert!(rt.find("drive-set-F00DCAFE").is_some());
}

#[test]
fn a_disconnected_drive_is_greyed_and_labelled() {
    let mut s = State::default();
    fixture(&mut s);
    s.drives[0].status = ScanStatus::Disconnected;
    let mut rt = Runtime::new(s, view, (1440.0, 900.0), Env::new(true, 1.0));
    rt.frame(0.0);
    assert!(text_present(&rt, "Disconnected"));
    let (_, opacity) = rt.presented("drive-set-F00DCAFE").unwrap();
    assert!(opacity < 0.6, "disconnected set is greyed, got {opacity}");
}

#[test]
fn no_drives_means_waiting_not_empty() {
    let mut rt = Runtime::new(State::default(), view, (1440.0, 900.0), Env::new(true, 1.0));
    rt.frame(0.0);
    assert!(text_present(&rt, "Waiting for a drive"));
}
```

Update the existing `an_empty_state_says_so_instead_of_drawing_nothing` test to expect "Waiting for a drive" instead of "No drives to show" (and the rail status line likewise).

- [ ] **Step 2: Run to verify failure**

Run: `cargo test -p dv-app --test library`

- [ ] **Step 3: Implement**

In `library.rs`, wrap each drive's output:

```rust
    for d in &s.drives {
        let serial = d.drive.serial;
        let status = match d.status {
            ScanStatus::Scanning => "Scanning",
            ScanStatus::Disconnected => "Disconnected",
            ScanStatus::Failed(_) => "Could not read",
            ScanStatus::Done => "",
        };
        let head = row()
            .key(format!("drive-head-{serial:08X}"))
            .items_end()
            .gap(14.0)
            .child(text(if d.drive.label.is_empty() { format!("Drive {}", d.drive.letter) } else { d.drive.label.clone() }).font(theme::TITLE).color(p.text))
            .child(text(format!("{}:", d.drive.letter)).font(theme::MONO).color(p.muted))
            .child(text(format!("{} of {}", format::bytes(d.drive.used_bytes()), format::bytes(d.drive.total_bytes))).font(theme::MONO).color(p.muted))
            .child(text(status).font(theme::UI).color(p.text2));
        let mut set = col().key(format!("drive-set-{serial:08X}")).w_full().gap(28.0).child(head);
        // ... existing per-drive body (shelves, scanning line, failure line) appended to `set` ...
        if d.status == ScanStatus::Disconnected {
            set = set.opacity(0.45);
        }
        page = page.child(set);
    }
```

The waiting state replaces the old empty state text. In `rail.rs` `drive_card`, when `d.status == ScanStatus::Disconnected` the trailing text is `"Disconnected"` in `p.muted`.

- [ ] **Step 4: Run to verify pass**

Run: `cargo test -p dv-app`

- [ ] **Step 5: Snapshot, fmt, clippy, commit**

`cargo run -p dv-app -- --snap docs/snapshots/library.png --scene fixture --size 1440x900 --theme dark`; view it; commit the PNG with the code.

```bash
cargo fmt -p dv-app && cargo clippy -p dv-app --all-targets -- -D warnings
git add crates/dv-app docs/snapshots/library.png
git commit -m "dv-app: per-drive headers, greyed disconnected drives, waiting state

Co-Authored-By: Claude Fable 5.1 <noreply@anthropic.com>
Claude-Session: https://claude.ai/code/session_01WWNRHyQZoFaJXBV7cSM9TW"
```

---

### Task 4: Video thumbnails via the Windows Shell, with an ffmpeg fallback

**Files:**
- Modify: `crates/dv-preview/Cargo.toml`
- Create: `crates/dv-preview/src/video.rs`
- Modify: `crates/dv-preview/src/lib.rs`
- Modify: `crates/dv-scan/src/picks.rs`
- Modify: `crates/dv-app/src/previews.rs` (map `FileKind::Video` to `Kind::Video`)
- Modify: `crates/dv-preview/tests/real_drive.rs`

**Interfaces:**
- `Kind` gains `Video`.
- `pub fn video::thumbnail(path: &Path, long_edge: u32) -> Result<Thumb, PreviewError>`: on Windows, first `shell_thumbnail(path, long_edge)`; if that fails and `ffmpeg` is on the PATH, `ffmpeg_frame(path, long_edge)`; else `Unsupported("video")`. Off Windows, ffmpeg only.
- `pub(crate) fn shell_thumbnail(path, px) -> Result<Thumb>` (cfg windows): `CoInitializeEx(COINIT_APARTMENTTHREADED)` once per thread (thread-local flag), `SHCreateItemFromParsingName::<IShellItemImageFactory>(wide_path, None)`, `GetImage(SIZE { cx: px, cy: px }, SIIGBF_BIGGERSIZEOK | SIIGBF_THUMBNAILONLY)`, then `GetObjectW` for the `BITMAP` dimensions and `GetDIBits` with a top-down 32-bit `BITMAPINFOHEADER` into a BGRA buffer, convert to RGB, encode via `thumb::encode_rgb(width, height, rgb) -> Thumb` (a small new helper in `thumb.rs` that `make` also uses). `DeleteObject` the HBITMAP. All in `unsafe` blocks with `// SAFETY:` comments. Thumbnails are letterboxed by the shell sometimes; crop fully black rows and columns at the edges (a helper `crop_black_borders`) so the tile fills.
- `pub(crate) fn ffmpeg_frame(path, px) -> Result<Thumb>`: `Command::new("ffmpeg").args(["-v","error","-ss","1","-i",path,"-frames:v","1","-vf",format!("scale={px}:-1:force_original_aspect_ratio=decrease"),"-f","image2pipe","-vcodec","mjpeg","-"])`, capture stdout, hand the JPEG to `thumb::make`. Hide the console window on Windows (`CREATE_NO_WINDOW` creation flag via `std::os::windows::process::CommandExt`). If ffmpeg is not found, `Unsupported("ffmpeg")`.
- `for_file(path, Kind::Video)` calls `video::thumbnail(path, THUMB_LONG_EDGE)`.
- `contact_sheet_picks` includes `FileKind::Video` alongside Photo and Raw (update its doc comment and the `videos_and_other_kinds_are_never_picked` test to `others_are_never_picked`, asserting videos ARE picked and `Other` is not).
- `previews.rs` `make_tile` maps `FileKind::Video => Kind::Video` and removes the "unsupported: video" early return; the test `videos_and_other_kinds_are_reported_unsupported_without_touching_the_cache` becomes `other_kinds_are_reported_unsupported_without_touching_the_cache` using an `Other` file (`.xml`); a video test moves to `real_drive.rs`.

`crates/dv-preview/Cargo.toml` additions:

```toml
[target.'cfg(windows)'.dependencies]
windows = { version = "0.62", features = ["Win32_Foundation", "Win32_System_Com", "Win32_UI_Shell", "Win32_UI_Shell_Common", "Win32_Graphics_Gdi"] }
```

- [ ] **Step 1: Write the failing tests**

`video.rs` unit tests:

```rust
    #[test]
    fn crop_black_borders_removes_letterbox_rows_and_columns() {
        // 6 by 4 RGB: black rows top and bottom, black column left, content elsewhere.
        let (w, h) = (6u32, 4u32);
        let mut rgb = vec![0u8; (w * h * 3) as usize];
        for y in 1..3u32 {
            for x in 1..6u32 {
                let i = ((y * w + x) * 3) as usize;
                rgb[i..i + 3].copy_from_slice(&[200, 100, 50]);
            }
        }
        let (cw, ch, out) = crop_black_borders(w, h, &rgb);
        assert_eq!((cw, ch), (5, 2));
        assert_eq!(out.len(), (5 * 2 * 3) as usize);
        assert_eq!(&out[..3], &[200, 100, 50]);
    }

    #[test]
    fn crop_black_borders_keeps_an_all_black_image() {
        let rgb = vec![0u8; 4 * 4 * 3];
        let (cw, ch, _) = crop_black_borders(4, 4, &rgb);
        assert_eq!((cw, ch), (4, 4));
    }

    #[test]
    fn ffmpeg_frame_reports_unsupported_when_the_program_is_missing() {
        // Point PATH at an empty dir so `ffmpeg` cannot be found.
        let dir = tempfile::tempdir().unwrap();
        let old = std::env::var_os("PATH");
        // SAFETY: tests in this module run serially (cargo test threads share env; mark this
        // test with a mutex if flakiness appears). Set PATH, run, restore.
        unsafe { std::env::set_var("PATH", dir.path()) };
        let r = ffmpeg_frame(Path::new("nope.mp4"), 512);
        unsafe {
            match old {
                Some(v) => std::env::set_var("PATH", v),
                None => std::env::remove_var("PATH"),
            }
        }
        assert!(matches!(r, Err(PreviewError::Unsupported(_))));
    }
```

If editing `PATH` proves flaky with parallel tests, instead make `ffmpeg_frame` take the program name as a parameter internally (`ffmpeg_frame_with("definitely-not-a-program", ..)`) and test that; keep the public `ffmpeg_frame` calling it with `"ffmpeg"`.

`tests/real_drive.rs`:

```rust
#[test]
fn real_mp4_gets_a_thumbnail() {
    let dir = Path::new("F:\\Client Work\\2026.10.24 Dance Night\\Video");
    if !dir.is_dir() {
        eprintln!("skipping: drive not present");
        return;
    }
    let mp4 = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("mp4"))).unwrap();
    let started = std::time::Instant::now();
    let t = dv_preview::for_file(&mp4, dv_preview::Kind::Video).unwrap();
    eprintln!("MP4 -> thumb in {:?} ({}x{})", started.elapsed(), t.width, t.height);
    assert!(t.width.max(t.height) >= 256, "shell or ffmpeg produced a usable frame");
    assert_eq!(&t.jpeg[..2], &[0xFF, 0xD8]);
}
```

Also a synthetic end-to-end test that runs only when ffmpeg is present: generate a 2 s test clip with `ffmpeg -f lavfi -i testsrc=size=640x360:rate=10 -t 2 <tmp>.mp4` into a temp dir, then `video::thumbnail` on it must return a thumb with width > height; skip (print) when `ffmpeg` is missing.

- [ ] **Step 2: Run to verify failure**

Run: `cargo test -p dv-preview`

- [ ] **Step 3: Implement**

Implement `video.rs` as described. Use `windows::Win32::UI::Shell::{SHCreateItemFromParsingName, IShellItemImageFactory, SIIGBF_BIGGERSIZEOK, SIIGBF_THUMBNAILONLY}`, `windows::Win32::Graphics::Gdi::{GetObjectW, GetDIBits, DeleteObject, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, BI_RGB, HBITMAP, GetDC, ReleaseDC}`, `windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED}`, `windows::core::PCWSTR`. Confirm exact names in the resolved `windows` 0.62 docs or source; adapt minimally and record changes. Thread-local `Cell<bool>` for COM init. Negative `biHeight` for top-down rows. Convert BGRA to RGB, run `crop_black_borders`, then `thumb::encode_rgb`.

`thumb::encode_rgb(width, height, rgb: Vec<u8>) -> Result<Thumb, PreviewError>`: builds an `ImageBuffer<Rgb<u8>>`, shrinks to `THUMB_LONG_EDGE` if larger, encodes JPEG at `THUMB_QUALITY`.

- [ ] **Step 4: Run to verify pass**

Run: `cargo test -p dv-preview -- --nocapture` and `cargo test -p dv-scan` and `cargo test -p dv-app`. Record the MP4 timing.

- [ ] **Step 5: fmt, clippy, commit**

```bash
cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings
git add Cargo.lock crates/dv-preview crates/dv-scan crates/dv-app
git commit -m "Video thumbnails through the Windows Shell with an ffmpeg fallback; videos join the picks

Co-Authored-By: Claude Fable 5.1 <noreply@anthropic.com>
Claude-Session: https://claude.ai/code/session_01WWNRHyQZoFaJXBV7cSM9TW"
```

---

### Task 5: Scripted acceptance: arrival and removal with a `subst` drive, video tiles on the real drive

**Files:**
- Create: `tests/acceptance/subst-arrival.ps1`
- Modify: `justfile`

**What the script does (PowerShell, run by the implementer and by `just accept`):**
1. Builds the app once (`cargo build -p dv-app`).
2. Creates a temp folder with a tiny fake drive layout: `Trip\2026.01.01 Test\a.jpg` and `b.jpg` (any JPEG bytes; copy one small JPEG from `assets` or generate with ffmpeg `-f lavfi -i color=c=red:s=64x48 -frames:v 1 x.jpg`).
3. Starts the app headless in the background: `target\debug\driveviewer.exe --snap target\accept-arrival.png --tree target\accept-arrival.json --size 1440x900 --theme dark --at 40.0 2> target\accept.err`, with `DV_TIMING=1`.
4. After 5 s: `subst Q: <tempdir>` (pick the first free letter from Q..Z). After 15 s: `subst Q: /D`.
5. Waits for the process to exit; reads `target\accept-arrival.json` and asserts (fail with a non-zero exit code): a `drive-head-*` element exists for the subst drive (match by the label text "Drive Q" or the letter text "Q:"), and that `Disconnected` text appears (the drive was removed before the snapshot at virtual second 40). Also asserts the real F: drive-head exists when F: is attached.
6. Prints the `dv:` timing lines and the elapsed wall time.

Caveat to handle: the headless virtual clock runs faster than wall time, so `--at 40.0` may finish before the removal at 15 s wall. If that happens, use `--script` with a long `mark` at `t: 60` so the headless run lasts, or choose `--at` large enough (e.g. 120) and measure; record what worked in the report. The tree JSON is Rune's `--tree` output: an array of elements with `key` and `text` fields.

Also run, after the subst check: `cargo run -p dv-app -- --snap target/accept-videos.png --size 1440x900 --theme dark --at 60.0` against the real drive, view the PNG and confirm the Gym cards (`220kg Deadlift`, `Block 5 Week 4`, `Gym Edit Footage`) show frames rather than tonal tiles; record the `picks tier complete` time (expect a few hundred ms more than 3.4 s because videos joined the picks; target still under 5 s).

`justfile`:

```make
accept:
    powershell -ExecutionPolicy Bypass -File tests/acceptance/subst-arrival.ps1
```

- [ ] **Steps:** write the script, run it until it passes, run the video snapshot, `cargo test --workspace`, clippy, fmt check, commit the script and justfile with the measured numbers in the commit body:

```bash
git add tests/acceptance/subst-arrival.ps1 justfile
git commit -m "Milestone 2b: scripted arrival and removal acceptance; video tiles verified

Arrival to header <s> s; removal shows Disconnected; picks tier with videos <ms> ms.

Co-Authored-By: Claude Fable 5.1 <noreply@anthropic.com>
Claude-Session: https://claude.ai/code/session_01WWNRHyQZoFaJXBV7cSM9TW"
```

---

## What this milestone leaves out

- `WM_DEVICECHANGE` instead of polling, hidden start, tray, raise-on-arrival (Milestone 6).
- Project screen, stars, Storage, Colors (Milestones 3 to 5).

## Self-review notes

- Spec coverage: spec 4 constraint 3 (several drives, identified by serial) and the removal case in spec 7 step 7 (shelves collapse into a greyed "last seen" state) are implemented here; spec 7 step 8 (`notify` watcher) stays in Milestone 6.
- No UI-thread IO: the watcher is a thread; Shell calls run inside preview workers.
- Type consistency: `DriveEvent::{Arrived(Drive), Removed(u32)}` in Tasks 1, 2; `ScanStatus::Disconnected` in Tasks 2, 3; `Kind::Video` in Task 4 and `previews.rs`; `drive-head-{serial:08X}` and `drive-set-{serial:08X}` in Tasks 3 and 5.
- Known risk: Shell thumbnail extraction for HEVC depends on the HEVC extension (installed on this machine); the ffmpeg fallback covers machines without it.
