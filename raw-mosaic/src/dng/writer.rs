//! **A minimal DNG writer, for tests and fixtures only.** It writes what a
//! camera's own DNG holds — one uncompressed 16-bit Bayer mosaic, the black and
//! white levels, the make and model, the exposure, the ISO and the clock — and
//! nothing a raw developer would want besides. It exists so a test can hand the
//! decoder a real file: the repository holds no camera raw files, and a DNG
//! made from a real FITS frame's own numbers is the closest thing to one.

use std::error::Error;
use std::io::Write;
use std::path::Path;

/// One frame to write.
#[derive(Debug, Clone)]
pub struct DngFrame<'a> {
    /// The frame's width in photosites.
    pub width: u32,
    /// The frame's height in photosites.
    pub height: u32,
    /// Row by row from the top, `width × height` values.
    pub mosaic: &'a [u16],
    /// The colour of the photosites at (0, 0), (1, 0), (0, 1), (1, 1): 0 red,
    /// 1 green, 2 blue. `None` writes a monochrome sensor.
    pub pattern: Option<[u8; 4]>,
    /// The black level, in the mosaic's own units.
    pub black_level: u32,
    /// The white level, in the mosaic's own units.
    pub white_level: u32,
    /// The camera's maker.
    pub make: &'a str,
    /// The camera's model.
    pub model: &'a str,
    /// How long the shutter was open.
    pub exposure_seconds: f64,
    /// The ISO.
    pub iso: u16,
    /// `2025:11:17 19:01:34`, as EXIF writes it.
    pub taken: &'a str,
    /// `+00:00`, or `None` for a camera that does not say.
    pub offset: Option<&'a str>,
}

enum Value {
    Byte(Vec<u8>),
    Ascii(String),
    Short(Vec<u16>),
    Long(Vec<u32>),
    Rational(Vec<(u32, u32)>),
    SRational(Vec<(i32, i32)>),
}

impl Value {
    fn kind_and_count(&self) -> (u16, u32) {
        match self {
            Value::Byte(v) => (1, v.len() as u32),
            Value::Ascii(s) => (2, s.len() as u32 + 1),
            Value::Short(v) => (3, v.len() as u32),
            Value::Long(v) => (4, v.len() as u32),
            Value::Rational(v) => (5, v.len() as u32),
            Value::SRational(v) => (10, v.len() as u32),
        }
    }

    fn bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            Value::Byte(v) => out.extend_from_slice(v),
            Value::Ascii(s) => {
                out.extend_from_slice(s.as_bytes());
                out.push(0);
            }
            Value::Short(v) => v
                .iter()
                .for_each(|x| out.extend_from_slice(&x.to_le_bytes())),
            Value::Long(v) => v
                .iter()
                .for_each(|x| out.extend_from_slice(&x.to_le_bytes())),
            Value::Rational(v) => v.iter().for_each(|(n, d)| {
                out.extend_from_slice(&n.to_le_bytes());
                out.extend_from_slice(&d.to_le_bytes());
            }),
            Value::SRational(v) => v.iter().for_each(|(n, d)| {
                out.extend_from_slice(&n.to_le_bytes());
                out.extend_from_slice(&d.to_le_bytes());
            }),
        }
        out
    }
}

/// An IFD laid out at `at`: its entries, then the values too long to sit in
/// an entry. Returns the bytes; the next-IFD pointer is zero.
fn ifd(at: u32, mut entries: Vec<(u16, Value)>) -> Vec<u8> {
    entries.sort_by_key(|(tag, _)| *tag);
    let table = 2 + entries.len() as u32 * 12 + 4;
    let mut extra: Vec<u8> = Vec::new();
    let mut out = Vec::new();
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    for (tag, value) in &entries {
        let (kind, count) = value.kind_and_count();
        let bytes = value.bytes();
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&kind.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        if bytes.len() <= 4 {
            let mut inline = bytes.clone();
            inline.resize(4, 0);
            out.extend_from_slice(&inline);
        } else {
            let offset = at + table + extra.len() as u32;
            out.extend_from_slice(&offset.to_le_bytes());
            extra.extend_from_slice(&bytes);
            if extra.len() % 2 == 1 {
                extra.push(0);
            }
        }
    }
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&extra);
    out
}

/// Write `frame` as a DNG at `path`.
pub fn write_dng(path: &Path, frame: &DngFrame) -> Result<(), Box<dyn Error + Send + Sync>> {
    let pixels = frame.width as usize * frame.height as usize;
    if frame.mosaic.len() != pixels {
        return Err("the mosaic is not width × height values".into());
    }
    // Header, then the pixels, then the EXIF IFD, then IFD 0 — every offset is
    // known before it is written.
    let strip_at: u32 = 8;
    let strip_bytes = pixels as u32 * 2;
    let exif_at = strip_at + strip_bytes;
    let rational = |seconds: f64| {
        if seconds >= 1.0 {
            ((seconds * 1000.0).round() as u32, 1000)
        } else {
            (1_000_000, (1_000_000.0 / seconds).round() as u32)
        }
    };
    let mut exif_entries = vec![
        (
            33434,
            Value::Rational(vec![rational(frame.exposure_seconds)]),
        ),
        (34855, Value::Short(vec![frame.iso])),
        (36867, Value::Ascii(frame.taken.to_string())),
    ];
    if let Some(offset) = frame.offset {
        exif_entries.push((36881, Value::Ascii(offset.to_string())));
    }
    let exif = ifd(exif_at, exif_entries);
    let ifd0_at = exif_at + exif.len() as u32 + (exif.len() as u32 % 2);

    let mut entries = vec![
        (254, Value::Long(vec![0])),
        (256, Value::Long(vec![frame.width])),
        (257, Value::Long(vec![frame.height])),
        (258, Value::Short(vec![16])),
        (259, Value::Short(vec![1])),
        (271, Value::Ascii(frame.make.to_string())),
        (272, Value::Ascii(frame.model.to_string())),
        (273, Value::Long(vec![strip_at])),
        (274, Value::Short(vec![1])),
        (277, Value::Short(vec![1])),
        (278, Value::Long(vec![frame.height])),
        (279, Value::Long(vec![strip_bytes])),
        (284, Value::Short(vec![1])),
        (306, Value::Ascii(frame.taken.to_string())),
        (34665, Value::Long(vec![exif_at])),
        (50706, Value::Byte(vec![1, 4, 0, 0])),
        (50707, Value::Byte(vec![1, 1, 0, 0])),
        (
            50708,
            Value::Ascii(format!("{} {}", frame.make, frame.model)),
        ),
        (50714, Value::Long(vec![frame.black_level])),
        (50717, Value::Long(vec![frame.white_level])),
        // An identity-like matrix and a neutral white: a developer needs them,
        // this core reads neither.
        (
            50721,
            Value::SRational(vec![
                (10000, 10000),
                (0, 10000),
                (0, 10000),
                (0, 10000),
                (10000, 10000),
                (0, 10000),
                (0, 10000),
                (0, 10000),
                (10000, 10000),
            ]),
        ),
        (50728, Value::Rational(vec![(1, 1), (1, 1), (1, 1)])),
        (50778, Value::Short(vec![21])),
    ];
    match frame.pattern {
        Some(pattern) => {
            entries.push((262, Value::Short(vec![32803])));
            entries.push((33421, Value::Short(vec![2, 2])));
            entries.push((33422, Value::Byte(pattern.to_vec())));
        }
        None => entries.push((262, Value::Short(vec![34892]))),
    }
    let ifd0 = ifd(ifd0_at, entries);

    let file = std::fs::File::create(path)?;
    let mut out = std::io::BufWriter::with_capacity(1 << 20, file);
    out.write_all(b"II")?;
    out.write_all(&42u16.to_le_bytes())?;
    out.write_all(&ifd0_at.to_le_bytes())?;
    let mut row = Vec::with_capacity(frame.width as usize * 2);
    for line in frame.mosaic.chunks(frame.width as usize) {
        row.clear();
        line.iter()
            .for_each(|v| row.extend_from_slice(&v.to_le_bytes()));
        out.write_all(&row)?;
    }
    out.write_all(&exif)?;
    if exif.len() % 2 == 1 {
        out.write_all(&[0])?;
    }
    out.write_all(&ifd0)?;
    out.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(mosaic: &[u16], pattern: Option<[u8; 4]>) -> DngFrame<'_> {
        DngFrame {
            width: 4,
            height: 2,
            mosaic,
            pattern,
            black_level: 2048,
            white_level: 16383,
            make: "Canon",
            model: "Canon EOS 90D",
            exposure_seconds: 1.0 / 4000.0,
            iso: 800,
            taken: "2026:08:27 06:28:32",
            offset: Some("+02:00"),
        }
    }

    /// The pixels sit where the strip offset says, little-endian, and IFD 0 is
    /// where the header points.
    #[test]
    fn the_mosaic_is_written_where_the_tiff_header_says() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("frame.dng");
        let mosaic: Vec<u16> = (0..8).map(|i| 2048 + i * 1000).collect();
        write_dng(&path, &frame(&mosaic, Some([0, 1, 1, 2]))).unwrap();

        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[..4], b"II*\0");
        let ifd0 = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
        assert!(ifd0 > 8 + 16 && ifd0 < bytes.len());
        let pixels: Vec<u16> = bytes[8..24]
            .chunks(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        assert_eq!(pixels, mosaic);
        // IFD 0's entries are sorted by tag, as TIFF requires.
        let count = u16::from_le_bytes([bytes[ifd0], bytes[ifd0 + 1]]) as usize;
        let tags: Vec<u16> = (0..count)
            .map(|i| {
                let at = ifd0 + 2 + i * 12;
                u16::from_le_bytes([bytes[at], bytes[at + 1]])
            })
            .collect();
        assert!(tags.is_sorted(), "{tags:?}");
        assert!(tags.contains(&33422), "a colour pattern is written");
    }

    #[test]
    fn a_mosaic_of_the_wrong_size_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("short.dng");
        assert!(write_dng(&path, &frame(&[0; 7], None)).is_err());
        assert!(!path.exists());
    }
}
