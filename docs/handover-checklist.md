# DriveViewer handover checklist

These are the checks that only a person can do. The automated checks (see "Measured on your drive" below) cover the screens, the cache, the drive watcher and a scripted drag, but not real hardware, sign-in, the tray, or other people's apps.

Each item has the steps and what a pass looks like. Tick the box when it passes; write what you saw next to it when it does not.

## First run

1. [ ] **Start the app.** Run `cargo run --release -p dv-app` (or double-click `target\release\driveviewer.exe`) with the 4 TB drive plugged in.
   Pass: a window opens with the drive's name in the left rail, and project folders appear as cards. Picture tiles fill in within seconds, not minutes. Nothing is written to the drive (the drive's light does not stay on after the first minute or two of reading).
2. [ ] **Open a project.** Click one card, for example Dance Night.
   Pass: its pictures appear almost at once. RAW and JPG both show. Videos show a frame with a small play marker.
3. [ ] **Second start is instant.** Close the app completely (tray menu, Quit) and start it again.
   Pass: pictures appear in the first moment, without a grey wait.
4. [ ] **Video frames (10-bit footage).** Open a project with 10-bit clips from the a7 IV.
   Pass: the clips show a frame. If they show nothing, check that `ffmpeg -version` works in a new terminal window.

## Plug-in behaviour

5. [ ] **Plug and unplug the SSD.** With the app open, unplug the 4 TB drive, wait for it to show as disconnected, then plug it back in.
   Pass: the drive is marked disconnected within a few seconds of unplugging and its shelves stay on screen. On plugging in, it comes back within a few seconds without restarting the app.
6. [ ] **SD card.** Plug an SD card in a card reader.
   Pass: it appears as a second drive with its own shelves (for example the DCIM folder). Unplugging it marks it disconnected.
7. [ ] **Two drives at once.** Plug in the SSD and the card together (a CFexpress card as well, if you have the reader).
   Pass: both show in the left rail and in Library, and each one's pictures load without the other stopping.

## Background and tray

8. [ ] **Turn on Start with Windows.** Settings (bottom of the left rail), switch "Start with Windows" on.
   Pass: the switch turns amber. In Task Manager, Startup apps, a DriveViewer entry is listed as Enabled.
9. [ ] **Sign out and in.** Sign out of Windows and sign in again.
   Pass: no DriveViewer window and no console window opens. A DriveViewer icon is in the tray (click the small up arrow near the clock if it is hidden).
10. [ ] **Plug a drive with no window open.** With only the tray icon showing, plug in the SSD.
    Pass: within a few seconds the DriveViewer window comes up by itself and shows the drive.
11. [ ] **Tray icon click.** Close the window with the X, then left-click the tray icon.
    Pass: closing hides the window (the app stays in the tray) and a click on the icon brings it back.
12. [ ] **Tray menu.** Right-click the tray icon.
    Pass: the menu shows Open DriveViewer, Start with Windows (with a tick mark in the text when on), and Quit. The tooltip on hover says how many drives are connected. Clicking Start with Windows flips the same setting as in Settings.
13. [ ] **Quit.** Choose Quit from the tray menu.
    Pass: the icon disappears and `driveviewer.exe` is no longer listed in Task Manager within a few seconds.
14. [ ] **Turn it off again.** Switch "Start with Windows" off, and confirm the Startup entry is gone.
    Pass: the DriveViewer entry no longer appears in Task Manager, Startup apps.

## Project and stars

15. [ ] **Star two files.** In a project, star two photos (the star button on a tile).
    Pass: they move to the front of that project's six pictures on the Library card and a starred strip appears in the project.
16. [ ] **Stars survive a restart.** Quit and start the app again, open the Starred screen.
    Pass: both photos are listed there. Unstarring them removes them again.
17. [ ] **Stars file.** Open `%LOCALAPPDATA%\DriveViewer\stars.json` in Notepad.
    Pass: it lists the starred files. (It is rewritten about a second after each change.)

## Storage

18. [ ] **Check three duplicate groups.** Open the Storage screen, the Reclaim card. Pick three groups marked "start, end and size match" and, for each, use Open on both copies.
    Pass: both copies are the same picture or clip, and play or open the same way. Write down any group where they differ; that group is a false match and is worth telling us about.
19. [ ] **Check one "not checked" group.** Open both copies of a group tagged "same name and size, not checked".
    Pass: you understand why it is not counted in "recoverable". (These may or may not be real copies.)
20. [ ] **Compare one Dump day.** In Dump days, press Compare on one day.
    Pass: it reports how many files have the same name and size in the project, how many only in the dump, and how many only in the project. The "only in the dump" number matches what you expect to still be un-sorted. This is a name and size match, not a content check.
21. [ ] **Nothing is deleted.** After all of this, check that the file counts in the folders you opened have not changed.

## Colors and collage

22. [ ] **Search by colour.** Open Colors, wait until the number of indexed photos stops growing (for the 4 TB drive this takes a few minutes), click a swatch.
    Pass: the closest photos are listed, starting with the best match, and the first row looks like the colour you picked. Gray and black swatches do not pull in brightly coloured photos.
22b. [ ] **Show more.** Press "Show more" at the bottom of the results.
    Pass: 60 more tiles appear. It stops at 120 shown, and says so.
23. [ ] **Collage tray.** Add four or five photos from different results to the collage tray (the add button on a tile).
    Pass: the tray at the bottom counts them and shows their size. "Copy paths" puts their file paths on the clipboard (paste into Notepad to check). "Clear" empties it.

## Drag-out

The app copies the file out of the drive on drop; the original is untouched. Check the original is still on the drive after each test.

24. [x] **Photoshop.** Drag a photo from DriveViewer into Photoshop. Confirmed working by you on 2026-11-12.
25. [x] **Canva (in the browser).** Drag a photo into a Canva design. Confirmed working by you on 2026-11-12.
26. [ ] **DaVinci Resolve.** Drag a video clip from a project into the Resolve media pool.
    Pass: the clip appears in the media pool and plays. Note whether a RAW photo is accepted too.
27. [ ] **Lightroom.** Drag a RAW file and a JPG into Lightroom's import window, and try "Copy paths" from the collage tray and paste where Lightroom accepts a path.
    Pass: the files are offered for import.
28. [ ] **Explorer.** Drag one photo into a folder on your laptop.
    Pass: the copy appears with the same size. (This was tested by script; do it once by hand.)
29. [ ] **Several files from the collage tray.** Add five photos to the collage tray, then drag the tray's handle into Photoshop or Explorer.
    Pass: all five arrive together.
30. [ ] **Large file feel.** Drag a photo while the app is still reading the drive (right after plugging in), and again once it has settled.
    Pass: note how long each takes. A drag into Photoshop felt slow while other work was running; the numbers below show what a drag costs on an idle app.

## Settings

31. [ ] **Cache cap.** In Settings, Thumbnail cache, pick a smaller cap (for example 1 GB if offered, otherwise 4 GB, whichever the buttons give).
    Pass: with drives unplugged that you viewed before, the usage line goes down towards the cap within a short while (only unplugged drives' previews are removed). If the drives plugged in right now use more than the cap on their own, the card says "Connected drives use X. The cap applies to drives that are unplugged." and their previews are kept. Starred photos and each project's six pictures are still shown without waiting.
32. [ ] **Clear cache keeps stars.** Press "Clear cache", wait a moment, and press it again (the second press confirms; a quick double-click does not).
    Pass: usage drops to almost nothing, thumbnails refill when you open a project, and your stars are still there.
33. [ ] **Open log folder.** Press "Open log folder".
    Pass: Explorer opens `%LOCALAPPDATA%\DriveViewer` and `log.txt` is there. Open it and look for the word "panicked"; there should be none.

## Measured on your drive

All on the 4 TB SanDisk (F:), release build unless noted, with the app reading the drive but never writing to it. These are measurements on one laptop on one day, not promises.

Re-run on the final build with F: attached on 2026-11-15, all passing: colour search 8 to 57 ms (median 11, 8 queries; palette 10 ms; 10,000-photo index in about 110 s from empty), duplicate check 135.9 s with the same 2,766 groups and 301,970,458,302 bytes, the same Compare numbers, and one drag of the same video clip from the app into Explorer (file complete 1.0 s after release, original intact).

| What | Number | Source |
|---|---|---|
| First project's pictures after clicking a card (open to first picture request) | 254 ms | project-stars.ps1 on F:, 2026-11-12 |
| Six pictures per project, whole drive, empty cache (262 files, 65 RAW, 134 photos, 63 videos) | about 27 to 38 seconds in total; the photos come first, the 63 videos are what take the time (the first video frame at 4.7 to 6 s) | M5 fix report and M6 hardening report |
| Six pictures per project, whole drive, warm cache | 189 ms for the 262 files | storage.ps1 run, 2026-11-12 |
| Drive plugged in to the drive showing in the window (scripted, mapped drive letter) | 119 to 151 ms (window hidden in the tray); 0.01 s when the window is already open | M6 task 3 (three runs) and subst-arrival.ps1 |
| Closing to the tray | hidden within 335 to 496 ms | M6 task 3 |
| Colour palette | 9 ms | M5 fix report (colors.ps1, release) |
| Colour search (one click on a swatch) | 9 to 15 ms, median 12 (8 queries, release build, partly filled index) | M5 fix report (colors.ps1) |
| Colour index, 10,000 photos | between 93 and 111 s from an empty cache | M6 hardening |
| Duplicate check, whole drive | 126.7 seconds to check 2,766 duplicate groups; 301,970,458,302 bytes (about 302 GB) recoverable; 0 groups left unchecked. It started only after the six-pictures tier finished | storage.ps1 on F:, 2026-11-12 |
| Thumbnails for the rest of the photos (background) | about 110 to 130 per second | M6 hardening |
| Compare, one Dump day | 1,267 files with the same name and size in the project (54 GB), 1,993 only in the dump, 411 only in the project | storage.ps1 |
| Drag from the app into Explorer, one 201,603,745-byte video clip | copy finished 1.1 to 1.2 s after release; 3 of 3 runs, size and tail hash matched, original intact | M5 fix report (dragout-app.ps1 on F:) |

## Not yet verified by anyone

- A physical USB SSD, SD card or CFexpress reader plugged in or pulled out. All plug-in checks so far used a Windows drive-letter mapping (`subst`), which sends the same Windows notice but is not hardware.
- Start with Windows through a real sign-out and sign-in. The checks confirmed the registry entry is written and removed, and that the app launched with the `--background` flag stays windowless.
- Clicking the tray icon and its menu items. The mapping from clicks to actions is tested in code; the clicks themselves were never scripted.
- The tray tooltip text and the icon's look at small sizes.
- DaVinci Resolve and Lightroom drops (checks 26 and 27), and dragging several files from the collage tray into any app.
- Dragging while the app is busy reading a drive. The scripted drags were run on an idle app.
- Whether 10-bit video thumbnails work on every clip format you shoot; they were checked on the clips found on the 4 TB drive.
- The duplicate check compares size plus the first and last megabyte. Nobody has compared full files for the 2,766 groups it found.
- Colour search quality on your own judgement: the tests check that near-black and gray do not match saturated photos, not that the results look right to you.
- A drive other than the 4 TB SSD: SD cards, a second SSD, an exFAT or NTFS drive with a different folder layout.
- Windows 10, or Windows 11 on another machine.
