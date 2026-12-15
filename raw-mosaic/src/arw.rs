//! **Sony's ARW**, read in pure Rust: a TIFF whose raw image sits in a
//! sub-IFD, stored one of three ways.
//!
//! - **Compressed** (`32767`, one byte a photosite): Sony's lossy coding.
//!   Each row is cut into blocks of sixteen bytes holding sixteen photosites
//!   of one colour, every other column: the block's largest and smallest
//!   values in eleven bits each, where they sit, and the other fourteen as
//!   seven-bit steps above the smallest, scaled up when the block's range
//!   needs it. The eleven-bit values then pass through the tone curve the
//!   raw IFD gives (`0x7010`) to fourteen bits.
//! - **Uncompressed**, sixteen bits a photosite in the file's byte order.
//! - **Lossless** (`7`), in tiles: each tile a lossless JPEG whose every
//!   sample is a 2×2 square of photosites.
//!
//! The black level is in the raw IFD (`0x7310`) on recent bodies, and in
//! the "SR2" private block on all of them — a block Sony scrambles with a
//! key-driven pad, unscrambled here. The sensor temperature is in a maker
//! note behind a byte cipher. Packed layouts, Sony's first ARW (the
//! DSLR-A100's) and pixel-shift ARQ files are refused with a reason.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::canon::{Metadata, cropped, pattern_at};
use crate::ljpeg;
use crate::tiff::{Ifd, Tiff};
use crate::{RawDecoder, Readout, Result};

/// Reads ARW files: Sony's raw format.
#[derive(Debug, Clone, Copy, Default)]
pub struct Arw;

mod tag {
    pub const NEW_SUBFILE_TYPE: u16 = 0x00fe;
    pub const WIDTH: u16 = 0x0100;
    pub const HEIGHT: u16 = 0x0101;
    pub const COMPRESSION: u16 = 0x0103;
    pub const STRIP_OFFSETS: u16 = 0x0111;
    pub const SAMPLES: u16 = 0x0115;
    pub const STRIP_BYTE_COUNTS: u16 = 0x0117;
    pub const TILE_WIDTH: u16 = 0x0142;
    pub const TILE_LENGTH: u16 = 0x0143;
    pub const TILE_OFFSETS: u16 = 0x0144;
    pub const TILE_BYTE_COUNTS: u16 = 0x0145;
    pub const SUB_IFDS: u16 = 0x014a;
    pub const CFA_REPEAT: u16 = 0x828d;
    pub const CFA_PATTERN: u16 = 0x828e;
    pub const EXIF: u16 = 0x8769;
    pub const MAKER_NOTE: u16 = 0x927c;
    /// IFD0's pointer to the SR2 private IFD.
    pub const DNG_PRIVATE: u16 = 0xc634;

    /// The raw IFD's tone curve for compressed files.
    pub const TONE_CURVE: u16 = 0x7010;
    /// Black levels: per position of the 2×2 pattern, and per channel.
    pub const BLACK_LEVELS: u16 = 0x7310;
    pub const CHANNEL_BLACKS: u16 = 0x7300;

    /// The SR2 private IFD: where the scrambled block is, its length, its key.
    pub const SR2_OFFSET: u16 = 0x7200;
    pub const SR2_LENGTH: u16 = 0x7201;
    pub const SR2_KEY: u16 = 0x7221;

    /// The maker note block with the sensor temperature.
    pub const TEMPERATURE_BLOCK: u16 = 0x9403;
}

/// How a raw image's bytes are laid out, told apart by their count as
/// LibRaw tells them apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Layout {
    /// Sony's lossy blocks, one byte a photosite.
    Compressed,
    /// Sixteen-bit words in the file's order.
    Words,
    /// Lossless JPEG tiles.
    Tiles,
    /// The DSLR-A100's first ARW: Huffman-coded differences, column by
    /// column from the right.
    First,
    Unreadable(&'static str),
}

fn layout(raw: &RawImage) -> Layout {
    let pixels = raw.width * raw.height;
    match raw.compression {
        FIRST_ARW => Layout::First,
        _ if raw.samples == 4 => {
            Layout::Unreadable("a pixel-shift ARQ: four images, not one mosaic")
        }
        32767 if raw.length == pixels => Layout::Compressed,
        32767 | 1 if raw.length == pixels * 2 => Layout::Words,
        32767 | 1 => Layout::Unreadable("a packed ARW, which this decoder does not read yet"),
        7 if raw.tiles.is_some() => Layout::Tiles,
        _ => Layout::Unreadable("an ARW of a compression this decoder does not know"),
    }
}

/// A tiled raw image: the tile size, and each tile's offset and length, in
/// rows of tiles left to right.
struct Tiles {
    width: usize,
    length: usize,
    offsets: Vec<u64>,
    counts: Vec<u64>,
}

/// What the TIFF says about the raw image.
struct RawImage {
    width: usize,
    height: usize,
    samples: i64,
    compression: i64,
    offset: u64,
    length: usize,
    tiles: Option<Tiles>,
    pattern: [u8; 4],
    curve: Option<[u16; 4]>,
    black_levels: Option<[u16; 4]>,
}

/// A compression of our own for the A100's first ARW, which says none.
const FIRST_ARW: i64 = -1;

/// The DSLR-A100's readout, as LibRaw takes it: 3881 columns of 2608 rows
/// coded, of which the last row is not kept.
const A100_READOUT: (usize, usize) = (3881, 2608);

/// The raw image's sub-IFD: full size, not a preview.
fn raw_image(tiff: &Tiff) -> Result<RawImage> {
    let ifd0 = tiff.first_ifd()?;
    // The A100's first ARW has no raw IFD: where the sub-IFD pointer would
    // be is where its coded data starts, as LibRaw reads it.
    if ifd0.ascii(crate::canon::tag::MODEL).as_deref() == Some("DSLR-A100")
        && ifd0.integer(tag::WIDTH) == Some(3872)
        && let Some(offset) = ifd0.integer(tag::SUB_IFDS)
    {
        return Ok(RawImage {
            width: A100_READOUT.0,
            height: A100_READOUT.1,
            samples: 1,
            compression: FIRST_ARW,
            offset: u64::try_from(offset)?,
            length: 0,
            tiles: None,
            pattern: [1, 0, 2, 1],
            curve: None,
            black_levels: None,
        });
    }
    let offsets = ifd0
        .integers(tag::SUB_IFDS)
        .ok_or("an ARW with no sub-IFDs")?;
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
    let (_, raw) = best.ok_or("an ARW with no raw image")?;
    let number = |tag: u16, what: &str| -> Result<i64> {
        raw.integer(tag)
            .ok_or_else(|| format!("an ARW raw image with no {what}").into())
    };
    let tiles = match (
        raw.integer(tag::TILE_WIDTH),
        raw.integer(tag::TILE_LENGTH),
        raw.integers(tag::TILE_OFFSETS),
        raw.integers(tag::TILE_BYTE_COUNTS),
    ) {
        (Some(width), Some(length), Some(offsets), Some(counts))
            if width > 0 && length > 0 && offsets.len() == counts.len() =>
        {
            Some(Tiles {
                width: usize::try_from(width)?,
                length: usize::try_from(length)?,
                offsets: offsets
                    .iter()
                    .map(|o| u64::try_from(*o))
                    .collect::<std::result::Result<_, _>>()?,
                counts: counts
                    .iter()
                    .map(|c| u64::try_from(*c))
                    .collect::<std::result::Result<_, _>>()?,
            })
        }
        _ => None,
    };
    let (offset, length) = if tiles.is_some() {
        (0, 0)
    } else {
        let strips = raw
            .integers(tag::STRIP_OFFSETS)
            .ok_or("an ARW raw image with no offset")?;
        let counts = raw
            .integers(tag::STRIP_BYTE_COUNTS)
            .ok_or("an ARW raw image with no length")?;
        let mut end = *strips.first().ok_or("an ARW raw image with no offset")?;
        for (offset, count) in strips.iter().zip(&counts) {
            if *offset != end {
                return Err("an ARW raw image in strips that are not contiguous".into());
            }
            end += count;
        }
        (u64::try_from(strips[0])?, usize::try_from(end - strips[0])?)
    };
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
                    .ok_or("an ARW colour pattern that is not red, green and blue")?;
            }
            pattern
        }
        _ => [0, 1, 1, 2],
    };
    Ok(RawImage {
        width: usize::try_from(number(tag::WIDTH, "width")?)?,
        height: usize::try_from(number(tag::HEIGHT, "height")?)?,
        samples: raw.integer(tag::SAMPLES).unwrap_or(1),
        compression: number(tag::COMPRESSION, "compression")?,
        offset,
        length,
        tiles,
        pattern,
        curve: four(raw.integers(tag::TONE_CURVE)),
        black_levels: four(raw.integers(tag::BLACK_LEVELS)),
    })
}

fn four(values: Option<Vec<i64>>) -> Option<[u16; 4]> {
    let values = values?;
    (values.len() >= 4).then(|| std::array::from_fn(|i| values[i] as u16))
}

/// The pad Sony scrambles its SR2 block with: a 127-word shift register
/// seeded from the key, stepped once a word. The words are XORed into the
/// block big-end first.
struct Pad {
    words: [u32; 128],
    at: usize,
}

impl Pad {
    fn new(mut key: u32) -> Self {
        let mut words = [0u32; 128];
        for word in words.iter_mut().take(4) {
            key = key.wrapping_mul(48_828_125).wrapping_add(1);
            *word = key;
        }
        words[3] = words[3] << 1 | (words[0] ^ words[2]) >> 31;
        for p in 4..127 {
            words[p] = (words[p - 4] ^ words[p - 2]) << 1 | (words[p - 3] ^ words[p - 1]) >> 31;
        }
        Self { words, at: 127 }
    }

    fn next(&mut self) -> u32 {
        let p = self.at;
        let word = self.words[(p + 1) & 127] ^ self.words[(p + 65) & 127];
        self.words[p & 127] = word;
        self.at += 1;
        word
    }

    /// Unscramble `block` in place, whole words only.
    fn apply(&mut self, block: &mut [u8]) {
        for word in block.as_chunks_mut::<4>().0 {
            for (byte, pad) in word.iter_mut().zip(self.next().to_be_bytes()) {
                *byte ^= pad;
            }
        }
    }
}

/// A four-byte value in the file's order, as an IFD entry holds it inline.
fn inline_u32(ifd: &Ifd, tag: u16, big_endian: bool) -> Option<u32> {
    let entry = ifd.entry(tag)?;
    let bytes: [u8; 4] = ifd.bytes(&entry)?.get(..4)?.try_into().ok()?;
    Some(if big_endian {
        u32::from_be_bytes(bytes)
    } else {
        u32::from_le_bytes(bytes)
    })
}

/// The black levels in the SR2 block: per channel (`0x7300`) and per
/// position (`0x7310`), in the order the block lists them.
fn sr2_blacks(data: &[u8], ifd0: &Ifd, big_endian: bool) -> Vec<(u16, [u16; 4])> {
    let found = || -> Option<Vec<(u16, [u16; 4])>> {
        let private_at = inline_u32(ifd0, tag::DNG_PRIVATE, big_endian)? as usize;
        let private = Tiff::with_order(data, big_endian).ifd(private_at).ok()?;
        let offset = usize::try_from(private.integer(tag::SR2_OFFSET)?).ok()?;
        let length = usize::try_from(private.integer(tag::SR2_LENGTH)?).ok()?;
        let key = inline_u32(&private, tag::SR2_KEY, big_endian)?;
        if length >= 10_240_000 {
            return None;
        }
        let end = offset.checked_add(length)?;
        // The block's offsets count from the file's start: put it back where
        // it was, unscrambled, so they still do.
        let mut block = vec![0u8; end];
        block[offset..].copy_from_slice(data.get(offset..end)?);
        Pad::new(key).apply(&mut block[offset..]);
        let sr2 = Tiff::with_order(&block, big_endian).ifd(offset).ok()?;
        Some(
            [tag::CHANNEL_BLACKS, tag::BLACK_LEVELS]
                .into_iter()
                .filter_map(|tag| Some((tag, four(sr2.integers(tag))?)))
                .collect(),
        )
    };
    found().unwrap_or_default()
}

/// The black level as LibRaw keeps it: a common part and each channel's
/// excess over it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Black {
    common: u32,
    channels: [u32; 4],
}

impl Black {
    /// Per position: the least is the common part.
    fn positions(&mut self, values: [u16; 4]) {
        let least = *values.iter().min().unwrap_or(&0);
        self.common = u32::from(least);
        self.channels = values.map(|v| u32::from(v - least));
    }

    fn level(&self) -> f64 {
        f64::from(self.common) + self.channels.iter().map(|c| f64::from(*c)).sum::<f64>() / 4.0
    }
}

/// Sony's maker notes: sometimes after a `SONY DSC ` header, their offsets
/// counting from the file's start either way.
fn maker_notes<'a>(tiff: &Tiff<'a>, data: &[u8], exif: &Ifd) -> Option<Ifd<'a>> {
    let entry = exif.entry(tag::MAKER_NOTE)?;
    let bytes = exif.bytes(&entry)?;
    let start = bytes.as_ptr() as usize - data.as_ptr() as usize;
    let start = if bytes.starts_with(b"SONY") {
        start + 12
    } else {
        start
    };
    tiff.ifd(start).ok()
}

/// Sony's maker note cipher undone: each byte below 249 was cubed modulo
/// 249, so its 55th power modulo 249 gives it back.
fn decipher(byte: u8) -> u8 {
    if byte >= 249 {
        return byte;
    }
    let mut result: u32 = 1;
    for _ in 0..55 {
        result = result * u32::from(byte) % 249;
    }
    result as u8
}

/// The sensor temperature, in whole degrees, where the body records it.
fn temperature(notes: &Ifd, model: &str) -> Option<f64> {
    if model == "ILCE-7C" {
        return None;
    }
    let entry = notes.entry(tag::TEMPERATURE_BLOCK)?;
    let block = notes.bytes(&entry)?;
    if block.len() < 6 || matches!(decipher(block[4]), 0x00 | 0x94) {
        return None;
    }
    Some(f64::from(decipher(block[5]) as i8))
}

/// The image's size after LibRaw's per-camera cuts, by the raw image's
/// width (and, for two bodies, the model): columns past the image on the
/// right, rows at the bottom.
fn crop_size(model: &str, width: usize, height: usize) -> (usize, usize) {
    match width {
        4288 => (width - 32, height),
        4600 if model == "DSLR-A350" => (width, height - 4),
        4928 if height < 3280 => (width - 8, height),
        5504 => (width - if height > 3664 { 8 } else { 32 }, height),
        6048 if model.contains("RX1") || model.contains("A99") => (width - 30, height),
        6048 => (width - 24, height),
        7392 => (width - 30, height),
        8000 | 9600 => (width - 32, height),
        8704 if model == "ILCE-1" && height == 6144 => (8660, 5784),
        8672 if model == "ILCE-1" => (width - 12, height),
        6144 if model == "ILCE-1" && height == 4096 => (5636, 3768),
        5664 if model == "ILCE-1" => (width - 28, height),
        7168 if model == "ILCE-7M4" && height == 5120 => (7028, 4688),
        7040 if model == "ILCE-7M4" => (width - 12, height),
        _ => (width, height),
    }
}

/// The compressed layout's tone curve: values up to the first knee stay,
/// then each segment climbs by twice the last's step.
fn tone_curve(knees: [u16; 4]) -> Vec<u16> {
    let mut curve: Vec<u16> = (0..=u16::MAX).collect();
    let mut bounds = [0usize, 0, 0, 0, 0, 4095];
    for (bound, knee) in bounds[1..5].iter_mut().zip(knees) {
        *bound = usize::from(knee >> 2 & 0xfff);
    }
    for segment in 0..5 {
        for at in bounds[segment] + 1..=bounds[segment + 1] {
            curve[at] = curve[at - 1].wrapping_add(1 << segment);
        }
    }
    curve
}

/// Decode the compressed layout: `rows` rows of `width` bytes.
fn decompress(
    data: &[u8],
    width: usize,
    rows: usize,
    curve: &[u16],
    big_endian: bool,
) -> Result<Vec<u16>> {
    if width < 32 {
        return Err("a compressed ARW narrower than one block".into());
    }
    let mut out = vec![0u16; width * rows];
    // A row and two zero bytes past it: the last block's last step may
    // reach one byte beyond its sixteen.
    let mut row_bytes = vec![0u8; width + 2];
    let read16 = |bytes: &[u8], at: usize| -> u32 {
        let pair = [bytes[at], bytes[at + 1]];
        u32::from(if big_endian {
            u16::from_be_bytes(pair)
        } else {
            u16::from_le_bytes(pair)
        })
    };
    for row in 0..rows {
        let source = data
            .get(row * width..(row + 1) * width)
            .ok_or("an ARW cut short: its raw image ends mid-row")?;
        row_bytes[..width].copy_from_slice(source);
        let line = &mut out[row * width..(row + 1) * width];
        let mut column = 0;
        let mut block_at = 0;
        while column < width - 30 {
            let block = &row_bytes[block_at..];
            let word = [block[0], block[1], block[2], block[3]];
            let head = if big_endian {
                u32::from_be_bytes(word)
            } else {
                u32::from_le_bytes(word)
            };
            let max = head & 0x7ff;
            let min = head >> 11 & 0x7ff;
            let at_max = (head >> 22 & 0xf) as usize;
            let at_min = (head >> 26 & 0xf) as usize;
            let mut shift = 0;
            while shift < 4 && (0x80 << shift) as i64 <= i64::from(max) - i64::from(min) {
                shift += 1;
            }
            let mut bit = 30;
            for i in 0..16 {
                let value = if i == at_max {
                    max
                } else if i == at_min {
                    min
                } else {
                    let step = read16(block, bit >> 3) >> (bit & 7) & 0x7f;
                    bit += 7;
                    ((step << shift) + min).min(0x7ff)
                };
                line[column] = curve[(value as usize) << 1];
                column += 2;
            }
            column -= if column & 1 == 1 { 1 } else { 31 };
            block_at += 16;
        }
    }
    Ok(out)
}

/// Decode the lossless layout: tiles of lossless JPEG, each sample a 2×2
/// square, laid into a `width × height` readout.
/// The A100's code: the length of each difference, by its code — LibRaw's
/// table, as (code length << 8 | difference length), shortest codes last.
const FIRST_ARW_CODES: [u16; 18] = [
    0xf11, 0xf10, 0xe0f, 0xd0e, 0xc0d, 0xb0c, 0xa0b, 0x90a, 0x809, 0x708, 0x607, 0x506, 0x405,
    0x304, 0x303, 0x300, 0x202, 0x201,
];

/// Decode the A100's first ARW: from the rightmost column to the left,
/// down each column's even rows then its odd ones, every value the running
/// sum of Huffman-coded differences. `rows` of the `height` coded are kept.
fn first_arw(data: &[u8], width: usize, height: usize, rows: usize) -> Result<Vec<u16>> {
    // A lookup by the next fifteen bits, as LibRaw builds it.
    let mut lookup = Vec::with_capacity(1 << 15);
    for code in FIRST_ARW_CODES {
        lookup.extend(std::iter::repeat_n(code, 32768 >> (code >> 8)));
    }
    let (mut buffer, mut held, mut next) = (0u32, 0i32, 0usize);
    let mut fill = |buffer: &mut u32, held: &mut i32, count: i32| {
        while *held < count && next < data.len() {
            *buffer = (*buffer << 8) | u32::from(data[next]);
            *held += 8;
            next += 1;
        }
    };
    let peek = |buffer: u32, held: i32, count: i32| -> u32 {
        if held == 0 {
            0
        } else {
            buffer.wrapping_shl((32 - held) as u32) >> (32 - count)
        }
    };
    let mut out = vec![0u16; width * rows];
    let mut sum: i32 = 0;
    for column in (0..width).rev() {
        let mut row = 0;
        while row < height + 1 {
            if row == height {
                row = 1;
            }
            fill(&mut buffer, &mut held, 15);
            let code = lookup[peek(buffer, held, 15) as usize];
            held -= i32::from(code >> 8);
            let length = i32::from(code & 0xff);
            let difference = if length == 16 {
                -32768
            } else if length == 0 {
                0
            } else {
                fill(&mut buffer, &mut held, length);
                let bits = peek(buffer, held, length) as i32;
                held -= length;
                if bits & (1 << (length - 1)) == 0 {
                    bits - ((1 << length) - 1)
                } else {
                    bits
                }
            };
            if held < 0 {
                return Err("an A100 ARW that ends in the middle of its image".into());
            }
            sum = sum.wrapping_add(difference);
            if sum >> 12 != 0 {
                return Err("an A100 ARW value out of its twelve bits".into());
            }
            if row < rows {
                out[row * width + column] = sum as u16;
            }
            row += 2;
        }
    }
    Ok(out)
}

fn untile(file: &mut File, tiles: &Tiles, width: usize, height: usize) -> Result<Vec<u16>> {
    let mut out = vec![0u16; width * height];
    let (mut top, mut left) = (0, 0);
    for (&offset, &count) in tiles.offsets.iter().zip(&tiles.counts) {
        if top >= height {
            break;
        }
        let bytes = read_at(file, offset, count)?;
        if (bytes.len() as u64) < count {
            return Err("an ARW cut short: a tile runs past the end of the file".into());
        }
        let tile = ljpeg::decode(&bytes)?;
        if tile.components != 4 {
            return Err("an ARW tile that is not 2×2 squares".into());
        }
        let stride = tile.width * 4;
        for (jrow, samples) in tile.samples.chunks_exact(stride).enumerate() {
            let row = top + 2 * jrow;
            if row + 1 >= height {
                break;
            }
            for (jcol, square) in samples.as_chunks::<4>().0.iter().enumerate() {
                let column = left + 2 * jcol;
                if column + 1 >= width {
                    break;
                }
                out[row * width + column] = square[0];
                out[row * width + column + 1] = square[1];
                out[(row + 1) * width + column] = square[2];
                out[(row + 1) * width + column + 1] = square[3];
            }
        }
        left += tiles.width;
        if left >= width {
            left = 0;
            top += tiles.length;
        }
    }
    if top < height {
        return Err("an ARW with too few tiles for its size".into());
    }
    Ok(out)
}

/// The black levels the SR2 block holds, unscrambled: for tests, which
/// cannot tell them from LibRaw's default where the two agree.
#[doc(hidden)]
pub fn sr2_black_levels(path: &Path) -> Result<Vec<(u16, [u16; 4])>> {
    let data = std::fs::read(path)?;
    let big_endian = data.starts_with(b"MM");
    let ifd0 = Tiff::new(&data)?.first_ifd()?;
    Ok(sr2_blacks(&data, &ifd0, big_endian))
}

fn read_at(file: &mut File, at: u64, length: u64) -> Result<Vec<u8>> {
    file.seek(SeekFrom::Start(at))?;
    let mut bytes = Vec::new();
    file.take(length).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// How much of the file is read for its header.
const HEADER_BYTES: u64 = 1 << 20;

/// Everything the header gives.
struct Header {
    raw: RawImage,
    meta: Metadata,
    sr2: Vec<(u16, [u16; 4])>,
    big_endian: bool,
}

fn header(data: &[u8]) -> Result<Header> {
    let tiff = Tiff::new(data)?;
    let big_endian = data.starts_with(b"MM");
    let raw = raw_image(&tiff)?;
    let ifd0 = tiff.first_ifd()?;
    let mut meta = Metadata::default();
    meta.read_main(&ifd0);
    let exif = ifd0.pointed(tag::EXIF).ok_or("an ARW with no EXIF")?;
    meta.read_exif(&exif);
    if let Some(notes) = maker_notes(&tiff, data, &exif) {
        meta.sensor_temp_c = temperature(&notes, &meta.model);
    }
    let sr2 = sr2_blacks(data, &ifd0, big_endian);
    Ok(Header {
        raw,
        meta,
        sr2,
        big_endian,
    })
}

impl RawDecoder for Arw {
    fn read(&self, path: &Path, pixels: bool) -> Result<Readout> {
        let mut file = File::open(path)?;
        let mut data = read_at(&mut file, 0, HEADER_BYTES)?;
        let Header {
            raw,
            mut meta,
            sr2,
            big_endian,
        } = match header(&data) {
            Ok(parsed) => parsed,
            Err(_) => {
                data = read_at(&mut file, 0, u64::MAX)?;
                header(&data)?
            }
        };
        if !meta.make.eq_ignore_ascii_case("SONY") {
            return Err("not a Sony ARW".into());
        }
        meta.make = "Sony".to_string();
        let layout = layout(&raw);
        if let Layout::Unreadable(why) = layout {
            return Err(why.into());
        }
        // Compressed and uncompressed images hold fourteen bits whatever the
        // tag says; tiles say in their own header.
        let bits = match layout {
            Layout::Tiles => {
                let tiles = raw.tiles.as_ref().ok_or("an ARW with no tiles")?;
                let first = read_at(&mut file, tiles.offsets[0], tiles.counts[0].min(4096))?;
                u32::from(ljpeg::frame(&first)?.bits)
            }
            Layout::First => 12,
            _ => 14,
        };
        if !(12..=16).contains(&bits) {
            return Err(format!("an ARW of {bits} bits a photosite").into());
        }

        // The black level, kept as LibRaw keeps it: the raw IFD's, then the
        // SR2 block's in its order, then a default by layout.
        let mut black = Black::default();
        if let Some(values) = raw.black_levels {
            black.positions(values);
        }
        for (tag, values) in sr2 {
            if tag == tag::BLACK_LEVELS {
                black.positions(values);
            } else {
                black.channels = values.map(u32::from);
            }
        }
        if raw.width > 3888 && black.common == 0 && black.channels[0] == 0 {
            black.common = if layout == Layout::Compressed {
                512
            } else {
                128 << (bits - 12)
            };
        }
        if raw.width == 4600 {
            black.common = 0;
        }

        let (crop_width, crop_height) = if layout == Layout::First {
            (raw.width, raw.height - 1)
        } else {
            crop_size(&meta.model, raw.width, raw.height)
        };
        let area = (0, 0, crop_width, crop_height);
        let mosaic = if pixels {
            let full = match layout {
                Layout::Tiles => {
                    let tiles = raw.tiles.as_ref().ok_or("an ARW with no tiles")?;
                    untile(&mut file, tiles, raw.width, raw.height)?
                }
                Layout::Compressed | Layout::Words => {
                    let data = read_at(&mut file, raw.offset, raw.length as u64)?;
                    if data.len() < raw.length {
                        return Err(
                            "an ARW cut short: its raw image runs past the end of the file".into(),
                        );
                    }
                    if layout == Layout::Words {
                        words(&data, big_endian)
                    } else {
                        let curve = tone_curve(raw.curve.unwrap_or([0; 4]));
                        let mut full =
                            decompress(&data, raw.width, crop_height, &curve, big_endian)?;
                        full.resize(raw.width * raw.height, 0);
                        full
                    }
                }
                Layout::First => {
                    let data = read_at(&mut file, raw.offset, u64::MAX)?;
                    first_arw(&data, raw.width, raw.height, crop_height)?
                }
                Layout::Unreadable(why) => return Err(why.into()),
            };
            Some(cropped(&full, raw.width, area))
        } else {
            None
        };

        Ok(Readout {
            width: crop_width,
            height: crop_height,
            pattern: Some(pattern_at(raw.pattern, 0, 0)),
            white_level: (1u32 << bits) - 1,
            black_level: Some(black.level()),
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

    #[test]
    fn the_cipher_undoes_cubing_modulo_249() {
        for byte in 0..=255u8 {
            let cubed = if byte < 249 {
                (u32::from(byte).pow(3) % 249) as u8
            } else {
                byte
            };
            assert_eq!(decipher(cubed), byte, "{byte}");
        }
    }

    #[test]
    fn the_pad_is_its_own_inverse() {
        let original: Vec<u8> = (0..64u8).collect();
        let mut block = original.clone();
        Pad::new(0x1234_5678).apply(&mut block);
        assert_ne!(block, original);
        Pad::new(0x1234_5678).apply(&mut block);
        assert_eq!(block, original);
    }

    #[test]
    fn the_tone_curve_doubles_its_step_at_each_knee() {
        let curve = tone_curve([8000, 10400, 12900, 14100]);
        assert_eq!(curve[2000], 2000);
        assert_eq!(curve[2001], 2002);
        assert_eq!(curve[2600], 3200);
        assert_eq!(curve[2601], 3204);
        assert_eq!(curve[4095], 8100 + 570 * 16);
        assert_eq!(curve[5000], 5000);
    }

    #[test]
    fn a_compressed_block_decodes_to_its_sixteen_photosites() {
        // One block pair on a 32-wide row: the first block, even columns,
        // all at its minimum but its maximum at position 3; the second,
        // odd columns, all steps of 1 above a minimum of 100.
        let identity: Vec<u16> = (0..=u16::MAX).collect();
        let mut row = vec![0u8; 32];
        let head = 500u32 | 10 << 11 | 3 << 22;
        row[..4].copy_from_slice(&head.to_le_bytes());
        // Fourteen seven-bit steps of 1 from bit 30, under the head's 30 bits.
        let mut block = u128::from(300u32 | 100 << 11 | 15 << 22 | 14 << 26);
        for i in 0..14 {
            block |= 1 << (30 + 7 * i);
        }
        row[16..].copy_from_slice(&block.to_le_bytes());
        let out = decompress(&row, 32, 1, &identity, false).unwrap();
        let even: Vec<u16> = out.iter().step_by(2).copied().collect();
        let mut expected = vec![10 << 1; 16];
        expected[3] = 500 << 1;
        assert_eq!(even, expected);
        let odd: Vec<u16> = out.iter().skip(1).step_by(2).copied().collect();
        // A range of 200 needs a shift of one: steps of 1 count 2.
        let mut expected = vec![(100 + 2) << 1; 16];
        expected[14] = 100 << 1;
        expected[15] = 300 << 1;
        assert_eq!(odd, expected);
    }

    #[test]
    fn black_levels_keep_a_common_part_and_excesses() {
        let mut black = Black::default();
        black.positions([512, 514, 514, 516]);
        assert_eq!(black.common, 512);
        assert_eq!(black.channels, [0, 2, 2, 4]);
        assert_eq!(black.level(), 514.0);
    }

    #[test]
    fn crops_follow_the_raw_width() {
        assert_eq!(crop_size("ILCE-7M3", 6048, 4024), (6024, 4024));
        assert_eq!(crop_size("DSC-RX1R", 6048, 4024), (6018, 4024));
        assert_eq!(crop_size("NEX-6", 4928, 3276), (4920, 3276));
        assert_eq!(crop_size("ILCE-7M4", 7168, 5120), (7028, 4688));
        assert_eq!(crop_size("ILCE-7RM5", 9728, 6656), (9728, 6656));
    }
}
