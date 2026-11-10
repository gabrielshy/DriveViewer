//! Video thumbnails: the Windows Shell's thumbnailer first (it uses the codecs and the
//! thumbnail cache the system already has), then a frame grabbed by ffmpeg, then give up.
//! The Shell path uses COM, so it must only run on preview worker threads, never the UI thread.

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Instant;

use crate::PreviewError;
use crate::thumb::{self, Thumb};

/// A thumbnail for the video at `path`, `long_edge` on its longer side at most. Tries the
/// Windows Shell, then ffmpeg; `Unsupported("video")` if neither is available.
pub fn thumbnail(path: &Path, long_edge: u32) -> Result<Thumb, PreviewError> {
    // A vanished file or a yanked drive is an IO error, not a verdict on the file.
    std::fs::metadata(path)?;
    let started = Instant::now();
    #[cfg(windows)]
    match shell::shell_thumbnail(path, long_edge) {
        Ok(t) => {
            log_path(path, "shell", started);
            return Ok(t);
        }
        Err(e) => {
            if timing() {
                eprintln!(
                    "dv: shell thumbnail failed for {} after {} ms: {e}",
                    path.display(),
                    started.elapsed().as_millis()
                );
            }
        }
    }
    match ffmpeg_frame(path, long_edge) {
        Ok(t) => {
            log_path(path, "ffmpeg", started);
            Ok(t)
        }
        Err(PreviewError::Unsupported(_)) => Err(PreviewError::Unsupported("video")),
        Err(e) => Err(e),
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

/// One frame about a second in, from ffmpeg on the PATH. `Unsupported("ffmpeg")` if there is
/// no ffmpeg to run.
pub(crate) fn ffmpeg_frame(path: &Path, px: u32) -> Result<Thumb, PreviewError> {
    ffmpeg_frame_with("ffmpeg", path, px)
}

pub(crate) fn ffmpeg_frame_with(
    program: &str,
    path: &Path,
    px: u32,
) -> Result<Thumb, PreviewError> {
    // A clip shorter than the seek point yields no frame, so try again from the start.
    let jpeg = match run_ffmpeg(program, path, px, Some("1"))? {
        Some(j) => j,
        None => run_ffmpeg(program, path, px, None)?
            .ok_or_else(|| PreviewError::BadJpeg("ffmpeg produced no frame".into()))?,
    };
    thumb::make(&jpeg, px)
}

/// `Ok(None)` when ffmpeg ran cleanly but wrote no frame.
fn run_ffmpeg(
    program: &str,
    path: &Path,
    px: u32,
    seek: Option<&str>,
) -> Result<Option<Vec<u8>>, PreviewError> {
    let mut cmd = Command::new(program);
    cmd.args(["-nostdin", "-v", "error"]);
    if let Some(s) = seek {
        cmd.args(["-ss", s]);
    }
    cmd.arg("-i")
        .arg(path)
        .args(["-frames:v", "1", "-vf"])
        .arg(format!(
            "scale={px}:{px}:force_original_aspect_ratio=decrease"
        ))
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
    let out = match cmd.output() {
        Ok(o) => o,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(PreviewError::Unsupported("ffmpeg"));
        }
        Err(e) => return Err(PreviewError::Io(e)),
    };
    if !out.status.success() {
        let msg = String::from_utf8_lossy(&out.stderr);
        let msg = msg.lines().next().unwrap_or("").trim();
        return Err(PreviewError::BadJpeg(format!("ffmpeg failed: {msg}")));
    }
    Ok((!out.stdout.is_empty()).then_some(out.stdout))
}

/// A pixel this dark counts as letterbox black (shell thumbnails are re-encoded, so the bars
/// are not always exactly zero).
const BLACK: u8 = 8;

/// Strips rows and columns at the edges that are entirely black, so a letterboxed thumbnail
/// fills its tile. An all-black image is returned whole.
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
            Err(PreviewError::Unsupported("COM unavailable"))
        }
    }

    fn fail(_: windows::core::Error) -> PreviewError {
        PreviewError::Unsupported("no shell thumbnail")
    }

    /// The Shell's thumbnail for `path`, at least `px` on a side when it can, letterbox
    /// cropped and encoded as a stored thumbnail.
    pub(crate) fn shell_thumbnail(path: &Path, px: u32) -> Result<Thumb, PreviewError> {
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
        let r = ffmpeg_frame_with("definitely-not-a-program-dv", Path::new("nope.mp4"), 512);
        assert!(matches!(r, Err(PreviewError::Unsupported(_))), "{r:?}");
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
