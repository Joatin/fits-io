//! **Nikon's NEF**, read in pure Rust: a TIFF whose raw image sits in a
//! sub-IFD, coded one of three ways.
//!
//! - **Compressed** (lossless or lossy, tag value 34713): each photosite is
//!   the one two to its left (or, starting a row, two above) plus a
//!   Huffman-coded difference, from one of six fixed code tables by bit depth
//!   and kind. Lossy files then pass every value through the linearisation
//!   curve in the maker notes (`0x0096`), and some switch to a second table
//!   at a row the maker notes name. The tables are the ones LibRaw and
//!   dcraw use.
//! - **Uncompressed**, sixteen bits a photosite in the file's byte order.
//! - Packed uncompressed layouts (twelve bits in three halves of a byte, the
//!   Z bodies' fourteen bits in seven bytes) and Nikon's licensed "High
//!   Efficiency" codec are refused with a reason.
//!
//! The black level is in the maker notes (`0x003d`), so a header read knows
//! it. Some bodies record a few columns of padding past the image; those
//! are cut by model, as LibRaw cuts them.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::canon::{Metadata, cropped, pattern_at};
use crate::ljpeg::Huffman;
use crate::tiff::{Ifd, Tiff};
use crate::{RawDecoder, Readout, Result};

/// Reads NEF files: Nikon's raw format.
#[derive(Debug, Clone, Copy, Default)]
pub struct Nef;

mod tag {
    pub const NEW_SUBFILE_TYPE: u16 = 0x00fe;
    pub const WIDTH: u16 = 0x0100;
    pub const HEIGHT: u16 = 0x0101;
    pub const BITS: u16 = 0x0102;
    pub const COMPRESSION: u16 = 0x0103;
    pub const STRIP_OFFSETS: u16 = 0x0111;
    pub const STRIP_BYTE_COUNTS: u16 = 0x0117;
    pub const SUB_IFDS: u16 = 0x014a;
    pub const CFA_REPEAT: u16 = 0x828d;
    pub const CFA_PATTERN: u16 = 0x828e;
    pub const EXIF: u16 = 0x8769;
    pub const MAKER_NOTE: u16 = 0x927c;

    /// Nikon's maker notes.
    pub const BLACK_LEVEL: u16 = 0x003d;
    pub const LINEARIZATION: u16 = 0x0096;
}

/// The six code tables, as JPEG-style specifications: how many codes of
/// each length from 1 to 16, then the symbols. A symbol's low four bits are
/// the difference's length, its high four bits how many low bits of it are
/// left out. In order: 12-bit lossy, its second table after the split,
/// 12-bit lossless, 14-bit lossy, its second table, 14-bit lossless.
const TREES: [[u8; 32]; 6] = [
    [
        0, 1, 5, 1, 1, 1, 1, 1, 1, 2, 0, 0, 0, 0, 0, 0, 5, 4, 3, 6, 2, 7, 1, 0, 8, 9, 11, 10, 12,
        0, 0, 0,
    ],
    [
        0, 1, 5, 1, 1, 1, 1, 1, 1, 2, 0, 0, 0, 0, 0, 0, 0x39, 0x5a, 0x38, 0x27, 0x16, 5, 4, 3, 2,
        1, 0, 11, 12, 12, 0, 0,
    ],
    [
        0, 1, 4, 2, 3, 1, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 5, 4, 6, 3, 7, 2, 8, 1, 9, 0, 10, 11, 12,
        0, 0, 0,
    ],
    [
        0, 1, 4, 3, 1, 1, 1, 1, 1, 2, 0, 0, 0, 0, 0, 0, 5, 6, 4, 7, 8, 3, 9, 2, 1, 0, 10, 11, 12,
        13, 14, 0,
    ],
    [
        0, 1, 5, 1, 1, 1, 1, 1, 1, 1, 2, 0, 0, 0, 0, 0, 8, 0x5c, 0x4b, 0x3a, 0x29, 7, 6, 5, 4, 3,
        2, 1, 0, 13, 14, 0,
    ],
    [
        0, 1, 4, 2, 2, 3, 1, 2, 0, 0, 0, 0, 0, 0, 0, 0, 7, 6, 8, 5, 9, 4, 10, 3, 11, 12, 2, 0, 1,
        13, 14, 0,
    ],
];

fn tree(index: usize) -> Result<Huffman> {
    let spec = &TREES[index];
    let counts: [u8; 16] = spec[..16].try_into()?;
    let total: usize = counts.iter().map(|c| usize::from(*c)).sum();
    Huffman::new(&counts, &spec[16..16 + total])
}

/// Columns a body records past the image, and where the image starts:
/// LibRaw's per-model cuts, for the bodies that write today's NEF. Read as
/// (model, columns cut from the width, rows cut from the height, left
/// margin) — the width cut whatever the margin, as LibRaw cuts it.
const MODEL_CUTS: [(&str, usize, usize, usize); 17] = [
    ("D40X", 4, 3, 0),
    ("D60", 4, 3, 0),
    ("D80", 4, 3, 0),
    ("D3000", 4, 3, 0),
    ("D3", 4, 0, 2),
    ("D3S", 4, 0, 2),
    ("D700", 4, 0, 2),
    ("D3100", 28, 0, 6),
    ("D5000", 42, 0, 0),
    ("D90", 42, 0, 0),
    ("D5100", 44, 0, 0),
    ("D7000", 44, 0, 0),
    ("COOLPIX A", 44, 0, 0),
    ("D3200", 46, 0, 0),
    ("D600", 46, 0, 0),
    ("D610", 46, 0, 0),
    ("D200", 4, 0, 1),
];

/// More of LibRaw's cuts, by the model's start: the D800 and D800E, and the
/// D4 and Df.
fn model_cut(model: &str) -> (usize, usize, usize) {
    if let Some(&(_, right, bottom, left)) = MODEL_CUTS.iter().find(|(name, ..)| *name == model) {
        return (right, bottom, left);
    }
    if model.starts_with("D800") {
        return (46, 0, 0);
    }
    if model == "D4" || model == "Df" {
        return (52, 0, 2);
    }
    if model.starts_with("D300") {
        return (32, 0, 0);
    }
    if model != "D500"
        && ["D40", "D50", "D70"]
            .iter()
            .any(|start| model.starts_with(start))
    {
        return (1, 0, 0);
    }
    (0, 0, 0)
}

/// Nikon writes `NIKON CORPORATION` and `NIKON D5300`; LibRaw, and so the
/// headers made from it, say `Nikon` and `D5300`.
fn names(model: &str) -> (String, String) {
    let model = model
        .strip_prefix("NIKON ")
        .or_else(|| model.strip_prefix("Nikon "))
        .unwrap_or(model);
    ("Nikon".to_string(), model.trim().to_string())
}

/// How a raw image's bytes are laid out, told apart by their count as
/// LibRaw tells them apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Layout {
    /// Huffman coded, through the linearisation block.
    Coded,
    /// Sixteen-bit words in the file's order.
    Words,
    /// Sixteen-bit big-endian words holding the value four bits up.
    WordsShifted,
    /// Twelve bits a photosite, most significant first, row after row.
    Packed,
    /// Twelve bits a photosite, most significant first, and a byte of
    /// nothing after every ten photosites: the D100's.
    PackedTens,
    /// Twelve bits a photosite, two in three bytes low nibble first, each
    /// row padded to a whole sixteen bytes: an uncompressed twelve-bit NEF
    /// of today's bodies.
    PackedPadded,
    Unreadable(&'static str),
}

fn layout(compression: i64, width: usize, height: usize, bits: u32, bytes: usize) -> Layout {
    let pixels = width * height;
    match compression {
        34713 if width.div_ceil(10) * 16 * height == bytes => Layout::PackedTens,
        34713 if pixels * 3 == bytes * 2 => {
            Layout::Unreadable("a packed NEF, which this decoder does not read yet")
        }
        34713 if pixels * 3 == bytes => {
            Layout::Unreadable("a Nikon sRAW: a demosaiced image, not the sensor's mosaic")
        }
        34713 if pixels * 2 == bytes => Layout::WordsShifted,
        34713 if padded_row(width) * height == bytes => Layout::PackedPadded,
        34713 => Layout::Coded,
        1 if bits >= 14 && pixels * 2 == bytes => Layout::Words,
        1 if bits == 12 && width.is_multiple_of(2) && pixels * 3 / 2 <= bytes => Layout::Packed,
        1 => Layout::Unreadable("a packed uncompressed NEF, which this decoder does not read yet"),
        _ => Layout::Unreadable("a NEF of a compression this decoder does not know"),
    }
}

/// The bytes of a row of `width` twelve-bit photosites, padded to sixteen.
fn padded_row(width: usize) -> usize {
    (width * 3 / 2).div_ceil(16) * 16
}

/// Twelve-bit photosites, most significant bit first, `row_bytes` a row
/// of which the photosites take the first `width * 3 / 2` — or, `tens`, a
/// byte of nothing after each ten of them.
fn unpack_msb(data: &[u8], width: usize, height: usize, row_bytes: usize, tens: bool) -> Vec<u16> {
    let mut out = Vec::with_capacity(width * height);
    for row in data.chunks(row_bytes).take(height) {
        let groups: Vec<&[u8]> = if tens {
            row.chunks(16)
                .map(|group| &group[..group.len().min(15)])
                .collect()
        } else {
            vec![row]
        };
        let mut taken = 0;
        'row: for group in groups {
            for three in group.as_chunks::<3>().0 {
                if taken == width {
                    break 'row;
                }
                let [a, b, c] = three.map(u16::from);
                out.push(a << 4 | b >> 4);
                out.push((b & 0xf) << 8 | c);
                taken += 2;
            }
        }
    }
    out
}

/// Twelve-bit photosites two in three bytes, the first in the first byte
/// and the low nibble of the second, rows `row_bytes` apart.
fn unpack_padded(data: &[u8], width: usize, height: usize, row_bytes: usize) -> Vec<u16> {
    let mut out = Vec::with_capacity(width * height);
    for row in data.chunks(row_bytes).take(height) {
        for three in row[..(width * 3 / 2).min(row.len())].as_chunks::<3>().0 {
            let [a, b, c] = three.map(u16::from);
            out.push((b & 0xf) << 8 | a);
            out.push(c << 4 | b >> 4);
        }
    }
    out
}

/// What the TIFF and the maker notes say about the raw image.
struct RawImage {
    width: usize,
    height: usize,
    bits: u32,
    compression: i64,
    offset: u64,
    length: u64,
    pattern: [u8; 4],
    big_endian: bool,
}

/// The raw image's sub-IFD: full size, not a preview.
fn raw_image(tiff: &Tiff, big_endian: bool) -> Result<RawImage> {
    let ifd0 = tiff.first_ifd()?;
    let offsets = ifd0
        .integers(tag::SUB_IFDS)
        .ok_or("a NEF with no sub-IFDs")?;
    let mut best: Option<(usize, Ifd)> = None;
    for offset in offsets {
        let Ok(ifd) = tiff.ifd(usize::try_from(offset)?) else {
            continue;
        };
        if ifd.integer(tag::NEW_SUBFILE_TYPE).unwrap_or(0) != 0 {
            continue;
        }
        let pixels = ifd.integer(tag::WIDTH).unwrap_or(0) * ifd.integer(tag::HEIGHT).unwrap_or(0);
        let pixels = usize::try_from(pixels).unwrap_or(0);
        if best.as_ref().is_none_or(|(most, _)| pixels > *most) {
            best = Some((pixels, ifd));
        }
    }
    let (_, raw) = best.ok_or("a NEF with no raw image")?;
    let number = |tag: u16, what: &str| -> Result<i64> {
        raw.integer(tag)
            .ok_or_else(|| format!("a NEF raw image with no {what}").into())
    };
    let strips = raw
        .integers(tag::STRIP_OFFSETS)
        .ok_or("a NEF raw image with no offset")?;
    let counts = raw
        .integers(tag::STRIP_BYTE_COUNTS)
        .ok_or("a NEF raw image with no length")?;
    // Strips one after another, read as one run.
    let mut end = *strips.first().ok_or("a NEF raw image with no offset")?;
    for (offset, count) in strips.iter().zip(&counts) {
        if *offset != end {
            return Err("a NEF raw image in strips that are not contiguous".into());
        }
        end += count;
    }
    let pattern = match (
        raw.integers(tag::CFA_REPEAT),
        raw.integers(tag::CFA_PATTERN),
    ) {
        (Some(repeat), Some(colours)) if repeat == [2, 2] && colours.len() == 4 => {
            let mut pattern = [0u8; 4];
            for (slot, colour) in pattern.iter_mut().zip(&colours) {
                *slot = u8::try_from(*colour)
                    .ok()
                    .filter(|c| *c <= 2)
                    .ok_or("a NEF colour pattern that is not red, green and blue")?;
            }
            pattern
        }
        _ => [0, 1, 1, 2],
    };
    Ok(RawImage {
        width: usize::try_from(number(tag::WIDTH, "width")?)?,
        height: usize::try_from(number(tag::HEIGHT, "height")?)?,
        bits: u32::try_from(number(tag::BITS, "bit depth")?)?,
        compression: number(tag::COMPRESSION, "compression")?,
        offset: u64::try_from(strips[0])?,
        length: u64::try_from(end - strips[0])?,
        pattern,
        big_endian,
    })
}

/// Nikon's maker notes: `Nikon\0`, a version, then a TIFF of their own whose
/// offsets count from its header.
fn maker_notes(exif: &Ifd, data: &[u8]) -> Option<(usize, bool)> {
    let entry = exif.entry(tag::MAKER_NOTE)?;
    let bytes = exif.bytes(&entry)?;
    if !bytes.starts_with(b"Nikon\0") {
        return None;
    }
    // Where the bytes are in the file: their offset from `data`'s start.
    let start = bytes.as_ptr() as usize - data.as_ptr() as usize + 10;
    let big_endian = data.get(start..start + 2)? == b"MM";
    Some((start, big_endian))
}

/// The linearisation block, the black level, in the maker notes.
struct Notes {
    linearization: Option<Vec<u8>>,
    black: Option<[u16; 4]>,
}

fn notes(data: &[u8], exif: &Ifd) -> Notes {
    let mut found = Notes {
        linearization: None,
        black: None,
    };
    let Some((start, _)) = maker_notes(exif, data) else {
        return found;
    };
    let Ok(tiff) = Tiff::new(&data[start..]) else {
        return found;
    };
    let Ok(notes) = tiff.first_ifd() else {
        return found;
    };
    found.linearization = notes
        .entry(tag::LINEARIZATION)
        .and_then(|entry| notes.bytes(&entry))
        .map(<[u8]>::to_vec);
    found.black = notes
        .integers(tag::BLACK_LEVEL)
        .and_then(|words| (words.len() >= 4).then(|| std::array::from_fn(|i| words[i] as u16)));
    found
}

/// The black level as LibRaw makes it: the four values' least, plus each
/// value's excess over it, all quartered on a twelve-bit image — whole
/// numbers each — then the mean.
fn black_level(values: [u16; 4], bits: u32, quartered: bool) -> f64 {
    let least = *values.iter().min().unwrap_or(&0);
    let excess = values.map(|v| v - least);
    let (least, excess) = if quartered && bits == 12 {
        (least / 4, excess.map(|e| e / 4))
    } else {
        (least, excess)
    };
    f64::from(least) + excess.iter().map(|e| f64::from(*e)).sum::<f64>() / 4.0
}

/// An MSB-first bit reader with no byte stuffing.
struct Bits<'a> {
    data: &'a [u8],
    next: usize,
    buffer: u64,
    held: u32,
}

impl<'a> Bits<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            next: 0,
            buffer: 0,
            held: 0,
        }
    }

    fn refill(&mut self) {
        while self.held <= 56 {
            let byte = self.data.get(self.next).copied().unwrap_or(0);
            self.next += 1;
            self.buffer |= u64::from(byte) << (56 - self.held);
            self.held += 8;
        }
    }

    fn bits(&mut self, count: u32) -> u32 {
        if count == 0 {
            return 0;
        }
        if self.held < count {
            self.refill();
        }
        let value = (self.buffer >> (64 - count)) as u32;
        self.buffer <<= count;
        self.held -= count;
        value
    }

    fn symbol(&mut self, table: &Huffman) -> Result<u8> {
        if self.held < 16 {
            self.refill();
        }
        let (length, symbol) = table.code((self.buffer >> 48) as u32);
        if length == 0 {
            return Err("a NEF code that is in no table".into());
        }
        self.buffer <<= length;
        self.held -= u32::from(length);
        Ok(symbol)
    }

    fn past_end(&self) -> bool {
        self.next > self.data.len() + 8
    }
}

/// The linearisation block's parts: which coder, the starting predictions,
/// the curve, and the row the second table starts at.
struct Linearization {
    lossless: bool,
    predictions: [[u16; 2]; 2],
    curve: Vec<u16>,
    split: usize,
}

fn be16(data: &[u8], at: usize, big_endian: bool) -> Result<u16> {
    let bytes: [u8; 2] = data
        .get(at..at + 2)
        .ok_or("a NEF linearisation block cut short")?
        .try_into()?;
    Ok(if big_endian {
        u16::from_be_bytes(bytes)
    } else {
        u16::from_le_bytes(bytes)
    })
}

fn linearization(block: &[u8], bits: u32, big_endian: bool) -> Result<Linearization> {
    let version = (
        *block.first().ok_or("an empty NEF linearisation block")?,
        *block.get(1).ok_or("a NEF linearisation block cut short")?,
    );
    let mut at = 2;
    if version.0 == 0x49 || version.1 == 0x58 {
        at += 2110;
    }
    let word = |offset: usize| be16(block, offset, big_endian);
    let predictions = [[word(at)?, word(at + 2)?], [word(at + 4)?, word(at + 6)?]];
    at += 8;
    // The curve starts as the identity; LibRaw's is 65 536 long.
    let mut curve: Vec<u16> = (0..=u16::MAX).collect();
    let full = (1usize << bits) & 0x7fff;
    let size = usize::from(word(at)?);
    at += 2;
    let mut step = full;
    if size > 1 {
        step = full / (size - 1);
    }
    let mut split = 0;
    if version.0 == 0x44 && (version.1 == 0x20 || (version.1 == 0x40 && step > 3)) && step > 0 {
        let (mut step, mut full) = (step, full);
        if version.1 == 0x40 {
            step /= 4;
            full /= 4;
        }
        if step == 0 {
            return Err("a NEF curve with no step".into());
        }
        for i in 0..size {
            curve[i * step] = word(at + 2 * i)?;
        }
        for i in 0..full {
            let base = i - i % step;
            let (here, next) = (u32::from(curve[base]), u32::from(curve[base + step]));
            let fraction = (i % step) as u32;
            curve[i] = ((here * (step as u32 - fraction) + next * fraction) / step as u32) as u16;
        }
    } else if version.0 != 0x46 && size <= 0x4001 {
        for (i, slot) in curve.iter_mut().take(size).enumerate() {
            *slot = word(at + 2 * i)?;
        }
    }
    if version.0 == 0x44 && (version.1 == 0x20 || version.1 == 0x40) {
        split = usize::from(word(562)?);
    }
    Ok(Linearization {
        lossless: version.0 == 0x46,
        predictions,
        curve,
        split,
    })
}

/// Decode a compressed NEF: `width × height` photosites.
fn decompress(
    data: &[u8],
    lin: &Linearization,
    width: usize,
    height: usize,
    bits: u32,
) -> Result<Vec<u16>> {
    let mut index = if lin.lossless { 2 } else { 0 };
    if bits == 14 {
        index += 3;
    }
    let mut table = tree(index)?;
    let mut predictions = lin.predictions;
    let mut stream = Bits::new(data);
    let mut out = vec![0u16; width * height];
    for row in 0..height {
        if lin.split > 0 && row == lin.split {
            table = tree(index + 1)?;
        }
        let mut horizontal = [0u16; 2];
        for column in 0..width {
            let symbol = stream.symbol(&table)?;
            let length = u32::from(symbol & 15);
            let shift = u32::from(symbol >> 4);
            let raw = stream.bits(length.saturating_sub(shift));
            let mut difference = ((((raw << 1) + 1) << shift) >> 1) as i32;
            if length > 0 && difference & (1 << (length - 1)) == 0 {
                difference -= (1 << length) - i32::from(shift == 0);
            }
            let slot = column & 1;
            if column < 2 {
                predictions[row & 1][column] =
                    predictions[row & 1][column].wrapping_add(difference as u16);
                horizontal[column] = predictions[row & 1][column];
            } else {
                horizontal[slot] = horizontal[slot].wrapping_add(difference as u16);
            }
            let value = (horizontal[slot] as i16).clamp(0, 0x3fff) as usize;
            out[row * width + column] = lin.curve[value];
        }
        if stream.past_end() {
            return Err("a NEF cut short: its raw image ends mid-row".into());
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

/// How much of the file is read for its header.
const HEADER_BYTES: u64 = 1 << 20;

impl RawDecoder for Nef {
    fn read(&self, path: &Path, pixels: bool) -> Result<Readout> {
        let mut file = File::open(path)?;
        let mut header = read_at(&mut file, 0, HEADER_BYTES)?;
        let parse = |header: &[u8]| -> Result<(RawImage, Metadata, Notes)> {
            let tiff = Tiff::new(header)?;
            let big_endian = header.starts_with(b"MM");
            let raw = raw_image(&tiff, big_endian)?;
            let ifd0 = tiff.first_ifd()?;
            let mut meta = Metadata::default();
            meta.read_main(&ifd0);
            let exif = ifd0.pointed(tag::EXIF).ok_or("a NEF with no EXIF")?;
            meta.read_exif(&exif);
            let notes = notes(header, &exif);
            let coded = layout(
                raw.compression,
                raw.width,
                raw.height,
                raw.bits,
                raw.length as usize,
            ) == Layout::Coded;
            if notes.linearization.is_none() && coded {
                return Err("a compressed NEF with no linearisation block".into());
            }
            Ok((raw, meta, notes))
        };
        let (raw, mut meta, notes) = match parse(&header) {
            Ok(parsed) => parsed,
            Err(_) => {
                header = read_at(&mut file, 0, u64::MAX)?;
                parse(&header)?
            }
        };
        if !meta.make.to_ascii_uppercase().starts_with("NIKON") {
            return Err("not a Nikon NEF".into());
        }
        let (make, model) = names(&meta.model);
        meta.make = make;
        meta.model = model;
        if !matches!(raw.bits, 12 | 14) {
            return Err(format!("a NEF of {} bits a photosite", raw.bits).into());
        }

        let layout = layout(
            raw.compression,
            raw.width,
            raw.height,
            raw.bits,
            raw.length as usize,
        );
        if let Layout::Unreadable(why) = layout {
            return Err(why.into());
        }
        // A row of ten-photosite groups holds a whole number of them, more
        // than the TIFF's width; LibRaw reads the D100's as its width and
        // three more.
        let readout_width = if layout == Layout::PackedTens {
            raw.width.div_ceil(10) * 10
        } else {
            raw.width
        };
        let (cut_width, cut_bottom, left) = if layout == Layout::PackedTens && meta.model == "D100"
        {
            (readout_width - raw.width - 3, 0, 0)
        } else {
            model_cut(&meta.model)
        };
        let crop_width = readout_width
            .checked_sub(cut_width)
            .filter(|width| left + width <= readout_width)
            .ok_or("a NEF narrower than its cut")?;
        let crop_height = raw
            .height
            .checked_sub(cut_bottom)
            .ok_or("a NEF shorter than its cut")?;
        // An odd margin moves on by one photosite, as LibRaw moves it.
        let (left, crop_width) = (left + left % 2, crop_width - left % 2);
        let area = (left, 0, crop_width, crop_height);
        // A twelve-bit image has its black level recorded for fourteen bits,
        // and LibRaw quarters it — for the loaders that read twelve bits as
        // they are (coded and packed), on any Nikon but a COOLPIX.
        let quartered = matches!(
            layout,
            Layout::Coded | Layout::Packed | Layout::PackedTens | Layout::PackedPadded
        ) && !meta.model.starts_with("COOLPIX");
        let black = notes
            .black
            .map(|values| black_level(values, raw.bits, quartered));

        let mosaic = if pixels {
            let data = read_at(&mut file, raw.offset, raw.length)?;
            if (data.len() as u64) < raw.length {
                return Err("a NEF cut short: its raw image runs past the end of the file".into());
            }
            let full = match layout {
                Layout::Words => words(&data, raw.big_endian),
                Layout::Packed => {
                    unpack_msb(&data, raw.width, raw.height, raw.width * 3 / 2, false)
                }
                Layout::PackedTens => unpack_msb(
                    &data,
                    readout_width,
                    raw.height,
                    readout_width / 10 * 16,
                    true,
                ),
                Layout::PackedPadded => {
                    unpack_padded(&data, raw.width, raw.height, padded_row(raw.width))
                }
                Layout::WordsShifted => words(&data, true).into_iter().map(|v| v >> 4).collect(),
                Layout::Coded => {
                    if data.get(6..21) == Some(b"CONTACT_INTOPIX") {
                        return Err("a NEF in Nikon's High Efficiency codec, which this decoder does not read".into());
                    }
                    let block = notes
                        .linearization
                        .as_deref()
                        .ok_or("a compressed NEF with no linearisation block")?;
                    let lin = linearization(block, raw.bits, raw.big_endian)?;
                    decompress(&data, &lin, raw.width, raw.height, raw.bits)?
                }
                Layout::Unreadable(why) => return Err(why.into()),
            };
            if full.len() < readout_width * raw.height {
                return Err("a NEF raw image shorter than its size".into());
            }
            Some(cropped(&full, readout_width, area))
        } else {
            None
        };

        Ok(Readout {
            width: crop_width,
            height: crop_height,
            pattern: Some(pattern_at(raw.pattern, left, 0)),
            white_level: (1u32 << raw.bits) - 1,
            black_level: black.or(pixels.then_some(0.0)),
            make: meta.make,
            model: meta.model,
            iso: meta.iso,
            exposure_seconds: meta.exposure_seconds,
            taken: meta.taken,
            taken_offset: meta.taken_offset,
            focal_length_mm: meta.focal_length_mm,
            sensor_temp_c: meta.sensor_temp_c,
            mosaic,
        })
    }
}

/// Sixteen-bit words, one a photosite.
fn words(data: &[u8], big_endian: bool) -> Vec<u16> {
    data.as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            if big_endian {
                u16::from_be_bytes(*pair)
            } else {
                u16::from_le_bytes(*pair)
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two photosites in three bytes: most significant first (0xabc,
    /// 0xdef), or the D100's with a byte of nothing after ten, or today's
    /// low nibble first, each row padded.
    #[test]
    fn packed_rows_unpack_as_libraw_unpacks_them() {
        assert_eq!(
            unpack_msb(&[0xab, 0xcd, 0xef, 0x12, 0x34, 0x56], 4, 1, 6, false),
            [0xabc, 0xdef, 0x123, 0x456]
        );
        let mut tens = [0x11, 0x12, 0x22].repeat(5);
        tens.push(0xff);
        let row = unpack_msb(&tens, 10, 1, 16, true);
        assert_eq!(row, [0x111, 0x222].repeat(5));
        let mut padded = vec![0xbc, 0xfa, 0xde];
        padded.resize(16, 0xee);
        padded.extend([0x23, 0x61, 0x45]);
        padded.resize(32, 0xee);
        assert_eq!(
            unpack_padded(&padded, 2, 2, 16),
            [0xabc, 0xdef, 0x123, 0x456]
        );
    }

    #[test]
    fn every_code_table_is_a_valid_huffman_table() {
        for index in 0..TREES.len() {
            assert!(tree(index).is_ok(), "table {index}");
        }
    }

    #[test]
    fn names_are_libraws() {
        assert_eq!(
            names("NIKON D5300"),
            ("Nikon".to_string(), "D5300".to_string())
        );
        assert_eq!(names("NIKON Z 6"), ("Nikon".to_string(), "Z 6".to_string()));
    }

    #[test]
    fn the_black_level_is_quartered_for_twelve_bits_after_its_least_is_taken() {
        assert_eq!(black_level([600, 600, 600, 600], 14, true), 600.0);
        assert_eq!(black_level([600, 600, 600, 600], 12, true), 150.0);
        assert_eq!(black_level([601, 600, 603, 600], 12, true), 150.0);
        assert_eq!(black_level([1008, 1008, 1010, 1008], 14, true), 1008.5);
    }

    #[test]
    fn model_cuts_are_libraws() {
        assert_eq!(model_cut("D5100"), (44, 0, 0));
        assert_eq!(model_cut("D800E"), (46, 0, 0));
        assert_eq!(model_cut("D500"), (0, 0, 0));
        assert_eq!(model_cut("D5300"), (0, 0, 0));
        assert_eq!(model_cut("D70s"), (1, 0, 0));
        assert_eq!(model_cut("Z 6"), (0, 0, 0));
    }
}
