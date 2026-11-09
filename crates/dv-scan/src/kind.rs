use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FileKind {
    Photo,
    Raw,
    Video,
    Other,
}

pub fn kind_of(path: &Path) -> FileKind {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return FileKind::Other;
    };
    match ext.to_ascii_lowercase().as_str() {
        "jpg" | "jpeg" | "png" | "heic" | "heif" | "tif" | "tiff" | "webp" => FileKind::Photo,
        "arw" | "dng" | "cr2" | "cr3" | "nef" | "raf" | "orf" | "rw2" => FileKind::Raw,
        "mp4" | "mov" | "mxf" | "mts" | "m4v" | "avi" => FileKind::Video,
        _ => FileKind::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sony_raw_is_raw() {
        assert_eq!(kind_of(Path::new("F:/x/FR402106.ARW")), FileKind::Raw);
        assert_eq!(kind_of(Path::new("a.arw")), FileKind::Raw);
        assert_eq!(kind_of(Path::new("a.DNG")), FileKind::Raw);
    }

    #[test]
    fn jpegs_are_photos() {
        assert_eq!(
            kind_of(Path::new("2026.10.24 Dance Night-6.jpg")),
            FileKind::Photo
        );
        assert_eq!(kind_of(Path::new("x.JPEG")), FileKind::Photo);
        assert_eq!(kind_of(Path::new("x.png")), FileKind::Photo);
    }

    #[test]
    fn mp4_is_video() {
        assert_eq!(kind_of(Path::new("C8477.MP4")), FileKind::Video);
        assert_eq!(kind_of(Path::new("clip.mov")), FileKind::Video);
    }

    #[test]
    fn everything_else_is_other() {
        assert_eq!(kind_of(Path::new("READ ME.txt")), FileKind::Other);
        assert_eq!(kind_of(Path::new("noext")), FileKind::Other);
        assert_eq!(kind_of(Path::new("C0174M01.XML")), FileKind::Other);
    }
}
