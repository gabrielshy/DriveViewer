# DriveViewer

A Windows desktop app that shows what is on a photo or video drive the moment you plug it in. Every project folder becomes a small contact sheet, so I can see my work instead of reading file names.

![The Library screen: each project folder on the drive shown as a card with six pictures, its date, file counts and size](docs/screenshots/library.png)

*My 4 TB working drive in the Library. The photos are blurred and the project names changed for this README; everything else is the app as it runs.*

## Why I made it

I'm a photographer and videographer. My work lives on external SSDs and camera cards, in folders named by date and job, full of files called `DSC04213.ARW` and `C8503.MP4`.

That naming tells me nothing. To find a shoot I had to remember roughly when it was, open the folder in Explorer, wait for thumbnails that often never came for RAW files, and click through one folder at a time. Lightroom can show RAW files, but only after an import, and I don't want to import a whole drive just to look at it. Explorer shows video as a wall of identical icons.

A few specific things kept costing me time:

- **Finding a shoot by what it looks like.** I remember the pictures, not the date in the folder name.
- **Knowing what is on a card before I format it.** I wanted to see at a glance whether a card dump had already made it into a project folder.
- **Duplicates.** The same files end up in a "Dump" folder and again in the project folder, and a 4 TB drive fills up quietly.
- **Getting files into the editor.** Once I find the clip or photo, I want to drag it straight into DaVinci Resolve, Lightroom, Photoshop or Canva.

So the first goal was simple: plug in a drive and see everything on it, fast, without the app touching my files. The rest grew from there.

## How I use it

**1. Plug in a drive.** DriveViewer sits in the tray. When a drive or card shows up, the window opens and the drive is scanned. Each project folder appears as a card with six pictures from inside it, the shoot date, how many RAW, JPG and video files it holds, and its size. Folders are grouped the way I keep them on disk (for me: client work, gym footage, and raw card dumps).

**2. Open a project.** Clicking a card shows everything in that folder as thumbnails, RAW files and video frames included, grouped by type, with camera details for the selected file.

**3. Star the keepers.** I star the frames worth editing. Stars from every drive collect on one Starred screen, and they are also saved to a plain `stars.json` so they are readable without the app.

**4. Check storage.** The Storage screen draws the drive as a size map, matches each card dump to the project it was copied into, and lists likely duplicate files with how much space they take. It only reports. Deleting is my job, in Explorer.

**5. Search by color.** The Colors screen builds a palette from the photos on the drive. Clicking a color finds photos where it leads. I use it to pull a set that will sit well together, collect them in a tray at the bottom, and drag the set out.

**6. Drag into the editor.** Any tile, or the whole tray, drags out of the window as real files, the same as dragging from Explorer. It is always a copy, never a move.

## Rules I set for it

- **It never writes to a drive it is viewing.** No thumbnails, no sidecar files, no database on the drive. Everything the app saves lives on the laptop.
- **It never deletes or moves my files.**
- **Previews come first.** It reads the small preview already stored inside each RAW file, so it does not decode RAW data. Six pictures per folder are loaded before anything else, so the whole drive is recognisable quickly and the rest fills in behind.

## What it measured on my drive

One laptop, one 4 TB SSD over USB, one day. These are measurements, not promises.

| What | Result |
|---|---|
| Opening a project to its first thumbnails | about a quarter of a second |
| Six pictures for every project on the drive, cache already built | under a second |
| Six pictures for every project, first time ever | roughly half a minute, mostly the video frames |
| Thumbnails for the rest of the photos, in the background | about 110 to 130 per second |
| Color search after clicking a swatch | 8 to 57 ms, median 11 |
| Duplicate check of the whole drive | a bit over 2 minutes |

## Run it

```
cargo run --release -p dv-app
```

The built program is `target\release\driveviewer.exe` (run `cargo build --release -p dv-app` once to create it). You can double-click that file or pin it to the taskbar.

Requirements:

- Windows 11.
- A Rust toolchain. The version is pinned in `rust-toolchain.toml`. There is no installer yet.
- ffmpeg on the PATH if you want thumbnails for 10-bit video (for example clips from a Sony a7 IV in its 10-bit modes). Photos and RAW files do not need it.

It has been used with Sony `.ARW` RAW files, JPG, and MP4. Other cameras' RAW formats have not been tried.

## Start with Windows

Open Settings (bottom of the left rail) and switch on "Start with Windows". After that, DriveViewer starts quietly at sign-in with no window and waits in the tray (the notification area, near the clock). When you plug a drive in, the window comes up by itself. Switching it off removes the entry again. The tray menu has the same switch.

"Keep in tray" is on by default: closing the window hides it and the app keeps running. Choose Quit from the tray menu to exit completely.

## Where things are kept

Everything is in `%LOCALAPPDATA%\DriveViewer` (paste that into the Explorer address bar):

- the thumbnail cache and the small database with your stars, colours, settings and duplicate checks;
- `log.txt`, which records errors (it is replaced by a new file once it reaches 2 MB, and the old one is kept as `log.1.txt`);
- `stars.json`, a plain-text copy of your starred files, rewritten about a second after each change, so your stars are readable without the app.

Settings has a cache size limit (4 GB by default). When the cache goes over it, the least recently used thumbnails are removed first and starred files and each folder's six pictures are removed last. "Clear cache" deletes all thumbnails and colour data but keeps your stars. Deleting the whole folder is also safe; the cache is rebuilt the next time you plug a drive in, which takes longer than usual.

## It never writes to your drives

DriveViewer opens files on your drives for reading only. It does not create, rename, move or delete anything there, and it does not store its own files on them. Stars, thumbnails and settings live in the folder above. Dragging a file out of DriveViewer into another app copies it from the drive to wherever you drop it; the original stays where it was.

## What "duplicates" means here

On the Storage screen, a group of files is listed as duplicates when the files have the same size and the same first megabyte and the same last megabyte. That is a strong sign that they are copies, but it is not a full comparison: two files that differ only in the middle would be reported as the same. Open both copies (each row has an Open button) before you rely on a group.

Groups the app has not been able to check this way are listed separately as "same name and size, not checked" and are not counted in the "recoverable" total. Compare matches a Dump day against a project by file name and size only.

DriveViewer never deletes anything. It tells you where the copies are; removing them is up to you, in Explorer.

## Known limits

- No video playback inside the app. A video tile shows one frame with a small play marker. To watch a clip, open it from Explorer.
- 10-bit video thumbnails need ffmpeg on the PATH (see above).
- The Colors screen shows the 120 closest photos, then a "Show more" button adds 60 at a time, up to 240 matches. Matching finds photos by their dominant colours, so a browny photo can still miss a "brown" search if brown is not one of its main colours.
- Colour data fills in while the drive is being read. On the 4 TB drive the first 10,000 photos took between a minute and a half and two minutes, and searching works on what has been read so far.
- The tray menu cannot show a native check mark, so the Start with Windows item reads "✓ Start with Windows" when it is on.
- Dragging RAW files works, but what happens next depends on the app you drop them into. Photoshop and Canva have been tried and take drops; DaVinci Resolve and Lightroom have not been tried yet (see `docs/handover-checklist.md`).
- Duplicates are judged by size plus the first and last megabyte only (see above), and a full check of the whole file is not offered yet.
- The first time a very large drive is read, thumbnails for the rest of the photos (not just the six per folder) take several minutes to fill in.
- A real USB or SD card plug-in has only been tested through a Windows drive-letter mapping (`subst`), not with physical hardware, by the automated checks.
- No installer and no proper icon file yet; the tray icon is drawn in code.
- The thumbnail cache cap only removes previews of drives that are unplugged. Previews of drives plugged in right now are never removed, so they alone can take more than the cap; the Settings screen then says so.

## How it is built

DriveViewer is written in Rust. The interface uses [Rune](https://github.com/anomalyco/rune), a GPU UI library, pinned to one revision in `Cargo.toml`. The code is a workspace of small crates:

| Crate | Job |
|---|---|
| `dv-app` | The window, screens, state and background workers |
| `dv-scan` | Reading a drive's folders into projects, dates and file counts |
| `dv-drives` | Noticing drives being plugged in and removed |
| `dv-preview` | Embedded RAW previews, JPEG thumbnails, video frames, colors |
| `dv-cache` | The thumbnail cache and the small SQLite database on the laptop |
| `dv-dupes` | Finding likely duplicate files |
| `dv-dragout` | Dragging files out of the window into other apps |

`cargo test --workspace` runs the automated tests. The scripts in `tests/acceptance` run the built app against a drive, and `docs/handover-checklist.md` lists the checks that need a person: real hardware, the tray, and drops into other apps.

I built this with [Claude Code](https://claude.com/claude-code). The planning notes it worked from are in `docs/superpowers`.

## What is next

I also shoot photo and video at powerlifting meets, where one day can produce several thousand photos of many different lifters. I am working on a meet-day mode: copy the card with verification, stack bursts and pre-pick the sharpest frame, group photos by lifter, ask me only about the uncertain ones, and hand names and picks to Lightroom. It is not in this repository yet.

## License

MIT. See `LICENSE`. The bundled IBM Plex fonts are under the SIL Open Font License (`assets/fonts/OFL.txt`).
