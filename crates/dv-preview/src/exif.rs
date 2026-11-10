//! Just enough EXIF to turn a decoded JPEG upright: the Orientation tag of IFD0.

#[derive(Clone, Copy)]
pub(crate) enum Endian {
    Little,
    Big,
}

impl Endian {
    pub(crate) fn u16(self, b: [u8; 2]) -> u16 {
        match self {
            Endian::Little => u16::from_le_bytes(b),
            Endian::Big => u16::from_be_bytes(b),
        }
    }
    pub(crate) fn u32(self, b: [u8; 4]) -> u32 {
        match self {
            Endian::Little => u32::from_le_bytes(b),
            Endian::Big => u32::from_be_bytes(b),
        }
    }
}

const TAG_ORIENTATION: u16 = 0x0112;

/// The Orientation value (1..=8) from a raw EXIF payload (the TIFF container after the
/// `Exif\0\0` header), or `None` when absent or malformed.
pub(crate) fn orientation(exif: &[u8]) -> Option<u8> {
    let endian = match exif.get(0..2)? {
        b"II" => Endian::Little,
        b"MM" => Endian::Big,
        _ => return None,
    };
    let u16_at = |o: usize| Some(endian.u16(exif.get(o..o + 2)?.try_into().ok()?));
    let u32_at = |o: usize| Some(endian.u32(exif.get(o..o + 4)?.try_into().ok()?));
    if u16_at(2)? != 42 {
        return None;
    }
    let ifd0 = u32_at(4)? as usize;
    let count = u16_at(ifd0)? as usize;
    for i in 0..count {
        let e = ifd0 + 2 + 12 * i;
        if u16_at(e)? == TAG_ORIENTATION {
            let v = u16_at(e + 8)?;
            return u8::try_from(v).ok().filter(|v| (1..=8).contains(v));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payload(big: bool, tag: u16, value: u16) -> Vec<u8> {
        let w16 = |x: u16| {
            if big {
                x.to_be_bytes()
            } else {
                x.to_le_bytes()
            }
        };
        let w32 = |x: u32| {
            if big {
                x.to_be_bytes()
            } else {
                x.to_le_bytes()
            }
        };
        let mut v = Vec::new();
        v.extend_from_slice(if big { b"MM" } else { b"II" });
        v.extend_from_slice(&w16(42));
        v.extend_from_slice(&w32(8));
        v.extend_from_slice(&w16(1));
        v.extend_from_slice(&w16(tag));
        v.extend_from_slice(&w16(3));
        v.extend_from_slice(&w32(1));
        v.extend_from_slice(&w16(value));
        v.extend_from_slice(&[0, 0]);
        v.extend_from_slice(&w32(0));
        v
    }

    #[test]
    fn little_endian_orientation() {
        assert_eq!(orientation(&payload(false, 0x0112, 6)), Some(6));
    }

    #[test]
    fn big_endian_orientation() {
        assert_eq!(orientation(&payload(true, 0x0112, 6)), Some(6));
    }

    #[test]
    fn missing_tag_is_none() {
        assert_eq!(orientation(&payload(false, 0x0100, 6)), None);
    }

    #[test]
    fn out_of_range_value_is_none() {
        assert_eq!(orientation(&payload(false, 0x0112, 9)), None);
    }

    #[test]
    fn garbage_is_none() {
        assert_eq!(orientation(b"garbage bytes here"), None);
        assert_eq!(orientation(&[]), None);
        assert_eq!(orientation(b"II*\0\xff\xff\xff\xff"), None);
    }
}
