//! The Project screen's header facts (camera, lenses, software), read from a dozen sample
//! files' EXIF on one short-lived worker thread.

use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::thread::{self, JoinHandle};

use dv_preview::{CameraInfo, Kind};
use dv_scan::{FileEntry, FileKind, Wake};

/// Files `pick_samples` returns at most.
pub const SAMPLES: usize = 12;
/// Distinct lenses `merge` keeps at most.
pub const MAX_LENSES: usize = 3;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProjectInfo {
    pub camera: Option<String>,
    pub lenses: Vec<String>,
    pub software: Option<String>,
}

#[derive(Debug)]
pub enum InfoMsg {
    Ready {
        serial: u32,
        path: PathBuf,
        info: ProjectInfo,
    },
}

/// Reads `camera_info` from each sample under `root`, merges, sends `Ready` and wakes. `path` is
/// the project's path, echoed back so a reply for a project closed meanwhile can be dropped.
pub fn spawn(
    serial: u32,
    root: PathBuf,
    path: PathBuf,
    samples: Vec<FileEntry>,
    tx: Sender<InfoMsg>,
    wake: Wake,
) -> std::io::Result<JoinHandle<()>> {
    thread::Builder::new()
        .name("dv-info".into())
        .spawn(move || {
            let infos = samples
                .iter()
                .filter_map(|f| {
                    let kind = match f.kind {
                        FileKind::Raw => Kind::Raw,
                        FileKind::Photo => Kind::Photo,
                        _ => return None,
                    };
                    dv_preview::camera_info(&root.join(&f.rel_path), kind).ok()
                })
                .collect();
            let info = merge(infos);
            if tx.send(InfoMsg::Ready { serial, path, info }).is_ok() {
                (*wake)();
            }
        })
}

/// Raws if the project has any, else photos, in capture order: `SAMPLES` of them spread evenly
/// across the shoot, first and last included.
pub fn pick_samples(files: &[FileEntry]) -> Vec<FileEntry> {
    let kind = if files.iter().any(|f| f.kind == FileKind::Raw) {
        FileKind::Raw
    } else {
        FileKind::Photo
    };
    let mut pool: Vec<&FileEntry> = files.iter().filter(|f| f.kind == kind).collect();
    pool.sort_by(|a, b| {
        a.modified
            .cmp(&b.modified)
            .then_with(|| a.rel_path.cmp(&b.rel_path))
    });
    let k = SAMPLES;
    if pool.len() <= k {
        return pool.into_iter().cloned().collect();
    }
    let last = pool.len() - 1;
    (0..k)
        .map(|i| pool[(i * last).div_ceil(k - 1)].clone())
        .collect()
}

fn non_empty(s: &Option<String>) -> Option<&str> {
    s.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

/// First non-empty make, model and software win; lenses are the distinct ones in first-seen
/// order, at most `MAX_LENSES`.
pub fn merge(infos: Vec<CameraInfo>) -> ProjectInfo {
    let first = |get: fn(&CameraInfo) -> &Option<String>| {
        infos
            .iter()
            .find_map(|i| non_empty(get(i)))
            .map(str::to_string)
    };
    let make = first(|i| &i.make);
    let model = first(|i| &i.model);
    let software = first(|i| &i.software);
    let mut lenses: Vec<String> = Vec::new();
    for lens in infos.iter().filter_map(|i| non_empty(&i.lens)) {
        if lenses.len() == MAX_LENSES {
            break;
        }
        if !lenses.iter().any(|l| l == lens) {
            lenses.push(lens.to_string());
        }
    }
    ProjectInfo {
        camera: camera_name(make.as_deref(), model.as_deref()),
        lenses,
        software,
    }
}

/// Marketing names for the bodies EXIF reports by model code.
const SONY_MODELS: [(&str, &str); 6] = [
    ("ILCE-7M4", "a7 IV"),
    ("ILCE-7M3", "a7 III"),
    ("ILCE-7RM5", "a7R V"),
    ("ILCE-7CM2", "a7C II"),
    ("ILCE-1", "a1"),
    ("ILCE-6700", "a6700"),
];

/// `Make Model` with the make title-cased (`SONY` to `Sony`) and known Sony codes renamed. A
/// model that already starts with the make (`Canon EOS R5`) is not prefixed twice.
fn camera_name(make: Option<&str>, model: Option<&str>) -> Option<String> {
    let make = make.map(title_case);
    let model = model.map(|m| {
        SONY_MODELS
            .iter()
            .find(|(code, _)| code.eq_ignore_ascii_case(m))
            .map_or(m.to_string(), |(_, name)| name.to_string())
    });
    match (make, model) {
        (Some(make), Some(model)) => {
            if model.to_lowercase().starts_with(&make.to_lowercase()) {
                Some(model)
            } else {
                Some(format!("{make} {model}"))
            }
        }
        (make, model) => make.or(model),
    }
}

fn title_case(s: &str) -> String {
    s.split_whitespace()
        .map(|w| {
            let mut c = w.chars();
            match c.next() {
                Some(f) => f
                    .to_uppercase()
                    .chain(c.flat_map(char::to_lowercase))
                    .collect(),
                None => String::new(),
            }
        })
        .collect::<Vec<String>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};

    fn ci(make: &str, model: &str, lens: &str, software: &str) -> CameraInfo {
        let o = |s: &str| (!s.is_empty()).then(|| s.to_string());
        CameraInfo {
            make: o(make),
            model: o(model),
            lens: o(lens),
            software: o(software),
        }
    }

    #[test]
    fn merge_names_the_body_and_collects_lenses() {
        let info = merge(vec![
            ci("", "", "", ""),
            ci(
                "SONY",
                "ILCE-7M4",
                "FE 24-70mm F2.8 GM II",
                "ILCE-7M4 v3.01",
            ),
            ci("SONY", "ILCE-7M4", "FE 24-70mm F2.8 GM II", ""),
            ci("SONY", "ILCE-7M4", "FE 85mm F1.4 GM", "Lightroom"),
        ]);
        assert_eq!(info.camera.as_deref(), Some("Sony a7 IV"));
        assert_eq!(
            info.lenses,
            vec!["FE 24-70mm F2.8 GM II", "FE 85mm F1.4 GM"]
        );
        assert_eq!(info.software.as_deref(), Some("ILCE-7M4 v3.01"));
    }

    #[test]
    fn merge_caps_lenses_and_handles_nothing() {
        let info = merge(
            ["a", "b", "a", "c", "d"]
                .iter()
                .map(|l| ci("", "", l, ""))
                .collect(),
        );
        assert_eq!(info.lenses, vec!["a", "b", "c"]);
        assert_eq!(info.camera, None);
        assert_eq!(merge(vec![]), ProjectInfo::default());
    }

    #[test]
    fn unknown_models_keep_make_and_model() {
        assert_eq!(
            camera_name(Some("NIKON CORPORATION"), Some("Z 8")).as_deref(),
            Some("Nikon Corporation Z 8")
        );
        assert_eq!(
            camera_name(Some("Canon"), Some("Canon EOS R5")).as_deref(),
            Some("Canon EOS R5")
        );
        assert_eq!(
            camera_name(Some("SONY"), Some("ILCE-1")).as_deref(),
            Some("Sony a1")
        );
        assert_eq!(camera_name(None, Some("X")).as_deref(), Some("X"));
    }

    fn entry(name: &str, kind: FileKind, secs: u64) -> FileEntry {
        FileEntry {
            rel_path: PathBuf::from(name),
            size: 1,
            modified: UNIX_EPOCH + Duration::from_secs(secs),
            kind,
        }
    }

    #[test]
    fn pick_samples_prefers_raws_and_spreads() {
        let mut files: Vec<FileEntry> = (0..100)
            .map(|i| entry(&format!("r{i:03}.ARW"), FileKind::Raw, i))
            .collect();
        files.push(entry("a.jpg", FileKind::Photo, 50));
        files.reverse();
        let s = pick_samples(&files);
        assert_eq!(s.len(), 12);
        assert!(s.iter().all(|f| f.kind == FileKind::Raw));
        assert_eq!(s[0].rel_path, PathBuf::from("r000.ARW"));
        assert_eq!(s[11].rel_path, PathBuf::from("r099.ARW"));
        assert!(s.windows(2).all(|w| w[0].modified < w[1].modified));
    }

    #[test]
    fn pick_samples_falls_back_to_photos() {
        let files = vec![
            entry("b.jpg", FileKind::Photo, 2),
            entry("c.MP4", FileKind::Video, 1),
            entry("a.jpg", FileKind::Photo, 1),
        ];
        let s = pick_samples(&files);
        let names: Vec<_> = s.iter().map(|f| f.rel_path.clone()).collect();
        assert_eq!(names, vec![PathBuf::from("a.jpg"), PathBuf::from("b.jpg")]);
    }
}
