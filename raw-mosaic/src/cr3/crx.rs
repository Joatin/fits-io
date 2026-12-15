//! **Canon's CRX codec**: a raw image split into four colour planes, each
//! plane into tiles, each tile coded line by line with an adaptive
//! Golomb–Rice code — directly for a lossless raw, through a wavelet for
//! C-RAW.
//!
//! How it works, as this module reads it:
//!
//! - **Planes.** The Bayer mosaic is four half-size planes, one per position
//!   in the 2×2 tile; `CMP1`'s CFA layout says which plane sits where.
//! - **Tiles.** Each plane is cut into tiles (two side by side on a 90D), and
//!   every tile's plane is its own bit stream, so all of them decode at once.
//! - **Lines.** A line is predicted from the one above it (the median of left,
//!   above and their gradient, the way LOCO-I does), and the error is coded
//!   as a zigzag number: a unary count of zeros, then `k` more bits, where `k`
//!   follows the size of recent errors. Where the line above runs flat, a
//!   run of repeated values is coded as its length instead.
//! - **Values** are signed around the middle of the range: the sample is
//!   `2^(bits−1) + value`, clamped to `bits` bits.
//!
//! C-RAW — the lossy kind — codes ten subbands a plane with the same line
//! coder and undoes a three-level 5/3 wavelet over them ([`super::wavelet`]).
//! The newer bodies' C-RAW, with a quantisation table per tile (`CMP1`
//! version 2), is not read yet, and says so.

use crate::Result;

use super::wavelet;

/// `CMP1`, the header every raw track carries in its `CRAW` sample entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Cmp1 {
    pub(crate) version: u16,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) tile_width: u32,
    pub(crate) tile_height: u32,
    pub(crate) bits: u8,
    pub(crate) planes: u8,
    /// Which colour plane sits where in the 2×2 tile: 0 RGGB, 1 GRBG,
    /// 2 GBRG, 3 BGGR.
    pub(crate) cfa_layout: u8,
    pub(crate) encoding: u8,
    /// Wavelet levels: 0 for a lossless raw, 3 for C-RAW.
    pub(crate) levels: u8,
    /// The size of the tile headers at the start of the sample.
    pub(crate) header_size: u32,
}

fn be16(data: &[u8], at: usize) -> Result<u16> {
    Ok(u16::from_be_bytes(
        data.get(at..at + 2)
            .ok_or("a CRX header cut short")?
            .try_into()?,
    ))
}

fn be32(data: &[u8], at: usize) -> Result<u32> {
    Ok(u32::from_be_bytes(
        data.get(at..at + 4)
            .ok_or("a CRX header cut short")?
            .try_into()?,
    ))
}

impl Cmp1 {
    pub(crate) fn parse(data: &[u8]) -> Result<Self> {
        if data.len() < 40 {
            return Err("a CMP1 header cut short".into());
        }
        let header = Cmp1 {
            version: be16(data, 4)?,
            width: be32(data, 8)?,
            height: be32(data, 12)?,
            tile_width: be32(data, 16)?,
            tile_height: be32(data, 20)?,
            bits: data[24],
            planes: data[25] >> 4,
            cfa_layout: data[25] & 0xf,
            encoding: data[26] >> 4,
            levels: data[26] & 0xf,
            header_size: be32(data, 28)?,
        };
        if !matches!(header.version, 0x100 | 0x200) || header.header_size == 0 {
            return Err(format!("a CRX image of version {:#x}", header.version).into());
        }
        Ok(header)
    }

    /// How much image the track holds, to pick the full-size one.
    pub(crate) fn bit_count(&self) -> u64 {
        u64::from(self.bits) * u64::from(self.width) * u64::from(self.height)
    }

    /// The colours at (0, 0), (1, 0), (0, 1), (1, 1): 0 red, 1 green, 2 blue.
    pub(crate) fn pattern(&self) -> [u8; 4] {
        match self.cfa_layout {
            0 => [0, 1, 1, 2],
            1 => [1, 0, 2, 1],
            2 => [1, 2, 0, 1],
            _ => [2, 1, 1, 0],
        }
    }

    /// Where plane `p` (0 red, 1 and 2 green, 3 blue) sits in the 2×2 tile, as
    /// (row, column).
    fn plane_position(&self, plane: usize) -> (usize, usize) {
        const AT: [[(usize, usize); 4]; 4] = [
            [(0, 0), (0, 1), (1, 0), (1, 1)],
            [(0, 1), (0, 0), (1, 1), (1, 0)],
            [(1, 0), (1, 1), (0, 0), (0, 1)],
            [(1, 1), (1, 0), (0, 1), (0, 0)],
        ];
        AT[usize::from(self.cfa_layout.min(3))][plane]
    }
}

/// An MSB-first bit reader over one coded stream. Past the end it reads
/// zeros, and a run of zeros that never ends is an error.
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

    /// The next `count` bits, at most 32.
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

    /// How many zero bits come before the next one, which is consumed too.
    fn zeros(&mut self) -> Result<u32> {
        let mut zeros = 0;
        loop {
            self.refill();
            if self.buffer != 0 {
                let leading = self.buffer.leading_zeros();
                zeros += leading;
                self.buffer = self.buffer.checked_shl(leading + 1).unwrap_or(0);
                self.held -= leading + 1;
                return Ok(zeros);
            }
            zeros += self.held;
            self.buffer = 0;
            self.held = 0;
            if self.next > self.data.len() + 8 {
                return Err("a CRX stream that ends in the middle of a value".into());
            }
        }
    }

    /// A Golomb–Rice code with parameter `k`: a unary prefix, then `k` bits;
    /// a prefix of 41 zeros or more escapes to a plain 21-bit value.
    fn rice(&mut self, k: u32) -> Result<u32> {
        let prefix = self.zeros()?;
        Ok(if prefix >= 41 {
            self.bits(21)
        } else if k > 0 {
            if k > 32 {
                return Err("a CRX code parameter out of range".into());
            }
            self.bits(k) | prefix << k
        } else {
            prefix
        })
    }
}

/// A zigzag code as the signed number it stands for: 0, −1, 1, −2, 2, …
fn signed(code: u32) -> i32 {
    -((code & 1) as i32) ^ (code >> 1) as i32
}

/// The next `k` after a code of size `code`: down when it was small, up when
/// it was large, and never above `cap` (none when zero).
fn next_k(k: i32, code: u32, cap: i32) -> i32 {
    let code = code as i64;
    let k64 = i64::from(k);
    let down = code < ((1i64 << k64) >> 1);
    let high = code >> k64;
    let next = k - i32::from(down) + i32::from(high > 2) + i32::from(high > 5);
    if cap == 0 || next < cap { next } else { cap }
}

/// The steps a run's length grows by, indexed by the run state, and the extra
/// bits read to finish a run.
const RUN_STEP: [u32; 32] = [
    1, 1, 1, 1, 2, 2, 2, 2, 4, 4, 4, 4, 8, 8, 8, 8, 0x10, 0x10, 0x20, 0x20, 0x40, 0x40, 0x80, 0x80,
    0x100, 0x200, 0x400, 0x800, 0x1000, 0x2000, 0x4000, 0x8000,
];
const RUN_BITS: [u32; 32] = [
    0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 9, 10, 11, 12, 13,
    14, 15,
];

/// One coded plane of one tile, decoded line by line.
pub(super) struct Band<'a> {
    bits: Bits<'a>,
    width: usize,
    height: usize,
    /// Each line predicts from the one above: two lines, swapped every line,
    /// each `width + 2` long with a guard value at either end.
    lines: Vec<i32>,
    /// Per-column `k` for the coder that does not predict from the line above.
    column_k: Vec<i32>,
    predicts: bool,
    rounded_mask: i32,
    rounded_bits: u32,
    line: usize,
    k: i32,
    run_state: usize,
}

impl<'a> Band<'a> {
    pub(super) fn new(
        data: &'a [u8],
        width: usize,
        height: usize,
        predicts: bool,
        rounded_mask: i32,
    ) -> Self {
        let rounded_bits = if rounded_mask > 0 {
            let mut bits = 1;
            if rounded_mask & !1 != 0 {
                while rounded_mask >> bits != 0 {
                    bits += 1;
                }
            }
            bits
        } else {
            0
        };
        Self {
            bits: Bits::new(data),
            width,
            height,
            lines: vec![0; 2 * (width + 2)],
            column_k: vec![0; if predicts { 0 } else { width }],
            predicts,
            rounded_mask,
            rounded_bits,
            line: 0,
            k: 0,
            run_state: 0,
        }
    }

    /// A C-RAW band's quantisation step moves by a coded amount before each
    /// line: a Golomb–Rice code whose prefix escapes at 23 to eight bits.
    pub(super) fn update_q(&mut self, q: &mut i32, k: &mut i32) -> Result<()> {
        let prefix = self.bits.zeros()?;
        let code = if prefix >= 23 {
            self.bits.bits(8)
        } else if *k > 0 {
            self.bits.bits(*k as u32) | prefix << *k
        } else {
            prefix
        };
        *q = q.wrapping_add(signed(code));
        *k = next_k(*k, code, 0);
        if *k > 7 {
            return Err("a CRX quantisation code out of range".into());
        }
        Ok(())
    }

    /// Decode the next line into `out`, `width` values.
    pub(super) fn decode_line(&mut self, out: &mut [i32]) -> Result<()> {
        if self.line >= self.height {
            return Err("a CRX band read past its last line".into());
        }
        let stride = self.width + 2;
        // The line above is `previous`, the one being written `current`; they
        // swap places every line.
        let (first, second) = self.lines.split_at_mut(stride);
        let (previous, current) = if self.line % 2 == 1 {
            (second, first)
        } else {
            (first, second)
        };
        match (self.line, self.predicts, self.rounded_mask > 0) {
            (0, true, false) => top_line(
                &mut self.bits,
                &mut self.k,
                &mut self.run_state,
                current,
                self.width,
            )?,
            (0, true, true) => top_line_rounded(
                &mut self.bits,
                &mut self.k,
                &mut self.run_state,
                current,
                self.width,
                self.rounded_mask,
            )?,
            (0, false, _) => top_line_unpredicted(
                &mut self.bits,
                &mut self.k,
                &mut self.run_state,
                current,
                &mut self.column_k,
                self.width,
            )?,
            (_, true, false) => line(
                &mut self.bits,
                &mut self.k,
                &mut self.run_state,
                previous,
                current,
                self.width,
            )?,
            (_, true, true) => line_rounded(
                &mut self.bits,
                &mut self.k,
                &mut self.run_state,
                previous,
                current,
                self.width,
                self.rounded_mask,
                self.rounded_bits,
            )?,
            (_, false, _) => line_unpredicted(
                &mut self.bits,
                &mut self.k,
                &mut self.run_state,
                previous,
                current,
                &mut self.column_k,
                self.width,
            )?,
        }
        out.copy_from_slice(&current[1..=self.width]);
        self.line += 1;
        Ok(())
    }
}

/// The run coder's state that every line function shares.
struct Coder<'b, 'a> {
    bits: &'b mut Bits<'a>,
    k: &'b mut i32,
    run_state: &'b mut usize,
}

impl Coder<'_, '_> {
    fn rice(&mut self) -> Result<u32> {
        self.bits.rice(*self.k as u32)
    }

    fn run_length(&mut self, room: usize) -> Result<usize> {
        let mut band = RunState {
            bits: self.bits,
            state: self.run_state,
        };
        band.length(room)
    }
}

struct RunState<'b, 'a> {
    bits: &'b mut Bits<'a>,
    state: &'b mut usize,
}

impl RunState<'_, '_> {
    fn length(&mut self, room: usize) -> Result<usize> {
        let room = room as u32;
        if self.bits.bits(1) == 0 {
            return Ok(0);
        }
        let mut run = 1u32;
        while self.bits.bits(1) == 1 {
            run += RUN_STEP[*self.state];
            if run > room {
                run = room;
                break;
            }
            if *self.state < 31 {
                *self.state += 1;
            }
            if run == room {
                break;
            }
        }
        if run < room {
            if RUN_BITS[*self.state] > 0 {
                run += self.bits.bits(RUN_BITS[*self.state]);
            }
            *self.state = self.state.saturating_sub(1);
            if run > room {
                return Err("a CRX run longer than its line".into());
            }
        }
        Ok(run as usize)
    }
}

/// The median-style prediction from the value to the left, the one above,
/// and the gradient along the line above.
fn predict(left: i32, above: i32, above_left: i32) -> i32 {
    let gradient = above.wrapping_sub(above_left);
    let choices = [
        left.wrapping_add(gradient),
        left.wrapping_add(gradient),
        left,
        above,
    ];
    let flip = gradient < 0;
    choices[(usize::from((above_left < left) ^ flip) << 1) + usize::from((left < above) ^ flip)]
}

/// The first line, which has none above it: each value is the one to its
/// left plus a coded error, and a zero to the left may start a run of them.
fn top_line(
    bits: &mut Bits,
    k: &mut i32,
    run_state: &mut usize,
    current: &mut [i32],
    width: usize,
) -> Result<()> {
    let mut coder = Coder { bits, k, run_state };
    current[0] = 0;
    let mut at = 0; // current[at] is the value to the left
    let mut length = width;
    while length > 1 {
        if current[at] != 0 {
            current[at + 1] = current[at];
        } else {
            let run = coder.run_length(length)?;
            length -= run;
            for _ in 0..run {
                current[at + 1] = current[at];
                at += 1;
            }
            if length == 0 {
                break;
            }
            current[at + 1] = 0;
        }
        let code = coder.rice()?;
        current[at + 1] = current[at + 1].wrapping_add(signed(code));
        *coder.k = next_k(*coder.k, code, 15);
        at += 1;
        length -= 1;
    }
    if length == 1 {
        current[at + 1] = current[at];
        let code = coder.rice()?;
        current[at + 1] = current[at + 1].wrapping_add(signed(code));
        *coder.k = next_k(*coder.k, code, 15);
        at += 1;
    }
    current[at + 1] = current[at].wrapping_add(1);
    Ok(())
}

/// A value predicted from its neighbours and corrected by a coded error;
/// with `lookahead`, the next value above helps choose the next `k`.
fn symbol(
    coder: &mut Coder,
    previous: &[i32],
    current: &mut [i32],
    above: usize,
    at: usize,
    predicted: bool,
    lookahead: bool,
) -> Result<()> {
    current[at + 1] = if predicted {
        predict(current[at], previous[above + 1], previous[above])
    } else {
        previous[above + 1]
    };
    let mut code = coder.rice()?;
    current[at + 1] = current[at + 1].wrapping_add(signed(code));
    if lookahead {
        let next = previous[above + 2]
            .wrapping_sub(previous[above + 1])
            .wrapping_shl(1);
        code = (code.wrapping_add(next.unsigned_abs())) >> 1;
    }
    *coder.k = next_k(*coder.k, code, 15);
    Ok(())
}

/// A line below another: predicted, except where the line above runs flat
/// past the value to the left, where a run of that value may be coded.
fn line(
    bits: &mut Bits,
    k: &mut i32,
    run_state: &mut usize,
    previous: &[i32],
    current: &mut [i32],
    width: usize,
) -> Result<()> {
    let mut coder = Coder { bits, k, run_state };
    let mut above = 0; // previous[above] is above-left of the next value
    let mut at = 0; // current[at] is left of the next value
    current[0] = previous[1];
    let mut length = width;
    while length > 1 {
        if current[at] != previous[above + 1] || current[at] != previous[above + 2] {
            symbol(&mut coder, previous, current, above, at, true, true)?;
            above += 1;
            at += 1;
        } else {
            let run = coder.run_length(length)?;
            if run > 0 {
                length -= run;
                above += run;
                for _ in 0..run {
                    current[at + 1] = current[at];
                    at += 1;
                }
            }
            if length > 0 {
                let lookahead = length > 1;
                symbol(&mut coder, previous, current, above, at, false, lookahead)?;
                if lookahead {
                    above += 1;
                }
                at += 1;
            }
        }
        length = length.saturating_sub(1);
    }
    if length == 1 {
        symbol(&mut coder, previous, current, above, at, true, false)?;
        at += 1;
    }
    current[at + 1] = current[at].wrapping_add(1);
    Ok(())
}

/// The rounded coder's value: the error is scaled by the rounding step.
fn rounded_value(mask: i32, code: u32) -> i32 {
    let value = signed(code);
    mask.wrapping_mul(2)
        .wrapping_mul(value)
        .wrapping_add(value >> 31)
}

fn top_line_rounded(
    bits: &mut Bits,
    k: &mut i32,
    run_state: &mut usize,
    current: &mut [i32],
    width: usize,
    mask: i32,
) -> Result<()> {
    let mut coder = Coder { bits, k, run_state };
    current[0] = 0;
    let mut at = 0;
    let mut length = width;
    while length > 1 {
        if current[at].wrapping_abs() > mask {
            current[at + 1] = current[at];
        } else {
            let run = coder.run_length(length)?;
            length -= run;
            for _ in 0..run {
                current[at + 1] = current[at];
                at += 1;
            }
            if length == 0 {
                break;
            }
            current[at + 1] = 0;
        }
        let code = coder.rice()?;
        current[at + 1] = current[at + 1].wrapping_add(rounded_value(mask, code));
        *coder.k = next_k(*coder.k, code, 15);
        at += 1;
        length -= 1;
    }
    if length == 1 {
        let code = coder.rice()?;
        current[at + 1] = current[at + 1].wrapping_add(rounded_value(mask, code));
        *coder.k = next_k(*coder.k, code, 15);
        at += 1;
    }
    current[at + 1] = current[at].wrapping_add(1);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn symbol_rounded(
    coder: &mut Coder,
    previous: &[i32],
    current: &mut [i32],
    above: usize,
    at: usize,
    mask: i32,
    rounded_bits: u32,
    predicted: bool,
    lookahead: bool,
) -> Result<()> {
    let base = if predicted {
        predict(current[at], previous[above + 1], previous[above])
    } else {
        previous[above + 1]
    };
    let code = coder.rice()?;
    current[at + 1] = rounded_value(mask, code).wrapping_add(base);
    let next = if lookahead {
        let (here, next) = (previous[above + 1], previous[above + 2]);
        let step = if next > here {
            (next - here + mask - 1) >> rounded_bits
        } else {
            -((here - next + mask) >> rounded_bits)
        };
        (code.wrapping_add(2 * step.unsigned_abs())) >> 1
    } else {
        code
    };
    *coder.k = next_k(*coder.k, next, 15);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn line_rounded(
    bits: &mut Bits,
    k: &mut i32,
    run_state: &mut usize,
    previous: &mut [i32],
    current: &mut [i32],
    width: usize,
    mask: i32,
    rounded_bits: u32,
) -> Result<()> {
    let mut coder = Coder { bits, k, run_state };
    previous[0] = previous[1];
    current[0] = previous[1];
    let mut above = 0;
    let mut at = 0;
    let mut reached = false;
    let mut length = width as i64;
    while length > 1 {
        if previous[above + 2]
            .wrapping_sub(previous[above + 1])
            .wrapping_abs()
            > mask
        {
            symbol_rounded(
                &mut coder,
                previous,
                current,
                above,
                at,
                mask,
                rounded_bits,
                true,
                true,
            )?;
            above += 1;
            at += 1;
            reached = true;
        } else if reached || previous[above].wrapping_sub(current[at]).wrapping_abs() > mask {
            symbol_rounded(
                &mut coder,
                previous,
                current,
                above,
                at,
                mask,
                rounded_bits,
                true,
                true,
            )?;
            above += 1;
            at += 1;
            reached = false;
        } else {
            let run = coder.run_length(length as usize)?;
            length -= run as i64;
            above += run;
            for _ in 0..run {
                current[at + 1] = current[at];
                at += 1;
            }
            if length > 1 {
                symbol_rounded(
                    &mut coder,
                    previous,
                    current,
                    above,
                    at,
                    mask,
                    rounded_bits,
                    false,
                    true,
                )?;
                above += 1;
                at += 1;
                reached = previous[above + 1]
                    .wrapping_sub(previous[above])
                    .wrapping_abs()
                    > mask;
            } else if length == 1 {
                symbol_rounded(
                    &mut coder,
                    previous,
                    current,
                    above,
                    at,
                    mask,
                    rounded_bits,
                    false,
                    false,
                )?;
                at += 1;
            }
        }
        length -= 1;
    }
    if length == 1 {
        symbol_rounded(
            &mut coder,
            previous,
            current,
            above,
            at,
            mask,
            rounded_bits,
            true,
            false,
        )?;
        at += 1;
    }
    current[at + 1] = current[at].wrapping_add(1);
    Ok(())
}

/// A non-predicting line's value after a run's end: the code counts from 1.
fn signed_after_run(code: u32) -> i32 {
    signed(code.wrapping_add(1))
}

/// `k` for the non-predicting coder: the column's own history keeps it from
/// falling too fast.
fn next_column_k(k: i32, code: u32, column: i32) -> i32 {
    let next = next_k(k, code, 0);
    if column - next <= 1 {
        next.min(15)
    } else {
        next + 1
    }
}

fn top_line_unpredicted(
    bits: &mut Bits,
    k: &mut i32,
    run_state: &mut usize,
    current: &mut [i32],
    column_k: &mut [i32],
    width: usize,
) -> Result<()> {
    let mut coder = Coder { bits, k, run_state };
    current[0] = 0;
    let mut at = 0;
    let mut column = 0;
    let mut length = width;
    while length > 1 {
        if current[at] != 0 {
            let code = coder.rice()?;
            current[at + 1] = signed(code);
            *coder.k = next_k(*coder.k, code, 15);
        } else {
            let run = coder.run_length(length)?;
            length -= run;
            for _ in 0..run {
                column_k[column] = 0;
                current[at + 1] = 0;
                at += 1;
                column += 1;
            }
            if length == 0 {
                break;
            }
            let code = coder.rice()?;
            current[at + 1] = signed_after_run(code);
            *coder.k = next_k(*coder.k, code, 15);
        }
        column_k[column] = *coder.k;
        column += 1;
        at += 1;
        length -= 1;
    }
    if length == 1 {
        let code = coder.rice()?;
        current[at + 1] = signed(code);
        *coder.k = next_k(*coder.k, code, 15);
        column_k[column] = *coder.k;
        at += 1;
    }
    current[at + 1] = 0;
    Ok(())
}

fn line_unpredicted(
    bits: &mut Bits,
    k: &mut i32,
    run_state: &mut usize,
    previous: &[i32],
    current: &mut [i32],
    column_k: &mut [i32],
    width: usize,
) -> Result<()> {
    let mut coder = Coder { bits, k, run_state };
    let mut i = 0usize;
    while i + 1 < width {
        if previous[i + 2] | previous[i + 1] | current[i] != 0 {
            let code = coder.rice()?;
            current[i + 1] = signed(code);
            *coder.k = next_column_k(*coder.k, code, column_k[i + 1]);
        } else {
            let mut run = 0;
            if coder.bits.bits(1) == 1 {
                // `run_length` reads its own first bit; this one is already
                // read, so the rest of the run is read here.
                run = 1;
                let mut state = RunState {
                    bits: coder.bits,
                    state: coder.run_state,
                };
                run = rest_of_run(&mut state, run, width - i)?;
            }
            if run > 0 {
                current[i + 1..i + 1 + run].fill(0);
                column_k[i..i + run].fill(0);
                i += run;
            }
            if i + 1 >= width {
                if i + 1 == width {
                    let code = coder.rice()?;
                    current[i + 1] = signed_after_run(code);
                    *coder.k = next_k(*coder.k, code, 15);
                    column_k[i] = *coder.k;
                }
                // The step past the line's end, so nothing more is read.
                i += 1;
                continue;
            }
            let code = coder.rice()?;
            current[i + 1] = signed_after_run(code);
            *coder.k = next_column_k(*coder.k, code, column_k[i + 1]);
        }
        column_k[i] = *coder.k;
        i += 1;
    }
    if i + 1 == width {
        let code = coder.rice()?;
        current[i + 1] = signed(code);
        *coder.k = next_k(*coder.k, code, 15);
        column_k[i] = *coder.k;
    }
    Ok(())
}

/// A run whose first bit is already read: grow it and finish it, never past
/// `room` values.
fn rest_of_run(state: &mut RunState, mut run: usize, room: usize) -> Result<usize> {
    while state.bits.bits(1) == 1 {
        run += RUN_STEP[*state.state] as usize;
        if run > room {
            run = room;
            break;
        }
        if *state.state < 31 {
            *state.state += 1;
        }
        if run == room {
            break;
        }
    }
    if run < room {
        if RUN_BITS[*state.state] > 0 {
            run += state.bits.bits(RUN_BITS[*state.state]) as usize;
        }
        *state.state = state.state.saturating_sub(1);
    }
    if run > room {
        return Err("a CRX run longer than its line".into());
    }
    Ok(run)
}

/// One coded subband of one plane of one tile: where its bytes are and how
/// it is coded. A lossless image has one per plane; C-RAW has ten.
#[derive(Debug, Clone)]
pub(super) struct SubbandData {
    pub(super) data_start: usize,
    pub(super) data_size: usize,
    /// Whether the band updates its quantisation step line by line.
    pub(super) updates_q: bool,
    pub(super) q: i32,
    /// A newer body's band: its step is the tile's step table, scaled by
    /// `mult / 8` and moved by `base` (a `0xff13` header).
    pub(super) table_step: Option<(i32, u32)>,
}

/// One plane of one tile.
#[derive(Debug, Clone)]
pub(super) struct PlaneTile {
    pub(super) tile_row: usize,
    pub(super) tile_column: usize,
    pub(super) plane: usize,
    /// Which sides have a neighbouring tile, as [`wavelet::LEFT`] and the rest.
    pub(super) neighbours: u8,
    /// Whether the first (or only) subband predicts from the line above.
    pub(super) predicts: bool,
    pub(super) rounded_mask: i32,
    pub(super) subbands: Vec<SubbandData>,
    /// The tile's quantisation steps, one table per wavelet level, coarsest
    /// first, when the tile carries them.
    pub(super) steps: Option<std::sync::Arc<Steps>>,
}

/// A tile's quantisation steps: for each wavelet level, coarsest first, a
/// table `width` wide of one step per 8 columns of the tile and per 2, 4 or 8
/// rows, the level's own.
#[derive(Debug, Clone)]
pub(super) struct Steps {
    pub(super) width: usize,
    pub(super) levels: Vec<Vec<u32>>,
}

/// A quantisation parameter as its step: a sixth of an octave apart.
fn step_of(q: i32) -> Result<u32> {
    if q < 0 {
        return Err("a CRX quantisation parameter below the table".into());
    }
    let (step, octave) = (wavelet::Q_STEP[(q % 6) as usize] as u32, q / 6);
    Ok(if octave >= 6 {
        step.wrapping_shl(((octave - 6) & 0x1f) as u32)
    } else {
        step >> (6 - octave)
    })
}

/// A tile's coded quantisation parameters — one for every 8 × 2 photosites
/// of a plane, Golomb–Rice coded and predicted from the row above, as the
/// coded lines are — and the steps each wavelet level takes from them: the
/// finest level its own rows, the next the mean of two, the coarsest of
/// four, as LibRaw 0.21.3 makes them.
fn tile_steps(data: &[u8], width: usize, height: usize, levels: usize) -> Result<Steps> {
    if !(1..=3).contains(&levels) {
        return Err("a CRX step table for a level count it cannot have".into());
    }
    let (qp_width, qp_height) = (width.div_ceil(8), height.div_ceil(2));
    let mut bits = Bits::new(data);
    let mut code = |k: i32| -> Result<u32> {
        let prefix = bits.zeros()?;
        Ok(if prefix >= 23 {
            bits.bits(8)
        } else if k > 0 {
            bits.bits(k as u32) | prefix << k
        } else {
            prefix
        })
    };
    let mut k = 0;
    let (mut above, mut line) = (vec![0i32; qp_width + 2], vec![0i32; qp_width + 2]);
    let mut table = Vec::with_capacity(qp_width * qp_height);
    for row in 0..qp_height {
        if row == 0 {
            line[0] = 0;
            for i in 0..qp_width {
                let qp = code(k)?;
                line[i + 1] = line[i].wrapping_add(signed(qp));
                k = next_k(k, qp, 7);
            }
        } else {
            line[0] = above[1];
            for i in 0..qp_width {
                let qp = code(k)?;
                line[i + 1] = predict(line[i], above[i + 1], above[i]).wrapping_add(signed(qp));
                k = if i + 1 < qp_width {
                    let gradient = above[i + 2].wrapping_sub(above[i + 1]);
                    next_k(k, qp.wrapping_add(2 * gradient.unsigned_abs()) >> 1, 7)
                } else {
                    next_k(k, qp, 7)
                };
            }
        }
        line[qp_width + 1] = line[qp_width].wrapping_add(1);
        table.extend(line[1..=qp_width].iter().map(|qp| qp.wrapping_add(4)));
        std::mem::swap(&mut above, &mut line);
    }
    let row = |r: usize| &table[qp_width * r.min(qp_height - 1)..][..qp_width];
    let mut steps = Vec::with_capacity(levels);
    if levels == 3 {
        let mut level = Vec::with_capacity(qp_width * height.div_ceil(8));
        for r in 0..height.div_ceil(8) {
            for c in 0..qp_width {
                let sum = (0..4).fold(0i32, |sum, j| sum.wrapping_add(row(4 * r + j)[c]));
                level.push(step_of((i32::from(sum < 0) * 3 + sum) >> 2)?);
            }
        }
        steps.push(level);
    }
    if levels >= 2 {
        let mut level = Vec::with_capacity(qp_width * height.div_ceil(4));
        for r in 0..height.div_ceil(4) {
            for c in 0..qp_width {
                level.push(step_of(row(2 * r)[c].wrapping_add(row(2 * r + 1)[c]) / 2)?);
            }
        }
        steps.push(level);
    }
    steps.push(table.iter().map(|qp| step_of(*qp)).collect::<Result<_>>()?);
    Ok(Steps {
        width: qp_width,
        levels: steps,
    })
}

/// The tile layout and every plane's streams, from the sample's headers.
fn plane_tiles(header: &Cmp1, sample: &[u8]) -> Result<(Vec<PlaneTile>, Vec<usize>, Vec<usize>)> {
    let (plane_width, plane_height) = (header.width as usize / 2, header.height as usize / 2);
    let (tile_width, tile_height) = (
        header.tile_width as usize / 2,
        header.tile_height as usize / 2,
    );
    if tile_width < 22 || tile_height < 22 || plane_width > 0x7fff || plane_height > 0x7fff {
        return Err("a CRX tile size out of range".into());
    }
    let columns = plane_width.div_ceil(tile_width);
    let rows = plane_height.div_ceil(tile_height);
    let widths: Vec<usize> = (0..columns)
        .map(|c| {
            if c + 1 < columns {
                tile_width
            } else {
                plane_width - tile_width * (columns - 1)
            }
        })
        .collect();
    let heights: Vec<usize> = (0..rows)
        .map(|r| {
            if r + 1 < rows {
                tile_height
            } else {
                plane_height - tile_height * (rows - 1)
            }
        })
        .collect();
    if widths.iter().chain(&heights).any(|side| *side < 22) {
        return Err("a CRX edge tile too small".into());
    }
    let subband_count = 3 * usize::from(header.levels) + 1;

    let headers = sample
        .get(..header.header_size as usize)
        .ok_or("a CRX sample shorter than its headers")?;
    let mut at = 0;
    let mut tile_offset = 0usize;
    let mut found = Vec::new();
    for tile in 0..rows * columns {
        let sign = be16(headers, at)?;
        let size = be16(headers, at + 2)?;
        if !((sign == 0xff01 && size == 8) || (sign == 0xff11 && (size == 8 || size == 16))) {
            return Err("a CRX tile header that is not one".into());
        }
        if usize::from(be16(headers, at + 8)?) != tile {
            return Err("CRX tiles out of order".into());
        }
        let tail = be16(headers, at + 10)?;
        if (size == 8 && tail != 0)
            || (size == 16 && (tail != 0x4000 || be16(headers, at + 18)? != 0))
        {
            return Err("a CRX tile header that is not one".into());
        }
        let tile_size = be32(headers, at + 4)? as usize;
        let (qp_size, extra_size) = if size == 16 {
            (
                be32(headers, at + 12)? as usize,
                usize::from(be16(headers, at + 16)?),
            )
        } else {
            (0, 0)
        };
        at += usize::from(size) + 4;

        let (row, column) = (tile / columns, tile % columns);
        // A newer body's tile starts with its quantisation parameters.
        let steps = if size == 16 && header.version == 0x200 {
            let start = header.header_size as usize + tile_offset;
            let data = start
                .checked_add(qp_size)
                .and_then(|end| sample.get(start..end))
                .ok_or("a CRX step table past the end of its sample")?;
            Some(std::sync::Arc::new(tile_steps(
                data,
                widths[column],
                heights[row],
                usize::from(header.levels),
            )?))
        } else {
            None
        };
        let mut neighbours = 0;
        if columns > 1 {
            if column + 1 < columns {
                neighbours |= wavelet::RIGHT;
            }
            if column > 0 {
                neighbours |= wavelet::LEFT;
            }
        }
        if rows > 1 {
            if row + 1 < rows {
                neighbours |= wavelet::BOTTOM;
            }
            if row > 0 {
                neighbours |= wavelet::TOP;
            }
        }

        let mut plane_offset = 0usize;
        for plane in 0..4 {
            let sign = be16(headers, at)?;
            if !matches!(sign, 0xff02 | 0xff12) || be16(headers, at + 2)? != 8 {
                return Err("a CRX plane header that is not one".into());
            }
            let flags = *headers.get(at + 8).ok_or("a CRX header cut short")?;
            if usize::from(flags >> 4) != plane {
                return Err("CRX planes out of order".into());
            }
            let plane_size = be32(headers, at + 4)? as usize;
            let rounded = (flags >> 1) & 3;
            let predicts = flags & 8 != 0;
            if rounded != 0 && (!predicts || header.levels > 0) {
                return Err("a rounded CRX plane that cannot be".into());
            }
            at += 12;

            let start =
                header.header_size as usize + tile_offset + qp_size + extra_size + plane_offset;
            let mut band_offset = 0usize;
            let mut subbands = Vec::with_capacity(subband_count);
            for band in 0..subband_count {
                let sign = be16(headers, at)?;
                let size = be16(headers, at + 2)?;
                let band_size = be32(headers, at + 4)? as usize;
                let number = *headers.get(at + 8).ok_or("a CRX header cut short")? >> 4;
                if usize::from(number) != band {
                    return Err("CRX subbands out of order".into());
                }
                let (data_size, updates_q, q, table_step) = match (sign, size) {
                    (0xff03, 8) => {
                        let bits = be32(headers, at + 8)?;
                        (
                            band_size.checked_sub((bits & 0x7ffff) as usize),
                            bits & 0x800_0000 != 0,
                            ((bits >> 19) & 0xff) as i32,
                            None,
                        )
                    }
                    // A newer body's band: no partial decoding and no step of
                    // its own, the tile's table scaled and moved instead, and
                    // two zero bytes to end it.
                    (0xff13, 16) => {
                        if be16(headers, at + 8)? & 0xfff != 0 || be16(headers, at + 18)? != 0 {
                            return Err("a CRX subband header that is not one".into());
                        }
                        (
                            band_size.checked_sub(usize::from(be16(headers, at + 16)?)),
                            false,
                            0,
                            Some((
                                be32(headers, at + 12)? as i32,
                                u32::from(be16(headers, at + 10)?),
                            )),
                        )
                    }
                    _ => return Err("a CRX subband header that is not one".into()),
                };
                subbands.push(SubbandData {
                    data_start: start + band_offset,
                    data_size: data_size.ok_or("a CRX subband smaller than its own tail")?,
                    updates_q,
                    q,
                    table_step,
                });
                band_offset += band_size;
                at += usize::from(size) + 4;
            }

            found.push(PlaneTile {
                tile_row: row,
                tile_column: column,
                plane,
                neighbours,
                predicts,
                rounded_mask: if rounded != 0 { 1 << (rounded - 1) } else { 0 },
                subbands,
                steps: steps.clone(),
            });
            plane_offset += plane_size;
        }
        tile_offset += tile_size;
    }
    Ok((found, widths, heights))
}

/// The coded bytes of one subband, or `None` when it holds none.
fn band_bytes<'a>(sample: &'a [u8], band: &SubbandData) -> Result<Option<&'a [u8]>> {
    if band.data_size == 0 {
        return Ok(None);
    }
    let end = band
        .data_start
        .checked_add(band.data_size)
        .ok_or("a CRX subband past the end of its sample")?;
    Ok(Some(
        sample
            .get(band.data_start..end)
            .ok_or("a CRX subband past the end of its sample")?,
    ))
}

/// One plane of one tile, decoded to signed values around the middle of the
/// range, `width × height` row by row.
fn decode_plane_tile(
    header: &Cmp1,
    sample: &[u8],
    piece: &PlaneTile,
    width: usize,
    height: usize,
    mut emit: impl FnMut(&[i32]),
) -> Result<()> {
    if header.levels == 0 {
        let Some(data) = band_bytes(sample, &piece.subbands[0])? else {
            // A plane with no data is all zero, which is the middle value.
            let zeros = vec![0; width];
            (0..height).for_each(|_| emit(&zeros));
            return Ok(());
        };
        let mut band = Band::new(data, width, height, piece.predicts, piece.rounded_mask);
        let mut line = vec![0i32; width];
        for _ in 0..height {
            band.decode_line(&mut line)?;
            emit(&line);
        }
        Ok(())
    } else {
        wavelet::decode(header, sample, piece, width, height, emit)
    }
}

/// Decode a CRX sample into the whole sensor's mosaic, `width × height`
/// values row by row.
pub(crate) fn decode(header: &Cmp1, sample: &[u8]) -> Result<Vec<u16>> {
    if header.encoding != 0 {
        return Err(format!(
            "a CRX image of encoding {}, which this decoder does not read",
            header.encoding
        )
        .into());
    }
    if header.levels > 3 {
        return Err("a CRX image of more than three wavelet levels".into());
    }
    if header.planes != 4 || header.bits == 0 || header.bits > 14 {
        return Err("a CRX image that is not a four-plane Bayer mosaic".into());
    }
    if !header.width.is_multiple_of(2) || !header.height.is_multiple_of(2) {
        return Err("a CRX image of odd size".into());
    }
    let (pieces, widths, heights) = plane_tiles(header, sample)?;
    let width = header.width as usize;
    let median = 1i32 << (header.bits - 1);
    let top = (1i32 << header.bits) - 1;

    // Every plane of every tile is its own stream: decode them side by side.
    let decoded: Vec<Result<Vec<u16>>> = std::thread::scope(|scope| {
        let handles: Vec<_> = pieces
            .iter()
            .map(|piece| {
                let (tile_width, tile_height) =
                    (widths[piece.tile_column], heights[piece.tile_row]);
                scope.spawn(move || -> Result<Vec<u16>> {
                    let mut out = Vec::with_capacity(tile_width * tile_height);
                    decode_plane_tile(header, sample, piece, tile_width, tile_height, |line| {
                        out.extend(
                            line[..tile_width]
                                .iter()
                                .map(|coded| median.wrapping_add(*coded).clamp(0, top) as u16),
                        );
                    })?;
                    Ok(out)
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|_| Err("a CRX decode panicked".into()))
            })
            .collect()
    });

    let mut mosaic = vec![0u16; width * header.height as usize];
    for (piece, values) in pieces.iter().zip(decoded) {
        let values = values?;
        let tile_width = widths[piece.tile_column];
        let column0: usize = widths[..piece.tile_column].iter().sum();
        let row0: usize = heights[..piece.tile_row].iter().sum();
        let (dy, dx) = header.plane_position(piece.plane);
        for (r, row) in values.chunks_exact(tile_width).enumerate() {
            let y = 2 * (row0 + r) + dy;
            let start = y * width + 2 * column0 + dx;
            for (c, value) in row.iter().enumerate() {
                mosaic[start + 2 * c] = *value;
            }
        }
    }
    Ok(mosaic)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bits_read_most_significant_first_and_zeros_count_to_the_next_one() {
        let data = [0b1010_0000, 0b0000_0001, 0xff];
        let mut bits = Bits::new(&data);
        assert_eq!(bits.bits(1), 1);
        assert_eq!(bits.bits(2), 0b01);
        assert_eq!(bits.zeros().unwrap(), 12);
        assert_eq!(bits.bits(8), 0xff);
    }

    #[test]
    fn a_rice_code_is_a_unary_prefix_and_k_bits() {
        // prefix 2 zeros then a one, then k = 3 bits 101: (2 << 3) | 5 = 21.
        let data = [0b0011_0100];
        assert_eq!(Bits::new(&data).rice(3).unwrap(), 21);
    }

    #[test]
    fn zigzag_codes_alternate_sign() {
        let decoded: Vec<i32> = (0..6).map(signed).collect();
        assert_eq!(decoded, [0, -1, 1, -2, 2, -3]);
    }

    #[test]
    fn k_follows_the_size_of_the_codes() {
        assert_eq!(next_k(0, 0, 15), 0);
        assert_eq!(next_k(2, 0, 15), 1);
        assert_eq!(next_k(2, 12, 15), 3);
        assert_eq!(next_k(2, 24, 15), 4);
        assert_eq!(next_k(15, 1 << 20, 15), 15);
    }

    /// Whatever the bytes, a band decodes or says why — it never panics.
    #[test]
    fn garbage_never_panics() {
        let mut state: u64 = 0x2545_f491_4f6c_dd1d;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for round in 0..400 {
            let length = (next() % 300) as usize;
            let data: Vec<u8> = (0..length)
                .map(|_| {
                    // Mostly sparse, so runs and long codes both happen.
                    let byte = next() as u8;
                    if round % 3 == 0 { byte & 0x11 } else { byte }
                })
                .collect();
            let width = 22 + (next() % 40) as usize;
            let predicts = round % 2 == 0;
            let mask = if predicts && round % 4 == 0 {
                1 << (next() % 3)
            } else {
                0
            };
            let mut band = Band::new(&data, width, 8, predicts, mask);
            let mut line = vec![0; width];
            for _ in 0..6 {
                if band.decode_line(&mut line).is_err() {
                    break;
                }
            }
        }
    }

    #[test]
    fn an_endless_run_of_zeros_is_an_error() {
        assert!(Bits::new(&[0, 0]).zeros().is_err());
    }
}
