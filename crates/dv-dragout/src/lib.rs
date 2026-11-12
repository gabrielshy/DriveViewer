//! Drag files out of DriveViewer into another app (Explorer, Photoshop, DaVinci Resolve, a
//! browser) with an OLE drag carrying `CF_HDROP`.
//!
//! Only `DROPEFFECT_COPY` is ever offered, so a drop target can copy the files but never move
//! them: the app must not move or delete a source file.
//!
//! Set `DV_DRAG_TRACE=1` to trace the OLE calls on stderr.
//!
//! # Threading
//!
//! `DoDragDrop` runs its own modal loop until the drop, so it runs on a dedicated thread
//! (`dv-dragout`, `OleInitialize` = STA) and the UI thread keeps drawing. That thread first
//! calls `AttachThreadInput` to join the UI thread's input queue, which owns the mouse capture
//! taken by the press. Measured with `tests/acceptance/dragout.ps1` (synthesized `SendInput`
//! press, move and release onto Explorer, Windows 11):
//!
//! - without `AttachThreadInput`, `DoDragDrop` started but never called `QueryContinueDrag`
//!   and never returned: the mouse messages stayed in the UI thread's queue;
//! - with it, the drag tracked the pointer, Explorer pulled `CF_HDROP` and copied the file,
//!   and `DoDragDrop` returned `DRAGDROP_S_DROP` with `DROPEFFECT_COPY`.
//!
//! So the brief's fallback (running the drag on the UI thread through a subclassed window
//! message) was not needed.

mod data_object;
mod drop_source;

use std::path::PathBuf;

/// How a drag ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DragOutcome {
    /// A target accepted the drop and copied the files. `skipped` files of the list handed to
    /// `drag_files` were not available (gone or unreadable) and were left out of the drag.
    Copied { skipped: usize },
    /// Escape, a drop where no target accepted, or a target that refused.
    Cancelled,
    /// The drag could not start or did not finish (no paths, no file available, an OLE error,
    /// a drag thread that ended without an outcome).
    Failed(String),
}

/// What the outcome says when the drag thread ends without reporting one (a panic, or a thread
/// that could not be spawned).
pub const NO_OUTCOME: &str = "the drag ended without an outcome";
/// What the outcome says when none of the files exists.
pub const NOT_AVAILABLE: &str = "files are not available";
/// What the outcome says when the drag thread cannot join the window's input queue.
pub const NO_ATTACH: &str = "could not attach to the window's input";

/// The drag thread's body: the files that exist and the UI thread's id, to the outcome.
type Body = Box<dyn FnOnce(&[PathBuf], u32) -> DragOutcome + Send>;

/// Owns `on_done` and calls it exactly once: with the outcome through `fire`, or with
/// `Failed(NO_OUTCOME)` from `Drop` when it is dropped unfired (the drag thread panicked and
/// unwound, or `spawn` failed and dropped the closure that held it).
struct DoneGuard(Option<Box<dyn FnOnce(DragOutcome) + Send>>);

impl DoneGuard {
    fn fire(mut self, outcome: DragOutcome) {
        if let Some(f) = self.0.take() {
            f(outcome);
        }
    }
}

impl Drop for DoneGuard {
    fn drop(&mut self) {
        if let Some(f) = self.0.take() {
            trace(NO_OUTCOME);
            f(DragOutcome::Failed(NO_OUTCOME.into()));
        }
    }
}

/// Starts an OLE drag of `paths` and returns at once; `on_done` runs exactly once with the
/// outcome, on the drag thread (or on the calling thread for an empty list or a failed spawn).
/// Call it from the UI thread while the left mouse button is held (from a drag handler's move
/// phase). The calling thread does no file IO: the drag thread checks which files exist,
/// leaves out the missing ones (counted in `Copied { skipped }`) and gives
/// `Failed(NOT_AVAILABLE)` without a drag when none is left.
pub fn drag_files(paths: Vec<PathBuf>, on_done: impl FnOnce(DragOutcome) + Send + 'static) {
    spawn_drag(paths, Box::new(on_done), Box::new(run_drag));
}

fn spawn_drag(paths: Vec<PathBuf>, on_done: Box<dyn FnOnce(DragOutcome) + Send>, body: Body) {
    let done = DoneGuard(Some(on_done));
    if paths.is_empty() {
        return done.fire(DragOutcome::Failed("no files to drag".into()));
    }
    // SAFETY: GetCurrentThreadId has no preconditions.
    let ui_thread = unsafe { windows::Win32::System::Threading::GetCurrentThreadId() };
    let spawned = std::thread::Builder::new()
        .name("dv-dragout".into())
        .spawn(move || {
            // Moved in first: a panic below unwinds through `done`, whose Drop reports it.
            let done = done;
            let outcome = drag_existing(paths, ui_thread, body);
            done.fire(outcome);
        });
    // On failure the closure, and the guard in it, is already dropped: `on_done` has run.
    if let Err(e) = spawned {
        trace(&format!("spawn failed: {e}"));
    }
}

/// Runs on the drag thread: keeps the paths that exist (made absolute), then runs `body` over
/// them; a `Copied` outcome counts the paths left out.
fn drag_existing(paths: Vec<PathBuf>, ui_thread: u32, body: Body) -> DragOutcome {
    let total = paths.len();
    let present: Vec<PathBuf> = paths
        .into_iter()
        .filter(|p| {
            let ok = p.exists();
            if !ok {
                trace(&format!("not available: {}", p.display()));
            }
            ok
        })
        .filter_map(|p| std::path::absolute(&p).ok())
        .collect();
    if present.is_empty() {
        return DragOutcome::Failed(NOT_AVAILABLE.into());
    }
    let skipped = total - present.len();
    match body(&present, ui_thread) {
        DragOutcome::Copied { .. } => DragOutcome::Copied { skipped },
        other => other,
    }
}

/// The `CF_HDROP` block: a 20-byte `DROPFILES` header (`pFiles` = 20, `pt` = 0,0, `fNC` = 0,
/// `fWide` = 1), then each path as UTF-16LE with a NUL, then one more NUL. An empty list gives
/// the header and a double NUL.
pub fn hdrop_bytes(paths: &[PathBuf]) -> Vec<u8> {
    const HEADER: u32 = 20;
    let mut out = Vec::with_capacity(HEADER as usize + 4);
    out.extend_from_slice(&HEADER.to_le_bytes()); // pFiles
    out.extend_from_slice(&0i32.to_le_bytes()); // pt.x
    out.extend_from_slice(&0i32.to_le_bytes()); // pt.y
    out.extend_from_slice(&0i32.to_le_bytes()); // fNC
    out.extend_from_slice(&1i32.to_le_bytes()); // fWide
    for path in paths {
        for unit in path.as_os_str().to_string_lossy().encode_utf16() {
            out.extend_from_slice(&unit.to_le_bytes());
        }
        out.extend_from_slice(&[0, 0]);
    }
    if paths.is_empty() {
        out.extend_from_slice(&[0, 0]);
    }
    out.extend_from_slice(&[0, 0]);
    out
}

/// Calls `OleUninitialize` on drop; made only after a successful `OleInitialize` on this thread.
struct OleGuard;

impl Drop for OleGuard {
    fn drop(&mut self) {
        // SAFETY: pairs the successful OleInitialize that made this guard, on the same thread
        // (the guard never leaves the drag thread's stack).
        unsafe { windows::Win32::System::Ole::OleUninitialize() };
    }
}

/// Detaches the drag thread's input from the UI thread's on drop; made only after a
/// successful `AttachThreadInput`.
struct AttachGuard {
    me: u32,
    ui_thread: u32,
}

impl Drop for AttachGuard {
    fn drop(&mut self) {
        // SAFETY: undoes the successful attach that made this guard, on the same pair of
        // threads; detaching has no other preconditions.
        unsafe {
            let _ = windows::Win32::System::Threading::AttachThreadInput(
                self.me,
                self.ui_thread,
                false,
            );
        }
    }
}

fn run_drag(paths: &[PathBuf], ui_thread: u32) -> DragOutcome {
    use windows::Win32::Foundation::{DRAGDROP_S_CANCEL, DRAGDROP_S_DROP};
    use windows::Win32::System::Com::IDataObject;
    use windows::Win32::System::Ole::{
        DROPEFFECT, DROPEFFECT_COPY, DoDragDrop, IDropSource, OleInitialize,
    };
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};

    // SAFETY: called once on this fresh thread; on success `_ole` uninitializes it on every
    // path out of this function, after the COM objects below are dropped.
    if let Err(e) = unsafe { OleInitialize(None) } {
        return DragOutcome::Failed(format!("OleInitialize: {e}"));
    }
    let _ole = OleGuard;
    // SAFETY: GetCurrentThreadId has no preconditions.
    let me = unsafe { GetCurrentThreadId() };
    // Share the UI thread's input queue, which holds the mouse capture of the press (see the
    // crate docs: without this DoDragDrop never sees the mouse and never returns).
    // SAFETY: both ids are live threads of this process; `_attach` detaches again on every
    // path out of this function.
    let attached = unsafe { AttachThreadInput(me, ui_thread, true) }.as_bool();
    trace(&format!(
        "drag thread {me}, ui thread {ui_thread}, attached {attached}"
    ));
    if !attached {
        return DragOutcome::Failed(NO_ATTACH.into());
    }
    let _attach = AttachGuard { me, ui_thread };
    for p in paths {
        trace(&format!("path {}", p.display()));
    }

    // Declared after the guards, so they are released before the detach and OleUninitialize.
    let data: IDataObject = data_object::DataObject::new(hdrop_bytes(paths)).into();
    let source: IDropSource = drop_source::DropSource::default().into();
    let mut effect = DROPEFFECT(0);
    // SAFETY: both COM objects live across the call; `effect` is a valid out pointer. Only
    // DROPEFFECT_COPY is offered, so a target can never move a source file.
    let hr = unsafe { DoDragDrop(&data, &source, DROPEFFECT_COPY, &mut effect) };
    trace(&format!("DoDragDrop -> {hr:?}, effect {}", effect.0));

    if hr == DRAGDROP_S_DROP && effect.contains(DROPEFFECT_COPY) {
        DragOutcome::Copied { skipped: 0 }
    } else if hr == DRAGDROP_S_DROP || hr == DRAGDROP_S_CANCEL {
        DragOutcome::Cancelled
    } else {
        DragOutcome::Failed(format!("DoDragDrop: {hr:?}"))
    }
}

/// `eprintln!` when `DV_DRAG_TRACE` is set.
pub(crate) fn trace(message: &str) {
    if std::env::var_os("DV_DRAG_TRACE").is_some() {
        eprintln!("dv-dragout: {message}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u32_at(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
    }

    fn wide(s: &str) -> Vec<u8> {
        s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect()
    }

    #[test]
    fn header_is_twenty_bytes_wide_with_files_at_twenty() {
        let b = hdrop_bytes(&[PathBuf::from(r"C:\a.jpg")]);
        assert_eq!(u32_at(&b, 0), 20, "pFiles");
        assert_eq!(u32_at(&b, 4), 0, "pt.x");
        assert_eq!(u32_at(&b, 8), 0, "pt.y");
        assert_eq!(u32_at(&b, 12), 0, "fNC");
        assert_eq!(u32_at(&b, 16), 1, "fWide");
        assert_eq!(
            std::mem::size_of::<windows::Win32::UI::Shell::DROPFILES>(),
            20
        );
    }

    #[test]
    fn paths_are_utf16_each_nul_terminated_then_one_more_nul() {
        let paths = [PathBuf::from(r"C:\a.jpg"), PathBuf::from(r"D:\b\c.ARW")];
        let b = hdrop_bytes(&paths);
        let mut want = wide(r"C:\a.jpg");
        want.extend([0, 0]);
        want.extend(wide(r"D:\b\c.ARW"));
        want.extend([0, 0, 0, 0]);
        assert_eq!(&b[20..], &want[..]);
    }

    #[test]
    fn spaces_and_commas_pass_through_unchanged() {
        let p = PathBuf::from(r"F:\Dance Night, day 2\DSC 0001.ARW");
        let b = hdrop_bytes(std::slice::from_ref(&p));
        let mut want = wide(r"F:\Dance Night, day 2\DSC 0001.ARW");
        want.extend([0, 0, 0, 0]);
        assert_eq!(&b[20..], &want[..]);
    }

    #[test]
    fn empty_list_is_header_and_double_nul() {
        let b = hdrop_bytes(&[]);
        assert_eq!(b.len(), 24);
        assert_eq!(&b[20..], &[0, 0, 0, 0]);
    }

    use std::sync::mpsc::{Receiver, channel};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    /// Every outcome `on_done` delivers within half a second of the first: exactly one is
    /// expected.
    fn outcomes(rx: &Receiver<DragOutcome>) -> Vec<DragOutcome> {
        let mut out = vec![
            rx.recv_timeout(Duration::from_secs(10))
                .expect("an outcome"),
        ];
        while let Ok(o) = rx.recv_timeout(Duration::from_millis(500)) {
            out.push(o);
        }
        out
    }

    #[test]
    fn empty_or_missing_paths_fail_once_without_a_drag() {
        let (tx, rx) = channel();
        let t = tx.clone();
        drag_files(vec![], move |o| t.send(o).unwrap());
        assert_eq!(
            outcomes(&rx),
            [DragOutcome::Failed("no files to drag".into())]
        );
        // Missing files are checked on the drag thread; none left means no drag at all.
        let dir = tempfile::tempdir().unwrap();
        drag_files(
            vec![dir.path().join("nope.jpg"), dir.path().join("gone.ARW")],
            move |o| tx.send(o).unwrap(),
        );
        assert_eq!(outcomes(&rx), [DragOutcome::Failed(NOT_AVAILABLE.into())]);
    }

    #[test]
    fn a_panicking_drag_thread_still_reports_once() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.jpg");
        std::fs::write(&file, b"x").unwrap();
        let (tx, rx) = channel();
        spawn_drag(
            vec![file],
            Box::new(move |o| tx.send(o).unwrap()),
            Box::new(|_, _| panic!("injected drag thread panic")),
        );
        assert_eq!(outcomes(&rx), [DragOutcome::Failed(NO_OUTCOME.into())]);
    }

    #[test]
    fn missing_files_are_skipped_counted_and_never_reach_the_drag() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.jpg");
        let c = dir.path().join("c.jpg");
        std::fs::write(&a, b"x").unwrap();
        std::fs::write(&c, b"y").unwrap();
        let seen: Arc<Mutex<Vec<PathBuf>>> = Arc::default();
        let s = seen.clone();
        let (tx, rx) = channel();
        spawn_drag(
            vec![a.clone(), dir.path().join("b.jpg"), c.clone()],
            Box::new(move |o| tx.send(o).unwrap()),
            Box::new(move |paths, _| {
                s.lock().unwrap().extend_from_slice(paths);
                DragOutcome::Copied { skipped: 0 }
            }),
        );
        assert_eq!(outcomes(&rx), [DragOutcome::Copied { skipped: 1 }]);
        assert_eq!(*seen.lock().unwrap(), [a, c]);
        // A cancelled or failed drag passes through unchanged.
        let (tx, rx) = channel();
        spawn_drag(
            vec![dir.path().join("a.jpg"), dir.path().join("b.jpg")],
            Box::new(move |o| tx.send(o).unwrap()),
            Box::new(|_, _| DragOutcome::Cancelled),
        );
        assert_eq!(outcomes(&rx), [DragOutcome::Cancelled]);
    }

    #[test]
    fn a_guard_dropped_unfired_reports_no_outcome_and_fired_reports_only_once() {
        let (tx, rx) = channel();
        let t = tx.clone();
        drop(DoneGuard(Some(Box::new(move |o| t.send(o).unwrap()))));
        assert_eq!(outcomes(&rx), [DragOutcome::Failed(NO_OUTCOME.into())]);
        DoneGuard(Some(Box::new(move |o| tx.send(o).unwrap()))).fire(DragOutcome::Cancelled);
        assert_eq!(outcomes(&rx), [DragOutcome::Cancelled]);
    }
}
