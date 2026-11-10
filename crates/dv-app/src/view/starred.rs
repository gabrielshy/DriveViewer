//! The Starred screen: every starred file on the connected drives, captioned with its
//! bucket and project.

use dv_cache::path_key;
use rune::{El, col, row, text};

use crate::format;
use crate::state::{ScanStatus, State};
use crate::theme::{self, palette};

use super::card::display_name;
use super::project::{columns, grid, tile};

/// Lists stars in drive-tree order (bucket, project, file), not in the order they were
/// starred: the state keeps no star timestamps. Star-time order is deferred.
pub fn starred(s: &State) -> El {
    let p = palette();
    let mut tiles = Vec::new();
    for d in &s.drives {
        if d.status == ScanStatus::Disconnected {
            continue;
        }
        let serial = d.drive.serial;
        let (Some(tree), Some(set)) = (d.tree.as_ref(), s.stars.get(&serial)) else {
            continue;
        };
        if set.is_empty() {
            continue;
        }
        for b in &tree.buckets {
            for pr in &b.projects {
                let caption = format!("{} / {}", b.name, display_name(pr));
                for f in &pr.files {
                    if set.contains(&path_key(&f.rel_path)) {
                        tiles.push(tile(
                            s,
                            "",
                            serial,
                            &tree.root,
                            f,
                            Some(caption.clone()),
                            None,
                        ));
                    }
                }
            }
        }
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
