//! Turns a photo on a drive into a small thumbnail with as little IO as possible.

pub mod arw;
pub(crate) mod exif;

use std::fmt;

#[derive(Debug)]
pub enum PreviewError {
    Io(std::io::Error),
    NotTiff,
    NoEmbeddedJpeg,
    BadJpeg(String),
    Unsupported(&'static str),
}

impl fmt::Display for PreviewError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PreviewError::Io(e) => write!(f, "io: {e}"),
            PreviewError::NotTiff => write!(f, "not a TIFF container"),
            PreviewError::NoEmbeddedJpeg => write!(f, "no embedded JPEG preview"),
            PreviewError::BadJpeg(s) => write!(f, "bad JPEG: {s}"),
            PreviewError::Unsupported(what) => write!(f, "unsupported: {what}"),
        }
    }
}

impl std::error::Error for PreviewError {}

impl From<std::io::Error> for PreviewError {
    fn from(e: std::io::Error) -> Self {
        PreviewError::Io(e)
    }
}

pub mod thumb;

pub use thumb::{THUMB_LONG_EDGE, THUMB_QUALITY, TILE_LONG_EDGE, Thumb};

use std::path::Path;

/// What kind of file `for_file` is looking at. Videos are not previewed in this milestone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Raw,
    Photo,
}

/// A stored-size thumbnail for one file: ARW through its embedded preview, JPG by decoding
/// the file. Reads the ARW's header and preview only; streams the JPG through a buffered reader.
pub fn for_file(path: &Path, kind: Kind) -> Result<Thumb, PreviewError> {
    match kind {
        Kind::Raw => thumb::make(&arw::embedded_jpeg(path)?, THUMB_LONG_EDGE),
        Kind::Photo => {
            let file = std::fs::File::open(path)?;
            let reader = std::io::BufReader::with_capacity(256 * 1024, file);
            thumb::make_from_reader(reader, THUMB_LONG_EDGE)
        }
    }
}
