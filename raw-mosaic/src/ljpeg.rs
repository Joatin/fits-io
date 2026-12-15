//! **Lossless JPEG** (ITU T.81, process 14: `SOF3`), as raw formats use it:
//! CR2's sensor data, Sony's lossless ARW tiles, and DNG's tiles and strips.
//!
//! Each sample is predicted from its decoded neighbours — the one to its
//! left, above, or a mix, as the scan's predictor says — and the difference
//! is Huffman coded as a size category followed by that many bits. The first
//! row predicts from the left, the first column from above, and the very
//! first sample from the middle of the range. Restart intervals are not used
//! by the formats read here and are refused.

use crate::Result;

/// A Huffman table as a 16-bit lookup: for every 16-bit window of the
/// stream, the code's length and the size category it stands for.
pub(crate) struct Huffman {
    lookup: Vec<(u8, u8)>,
}

impl Huffman {
    /// From a `DHT` table's sixteen counts and its symbols, the canonical
    /// codes T.81 Annex C assigns.
    pub(crate) fn new(counts: &[u8; 16], symbols: &[u8]) -> Result<Self> {
        let mut lookup = vec![(0u8, 0u8); 1 << 16];
        let mut code: u32 = 0;
        let mut next = 0;
        for (index, &count) in counts.iter().enumerate() {
            let length = index as u32 + 1;
            for _ in 0..count {
                let symbol = *symbols.get(next).ok_or("a Huffman table cut short")?;
                next += 1;
                if code >= 1 << length {
                    return Err("a Huffman table with too many codes".into());
                }
                let first = (code << (16 - length)) as usize;
                let last = first + (1 << (16 - length));
                for slot in &mut lookup[first..last] {
                    *slot = (length as u8, symbol);
                }
                code += 1;
            }
            code <<= 1;
        }
        Ok(Self { lookup })
    }
}

impl Huffman {
    /// The code at the front of a 16-bit window: its length (0 for none)
    /// and its symbol.
    pub(crate) fn code(&self, window: u32) -> (u8, u8) {
        self.lookup[window as usize & 0xffff]
    }
}

/// The entropy-coded bytes, read most significant bit first: `FF 00` is a
/// stuffed `FF`, and any other `FF xx` is a marker, past which only zeros
/// are read.
struct Bits<'a> {
    data: &'a [u8],
    next: usize,
    buffer: u64,
    held: u32,
    ended: bool,
}

impl<'a> Bits<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            next: 0,
            buffer: 0,
            held: 0,
            ended: false,
        }
    }

    fn refill(&mut self) {
        while self.held <= 56 {
            let mut byte = 0;
            if !self.ended {
                match self.data.get(self.next) {
                    Some(&0xff) => match self.data.get(self.next + 1) {
                        Some(0) => {
                            byte = 0xff;
                            self.next += 2;
                        }
                        _ => self.ended = true,
                    },
                    Some(&value) => {
                        byte = value;
                        self.next += 1;
                    }
                    None => self.ended = true,
                }
            }
            self.buffer |= u64::from(byte) << (56 - self.held);
            self.held += 8;
        }
    }

    fn peek16(&mut self) -> u32 {
        if self.held < 16 {
            self.refill();
        }
        (self.buffer >> 48) as u32
    }

    fn skip(&mut self, count: u32) {
        self.buffer <<= count;
        self.held -= count;
    }

    fn bits(&mut self, count: u32) -> u32 {
        if count == 0 {
            return 0;
        }
        if self.held < count {
            self.refill();
        }
        let value = (self.buffer >> (64 - count)) as u32;
        self.skip(count);
        value
    }

    /// One coded difference: a size category, then that many bits, the
    /// value negative when its top bit is clear. Category 16 is −32768, with
    /// no bits after it, as raw formats write it.
    fn difference(&mut self, table: &Huffman) -> Result<i32> {
        let (length, size) = table.lookup[self.peek16() as usize];
        if length == 0 {
            return Err("a lossless JPEG code that is in no table".into());
        }
        self.skip(u32::from(length));
        let size = u32::from(size);
        Ok(match size {
            0 => 0,
            16 => -32768,
            size if size > 16 => return Err("a lossless JPEG difference too large".into()),
            size => {
                let value = self.bits(size) as i32;
                if value & (1 << (size - 1)) == 0 {
                    value - (1 << size) + 1
                } else {
                    value
                }
            }
        })
    }
}

/// A decoded lossless JPEG: `components` samples interleaved in each of
/// `width` columns, `height` rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Image {
    pub(crate) width: usize,
    pub(crate) height: usize,
    pub(crate) components: usize,
    pub(crate) bits: u8,
    /// `height` rows of `width × components` samples.
    pub(crate) samples: Vec<u16>,
}

/// What the headers say, before the scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Frame {
    pub(crate) width: usize,
    pub(crate) height: usize,
    pub(crate) components: usize,
    pub(crate) bits: u8,
    /// The first component's sampling factors, `0x11` for full resolution:
    /// anything else is a subsampled (sRAW-style) image.
    pub(crate) first_sampling: u8,
}

fn be16(data: &[u8], at: usize) -> Result<usize> {
    Ok(usize::from(u16::from_be_bytes(
        data.get(at..at + 2)
            .ok_or("a lossless JPEG cut short")?
            .try_into()?,
    )))
}

struct Headers {
    frame: Frame,
    tables: Vec<Option<Huffman>>,
    /// The Huffman table of each component, from the scan header.
    selectors: Vec<usize>,
    predictor: u8,
    point_transform: u8,
    scan_start: usize,
}

fn headers(data: &[u8], tables_too: bool) -> Result<Headers> {
    if data.get(..2) != Some(&[0xff, 0xd8]) {
        return Err("not a JPEG: no SOI marker".into());
    }
    let mut at = 2;
    let mut frame = None;
    let mut tables: Vec<Option<Huffman>> = (0..4).map(|_| None).collect();
    loop {
        if data.get(at) != Some(&0xff) {
            return Err("a JPEG marker expected and not found".into());
        }
        let marker = *data.get(at + 1).ok_or("a lossless JPEG cut short")?;
        let length = be16(data, at + 2)?;
        let body = data
            .get(at + 4..at + 2 + length)
            .ok_or("a JPEG segment cut short")?;
        match marker {
            0xc3 => {
                if body.len() < 8 {
                    return Err("a JPEG frame header cut short".into());
                }
                frame = Some(Frame {
                    bits: body[0],
                    height: usize::from(u16::from_be_bytes([body[1], body[2]])),
                    width: usize::from(u16::from_be_bytes([body[3], body[4]])),
                    components: usize::from(body[5]),
                    first_sampling: body[7],
                });
            }
            0xc0..=0xc2 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf => {
                return Err("a JPEG that is not lossless".into());
            }
            0xc4 if tables_too => {
                let mut rest = body;
                while !rest.is_empty() {
                    let id = rest[0];
                    if id >> 4 != 0 || id & 0xf > 3 {
                        return Err("a Huffman table that is not a DC table".into());
                    }
                    let counts: [u8; 16] = rest
                        .get(1..17)
                        .ok_or("a Huffman table cut short")?
                        .try_into()?;
                    let total: usize = counts.iter().map(|c| usize::from(*c)).sum();
                    let symbols = rest
                        .get(17..17 + total)
                        .ok_or("a Huffman table cut short")?;
                    tables[usize::from(id & 0xf)] = Some(Huffman::new(&counts, symbols)?);
                    rest = &rest[17 + total..];
                }
            }
            0xdd => {
                if be16(body, 0)? != 0 {
                    return Err("a lossless JPEG with restart intervals".into());
                }
            }
            0xda => {
                let frame = frame.ok_or("a JPEG scan before its frame header")?;
                let count = usize::from(*body.first().ok_or("a JPEG scan header cut short")?);
                if count != frame.components {
                    return Err("a JPEG scan of other than every component".into());
                }
                let selectors = (0..count)
                    .map(|i| {
                        body.get(2 + 2 * i)
                            .map(|selector| usize::from(selector >> 4))
                            .ok_or("a JPEG scan header cut short")
                    })
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                let predictor = *body
                    .get(1 + 2 * count)
                    .ok_or("a JPEG scan header cut short")?;
                let point_transform = *body
                    .get(3 + 2 * count)
                    .ok_or("a JPEG scan header cut short")?
                    & 0xf;
                return Ok(Headers {
                    frame,
                    tables,
                    selectors,
                    predictor,
                    point_transform,
                    scan_start: at + 2 + length,
                });
            }
            _ => {}
        }
        at += 2 + length;
    }
}

/// The frame's size and precision, without decoding anything.
pub(crate) fn frame(data: &[u8]) -> Result<Frame> {
    Ok(headers(data, false)?.frame)
}

/// Decode a whole lossless JPEG.
pub(crate) fn decode(data: &[u8]) -> Result<Image> {
    let headers = headers(data, true)?;
    let Frame {
        width,
        height,
        components,
        bits,
        first_sampling,
    } = headers.frame;
    if first_sampling != 0x11 {
        return Err("a subsampled lossless JPEG".into());
    }
    if width == 0 || height == 0 || components == 0 || components > 4 {
        return Err("a lossless JPEG of no size".into());
    }
    if !(2..=16).contains(&bits) || headers.point_transform >= bits {
        return Err("a lossless JPEG of an unreadable precision".into());
    }
    if !(1..=7).contains(&headers.predictor) {
        return Err("a lossless JPEG with no predictor".into());
    }
    let tables = headers
        .selectors
        .iter()
        .map(|&selector| {
            headers
                .tables
                .get(selector)
                .and_then(Option::as_ref)
                .ok_or("a JPEG component with no Huffman table")
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;

    let precision = u32::from(bits - headers.point_transform);
    let stride = width * components;
    let mut samples = vec![0u16; stride * height];
    let mut stream = Bits::new(&data[headers.scan_start..]);
    let start = 1i32 << (precision - 1);
    let mask = (1u32 << 16) - 1;
    for row in 0..height {
        let (done, rest) = samples.split_at_mut(row * stride);
        let above = done.get((row.max(1) - 1) * stride..);
        let current = &mut rest[..stride];
        for column in 0..width {
            for (component, table) in tables.iter().enumerate() {
                let at = column * components + component;
                let difference = stream.difference(table)?;
                let predicted = match (row, column) {
                    (0, 0) => start,
                    (0, _) => i32::from(current[at - components]),
                    (_, 0) => i32::from(above.unwrap()[at]),
                    _ => {
                        let above = above.unwrap();
                        let a = i32::from(current[at - components]);
                        let b = i32::from(above[at]);
                        let c = i32::from(above[at - components]);
                        match headers.predictor {
                            1 => a,
                            2 => b,
                            3 => c,
                            4 => a + b - c,
                            5 => a + ((b - c) >> 1),
                            6 => b + ((a - c) >> 1),
                            _ => (a + b) >> 1,
                        }
                    }
                };
                current[at] = (predicted.wrapping_add(difference) as u32 & mask) as u16;
            }
        }
    }
    Ok(Image {
        width,
        height,
        components,
        bits,
        samples,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Encode a tiny image with a one-entry-per-size Huffman table, then
    /// decode it: the round trip pins the predictor, the sign rule and
    /// byte stuffing.
    fn encode(
        width: usize,
        height: usize,
        components: usize,
        values: &[u16],
        predictor: u8,
    ) -> Vec<u8> {
        // Sizes 0..=16 coded as fixed 5-bit codes (counts: 17 codes of length 5).
        let mut counts = [0u8; 16];
        counts[4] = 17;
        let symbols: Vec<u8> = (0..=16).collect();
        let mut out = vec![0xff, 0xd8];
        let mut dht = vec![0x00];
        dht.extend_from_slice(&counts);
        dht.extend_from_slice(&symbols);
        out.extend_from_slice(&[0xff, 0xc4]);
        out.extend_from_slice(&((dht.len() + 2) as u16).to_be_bytes());
        out.extend_from_slice(&dht);
        let mut sof = vec![14];
        sof.extend_from_slice(&(height as u16).to_be_bytes());
        sof.extend_from_slice(&(width as u16).to_be_bytes());
        sof.push(components as u8);
        for c in 0..components {
            sof.extend_from_slice(&[c as u8 + 1, 0x11, 0]);
        }
        out.extend_from_slice(&[0xff, 0xc3]);
        out.extend_from_slice(&((sof.len() + 2) as u16).to_be_bytes());
        out.extend_from_slice(&sof);
        let mut sos = vec![components as u8];
        for c in 0..components {
            sos.extend_from_slice(&[c as u8 + 1, 0x00]);
        }
        sos.extend_from_slice(&[predictor, 0, 0]);
        out.extend_from_slice(&[0xff, 0xda]);
        out.extend_from_slice(&((sos.len() + 2) as u16).to_be_bytes());
        out.extend_from_slice(&sos);

        let mut bits: Vec<bool> = Vec::new();
        let stride = width * components;
        let at = |r: usize, c: usize| i32::from(values[r * stride + c]);
        for r in 0..height {
            for c in 0..stride {
                let predicted = match (r, c / components) {
                    (0, 0) => 1 << 13,
                    (0, _) => at(r, c - components),
                    (_, 0) => at(r - 1, c),
                    _ => {
                        let (a, b, cc) = (
                            at(r, c - components),
                            at(r - 1, c),
                            at(r - 1, c - components),
                        );
                        match predictor {
                            1 => a,
                            2 => b,
                            4 => a + b - cc,
                            _ => (a + b) >> 1,
                        }
                    }
                };
                let difference = at(r, c) - predicted;
                let size = if difference == 0 {
                    0
                } else {
                    32 - difference.unsigned_abs().leading_zeros()
                };
                (0..5).rev().for_each(|i| bits.push((size >> i) & 1 == 1));
                let coded = if difference < 0 {
                    difference + (1 << size) - 1
                } else {
                    difference
                };
                (0..size)
                    .rev()
                    .for_each(|i| bits.push((coded >> i) & 1 == 1));
            }
        }
        while !bits.len().is_multiple_of(8) {
            bits.push(true);
        }
        for byte in bits.chunks(8) {
            let value = byte.iter().fold(0u8, |acc, bit| acc << 1 | u8::from(*bit));
            out.push(value);
            if value == 0xff {
                out.push(0);
            }
        }
        out.extend_from_slice(&[0xff, 0xd9]);
        out
    }

    #[test]
    fn a_lossless_jpeg_decodes_to_the_values_it_was_made_from() {
        for (components, predictor) in [(1, 1), (2, 1), (4, 1), (2, 2), (2, 4), (2, 7)] {
            let (width, height) = (5, 4);
            let values: Vec<u16> = (0..width * height * components)
                .map(|i| ((i * 977 + 13) % 16384) as u16)
                .collect();
            let data = encode(width, height, components, &values, predictor);
            let image = decode(&data).unwrap();
            assert_eq!(
                (image.width, image.height, image.components),
                (width, height, components)
            );
            assert_eq!(
                image.samples, values,
                "{components} components, predictor {predictor}"
            );
            assert_eq!(frame(&data).unwrap().width, width);
        }
    }

    #[test]
    fn what_is_not_a_lossless_jpeg_is_refused() {
        assert!(decode(b"").is_err());
        assert!(decode(&[0xff, 0xd8, 0xff, 0xc0, 0, 2]).is_err());
        let data = encode(3, 2, 2, &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12], 1);
        for end in 0..data.len() {
            let _ = decode(&data[..end]);
        }
    }
}
