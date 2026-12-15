//! **Adobe's DNG, read in pure Rust**: the raw image's tiles or strips,
//! lossless JPEG or uncompressed, through the file's linearisation table, with
//! the black level its own tags give, cropped to its active area.
//!
//! DNG is one container that many makers fill: Adobe's converter, cameras
//! that write it themselves (Pentax, Leica, Ricoh), phones, drones, the
//! Raspberry Pi. The raw image is the first IFD — the main one, then its
//! sub-IFDs in order — that is a full-resolution colour mosaic, as LibRaw
//! picks it. Each level tag is the raw image's own, else the main IFD's.
//!
//! What is read: a 2×2 RGB mosaic, or a monochrome sensor's linear raw (one
//! sample a photosite, read with no pattern, as LibRaw reads it), of up to
//! sixteen bits, uncompressed or in lossless JPEG. What is refused, with the
//! reason: a linear DNG of three samples (already demosaiced), lossy JPEG,
//! JPEG XL, deflate, floating point, and any pattern that is not 2×2 red,
//! green and blue.
//!
//! Where it differs from LibRaw 0.21.3, on purpose: the black level is the
//! tags' exact value, where LibRaw truncates rationals to whole numbers; and
//! EXIF fields the main IFD holds itself — the Raspberry Pi writes its ISO
//! there — are read, where LibRaw reads only the shutter from there.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::canon::{Metadata, pattern_at};
use crate::ljpeg;
use crate::tiff::{Ifd, Tiff};
use crate::{RawDecoder, Readout, Result};

#[cfg(feature = "dng-writer")]
mod writer;
#[cfg(feature = "dng-writer")]
pub use writer::{DngFrame, write_dng};

/// The DNG decoder.
#[derive(Debug, Clone, Copy, Default)]
pub struct Dng;

mod tag {
    pub(super) const NEW_SUBFILE_TYPE: u16 = 0x00fe;
    pub(super) const WIDTH: u16 = 0x0100;
    pub(super) const HEIGHT: u16 = 0x0101;
    pub(super) const BITS: u16 = 0x0102;
    pub(super) const COMPRESSION: u16 = 0x0103;
    pub(super) const PHOTOMETRIC: u16 = 0x0106;
    pub(super) const STRIP_OFFSETS: u16 = 0x0111;
    pub(super) const SAMPLES: u16 = 0x0115;
    pub(super) const ROWS_PER_STRIP: u16 = 0x0116;
    pub(super) const STRIP_BYTE_COUNTS: u16 = 0x0117;
    pub(super) const TILE_WIDTH: u16 = 0x0142;
    pub(super) const TILE_LENGTH: u16 = 0x0143;
    pub(super) const TILE_OFFSETS: u16 = 0x0144;
    pub(super) const TILE_BYTE_COUNTS: u16 = 0x0145;
    pub(super) const SUB_IFDS: u16 = 0x014a;
    pub(super) const SAMPLE_FORMAT: u16 = 0x0153;
    pub(super) const CFA_REPEAT: u16 = 0x828d;
    pub(super) const CFA_PATTERN: u16 = 0x828e;
    pub(super) const EXIF: u16 = 0x8769;
    pub(super) const DNG_VERSION: u16 = 0xc612;
    pub(super) const UNIQUE_CAMERA_MODEL: u16 = 0xc614;
    pub(super) const CFA_PLANE_COLOR: u16 = 0xc616;
    pub(super) const CFA_LAYOUT: u16 = 0xc617;
    pub(super) const LINEARIZATION: u16 = 0xc618;
    pub(super) const BLACK_REPEAT: u16 = 0xc619;
    pub(super) const BLACK_LEVEL: u16 = 0xc61a;
    pub(super) const BLACK_DELTA_H: u16 = 0xc61b;
    pub(super) const BLACK_DELTA_V: u16 = 0xc61c;
    pub(super) const WHITE_LEVEL: u16 = 0xc61d;
    pub(super) const ACTIVE_AREA: u16 = 0xc68d;
}

/// TIFF's photometric interpretation for a colour mosaic, and for DNG's
/// "linear raw": a monochrome sensor's readout, or a picture demosaiced.
const CFA: i64 = 32803;
const LINEAR_RAW: i64 = 34892;

/// More photosites than any sensor has: a damaged size is refused before it
/// is allocated.
const MOST_PHOTOSITES: usize = 1 << 29;

/// How the raw image's samples are coded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Coding {
    /// Packed, most significant bit first, each row starting on a byte; or
    /// sixteen-bit words in the file's byte order.
    Uncompressed,
    /// Lossless JPEG, its samples filling the piece row by row.
    LosslessJpeg,
}

/// Where one tile or strip sits in the raw image, and where its bytes are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Piece {
    top: usize,
    left: usize,
    offset: usize,
    length: usize,
}

/// The raw image's own description.
#[derive(Debug, Clone)]
struct RawImage {
    width: usize,
    height: usize,
    bits: u32,
    coding: Coding,
    /// Each piece's width and height: a tile's, or a strip's (the full width).
    piece_width: usize,
    piece_height: usize,
    pieces: Vec<Piece>,
    /// The 2×2 colour pattern; `None` for a monochrome sensor.
    pattern: Option<[u8; 4]>,
    /// Left, top, width and height of the light-sensitive area.
    active: (usize, usize, usize, usize),
    /// What each coded value means: `None` for itself.
    curve: Option<Vec<u16>>,
    white_level: u32,
    black_level: f64,
}

/// The IFDs in the order LibRaw numbers them: each, then its sub-IFDs
/// depth first, then the next in the chain.
fn ifds<'a>(tiff: &Tiff<'a>) -> Result<Vec<Ifd<'a>>> {
    fn walk<'a>(tiff: &Tiff<'a>, ifd: Ifd<'a>, depth: usize, out: &mut Vec<Ifd<'a>>) {
        let subs = ifd.integers(tag::SUB_IFDS).unwrap_or_default();
        out.push(ifd);
        if depth >= 4 {
            return;
        }
        for offset in subs.into_iter().take(64) {
            let sub = usize::try_from(offset)
                .ok()
                .and_then(|at| tiff.ifd(at).ok());
            if let Some(sub) = sub {
                walk(tiff, sub, depth + 1, out);
            }
        }
    }
    let mut out = Vec::new();
    let mut next = Some(tiff.first_ifd()?);
    let mut chain = 0;
    while let Some(ifd) = next {
        let following = ifd.next;
        walk(tiff, ifd, 0, &mut out);
        chain += 1;
        next = (following != 0 && chain < 16)
            .then(|| tiff.ifd(following).ok())
            .flatten();
    }
    Ok(out)
}

/// A level tag of the raw image, else of the main IFD.
fn level<'a, 'b>(raw: &'b Ifd<'a>, main: &'b Ifd<'a>, tags: &[u16]) -> &'b Ifd<'a> {
    if tags.iter().any(|tag| raw.entry(*tag).is_some()) {
        raw
    } else {
        main
    }
}

/// The black level: the one value, or the mean of the pattern
/// `BlackLevelRepeatDim` repeats, plus the mean row and column deltas.
fn black_level(ifd: &Ifd) -> Result<f64> {
    let (rows, columns) = match ifd.integers(tag::BLACK_REPEAT).as_deref() {
        Some([rows, columns]) if *rows >= 1 && *columns >= 1 => (*rows as usize, *columns as usize),
        Some(_) => return Err("a DNG with an unreadable BlackLevelRepeatDim".into()),
        None => (1, 1),
    };
    let mut black = match ifd.reals(tag::BLACK_LEVEL) {
        Some(values) => {
            let count = rows.saturating_mul(columns);
            if values.len() < count {
                return Err("a DNG whose BlackLevel is shorter than its pattern".into());
            }
            values[..count].iter().sum::<f64>() / count as f64
        }
        None => 0.0,
    };
    for delta in [tag::BLACK_DELTA_H, tag::BLACK_DELTA_V] {
        if let Some(values) = ifd.reals(delta).filter(|values| !values.is_empty()) {
            black += values.iter().sum::<f64>() / values.len() as f64;
        }
    }
    Ok(black)
}

/// The colours of the 2×2 pattern: `CFAPattern` through `CFAPlaneColor`.
fn pattern(ifd: &Ifd) -> Result<[u8; 4]> {
    let repeat = ifd
        .integers(tag::CFA_REPEAT)
        .ok_or("a DNG mosaic with no CFARepeatPatternDim")?;
    if repeat != [2, 2] {
        return Err(format!(
            "a DNG mosaic whose pattern repeats every {repeat:?}, not every 2×2 photosites"
        )
        .into());
    }
    let colours = ifd
        .integers(tag::CFA_PATTERN)
        .filter(|colours| colours.len() == 4)
        .ok_or("a DNG mosaic with no 2×2 CFAPattern")?;
    let planes = ifd
        .integers(tag::CFA_PLANE_COLOR)
        .unwrap_or_else(|| vec![0, 1, 2]);
    let mut pattern = [0u8; 4];
    for (out, colour) in pattern.iter_mut().zip(&colours) {
        let plane = usize::try_from(*colour)
            .ok()
            .and_then(|index| planes.get(index))
            .ok_or("a DNG CFAPattern that names no colour plane")?;
        *out = match plane {
            0..=2 => *plane as u8,
            _ => return Err("a DNG mosaic of other colours than red, green and blue".into()),
        };
    }
    if !(0..3).all(|colour| pattern.contains(&colour)) {
        return Err("a DNG mosaic without all of red, green and blue".into());
    }
    Ok(pattern)
}

fn number(ifd: &Ifd, tag: u16, what: &str) -> Result<usize> {
    ifd.integer(tag)
        .and_then(|value| usize::try_from(value).ok())
        .ok_or_else(|| format!("a DNG raw image with no {what}").into())
}

/// The tiles, else the strips, each placed in the raw image.
fn pieces(raw: &Ifd, width: usize, height: usize) -> Result<(usize, usize, Vec<Piece>)> {
    let tiled = raw.entry(tag::TILE_OFFSETS).is_some();
    let (piece_width, piece_height, offsets, counts) = if tiled {
        (
            number(raw, tag::TILE_WIDTH, "tile width")?,
            number(raw, tag::TILE_LENGTH, "tile length")?,
            raw.integers(tag::TILE_OFFSETS),
            raw.integers(tag::TILE_BYTE_COUNTS),
        )
    } else {
        (
            width,
            raw.integer(tag::ROWS_PER_STRIP)
                .and_then(|rows| usize::try_from(rows).ok())
                .unwrap_or(height),
            raw.integers(tag::STRIP_OFFSETS),
            raw.integers(tag::STRIP_BYTE_COUNTS),
        )
    };
    let (Some(offsets), Some(counts)) = (offsets, counts) else {
        return Err("a DNG raw image with no data offsets".into());
    };
    if piece_width == 0 || piece_height == 0 || offsets.len() != counts.len() {
        return Err("a DNG raw image whose tiles or strips do not add up".into());
    }
    let across = width.div_ceil(piece_width);
    let down = height.div_ceil(piece_height.min(height));
    if offsets.len() < across * down {
        return Err("a DNG raw image with too few tiles or strips for its size".into());
    }
    let pieces = offsets
        .iter()
        .zip(&counts)
        .take(across * down)
        .enumerate()
        .map(|(index, (offset, length))| {
            Ok(Piece {
                top: index / across * piece_height,
                left: index % across * piece_width,
                offset: usize::try_from(*offset)?,
                length: usize::try_from(*length)?,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok((piece_width, piece_height, pieces))
}

/// Pick the raw image and read what describes it.
fn raw_image(tiff: &Tiff) -> Result<(RawImage, Metadata)> {
    let ifds = ifds(tiff)?;
    let main = ifds.first().ok_or("a DNG with no IFD")?;
    if main.entry(tag::DNG_VERSION).is_none() {
        return Err("not a DNG: no DNGVersion".into());
    }
    let raw = ifds
        .iter()
        .find(|ifd| {
            let size_ok = |tag| ifd.integer(tag).is_some_and(|v| (1..=65_535).contains(&v));
            ifd.integer(tag::NEW_SUBFILE_TYPE).unwrap_or(0) == 0
                && matches!(ifd.integer(tag::PHOTOMETRIC), Some(CFA | LINEAR_RAW))
                && size_ok(tag::WIDTH)
                && size_ok(tag::HEIGHT)
        })
        .ok_or("a DNG with no raw image")?;
    // Linear raw of one sample a photosite is a monochrome sensor's readout,
    // as a Leica Monochrom and this crate's own writer store it; of three,
    // it is a picture already demosaiced.
    let linear = raw.integer(tag::PHOTOMETRIC) == Some(LINEAR_RAW);
    let samples = raw.integer(tag::SAMPLES).unwrap_or(1);
    if linear && samples != 1 {
        return Err("a linear DNG: demosaiced already, it holds no mosaic".into());
    }
    if samples != 1 {
        return Err(format!("a DNG mosaic of {samples} samples a photosite").into());
    }
    if raw.integer(tag::SAMPLE_FORMAT).unwrap_or(1) == 3 {
        return Err("a DNG of floating-point samples".into());
    }
    if !linear && raw.integer(tag::CFA_LAYOUT).unwrap_or(1) != 1 {
        return Err("a DNG mosaic that is not a rectangular grid".into());
    }
    let width = number(raw, tag::WIDTH, "width")?;
    let height = number(raw, tag::HEIGHT, "height")?;
    if width.saturating_mul(height) > MOST_PHOTOSITES {
        return Err("a DNG raw image larger than any sensor".into());
    }
    let bits = raw.integer(tag::BITS).unwrap_or(1);
    let bits = u32::try_from(bits)
        .ok()
        .filter(|bits| (1..=16).contains(bits))
        .ok_or_else(|| format!("a DNG of {bits} bits a photosite"))?;
    let coding = match raw.integer(tag::COMPRESSION).unwrap_or(1) {
        1 => Coding::Uncompressed,
        7 => Coding::LosslessJpeg,
        8 => return Err("a deflate-compressed DNG, which is not read yet".into()),
        34892 => return Err("a lossy DNG: demosaiced and JPEG-compressed, no mosaic".into()),
        52546 => return Err("a JPEG XL DNG, which is not read yet".into()),
        other => return Err(format!("a DNG of compression {other}").into()),
    };
    let (piece_width, piece_height, pieces) = pieces(raw, width, height)?;
    let pattern = if linear {
        None
    } else {
        Some(pattern(level(raw, main, &[tag::CFA_PATTERN]))?)
    };

    let active = match raw.integers(tag::ACTIVE_AREA).as_deref() {
        Some(&[top, left, bottom, right]) => {
            let fits = 0 <= top
                && 0 <= left
                && top < bottom
                && left < right
                && bottom as usize <= height
                && right as usize <= width;
            if !fits {
                return Err("a DNG whose active area is outside its raw image".into());
            }
            let (top, left) = (top as usize, left as usize);
            (left, top, right as usize - left, bottom as usize - top)
        }
        Some(_) => return Err("a DNG with an unreadable ActiveArea".into()),
        None => (0, 0, width, height),
    };

    let curve = match level(raw, main, &[tag::LINEARIZATION]).integers(tag::LINEARIZATION) {
        Some(table) if !table.is_empty() => {
            let table: Vec<u16> = table.iter().take(1 << 16).map(|v| *v as u16).collect();
            let last = *table.last().unwrap_or(&0);
            let mut curve = table;
            curve.resize(1 << 16, last);
            Some(curve)
        }
        _ => None,
    };
    let white_level = level(raw, main, &[tag::WHITE_LEVEL])
        .integer(tag::WHITE_LEVEL)
        .and_then(|white| u32::try_from(white).ok())
        .filter(|white| *white > 0)
        .unwrap_or((1 << bits) - 1);
    let black_level = black_level(level(
        raw,
        main,
        &[tag::BLACK_LEVEL, tag::BLACK_DELTA_H, tag::BLACK_DELTA_V],
    ))?;

    let mut meta = Metadata::default();
    meta.read_main(main);
    let mut from_main = meta.clone();
    from_main.read_exif(main);
    if let Some(exif) = main.pointed(tag::EXIF) {
        meta.read_exif(&exif);
    }
    meta.exposure_seconds = meta.exposure_seconds.or(from_main.exposure_seconds);
    meta.iso = meta.iso.or(from_main.iso);
    meta.taken = meta.taken.or(from_main.taken);
    meta.taken_offset = meta.taken_offset.or(from_main.taken_offset);
    meta.focal_length_mm = meta.focal_length_mm.or(from_main.focal_length_mm);
    if meta.make.is_empty() {
        let unique = main.ascii(tag::UNIQUE_CAMERA_MODEL).unwrap_or_default();
        let (make, model) = unique.split_once(' ').unwrap_or((&unique, ""));
        (meta.make, meta.model) = (make.to_string(), model.to_string());
    }
    (meta.make, meta.model) = names(&meta.make, &meta.model);

    Ok((
        RawImage {
            width,
            height,
            bits,
            coding,
            piece_width,
            piece_height,
            pieces,
            pattern,
            active,
            curve,
            white_level,
            black_level,
        },
        meta,
    ))
}

/// The makers LibRaw knows, in its order: the first whose name a file's maker
/// contains is the maker's name. LibRaw's table, kept as data.
const MAKERS: &[&str] = &[
    "AgfaPhoto",
    "Apple",
    "Broadcom",
    "Canon",
    "Casio",
    "CINE",
    "Epson",
    "Fujifilm",
    "Mamiya",
    "Motorola",
    "Kodak",
    "Konica",
    "Minolta",
    "Leica",
    "Nikon",
    "Nokia",
    "Olympus",
    "OM Digital",
    "Ricoh",
    "Pentax",
    "Phase One",
    "PhaseOne",
    "Samsung",
    "Sigma",
    "Sinar",
    "Sony",
    "YI",
    "Alcatel",
    "Aptina",
    "AVT",
    "Baumer",
    "Clauss",
    "Contax",
    "Creative",
    "DJI",
    "Foculus",
    "Generic",
    "Gione",
    "GITUP",
    "Hasselblad",
    "HTC",
    "I_Mobile",
    "Imacon",
    "ISG",
    "JK Imaging",
    "Leaf",
    "Lenovo",
    "LG",
    "Logitech",
    "Matrix",
    "Meizu",
    "Micron",
    "NGM",
    "OmniVison",
    "Panasonic",
    "Photron",
    "Pixelink",
    "Polaroid",
    "Rollei",
    "RoverShot",
    "SMaL",
    "ST Micro",
    "THL",
    "Xiaomi",
    "Xiayi",
    "Yuneec",
    "DxO",
    "Red",
    "Photo Control",
    "Google",
    "GoPro",
    "Parrot",
    "Zeiss",
    "OnePlus",
    "Vivo",
    "HMD Global",
    "Huawei",
    "RaspberryPi",
];

fn contains_ignoring_case(text: &str, part: &str) -> bool {
    text.to_ascii_lowercase()
        .contains(&part.to_ascii_lowercase())
}

fn starts_ignoring_case(text: &str, part: &str) -> bool {
    text.len() >= part.len() && text[..part.len()].eq_ignore_ascii_case(part)
}

/// The maker and model as LibRaw names them: the maker's company name
/// shortened ("RICOH IMAGING COMPANY, LTD." is Ricoh, Pentax for a PENTAX),
/// and the maker's name taken off the front of the model.
fn names(make: &str, model: &str) -> (String, String) {
    let found = MAKERS
        .iter()
        .find(|name| contains_ignoring_case(make, name))
        .copied();
    let make = match found {
        Some("HMD Global") if starts_ignoring_case(model, "Nokia") => "Nokia",
        Some("JK Imaging") if starts_ignoring_case(model, "Kodak") => "Kodak",
        Some("Ricoh") if starts_ignoring_case(model, "PENTAX") => "Pentax",
        Some(name) => name,
        None => make,
    }
    .trim_end()
    .to_string();
    let mut model = model.to_string();
    if matches!(make.as_str(), "Kodak" | "Leica") {
        let upper = model.to_ascii_uppercase();
        if let Some(at) = upper
            .find(" DIGITAL CAMERA")
            .or_else(|| model.find("FILE VERSION"))
        {
            model.truncate(at);
        }
    }
    let model = model.trim_end();
    let model = if starts_ignoring_case(model, &make) && model[make.len()..].starts_with(' ') {
        &model[make.len() + 1..]
    } else {
        model
    };
    (make, model.to_string())
}

/// Lay a piece's values into the raw image row by row from its corner,
/// wrapping at the piece's width; values past the image's edge are dropped.
fn place(out: &mut [u16], image: &RawImage, piece: &Piece, values: impl Iterator<Item = u16>) {
    let wrap = image.piece_width.min(image.width);
    let (mut row, mut column) = (0, 0);
    for value in values {
        let (y, x) = (piece.top + row, piece.left + column);
        if y >= image.height {
            break;
        }
        if x < image.width {
            out[y * image.width + x] = match &image.curve {
                Some(curve) => curve[usize::from(value)],
                None => value,
            };
        }
        column += 1;
        if column >= wrap {
            column = 0;
            row += 1;
        }
    }
}

/// One uncompressed piece: rows of `piece_width` values, sixteen-bit words in
/// the file's order, or packed most significant bit first with each row
/// starting on a byte.
fn unpack(bytes: &[u8], image: &RawImage, rows: usize, big_endian: bool) -> Result<Vec<u16>> {
    let width = image.piece_width;
    let row_bytes = (width * image.bits as usize).div_ceil(8);
    if bytes.len() < row_bytes * rows {
        return Err("a DNG cut short: a strip or tile runs past the end of the file".into());
    }
    let mut out = Vec::with_capacity(width * rows);
    for row in bytes.chunks_exact(row_bytes).take(rows) {
        if image.bits == 16 {
            out.extend(row.as_chunks::<2>().0.iter().map(|pair| {
                if big_endian {
                    u16::from_be_bytes(*pair)
                } else {
                    u16::from_le_bytes(*pair)
                }
            }));
        } else {
            let (mut buffer, mut held) = (0u64, 0u32);
            let mut bytes = row.iter();
            for _ in 0..width {
                while held < image.bits {
                    buffer = buffer << 8 | u64::from(*bytes.next().unwrap_or(&0));
                    held += 8;
                }
                held -= image.bits;
                out.push((buffer >> held) as u16 & ((1u32 << image.bits) - 1) as u16);
            }
        }
    }
    Ok(out)
}

/// The whole raw image, decoded.
fn decode(data: &[u8], image: &RawImage, big_endian: bool) -> Result<Vec<u16>> {
    let mut out = vec![0u16; image.width * image.height];
    for piece in &image.pieces {
        let bytes = piece
            .offset
            .checked_add(piece.length)
            .and_then(|end| data.get(piece.offset..end))
            .ok_or("a DNG cut short: a strip or tile runs past the end of the file")?;
        match image.coding {
            Coding::LosslessJpeg => {
                let jpeg = ljpeg::decode(bytes)?;
                place(&mut out, image, piece, jpeg.samples.into_iter());
            }
            Coding::Uncompressed => {
                let rows = image.piece_height.min(image.height - piece.top);
                let values = unpack(bytes, image, rows, big_endian)?;
                place(&mut out, image, piece, values.into_iter());
            }
        }
    }
    Ok(out)
}

fn read_at(file: &mut File, at: u64, length: u64) -> Result<Vec<u8>> {
    file.seek(SeekFrom::Start(at))?;
    let mut bytes = Vec::new();
    file.take(length).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// How much of the file is read for a header-only read.
const HEADER_BYTES: u64 = 1 << 20;

impl RawDecoder for Dng {
    fn read(&self, path: &Path, pixels: bool) -> Result<Readout> {
        let mut file = File::open(path)?;
        let length = if pixels { u64::MAX } else { HEADER_BYTES };
        let mut data = read_at(&mut file, 0, length)?;
        let parsed = Tiff::new(&data).and_then(|tiff| raw_image(&tiff));
        let (image, meta) = match parsed {
            Ok(parsed) if pixels || !exif_beyond(&data) => parsed,
            Err(error) if pixels => return Err(error),
            // A header read that came up short: the whole file, then.
            _ => {
                data = read_at(&mut file, 0, u64::MAX)?;
                raw_image(&Tiff::new(&data)?)?
            }
        };
        let big_endian = data.starts_with(b"MM");
        let (left, top, width, height) = image.active;
        let mosaic = if pixels {
            let full = decode(&data, &image, big_endian)?;
            Some(crate::canon::cropped(
                &full,
                image.width,
                (left, top, width, height),
            ))
        } else {
            None
        };
        Ok(Readout {
            width,
            height,
            pattern: image.pattern.map(|pattern| pattern_at(pattern, left, top)),
            white_level: image.white_level,
            black_level: Some(image.black_level),
            make: meta.make,
            model: meta.model,
            iso: meta.iso,
            exposure_seconds: meta.exposure_seconds,
            taken: meta.taken,
            taken_offset: meta.taken_offset,
            focal_length_mm: meta.focal_length_mm,
            sensor_temp_c: None,
            mosaic,
        })
    }
}

/// Whether the main IFD's EXIF block starts past what a header read holds:
/// then the whole file is read, so the exposure is not silently lost.
fn exif_beyond(data: &[u8]) -> bool {
    let Ok(tiff) = Tiff::new(data) else {
        return true;
    };
    let Ok(main) = tiff.first_ifd() else {
        return true;
    };
    main.integer(tag::EXIF)
        .is_some_and(|offset| offset as u64 + 2 > data.len() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn makers_are_named_as_libraw_names_them() {
        let cases = [
            (
                ("RICOH IMAGING COMPANY, LTD.", "PENTAX K-3"),
                ("Pentax", "K-3"),
            ),
            (
                ("RICOH IMAGING COMPANY, LTD.", "RICOH GR III"),
                ("Ricoh", "GR III"),
            ),
            (("Leica Camera AG", "LEICA M10"), ("Leica", "M10")),
            (("Leica", "M9 Digital Camera"), ("Leica", "M9")),
            (
                ("Canon", "Canon EOS 5D Mark III"),
                ("Canon", "EOS 5D Mark III"),
            ),
            (("Google", "Pixel 4a"), ("Google", "Pixel 4a")),
            (("RaspberryPi", "RP_imx477"), ("RaspberryPi", "RP_imx477")),
            (("HMD Global", "Nokia 7 plus"), ("Nokia", "7 plus")),
            (("Acme Optics", "Acme Optics X1"), ("Acme Optics", "X1")),
        ];
        for ((make, model), (want_make, want_model)) in cases {
            assert_eq!(
                names(make, model),
                (want_make.to_string(), want_model.to_string()),
                "{make} / {model}"
            );
        }
    }

    fn image(width: usize, bits: u32) -> RawImage {
        RawImage {
            width,
            height: 2,
            bits,
            coding: Coding::Uncompressed,
            piece_width: width,
            piece_height: 2,
            pieces: Vec::new(),
            pattern: Some([0, 1, 1, 2]),
            active: (0, 0, width, 2),
            curve: None,
            white_level: (1 << bits) - 1,
            black_level: 0.0,
        }
    }

    /// Twelve-bit values packed most significant bit first, each row starting
    /// on a fresh byte even when the last one is half used.
    #[test]
    fn packed_rows_unpack_most_significant_bit_first() {
        let three = image(3, 12);
        // 0xabc 0x123 0x456 | 0xfff 0x000 0x801, five bytes a row (4.5 used).
        let bytes = [
            0xab, 0xc1, 0x23, 0x45, 0x60, //
            0xff, 0xf0, 0x00, 0x80, 0x10,
        ];
        assert_eq!(
            unpack(&bytes, &three, 2, false).unwrap(),
            [0xabc, 0x123, 0x456, 0xfff, 0x000, 0x801]
        );
        assert!(unpack(&bytes[..9], &three, 2, false).is_err());
        let words = image(2, 16);
        let bytes = [0x12, 0x34, 0xab, 0xcd, 0, 1, 2, 3];
        assert_eq!(
            unpack(&bytes, &words, 2, true).unwrap(),
            [0x1234, 0xabcd, 0x0001, 0x0203]
        );
        assert_eq!(
            unpack(&bytes, &words, 2, false).unwrap(),
            [0x3412, 0xcdab, 0x0100, 0x0302]
        );
    }

    /// A piece fills its own width row by row, through the linearisation
    /// curve, and what falls past the image's edge is dropped.
    #[test]
    fn a_piece_wraps_at_its_width_and_stops_at_the_edge() {
        let mut image = image(3, 16);
        image.piece_width = 2;
        let mut curve: Vec<u16> = (0..=u16::MAX).collect();
        curve[7] = 700;
        image.curve = Some(curve);
        let mut out = vec![0; 6];
        let right = Piece {
            top: 0,
            left: 2,
            offset: 0,
            length: 0,
        };
        place(&mut out, &image, &right, [5, 6, 7, 8, 9, 10].into_iter());
        assert_eq!(out, [0, 0, 5, 0, 0, 700]);
    }
}

/// Round trips through this crate's own DNG writer.
#[cfg(all(test, feature = "dng-writer"))]
mod round_trip {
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
            exposure_seconds: 300.0,
            iso: 800,
            taken: "2026:08:27 01:28:32",
            offset: Some("+02:00"),
        }
    }

    #[test]
    fn a_written_dng_reads_back_as_it_was_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("frame.dng");
        let mosaic: Vec<u16> = (0..8).map(|i| 2048 + i * 1000).collect();
        write_dng(&path, &frame(&mosaic, Some([2, 1, 1, 0]))).unwrap();
        let read = Dng.read(&path, true).unwrap();
        assert_eq!((read.width, read.height), (4, 2));
        assert_eq!(read.mosaic.as_deref(), Some(&mosaic[..]));
        assert_eq!(read.pattern, Some([2, 1, 1, 0]));
        assert_eq!(read.black_level, Some(2048.0));
        assert_eq!(read.white_level, 16383);
        assert_eq!(
            (read.make.as_str(), read.model.as_str()),
            ("Canon", "EOS 90D")
        );
        assert_eq!(read.iso, Some(800));
        assert_eq!(read.exposure_seconds, Some(300.0));
        assert_eq!(read.taken.unwrap().to_string(), "2026-08-27 01:28:32");
        assert_eq!(read.taken_offset.unwrap().local_minus_utc(), 7200);
        let header = Dng.read(&path, false).unwrap();
        assert_eq!(header.mosaic, None);
        assert_eq!(
            Readout {
                mosaic: None,
                ..read
            },
            header
        );
    }

    /// A monochrome frame is written as one-sample linear raw, and reads
    /// back as a readout with no pattern, as LibRaw reads it.
    #[test]
    fn a_written_monochrome_dng_reads_back_with_no_pattern() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mono.dng");
        let mosaic: Vec<u16> = (0..8).map(|i| 2048 + i * 700).collect();
        write_dng(&path, &frame(&mosaic, None)).unwrap();
        let read = Dng.read(&path, true).unwrap();
        assert_eq!(read.pattern, None);
        assert_eq!(read.mosaic.as_deref(), Some(&mosaic[..]));
        assert_eq!(read.black_level, Some(2048.0));
        let header = Dng.read(&path, false).unwrap();
        assert_eq!(header.pattern, None);
    }
}
