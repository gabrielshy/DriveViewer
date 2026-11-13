//! Video thumbnails: a frame grabbed by ffmpeg when it is installed, with the Windows Shell's
//! thumbnailer as the fallback (and the first choice without ffmpeg), then give up.
//! The Shell path uses COM, so it must only run on preview worker threads, never the UI thread.

use std::ffi::{OsStr, OsString};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::PreviewError;
use crate::thumb::{self, Thumb};

/// A thumbnail for the video at `path`, `long_edge` on its longer side at most.
///
/// With ffmpeg installed it goes first: Sony XAVC 10-bit 4:2:2 H.264 defeats Media
/// Foundation, so the Shell only ever returns an icon for it (about 650 ms wasted per clip),
/// while ffmpeg is the reliable path. The Shell stays as the fallback for a file ffmpeg could
/// not decode, and as the first choice on machines without ffmpeg, where a missing Shell
/// frame ends in `NoDecoder("video")`.
pub fn thumbnail(path: &Path, long_edge: u32) -> Result<Thumb, PreviewError> {
    // A vanished file or a yanked drive is an IO error, not a verdict on the file.
    std::fs::metadata(path)?;
    let started = Instant::now();
    let mut ffmpeg_err = None;
    if ffmpeg_available() {
        match ffmpeg_frame(path, long_edge) {
            Ok(t) => {
                log_path(path, "ffmpeg", started);
                return Ok(t);
            }
            // Timeouts and vanished files say nothing about the file itself.
            Err(e @ PreviewError::Io(_)) => return Err(e),
            Err(e) => ffmpeg_err = Some(e),
        }
    }
    #[cfg(windows)]
    match shell::shell_thumbnail(path, long_edge) {
        Ok(t) => {
            log_path(path, "shell", started);
            return Ok(t);
        }
        Err(e) => {
            if timing() {
                let hr = shell::last_hresult()
                    .map(|hr| format!(" (HRESULT 0x{:08X})", hr as u32))
                    .unwrap_or_default();
                eprintln!(
                    "dv: shell thumbnail failed for {} after {} ms: {e}{hr}",
                    path.display(),
                    started.elapsed().as_millis()
                );
            }
        }
    }
    if let Some(e) = ffmpeg_err {
        return Err(e);
    }
    match ffmpeg_frame(path, long_edge) {
        Ok(t) => {
            log_path(path, "ffmpeg", started);
            Ok(t)
        }
        Err(PreviewError::NoDecoder(_)) => Err(PreviewError::NoDecoder("video")),
        Err(e) => Err(e),
    }
}

/// Whether an ffmpeg was found, decided once per process.
fn ffmpeg_available() -> bool {
    ffmpeg_program().is_some()
}

/// The ffmpeg to run, resolved once per process: an `ffmpeg.exe` next to the app's own
/// executable wins, then `ffmpeg` on the PATH if `ffmpeg -version` runs; `None` without either.
fn ffmpeg_program() -> Option<&'static OsStr> {
    static PROGRAM: OnceLock<Option<OsString>> = OnceLock::new();
    PROGRAM
        .get_or_init(|| {
            let bundled = std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(|dir| dir.join("ffmpeg.exe")))
                .filter(|p| p.is_file());
            if let Some(p) = bundled {
                return Some(p.into_os_string());
            }
            path_ffmpeg_runs().then(|| OsString::from("ffmpeg"))
        })
        .as_deref()
}

/// Whether `ffmpeg -version` from the PATH runs and succeeds within five seconds.
fn path_ffmpeg_runs() -> bool {
    let mut cmd = Command::new("ffmpeg");
    cmd.arg("-version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let Ok(mut child) = cmd.spawn() else {
        return false;
    };
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if started.elapsed() < Duration::from_secs(5) => {
                std::thread::sleep(Duration::from_millis(10));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

fn timing() -> bool {
    std::env::var_os("DV_TIMING").is_some()
}

fn log_path(path: &Path, via: &str, started: Instant) {
    if timing() {
        eprintln!(
            "dv: video {} via {via} in {} ms",
            path.display(),
            started.elapsed().as_millis()
        );
    }
}

/// One frame about a second in, from the resolved ffmpeg (see `ffmpeg_program`).
/// `NoDecoder("ffmpeg")` if there is no ffmpeg to run.
pub(crate) fn ffmpeg_frame(path: &Path, px: u32) -> Result<Thumb, PreviewError> {
    let program = ffmpeg_program().unwrap_or(OsStr::new("ffmpeg"));
    ffmpeg_frame_with(program, path, px)
}

pub(crate) fn ffmpeg_frame_with(
    program: &OsStr,
    path: &Path,
    px: u32,
) -> Result<Thumb, PreviewError> {
    // A clip shorter than the seek point yields no frame, so try again from the start.
    let jpeg = match run_ffmpeg(program, path, px, Some("1"))? {
        Some(j) => j,
        None => run_ffmpeg(program, path, px, None)?
            .ok_or_else(|| PreviewError::Decode("ffmpeg produced no frame".into()))?,
    };
    thumb::make(&jpeg, px)
}

/// How long one ffmpeg run may take before it is killed. A timeout is an IO error, so it is
/// never cached as a verdict on the file.
pub(crate) const FFMPEG_TIMEOUT: Duration = Duration::from_secs(15);
/// How often a running ffmpeg is checked for exit.
const FFMPEG_POLL: Duration = Duration::from_millis(50);
/// At most this many ffmpeg processes run at once, across every preview worker.
pub const MAX_FFMPEG: usize = 4;

/// A tiny counting semaphore over the running ffmpeg processes. Callers hold no cache locks
/// while they wait on it.
static FFMPEG_RUNNING: Mutex<usize> = Mutex::new(0);
static FFMPEG_FREED: Condvar = Condvar::new();

/// One of the `MAX_FFMPEG` slots, given back on drop.
struct FfmpegSlot;

impl FfmpegSlot {
    fn acquire() -> FfmpegSlot {
        let mut n = FFMPEG_RUNNING.lock().unwrap_or_else(|e| e.into_inner());
        while *n >= MAX_FFMPEG {
            n = FFMPEG_FREED.wait(n).unwrap_or_else(|e| e.into_inner());
        }
        *n += 1;
        FfmpegSlot
    }
}

impl Drop for FfmpegSlot {
    fn drop(&mut self) {
        let mut n = FFMPEG_RUNNING.lock().unwrap_or_else(|e| e.into_inner());
        *n -= 1;
        drop(n);
        FFMPEG_FREED.notify_one();
    }
}

/// Every running decoder child process, so the app can kill them at shutdown or when their
/// drive goes away: no child outlives the app or holds a handle on an unplugged drive.
static CHILDREN: Mutex<Vec<(u64, Arc<ChildEntry>)>> = Mutex::new(Vec::new());
static NEXT_CHILD: AtomicU64 = AtomicU64::new(1);

struct ChildEntry {
    child: Mutex<Child>,
    /// The file the child reads.
    path: PathBuf,
    killed: AtomicBool,
}

impl ChildEntry {
    fn kill(&self, reap: bool) {
        self.killed.store(true, Ordering::SeqCst);
        let mut c = self.child.lock().unwrap_or_else(|e| e.into_inner());
        let _ = c.kill();
        if reap {
            let _ = c.wait();
        }
    }
}

/// A child process in the registry; dropping it kills the child if it still runs and takes
/// it out of the registry.
pub struct RegisteredChild {
    id: u64,
    entry: Arc<ChildEntry>,
}

impl RegisteredChild {
    /// Registers `child`, which reads the file at `path`.
    pub fn register(child: Child, path: &Path) -> RegisteredChild {
        let id = NEXT_CHILD.fetch_add(1, Ordering::SeqCst);
        let entry = Arc::new(ChildEntry {
            child: Mutex::new(child),
            path: path.to_path_buf(),
            killed: AtomicBool::new(false),
        });
        CHILDREN
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((id, entry.clone()));
        RegisteredChild { id, entry }
    }

    pub fn try_wait(&self) -> std::io::Result<Option<std::process::ExitStatus>> {
        self.entry
            .child
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .try_wait()
    }

    /// Kills the child and waits for it.
    pub fn kill(&self) {
        self.entry.kill(true);
    }

    /// `kill_children` or `kill_children_under` ended it.
    pub fn was_killed(&self) -> bool {
        self.entry.killed.load(Ordering::SeqCst)
    }
}

impl Drop for RegisteredChild {
    fn drop(&mut self) {
        CHILDREN
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(id, _)| *id != self.id);
        if matches!(self.try_wait(), Ok(None)) {
            self.entry.kill(true);
        }
    }
}

/// Kills every registered child and waits for each to end (app shutdown). Returns how many.
pub fn kill_children() -> usize {
    let all: Vec<Arc<ChildEntry>> = CHILDREN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|(_, e)| e.clone())
        .collect();
    for e in &all {
        e.kill(true);
    }
    all.len()
}

/// Kills the registered children reading files under `root` (a drive that went away) without
/// waiting: the worker that owns each one reaps it. Returns how many.
pub fn kill_children_under(root: &Path) -> usize {
    let hit: Vec<Arc<ChildEntry>> = CHILDREN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|(_, e)| e.path.starts_with(root))
        .map(|(_, e)| e.clone())
        .collect();
    for e in &hit {
        e.kill(false);
    }
    hit.len()
}

/// Reads a child pipe to the end on its own thread, so a full pipe never blocks the child.
fn drain<R: Read + Send + 'static>(pipe: Option<R>) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut p) = pipe {
            let _ = p.read_to_end(&mut buf);
        }
        buf
    })
}

/// `Ok(None)` when ffmpeg ran cleanly but wrote no frame.
fn run_ffmpeg(
    program: &OsStr,
    path: &Path,
    px: u32,
    seek: Option<&str>,
) -> Result<Option<Vec<u8>>, PreviewError> {
    let mut cmd = Command::new(program);
    cmd.args(["-nostdin", "-v", "error", "-threads", "2"]);
    if let Some(s) = seek {
        cmd.args(["-ss", s]);
    }
    // Decode keyframes only and stop at the keyframe before the seek point: one frame near
    // the start is all a thumbnail needs, and it skips decoding the GOP up to the exact time.
    cmd.args(["-skip_frame", "nokey", "-noaccurate_seek"]);
    cmd.arg("-i")
        .arg(path)
        .args(["-frames:v", "1", "-vf"])
        .arg(format!(
            "scale={px}:{px}:force_original_aspect_ratio=decrease"
        ))
        // Pinned so a run that decodes no keyframe ends cleanly with no output (and the
        // caller retries from the start) instead of failing to open the encoder at EOF.
        // Verified with ffmpeg 9.0.2; recheck this pin when moving to another ffmpeg.
        .args(["-pix_fmt", "yuvj420p"])
        .args(["-q:v", "3", "-f", "image2pipe", "-vcodec", "mjpeg", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let _slot = FfmpegSlot::acquire();
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return Err(PreviewError::NoDecoder("ffmpeg"));
        }
        Err(e) => return Err(PreviewError::Io(e)),
    };
    let stdout = drain(child.stdout.take());
    let stderr = drain(child.stderr.take());
    // In the registry, so shutdown and drive removal can kill it.
    let child = RegisteredChild::register(child, path);
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() >= FFMPEG_TIMEOUT => {
                child.kill();
                let _ = stdout.join();
                let _ = stderr.join();
                return Err(PreviewError::Io(std::io::Error::new(
                    ErrorKind::TimedOut,
                    "ffmpeg timed out",
                )));
            }
            Ok(None) => std::thread::sleep(FFMPEG_POLL),
            Err(e) => {
                child.kill();
                return Err(PreviewError::Io(e));
            }
        }
    };
    let out = stdout.join().unwrap_or_default();
    let err = stderr.join().unwrap_or_default();
    if child.was_killed() {
        // Stopped by shutdown or an unplugged drive: not a verdict on the file.
        return Err(PreviewError::Io(std::io::Error::new(
            ErrorKind::Interrupted,
            "ffmpeg stopped",
        )));
    }
    if !status.success() {
        // A yanked drive makes ffmpeg fail too; that is not a verdict on the file.
        std::fs::metadata(path)?;
        let msg = String::from_utf8_lossy(&err);
        let msg = msg.lines().next().unwrap_or("").trim();
        return Err(PreviewError::Decode(format!("ffmpeg failed: {msg}")));
    }
    Ok((!out.is_empty()).then_some(out))
}

/// A pixel this dark counts as letterbox black (shell thumbnails are re-encoded, so the bars
/// are not always exactly zero).
const BLACK: u8 = 8;

/// Strips rows and columns at the edges that are entirely black, so a letterboxed thumbnail
/// fills its tile. An all-black image is returned whole, and so is one whose crop would keep
/// under half its width or height (a dark frame with a bright strip is not letterboxed).
pub(crate) fn crop_black_borders(w: u32, h: u32, rgb: &[u8]) -> (u32, u32, Vec<u8>) {
    let (wu, hu) = (w as usize, h as usize);
    let dark = |x: usize, y: usize| {
        let i = (y * wu + x) * 3;
        rgb[i..i + 3].iter().all(|&c| c <= BLACK)
    };
    let row_black = |y: usize| (0..wu).all(|x| dark(x, y));
    let Some(top) = (0..hu).find(|&y| !row_black(y)) else {
        return (w, h, rgb.to_vec());
    };
    let bottom = (0..hu).rev().find(|&y| !row_black(y)).unwrap_or(top);
    let col_black = |x: usize| (top..=bottom).all(|y| dark(x, y));
    let left = (0..wu).find(|&x| !col_black(x)).unwrap_or(0);
    let right = (0..wu).rev().find(|&x| !col_black(x)).unwrap_or(left);
    let (cw, ch) = (right - left + 1, bottom - top + 1);
    if cw * 2 < wu || ch * 2 < hu {
        return (w, h, rgb.to_vec());
    }
    let mut out = Vec::with_capacity(cw * ch * 3);
    for y in top..=bottom {
        let start = (y * wu + left) * 3;
        out.extend_from_slice(&rgb[start..start + cw * 3]);
    }
    (cw as u32, ch as u32, out)
}

#[cfg(windows)]
mod shell {
    use std::cell::Cell;
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, SIZE};
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC,
        GetDIBits, GetObjectW, HBITMAP, ReleaseDC,
    };
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
    use windows::Win32::UI::Shell::{
        IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF, SIIGBF_BIGGERSIZEOK,
        SIIGBF_THUMBNAILONLY,
    };
    use windows::core::PCWSTR;

    use super::crop_black_borders;
    use crate::PreviewError;
    use crate::thumb::{self, Thumb};

    /// Anything smaller than this on its longer side is an icon, not a frame.
    const MIN_FRAME: u32 = 64;
    /// Refuse absurd bitmaps rather than allocate for them.
    const MAX_SIDE: u32 = 8192;

    thread_local! {
        static COM_READY: Cell<bool> = const { Cell::new(false) };
        /// The HRESULT of this thread's last failed Shell call, for the `DV_TIMING` log.
        static LAST_HRESULT: Cell<Option<i32>> = const { Cell::new(None) };
    }

    /// The HRESULT behind this thread's last `shell_thumbnail` failure, if a COM call failed.
    pub(crate) fn last_hresult() -> Option<i32> {
        LAST_HRESULT.get()
    }

    /// Joins this thread to a single-threaded apartment, once. Preview workers live for the
    /// whole process, so COM is never uninitialized.
    fn ensure_com() -> Result<(), PreviewError> {
        if COM_READY.get() {
            return Ok(());
        }
        // SAFETY: the reserved pointer must be null (None). Called only from a preview worker
        // (or test) thread, which then stays in this apartment for its lifetime.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        // S_FALSE (already initialized) counts as ok; RPC_E_CHANGED_MODE means the thread
        // already has a different apartment, which the Shell call still works under.
        if hr.is_ok() || hr == RPC_E_CHANGED_MODE {
            COM_READY.set(true);
            Ok(())
        } else {
            LAST_HRESULT.set(Some(hr.0));
            Err(PreviewError::Unsupported("COM unavailable"))
        }
    }

    fn fail(e: windows::core::Error) -> PreviewError {
        LAST_HRESULT.set(Some(e.code().0));
        PreviewError::Unsupported("no shell thumbnail")
    }

    /// The Shell's thumbnail for `path`, at least `px` on a side when it can, letterbox
    /// cropped and encoded as a stored thumbnail.
    pub(crate) fn shell_thumbnail(path: &Path, px: u32) -> Result<Thumb, PreviewError> {
        LAST_HRESULT.set(None);
        ensure_com()?;
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: `wide` is a NUL-terminated UTF-16 path that outlives the call; no bind
        // context is passed.
        let factory: IShellItemImageFactory =
            unsafe { SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None) }.map_err(fail)?;
        let side = px.min(MAX_SIDE) as i32;
        let size = SIZE { cx: side, cy: side };
        let (w, h, bgra) = match grab(&factory, size, SIIGBF_BIGGERSIZEOK | SIIGBF_THUMBNAILONLY) {
            Ok(b) => b,
            Err(_) => {
                // Without THUMBNAILONLY the Shell may hand back the file type's icon instead.
                let b = grab(&factory, size, SIIGBF_BIGGERSIZEOK)?;
                if has_transparency(&b.2) {
                    return Err(PreviewError::Unsupported("shell returned an icon"));
                }
                b
            }
        };
        if w.max(h) < MIN_FRAME {
            return Err(PreviewError::Unsupported("shell returned an icon"));
        }
        let rgb: Vec<u8> = bgra
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|p| [p[2], p[1], p[0]])
            .collect();
        let (cw, ch, rgb) = crop_black_borders(w, h, &rgb);
        thumb::encode_rgb(cw, ch, rgb)
    }

    /// Icons carry an alpha mask (some pixels clear, some opaque); video frames do not.
    fn has_transparency(bgra: &[u8]) -> bool {
        let mut alpha = bgra.as_chunks::<4>().0.iter().map(|p| p[3]);
        let Some(first) = alpha.next() else {
            return false;
        };
        alpha.any(|a| a != first)
    }

    /// One `GetImage` call, read out as top-down BGRA. The HBITMAP is always deleted.
    fn grab(
        factory: &IShellItemImageFactory,
        size: SIZE,
        flags: SIIGBF,
    ) -> Result<(u32, u32, Vec<u8>), PreviewError> {
        // SAFETY: `factory` is a live interface created on this thread's apartment; on
        // success the returned HBITMAP is ours to free.
        let hbm = unsafe { factory.GetImage(size, flags) }.map_err(fail)?;
        let out = read_bitmap(hbm);
        // SAFETY: we own `hbm`, it is not selected into any DC, and it is not used again.
        let _ = unsafe { DeleteObject(hbm.into()) };
        out
    }

    fn read_bitmap(hbm: HBITMAP) -> Result<(u32, u32, Vec<u8>), PreviewError> {
        let bad = || PreviewError::Unsupported("unreadable shell bitmap");
        let mut bm = BITMAP::default();
        // SAFETY: `bm` is a writable BITMAP and the size passed is exactly its size.
        let n = unsafe {
            GetObjectW(
                hbm.into(),
                std::mem::size_of::<BITMAP>() as i32,
                Some((&mut bm as *mut BITMAP).cast::<c_void>()),
            )
        };
        if n == 0 || bm.bmWidth <= 0 || bm.bmHeight == 0 {
            return Err(bad());
        }
        let (w, h) = (bm.bmWidth as u32, bm.bmHeight.unsigned_abs());
        if w > MAX_SIDE || h > MAX_SIDE {
            return Err(bad());
        }
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32), // negative: top-down rows
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut buf = vec![0u8; (w * h * 4) as usize];
        // SAFETY: borrows the screen DC; released below on every path that got one.
        let hdc = unsafe { GetDC(None) };
        if hdc.is_invalid() {
            return Err(bad());
        }
        // SAFETY: `buf` holds exactly `h` rows of `w` 32-bit pixels, as `info` describes;
        // `hbm` is a valid bitmap not selected into any DC; `info` is writable.
        let lines = unsafe {
            GetDIBits(
                hdc,
                hbm,
                0,
                h,
                Some(buf.as_mut_ptr().cast::<c_void>()),
                &mut info,
                DIB_RGB_COLORS,
            )
        };
        // SAFETY: `hdc` came from `GetDC(None)` above and is released exactly once.
        unsafe { ReleaseDC(None, hdc) };
        if lines != h as i32 {
            return Err(bad());
        }
        Ok((w, h, buf))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A child that runs about 30 s unless killed.
    #[cfg(windows)]
    fn long_child() -> Child {
        Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    }

    #[cfg(windows)]
    fn ends_within(c: &RegisteredChild, within: Duration) -> bool {
        let deadline = Instant::now() + within;
        while Instant::now() < deadline {
            if matches!(c.try_wait(), Ok(Some(_))) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    #[cfg(windows)]
    #[test]
    fn children_under_a_removed_drive_are_killed_and_others_kept() {
        let gone = Path::new(r"Q:\dv-test-gone");
        let kept_root = Path::new(r"Q:\dv-test-kept");
        let a = RegisteredChild::register(long_child(), &gone.join("a.mp4"));
        let b = RegisteredChild::register(long_child(), &kept_root.join("b.mp4"));
        assert_eq!(kill_children_under(gone), 1);
        assert!(ends_within(&a, Duration::from_secs(5)));
        assert!(a.was_killed() && !b.was_killed());
        assert!(
            matches!(b.try_wait(), Ok(None)),
            "the other drive's child runs on"
        );
        // Dropping a registered child that still runs kills it.
        drop(b);
        assert_eq!(
            kill_children_under(kept_root),
            0,
            "dropped from the registry"
        );
    }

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
    fn crop_black_borders_keeps_a_dark_frame_with_one_bright_row() {
        let (w, h) = (8u32, 8u32);
        let mut rgb = vec![0u8; (w * h * 3) as usize];
        let row = 3usize;
        for x in 0..w as usize {
            let i = (row * w as usize + x) * 3;
            rgb[i..i + 3].copy_from_slice(&[255, 255, 255]);
        }
        let (cw, ch, out) = crop_black_borders(w, h, &rgb);
        assert_eq!((cw, ch), (8, 8));
        assert_eq!(out, rgb);
    }

    #[test]
    fn ffmpeg_frame_reports_no_decoder_when_the_program_is_missing() {
        let r = ffmpeg_frame_with(
            OsStr::new("definitely-not-a-program-dv"),
            Path::new("nope.mp4"),
            512,
        );
        assert!(matches!(r, Err(PreviewError::NoDecoder("ffmpeg"))), "{r:?}");
    }

    #[test]
    fn thumbnail_of_a_nonexistent_mp4_is_an_io_error() {
        let dir = tempfile::tempdir().unwrap();
        let r = thumbnail(&dir.path().join("gone.mp4"), 512);
        assert!(matches!(r, Err(PreviewError::Io(_))), "{r:?}");
    }

    #[test]
    fn ffmpeg_failing_on_a_present_file_is_a_decode_error() {
        let dir = tempfile::tempdir().unwrap();
        let junk = dir.path().join("junk.mp4");
        std::fs::write(&junk, b"not a video at all").unwrap();
        match ffmpeg_frame(&junk, 512) {
            Err(PreviewError::NoDecoder(_)) => eprintln!("skipping: ffmpeg not available"),
            r => assert!(matches!(r, Err(PreviewError::Decode(_))), "{r:?}"),
        }
    }

    #[test]
    fn ffmpeg_failing_on_a_vanished_file_is_an_io_error() {
        let dir = tempfile::tempdir().unwrap();
        let gone = dir.path().join("gone.mp4");
        match run_ffmpeg(OsStr::new("ffmpeg"), &gone, 512, None) {
            Err(PreviewError::NoDecoder(_)) => eprintln!("skipping: ffmpeg not available"),
            r => assert!(matches!(r, Err(PreviewError::Io(_))), "{r:?}"),
        }
    }

    #[test]
    fn a_synthetic_clip_gets_a_landscape_thumbnail() {
        let dir = tempfile::tempdir().unwrap();
        let clip = dir.path().join("test clip.mp4");
        let made = std::process::Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc=size=640x360:rate=10",
            ])
            .args(["-t", "2", "-pix_fmt", "yuv420p"])
            .arg(&clip)
            .status();
        if !made.is_ok_and(|s| s.success()) {
            eprintln!("skipping: ffmpeg not available");
            return;
        }
        let t = thumbnail(&clip, crate::THUMB_LONG_EDGE).unwrap();
        assert!(t.width > t.height, "{}x{}", t.width, t.height);
        assert_eq!(&t.jpeg[..2], &[0xFF, 0xD8]);
    }

    #[test]
    fn ffmpeg_frame_alone_reads_a_synthetic_clip() {
        let dir = tempfile::tempdir().unwrap();
        let clip = dir.path().join("clip.mp4");
        let made = std::process::Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc=size=640x360:rate=10",
            ])
            .args(["-t", "2", "-pix_fmt", "yuv420p"])
            .arg(&clip)
            .status();
        if !made.is_ok_and(|s| s.success()) {
            eprintln!("skipping: ffmpeg not available");
            return;
        }
        let t = ffmpeg_frame(&clip, 512).unwrap();
        assert_eq!((t.width, t.height), (512, 288));
    }
}
