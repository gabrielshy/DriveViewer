//! Explorer launches. Each runs on a thread of its own, so the UI thread never waits on a
//! process spawn. `Tx::open_url` only opens http, https and mailto links, so files and folders
//! go through `explorer`.

use std::path::PathBuf;
use std::process::Command;

/// Opens `path` in Explorer: a folder opens in a window, a file in its default app.
pub fn open_folder(path: PathBuf) {
    std::thread::spawn(move || {
        let _ = Command::new("explorer").arg(&path).spawn();
    });
}

/// Opens the folder holding `path` with `path` selected (`explorer /select,<path>`).
pub fn reveal(path: PathBuf) {
    std::thread::spawn(move || {
        // `/select,` and the path go as ONE argument string. Explorer splits its own command
        // line on commas, so passing the path as a separate argument breaks paths that contain
        // a comma; kept together, the path (commas included) follows the `/select,` switch.
        let arg = format!("/select,{}", path.display());
        let _ = Command::new("explorer").arg(arg).spawn();
    });
}
