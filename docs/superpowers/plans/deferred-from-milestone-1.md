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

## From the Milestone 2 final review (2026-11-09)

### Milestone 3 (Project screen, stars)
- Thumbnail memory: Rune keeps CPU-side mips alive while an `Image` handle lives (about 130 KB per 192 px tile). Hold `ThumbState::Ready` only for visible rows; fetch tiles on demand from the cache for the Project grid. Rest-tier results now carry no tile for this reason.
- Cache API: `Lookup::Hit` should also return stored width and height so cards can lay out before decode; add a per-folder batch lookup (`rel_path LIKE prefix%`); hits can skip SQLite when the row is trusted.
- Cache schema: `PRAGMA user_version` is now in place (version 2). Add `drives`, `stars`, EXIF columns per spec 6.4; implement spec 8's corruption handling (rename aside, start fresh) and the size cap with eviction.
- Tile keys are `tile-{serial}-{project}-{i}`; include the bucket like the card key does.
- Star matching is case-sensitive; normalize with the cache's `path_key` rule.
- Progressive JPEGs: jpeg-decoder buffers full coefficient planes (about 6 bytes per pixel), so many concurrent progressive decodes would blow the memory target. Check `info().coding_process` and gate progressive decodes behind a small semaphore.
- Cheap missing tests: an L8 grayscale JPEG through `decode_scaled`; a pipeline run with an unwritable cache dir; the panic-recovery branch; a real CMYK fixture.
- `arw.rs`: `BufReader::seek` discards its buffer, so the "two small reads" are three; use `seek_relative` or read header and IFD together. Field type unchecked (Sony uses LONG).
- `plan_previews` clones `root` per job; `Arc<Path>` on `PreviewJob` removes about 27k allocations on the UI thread.
- Temp-file names in `dv-cache::store` are per process; add a thread-unique part and sweep `*.tmp-*` on open.
- Log noise: one "could not cache" line per file is too many when the cache dir is unwritable; rate-limit.

### Milestone 6 (background, drives come and go)
- `Pipeline::cancel(serial)` to purge queued jobs for a yanked drive; drop stale `thumbs` and `picks` entries on re-plan.
- Io errors during preview are no longer recorded as failed (fixed), so a re-plug simply retries.
- Consider a bounded channel for preview messages when the window is hidden and nothing drains.
- Rest tier order is bucket order then date; sort all Rest jobs by project date if "newest first across the drive" is wanted.
- Picks exclude videos; revisit when MP4 first frames land. Spec 8's `log.txt` for worker panics is still stderr only.

## From the Milestone 2b video review (2026-11-09)
- Sony a7 IV clips are 4K H.264 High 4:2:2 10-bit; Windows Media Foundation cannot decode them, so the Shell thumbnail path only serves 8-bit clips. Every real clip goes through ffmpeg.
- Remember per process that the Shell failed for an extension and skip straight to ffmpeg (saves about 0.6 s per clip on this drive); gate on ffmpeg being present.
- Drop the second `GetImage` call without THUMBNAILONLY (it only ever returns an icon).
- `encode_rgb` ignores the requested size; `shell_thumbnail(path, px)` should honour `px`.
- Optional: ffmpeg `-f rawvideo -pix_fmt rgb24` into `encode_rgb` to skip the MJPEG round trip.
- The real-drive MP4 test should skip rather than panic when the folder has no MP4.
- Milestone 6: when ffmpeg appears later, previously `NoDecoder` videos are simply retried on the next plan (not cached), so no migration is needed.

## From the Milestone 2b final review (2026-11-09)
- `NoDecoder` is never cached, so a machine without ffmpeg re-runs two Shell `GetImage` calls per video pick on every launch (about 0.65 s each). Middle ground: record `failed` with a `no decoder:` reason and treat such rows as misses when ffmpeg is available at startup.
- Re-plug clears `picks` and `thumbs` on `Arrived`, so shelves blank until the rescan finishes (about 120 ms warm). Clearing on the new `Done` instead would avoid the flash.
- A yank-and-replug inside one 2 s poll interval is invisible to the watcher (serial set unchanged); `WM_DEVICECHANGE` in M6 fixes it.
- Consider `COINIT_MULTITHREADED` for long-lived preview workers.
- One-time check that no `Thumbs.db` appears on a viewed drive after Shell thumbnailing (Windows writes only the central thumbcache by default).
- Spec 8's film-strip glyph for `NoDecoder` video tiles and a Settings note about ffmpeg are not done.
- The poll calls `GetVolumeInformationW` on every volume every 2 s; an external HDD may never spin down while the app runs. M6's event-driven watcher removes the poll.

## From the Milestone 3 final review (2026-11-10)
- M4: extract a single `shell` module (open, reveal with `/select,`, off-thread, comma-safe) before adding more Explorer buttons; run info reads and hashing on a bounded pool; hashing jobs must respect Disconnected and validate the serial against the root letter before reading; make `View` matches exhaustive when adding `View::Storage`; rename `close_project` to a generic go-to-Library.
- M5: turn the project `tile()` positional parameters into a struct before adding `on_drag`; drag-out uses absolute paths from the current root; Colors and Starred grids should use Rune `virtualize`.
- M6: per-timestamp local time (`SystemTimeToTzSpecificLocalTime`) since the cached offset goes stale across DST in a long tray session; bounded join of the cache-ops thread on quit so the last star is not lost; toast on star write failure; measure project open on a release build (300 ms target).
- Real-drive acceptance pending (F: not attached on 2026-11-10): run `just accept-project` and compare timings.
