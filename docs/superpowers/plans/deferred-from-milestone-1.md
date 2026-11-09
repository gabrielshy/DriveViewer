# Deferred from Milestone 1 (final review, 2026-11-09)

Carry these into the plan for the milestone named. None blocks Milestone 1.

## Milestone 2 (previews and cache)
- Progress cadence: emit a `Progress` when 500 files passed OR 250 ms elapsed since the last emit, so a cold 3,000-file directory does not leave the UI at "0 files so far".
- Replace the per-drive relay thread with a sink closure on `scan_in_background` (`impl Fn(ScanMsg) + Send + 'static`); the scanner then wakes after its own send. Preview workers will need the same sink shape.
- Add a cancellation flag (`Arc<AtomicBool>`) to `scan`, checked in `Walker::walk`, for incremental rescans.
- Replace the fixed 52 px placeholder tiles with real previews of known pixel size. Note: `aspect_ratio` in this Rune rev needs one resolved side; a tile that is only `grow(1.0).min_w(0.0)` inside a `w_full` row has no width at measure time and collapses.
- Compute cards per row from the content width (fixed 4 truncates names hard at the 960 px minimum window).
- `date_in_name` leniency (mixed separators, Feb 30) if dump-day folder parsing needs it.
- `format::bytes` edge rounding ("10.0 GB", "1000 MB"); a test that pins the palette hexes.
- Test the 500-file progress tick and symlink/junction skipping (a `mklink /J` fixture).

## Milestone 6 (background, tray, multiple drives)
- Move drive enumeration off the UI thread: `setup` currently calls `dv_drives::candidates()` before the first frame, and `GetVolumeInformationW` can block on a spun-down HDD. Send `DriveMsg::Listed(Vec<Drive>)` through the channel instead.
- Drive removal mid-scan: `scan` returns `Ok(partial)` when a directory becomes unreadable, so a yanked drive shows `Done` with partial counts. Use the cancellation flag and mark the drive disconnected.
- Keys now include the drive serial; multi-drive shelves can rely on that.

## Process
- Consider gating `dv-drives` and `dv-app` tests behind a feature for CI machines without a system drive or GPU.

## Milestone 2 priority requirement (from Francis, 2026-11-09)
Previews must appear very fast. "The whole point is being able to see what is in each folder."
Design consequences for the M2 plan:
- Two-tier queue. Tier 1: the six contact-sheet picks for every project folder on the drive (about 250 files for 42 folders), in shelf order, visible folders first. Tier 2: everything else, newest folder first. Tier 1 must finish before Tier 2 starts.
- Read only the embedded preview: parse the ARW TIFF header, seek to the JPEG preview (a few hundred KB), never read the full 50 MB RAW. For JPGs, read the EXIF thumbnail or decode at 1/8 scale with DCT scaling.
- Parallel extraction with a small pool (4 to 8 threads) so USB latency overlaps; measure and tune on the real drive.
- Cache on the laptop keyed by drive serial, relative path, size and mtime, so a known drive shows every preview on the first frame with zero drive reads.
- Target to measure in M2 acceptance: on a cold first plug-in of the 4 TB drive, every shelf's six picks visible within 5 seconds; on a later plug-in, within the first frame.

## Milestone 4 additions (from Francis, 2026-11-09)
- Duplicate detection: tier 1 same size and name (instant, from the tree); tier 2 same size, different name, verified by BLAKE3 of first and last 1 MiB plus size, run on the worker pool after previews, stored in the cache. Optional full hash on demand.
- Reclaim list on the Storage screen: groups by bytes recoverable, project copy vs dump copy marked, Open in Explorer per copy. The app never deletes.
- Housekeeping flags: empty folders, orphan Sony sidecar XML/THM, loose files outside projects, projects with RAW but no edits.
- Update the Storage artboard on the design canvas with a Reclaim panel when planning M4.
