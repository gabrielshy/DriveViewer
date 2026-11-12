//! The Starred screen: every starred file on the connected drives, captioned with its
//! bucket and project.

use rune::{El, col, row, text};

use crate::format;
use crate::state::State;
use crate::theme::{self, palette};

use super::project::{TileAt, TileSpec, columns, grid, tile};

/// Lists stars in drive-tree order (bucket, project, file), not in the order they were
/// starred: the state keeps no star timestamps. Star-time order is deferred. Reads the
/// resolved `starred_files`, so a frame never walks a drive tree.
pub fn starred(s: &State) -> El {
    let p = palette();
    let mut tiles = Vec::new();
    for e in s.visible_starred() {
        let Some(root) = s
            .drives
            .iter()
            .find(|d| d.drive.serial == e.serial)
            .and_then(|d| d.tree.as_ref())
            .map(|t| t.root.as_path())
        else {
            continue;
        };
        let at = TileAt {
            serial: e.serial,
            root,
            project_rel: &e.project_rel,
        };
        let caption = format!("{} / {}", e.bucket, e.project_name);
        tiles.push(tile(
            s,
            &TileSpec {
                caption: Some(caption),
                ..TileSpec::new(&at, &e.file)
            },
        ));
    }

    let n = tiles.len();
    let head = row()
        .gap(14.0)
        .items_end()
        .child(text("Starred").font(theme::H1).color(p.text))
        .child(
            text(format::count(n as u64))
                .font(theme::MONO)
                .color(p.muted),
        );
    let body = if n == 0 {
        text("Nothing starred yet. Hover a photo in a project and press its star.")
            .font(theme::UI)
            .color(p.text2)
            .wrap()
    } else {
        grid(tiles, columns(0.0))
    };
    col()
        .key("starred-view")
        .w_full()
        .padding(32.0)
        .gap(28.0)
        .child(head)
        .child(body)
}
