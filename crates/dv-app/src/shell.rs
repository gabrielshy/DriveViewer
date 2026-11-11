//! Explorer launches. Each runs on a thread of its own, so the UI thread never waits on a
//! process spawn. `Tx::open_url` only opens http, https and mailto links, so files and folders
//! go through `explorer`.
//!
//! Explorer parses its own command line and splits it on commas, so the path is always passed
//! in double quotes, verbatim (`raw_arg`): Rust's own quoting only quotes an argument with a
//! space or a tab, which leaves a path like `F:\a,b` split in two. Windows paths cannot contain
//! a double quote, so wrapping is enough.

use std::path::{Path, PathBuf};
use std::process::Command;

/// The command-line argument that opens `path` itself: `"<path>"`.
pub fn open_arg(path: &Path) -> String {
    format!("\"{}\"", path.display())
}

/// The command-line argument that selects `path` in its folder: `/select,"<path>"`.
pub fn reveal_arg(path: &Path) -> String {
    format!("/select,\"{}\"", path.display())
}

fn explorer(arg: String) {
    std::thread::spawn(move || {
        let mut cmd = Command::new("explorer");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.raw_arg(arg);
        }
        #[cfg(not(windows))]
        cmd.arg(arg);
        let _ = cmd.spawn();
    });
}

/// Opens `path` in Explorer: a folder opens in a window, a file in its default app.
pub fn open_folder(path: PathBuf) {
    explorer(open_arg(&path));
}

/// Opens the folder holding `path` with `path` selected (`explorer /select,"<path>"`).
pub fn reveal(path: PathBuf) {
    explorer(reveal_arg(&path));
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOLDER: &str = "F:\\Kyra + Me\\2026.08.9 Charlotte, NC";

    #[test]
    fn a_folder_with_spaces_and_a_comma_is_quoted_whole() {
        assert_eq!(
            open_arg(Path::new(FOLDER)),
            "\"F:\\Kyra + Me\\2026.08.9 Charlotte, NC\""
        );
    }

    #[test]
    fn reveal_puts_the_quoted_path_after_select() {
        let file = Path::new(FOLDER).join("DSC01234.ARW");
        assert_eq!(
            reveal_arg(&file),
            "/select,\"F:\\Kyra + Me\\2026.08.9 Charlotte, NC\\DSC01234.ARW\""
        );
    }
}
