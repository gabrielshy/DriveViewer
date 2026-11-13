# DriveViewer

DriveViewer is a Windows desktop app that shows what is on your photo and video drives without opening folders one by one. When you plug a drive in, every project folder appears as a small contact sheet of six pictures, and you can star favourites, see where the space went, search by colour and drag files out into other apps. It only ever reads from your drives; everything it remembers is kept on the laptop.

## Run it

```
cargo run --release -p dv-app
```

The built program is `target\release\driveviewer.exe` (run `cargo build --release -p dv-app` once to create it). You can double-click that file or pin it to the taskbar. A debug build, from `cargo build -p dv-app`, is at `target\debug\driveviewer.exe` and is slower.

Requirements:

- Windows 11.
- ffmpeg on the PATH, if you want thumbnails for 10-bit video (the clips from the a7 IV in 10-bit modes). Without it, those clips may show no frame. Photos and RAW files do not need it.
- A Rust toolchain to build it. There is no installer yet.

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
