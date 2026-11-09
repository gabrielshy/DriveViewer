//! Turns a photo on a drive into a small thumbnail with as little IO as possible.

pub mod arw;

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
