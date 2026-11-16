//! The Project screen: breadcrumb, title, meta and actions, the starred strip, one thumbnail
//! grid per group, and the details rail on the right.

use std::path::{Path, PathBuf};

use dv_preview::{ColorSlot, SLOTS};
use dv_scan::{FileEntry, FileKind, Project};
use rune::{Drag, El, ScrollSpec, SurfaceFit, Tx, col, el, row, text};
use rune_kit::ScrollBar;

use crate::format;
use crate::project::{ProjectModel, shot_label};
use crate::shell;
use crate::state::{
    State, ThumbState, drag_phase, file_drag_paths, go_library, show_more_in, toggle_collage,
    toggle_star_in,
};
use crate::theme::{self, RADIUS_CONTROL, palette};

use super::card::display_name;

/// Tiles per grid row before the content column has been measured (the first frame).
pub const DEFAULT_COLUMNS: usize = 5;
/// Width of a starred-strip tile.
const STRIP_TILE: f32 = 132.0;
/// Width of the details rail.
pub const INFO_WIDTH: f32 = 280.0;
const GAP: f32 = 12.0;

/// Tiles per row for a grid area `width` wide: one column per 160 pt after the 32 pt page
/// padding on each side, kept between 2 and 8, so a tile stays about 150 pt or wider.
pub fn columns_for_width(width: f32) -> usize {
    ((width - 64.0) / 160.0).floor().clamp(2.0, 8.0) as usize
}

/// Tiles per row for a grid area `inset` narrower than the content column, from the
/// content column's width measured last frame; `DEFAULT_COLUMNS` until it has one.
pub fn columns(inset: f32) -> usize {
    rune::memo::layout_size("content")
        .map_or(DEFAULT_COLUMNS, |[w, _]| columns_for_width(w - inset))
}

/// The key-safe form of a relative path: the path itself, or the first 16 hex digits of its
/// blake3 hash when it is longer than 120 characters.
pub fn path_id(rel: &Path) -> String {
    let s = rel.display().to_string();
    if s.len() > 120 {
        blake3::hash(s.as_bytes()).to_hex()[..16].to_string()
    } else {
        s
    }
}

/// The drive tree's project at `path` on `serial`, with its bucket name and the drive root.
pub fn find_project<'a>(
    s: &'a State,
    serial: u32,
    path: &Path,
) -> Option<(&'a str, &'a Project, &'a Path)> {
    let tree = s
        .drives
        .iter()
        .find(|d| d.drive.serial == serial)?
        .tree
        .as_ref()?;
    tree.buckets.iter().find_map(|b| {
        b.projects
            .iter()
            .find(|p| p.path == path)
            .map(|p| (b.name.as_str(), p, tree.root.as_path()))
    })
}

/// Where a tile sits: the drive, its current root, and the drive-relative path of the
/// project that holds the file (so a star toggles without searching for the owner).
pub struct TileAt<'a> {
    pub serial: u32,
    pub root: &'a Path,
    pub project_rel: &'a Path,
}

/// What one tile shows. `TileSpec::new` gives a plain Project-screen tile; callers change the
/// fields they need with struct update syntax.
pub struct TileSpec<'a> {
    /// Goes before every key of the tile, so the starred strip's copy of a tile (`strip-`)
    /// keeps keys apart from the same file's tile in its group.
    pub prefix: &'a str,
    pub at: &'a TileAt<'a>,
    pub file: &'a FileEntry,
    /// A second line under the file name.
    pub caption: Option<String>,
    /// Fixes the tile's width; `None` lets it grow.
    pub width: Option<f32>,
    /// The tile's own key stem after the prefix: `ptile-`, or `cres-` for a color result.
    pub stem: &'static str,
    /// Show the star button (a loose file has no project to star it in).
    pub star: bool,
    /// The file's colors, drawn as a thin bar under the image, widths by weight.
    pub colors: Option<&'a [ColorSlot; SLOTS]>,
}

impl<'a> TileSpec<'a> {
    pub fn new(at: &'a TileAt<'a>, file: &'a FileEntry) -> TileSpec<'a> {
        TileSpec {
            prefix: "",
            at,
            file,
            caption: None,
            width: None,
            stem: "ptile-",
            star: true,
            colors: None,
        }
    }
}

/// A 26 pt control laid over a thumbnail's corner (`right` picks the corner), shown on hover
/// unless `on`, when it stays and its glyph turns amber.
fn overlay_button(
    key: String,
    label: &'static str,
    glyph: &'static str,
    on: bool,
    right: bool,
) -> El {
    let p = palette();
    let b = row()
        .key(key)
        .role("button")
        .label(label)
        .w(26.0)
        .h(26.0)
        .radius(RADIUS_CONTROL)
        .fill(p.overlay)
        .center()
        // Pinned to a corner of the box, so it follows the tile's grown width.
        .pin(
            (!right).then_some(6.0),
            Some(6.0),
            right.then_some(6.0),
            None,
        )
        .child(
            text(glyph)
                .font(theme::UI_MED)
                .color(if on { p.accent } else { p.text2 }),
        );
    if on {
        b.opacity(1.0)
    } else {
        b.group_opacity(0.0, 1.0)
    }
}

/// The add-to-collage button over a thumbnail's top-left corner: a plus, amber while the file
/// is in the collage. Pressing it adds or removes the file.
pub fn collage_button(s: &State, prefix: &str, serial: u32, f: &FileEntry) -> El {
    let id = path_id(&f.rel_path);
    let on = s.collage.contains(serial, &f.rel_path);
    let (rel, size) = (f.rel_path.clone(), f.size);
    overlay_button(
        format!("{prefix}cadd-{serial:08X}-{id}"),
        if on {
            "Remove from the collage"
        } else {
            "Add to the collage"
        },
        "+",
        on,
        false,
    )
    .on_press(move |s: &mut State| {
        toggle_collage(s, serial, &rel, size);
    })
}

/// Side of the video marker.
pub const VIDEO_BADGE: f32 = 16.0;

/// The video marker over a thumbnail's bottom-left corner: a 16 pt dark rounded square at 70
/// percent opacity holding a light play triangle (drawn as a shape, so no font needs the
/// glyph).
pub fn video_badge(key: String) -> El {
    let p = palette();
    let triangle = rune::Shape::new().fill(vec![[0.0, 0.0], [7.0, 4.0], [0.0, 8.0]], p.text);
    row()
        .key(key)
        .w(VIDEO_BADGE)
        .h(VIDEO_BADGE)
        .radius(RADIUS_CONTROL)
        .fill(p.bg.alpha(0.7))
        .center()
        .pin(Some(6.0), None, None, Some(6.0))
        // The triangle's mass sits left of its box; nudged right to look centered.
        .child(rune::canvas(triangle).w(7.0).h(8.0).ml(1.0))
}

/// A thin bar of a file's colors, each as wide as its weight.
pub fn color_bar(slots: &[ColorSlot; SLOTS]) -> El {
    let mut bar = row().w_full().h(4.0).radius(2.0).clip_rounded(2.0);
    for c in slots.iter().filter(|c| c.weight > 0.0) {
        bar = bar.child(el().grow(c.weight).h(4.0).fill(theme::lab([c.l, c.a, c.b])));
    }
    bar
}

/// One photo: an image box with the collage button over its top-left corner and the star
/// button over its top-right, the file name below and an optional caption. Double-clicking
/// the image opens the file; dragging it hands the file to another app as a copy.
pub fn tile(s: &State, spec: &TileSpec) -> El {
    let p = palette();
    let (prefix, f) = (spec.prefix, spec.file);
    let (serial, root) = (spec.at.serial, spec.at.root);
    let id = path_id(&f.rel_path);
    let starred = s.is_starred(serial, &f.rel_path);

    let rel = f.rel_path.clone();
    let owner = spec.at.project_rel.to_path_buf();
    let star = overlay_button(
        format!("{prefix}star-{serial:08X}-{id}"),
        if starred { "Unstar" } else { "Star" },
        "★",
        starred,
        true,
    )
    .on_press(move |s: &mut State| {
        toggle_star_in(s, serial, &owner, &rel);
    });

    let full: PathBuf = root.join(&f.rel_path);
    let online = s.is_connected(serial);
    let base = col()
        .w_full()
        .h(96.0)
        .radius(RADIUS_CONTROL)
        .clip_rounded(RADIUS_CONTROL);
    let image = match s.thumbs.get(&(serial, f.rel_path.clone())) {
        Some(ThumbState::Ready(img)) => base
            .fill(p.tile_a)
            .pixels_fit(img.pixels(), SurfaceFit::Fill),
        Some(ThumbState::Pending) => base.fill(p.tile_b),
        _ => base.fill(p.tile_a),
    };
    // The file opens through `explorer`, which hands it to its default app (see `shell`). A
    // disconnected drive has no file to open, so its tiles skip the spawn.
    let image = if online {
        image.on_double_press(move |_s: &mut State| shell::open_folder(full.clone()))
    } else {
        image
    };
    let drag_rel = f.rel_path.clone();
    let mut image = image
        .on_drag(move |s: &mut State, d: &mut Drag, _tx: &mut Tx| {
            drag_phase(s, d.phase, d.dx, d.dy, |s| {
                file_drag_paths(s, serial, &drag_rel)
            });
        })
        .child(collage_button(s, prefix, serial, f));
    if spec.star {
        image = image.child(star);
    }
    if f.kind == FileKind::Video {
        image = image.child(video_badge(format!("{prefix}vbadge-{serial:08X}-{id}")));
    }

    let name = f
        .rel_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut t = col()
        .key(format!("{prefix}{}{serial:08X}-{id}", spec.stem))
        .min_w(0.0)
        .gap(6.0)
        .hover_group()
        .child(image);
    if let Some(slots) = spec.colors {
        t = t.child(color_bar(slots));
    }
    t = t.child(
        text(name)
            .font(theme::MONO_SMALL)
            .color(p.muted)
            .truncate()
            .w_full()
            .min_w(0.0),
    );
    if let Some(c) = &spec.caption {
        t = t.child(
            text(c.clone())
                .font(theme::MONO_SMALL)
                .color(p.text2)
                .truncate()
                .w_full()
                .min_w(0.0),
        );
    }
    match spec.width {
        Some(w) => t.w(w),
        None => t.grow(1.0),
    }
}

/// Rows of `cols` growing tiles, the last row padded with spacers.
pub fn grid(tiles: Vec<El>, cols: usize) -> El {
    let mut g = col().w_full().gap(GAP + 6.0);
    let mut it = tiles.into_iter().peekable();
    while it.peek().is_some() {
        let mut r = row().w_full().gap(GAP);
        let mut n = 0;
        for t in it.by_ref().take(cols) {
            r = r.child(t);
            n += 1;
        }
        for _ in n..cols {
            r = r.child(el().grow(1.0).min_w(0.0));
        }
        g = g.child(r);
    }
    g
}

/// A secondary button: raised fill, hairline border; dimmed and inert when not `enabled`.
pub fn button(key: &'static str, label: &'static str, enabled: bool) -> El {
    let p = palette();
    let b = row()
        .key(key)
        .role("button")
        .label(label)
        .h(30.0)
        .px(12.0)
        .center_y()
        .radius(RADIUS_CONTROL)
        .fill(p.raised)
        .border(1.0, p.border)
        .child(text(label).font(theme::UI).color(p.text));
    if enabled {
        b.hover(p.card)
    } else {
        b.disabled(true).opacity(0.45)
    }
}

/// The Project screen: the scrolling content beside the details rail.
pub fn project(s: &State) -> El {
    let p = palette();
    let Some(m) = s.project.as_ref() else {
        return col();
    };
    let serial = m.serial;
    let online = s.is_connected(serial);
    let found = find_project(s, serial, &m.path);
    let title = found
        .map(|(_, pr, _)| display_name(pr))
        .unwrap_or_else(|| m.name.clone());
    let root: PathBuf = found.map(|(_, _, r)| r.to_path_buf()).unwrap_or_default();
    let at = TileAt {
        serial,
        root: &root,
        project_rel: &m.rel,
    };
    let files: u64 = m
        .groups
        .iter()
        .map(|g| (g.files.len() + g.others) as u64)
        .sum();
    let bytes: u64 = m.groups.iter().map(|g| g.bytes).sum();

    let breadcrumb = row()
        .gap(8.0)
        .center_y()
        .child(
            text("Library")
                .key("project-back")
                .role("button")
                .label("Back to the Library")
                .font(theme::UI)
                .color(p.text2)
                .on_press(|s: &mut State| go_library(s)),
        )
        .child(text("/").font(theme::UI).color(p.muted))
        .child(text(m.bucket.clone()).font(theme::UI).color(p.text2));

    let mut meta = row().gap(14.0).center_y();
    if let Some(r) = m.range {
        meta = meta.child(text(shot_label(r)).font(theme::UI).color(p.text2));
    }
    meta = meta.child(
        text(format!(
            "{} files · {}",
            format::count(files),
            format::bytes(bytes)
        ))
        .font(theme::MONO)
        .color(p.muted),
    );
    if !online {
        meta = meta.child(text("Disconnected").font(theme::UI).color(p.text2));
    }

    let folder = m.path.clone();
    let mut open = button("project-open", "Open folder", online);
    if online {
        open = open.on_press_tx(move |_s: &mut State, _tx| shell::open_folder(folder.clone()));
    }
    let copy_path = m.path.clone();
    let copy = button("project-copy", "Copy path", true).on_press_tx(move |_s: &mut State, tx| {
        tx.copy(copy_path.display().to_string());
    });

    let head = col()
        .gap(10.0)
        .child(breadcrumb)
        .child(
            text(title)
                .key("project-title")
                .font(theme::H1)
                .color(p.text),
        )
        .child(meta)
        .child(row().gap(8.0).pt(6.0).child(open).child(copy));

    let mut page = col().w_full().padding(32.0).gap(32.0).child(head);
    // The grids sit beside the details rail, so they get the content width less the rail.
    let cols = columns(INFO_WIDTH);

    // Starred strip: every starred file of the project, shown or not, from the resolved list
    // (no walk over the project's files per frame).
    let starred: Vec<&FileEntry> = s
        .starred_files
        .iter()
        .filter(|e| e.serial == serial && e.project_rel == m.rel && e.file.kind != FileKind::Other)
        .map(|e| &e.file)
        .collect();
    if !starred.is_empty() {
        let mut strip_rows = col().gap(GAP + 6.0);
        for chunk in starred.chunks(cols) {
            let mut r = row().gap(GAP);
            for f in chunk {
                r = r.child(tile(
                    s,
                    &TileSpec {
                        prefix: "strip-",
                        width: Some(STRIP_TILE),
                        ..TileSpec::new(&at, f)
                    },
                ));
            }
            strip_rows = strip_rows.child(r);
        }
        page = page.child(
            col()
                .key("starred-strip")
                .gap(14.0)
                .child(
                    row()
                        .gap(10.0)
                        .items_end()
                        .child(text("Starred").font(theme::UI_STRONG).color(p.text))
                        .child(
                            text(format::count(starred.len() as u64))
                                .font(theme::MONO)
                                .color(p.accent),
                        ),
                )
                .child(strip_rows),
        );
    }

    for (i, g) in m.groups.iter().enumerate() {
        // Only sidecars or documents: nothing to show as tiles (its bytes stay in the totals).
        if g.files.is_empty() {
            continue;
        }
        let tiles = g.files[..g.shown]
            .iter()
            .map(|f| tile(s, &TileSpec::new(&at, f)))
            .collect();
        let mut counts = format!(
            "{} · {}",
            format::count(g.files.len() as u64),
            format::bytes(g.bytes)
        );
        if g.others > 0 {
            let noun = if g.others == 1 { "file" } else { "files" };
            counts.push_str(&format!(
                " and {} other {noun}",
                format::count(g.others as u64)
            ));
        }
        let mut section = col()
            .key(format!("group-{i}-{}", g.name))
            .w_full()
            .gap(14.0)
            .child(
                row()
                    .gap(10.0)
                    .items_end()
                    .child(text(g.name.clone()).font(theme::UI_STRONG).color(p.text))
                    .child(text(counts).font(theme::MONO).color(p.muted)),
            )
            .child(grid(tiles, cols));
        if g.shown < g.files.len() {
            let left = g.files.len() - g.shown;
            section = section.child(
                text(format!("Show more ({} left)", format::count(left as u64)))
                    .key(format!("show-more-{i}"))
                    .role("button")
                    .font(theme::UI_MED)
                    .color(p.text2)
                    .on_press(move |s: &mut State| {
                        show_more_in(s, i);
                    }),
            );
        }
        page = page.child(section);
    }

    row()
        .key("project-view")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .child(
            page.scroll(ScrollSpec {
                stick_bottom: false,
            })
            .grow(1.0)
            .min_w(0.0)
            .h_full()
            .scroll_bar_styled(super::scroll_bar_style()),
        )
        .child(info_rail(m))
}

fn kv(k: &str, v: String) -> El {
    let p = palette();
    row()
        .w_full()
        .justify_between()
        .gap(12.0)
        .child(text(k.to_string()).font(theme::UI).color(p.muted))
        .child(
            text(v)
                .font(theme::MONO)
                .color(p.text)
                .truncate()
                .min_w(0.0),
        )
}

/// "ARW", "JPG", "MP4" when every file of a group is that kind, else "files".
fn kind_label(files: &[FileEntry]) -> &'static str {
    let first = files.first().map(|f| f.kind);
    if files.iter().all(|f| Some(f.kind) == first) {
        match first {
            Some(FileKind::Raw) => "ARW",
            Some(FileKind::Photo) => "JPG",
            Some(FileKind::Video) => "MP4",
            _ => "files",
        }
    } else {
        "files"
    }
}

fn info_rail(m: &ProjectModel) -> El {
    let p = palette();
    let header = |t: &str| text(t.to_string()).font(theme::UI_MED).color(p.muted);
    let files: u64 = m
        .groups
        .iter()
        .map(|g| (g.files.len() + g.others) as u64)
        .sum();
    let bytes: u64 = m.groups.iter().map(|g| g.bytes).sum();

    let mut this = col()
        .gap(10.0)
        .child(header("This folder"))
        .child(kv("Files", format::count(files)))
        .child(kv("Size", format::bytes(bytes)));
    if let Some(r) = m.range {
        let label = shot_label(r);
        this = this.child(kv(
            "Shot",
            label.strip_prefix("Shot ").unwrap_or(&label).to_string(),
        ));
    }
    if let Some(info) = &m.info {
        if let Some(c) = &info.camera {
            this = this.child(kv("Camera", c.clone()));
        }
        if !info.lenses.is_empty() {
            let k = if info.lenses.len() > 1 {
                "Lenses"
            } else {
                "Lens"
            };
            this = this.child(kv(k, info.lenses.join(", ")));
        }
        if let Some(sw) = &info.software {
            this = this.child(kv("Edited in", sw.clone()));
        }
    }

    let grays = theme::bar_grays();
    let mut bar = row().w_full().h(8.0).radius(2.0).gap(2.0).fill(p.border);
    let mut gray = 0;
    let mut rows = col().gap(10.0);
    for g in &m.groups {
        let color = if g.root && g.name == "Edits" {
            p.accent
        } else {
            let c = grays[gray % grays.len()];
            gray += 1;
            c
        };
        let share = if bytes > 0 {
            g.bytes as f32 / bytes as f32
        } else {
            1.0 / m.groups.len().max(1) as f32
        };
        bar = bar.child(el().grow(share.max(0.01)).h(8.0).radius(2.0).fill(color));
        let mut detail = format!(
            "{} {} · {}",
            format::count(g.files.len() as u64),
            kind_label(&g.files),
            format::bytes(g.bytes)
        );
        if g.others > 0 {
            detail.push_str(&format!(" +{} other", format::count(g.others as u64)));
        }
        rows = rows.child(kv(&g.name, detail));
    }
    let inside = col()
        .gap(10.0)
        .child(header("Inside"))
        .child(bar)
        .child(rows);

    let path = col().gap(10.0).child(header("Path")).child(
        col()
            .padding(10.0)
            .radius(RADIUS_CONTROL)
            .fill(p.bg)
            .border(1.0, p.border)
            .child(
                text(m.path.display().to_string())
                    .font(theme::MONO)
                    .color(p.text2)
                    .wrap(),
            ),
    );

    col()
        .key("rail-info")
        .w(INFO_WIDTH)
        .h_full()
        .fill(p.panel)
        .border_sides([0.0, 0.0, 0.0, 1.0], p.border)
        .padding(20.0)
        .gap(26.0)
        .child(this)
        .child(inside)
        .child(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_paths_key_by_hash() {
        let short = Path::new("Client Work\\P\\a.jpg");
        assert_eq!(path_id(short), "Client Work\\P\\a.jpg");
        let long = PathBuf::from("x".repeat(121));
        let id = path_id(&long);
        assert_eq!(id.len(), 16);
        assert!(id.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(id, path_id(&PathBuf::from("y".repeat(121))));
    }

    /// The fixture with a video added to Dance Night (and made one of its card's picks), open
    /// on the Project screen when `open`.
    fn with_video(open: bool) -> rune::Runtime<State> {
        let mut s = State::default();
        crate::state::fixture(&mut s);
        let video = PathBuf::from("Client Work\\2026.10.24 Dance Night\\Clip.MP4");
        let project = PathBuf::from("F:\\Client Work\\2026.10.24 Dance Night");
        let tree = s.drives[0].tree.as_mut().unwrap();
        let p = tree.buckets[0]
            .projects
            .iter_mut()
            .find(|p| p.path == project)
            .unwrap();
        p.files.push(FileEntry {
            rel_path: video.clone(),
            size: 10,
            modified: std::time::UNIX_EPOCH,
            kind: FileKind::Video,
        });
        let photo = p.files[0].rel_path.clone();
        s.picks
            .insert((0xF00D_CAFE, project.clone()), vec![photo, video]);
        if open {
            assert!(crate::state::open_project(&mut s, 0xF00D_CAFE, &project));
        }
        let mut rt = rune::Runtime::new(s, crate::view, (1440.0, 900.0), rune::Env::new(true, 1.0));
        rt.frame(0.0);
        rt
    }

    fn keys(rt: &rune::Runtime<State>, prefix: &str) -> Vec<String> {
        rt.elements()
            .into_iter()
            .filter_map(|e| e.key)
            .filter(|k| k.starts_with(prefix))
            .collect()
    }

    #[test]
    fn a_video_tile_has_the_play_badge_and_a_photo_tile_none() {
        let rt = with_video(true);
        let video = "Client Work\\2026.10.24 Dance Night\\Clip.MP4";
        let photo = "Client Work\\2026.10.24 Dance Night\\RAW\\DSC01.ARW";
        assert!(rt.find(&format!("ptile-F00DCAFE-{video}")).is_some());
        assert!(rt.find(&format!("ptile-F00DCAFE-{photo}")).is_some());
        assert_eq!(
            keys(&rt, "vbadge-"),
            vec![format!("vbadge-F00DCAFE-{video}")],
            "only the video's tile"
        );
        let rect = |key: String| {
            rt.elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(key.as_str()))
                .map(|e| e.rect)
                .unwrap()
        };
        let [x, y, w, h] = rect(format!("vbadge-F00DCAFE-{video}"));
        let [tx, ty, _, th] = rect(format!("ptile-F00DCAFE-{video}"));
        assert_eq!((w, h), (VIDEO_BADGE, VIDEO_BADGE));
        assert!(x - tx < 10.0, "left edge");
        assert!(y > ty && y + h < ty + th, "inside the tile, low");
    }

    #[test]
    fn a_contact_sheet_video_pick_has_the_play_badge() {
        let rt = with_video(false);
        let card = "tile-F00DCAFE-2026.10.24 Dance Night";
        assert_eq!(keys(&rt, "vbadge-"), vec![format!("vbadge-{card}-1")]);
    }

    #[test]
    fn columns_follow_the_width() {
        assert_eq!(columns_for_width(376.0), 2);
        assert_eq!(columns_for_width(1100.0), 6);
        assert_eq!(columns_for_width(5000.0), 8);
        assert_eq!(columns_for_width(0.0), 2);
    }
}
