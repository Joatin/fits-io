//! **C-RAW's wavelet**: an integer 5/3 lifting transform, three levels deep,
//! undone line by line so a tile never needs more than a few lines of each
//! level in memory.
//!
//! Each level `L` holds four subbands — the image below it (`LL`, from the
//! level beneath or the coded LL band) and three detail bands — and turns
//! them into lines twice as wide and twice as many. It keeps a ring of five
//! output lines and three input lines; a line is handed up when the level
//! above asks for one. Where a tile has a neighbour, its bands carry a few
//! extra coefficients across the border so the seam is continuous, which is
//! why every horizontal step asks which sides have a neighbour.
//!
//! The bands are quantised: each line is multiplied back up by a step from a
//! small table, the step moving by a coded amount when the band says so. A
//! newer body's tile carries a table of steps of its own instead, one per
//! 8 columns and 2, 4 or 8 rows, which each band scales and moves.

use crate::Result;

use std::sync::Arc;

use super::crx::{Band, Cmp1, PlaneTile, Steps, SubbandData};

pub(super) const RIGHT: u8 = 1;
pub(super) const LEFT: u8 = 2;
pub(super) const BOTTOM: u8 = 4;
pub(super) const TOP: u8 = 8;

/// How many extra coefficients a band carries across a tile border, by
/// level count, the tile side's length mod 8, and level.
const EXTRA: [usize; 144] = [
    1, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 1, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 1, 1, 0, 0, 0, 0, 1, 0,
    0, 0, 0, 0, 1, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 1, 1, 1, 1, 0, 0, 1, 0, 1, 0, 0, 0, 1, 2, 2, 1,
    0, 0, 1, 1, 1, 1, 0, 0, 1, 1, 1, 1, 0, 0, 1, 0, 1, 0, 0, 0, 1, 2, 2, 1, 0, 0, 1, 1, 1, 1, 0, 0,
    1, 1, 1, 1, 1, 1, 1, 0, 1, 0, 1, 0, 1, 2, 2, 2, 2, 1, 1, 1, 1, 2, 2, 1, 1, 1, 1, 2, 2, 1, 1, 0,
    1, 1, 1, 1, 1, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1,
];

/// The quantisation steps, a sixth of an octave apart.
pub(super) const Q_STEP: [i32; 6] = [0x28, 0x2d, 0x33, 0x39, 0x40, 0x48];

/// A newer body's band's steps: its level's table of the tile's steps,
/// scaled and moved by the band's own numbers, and where the band's columns
/// and rows fall in the table.
struct TableStep {
    steps: Arc<Steps>,
    level: usize,
    base: i32,
    mult: u32,
    shape: Shape,
}

/// One coded subband, a line at a time, multiplied back to scale.
struct Subband<'a> {
    width: usize,
    height: usize,
    decoder: Option<Band<'a>>,
    updates_q: bool,
    q: i32,
    q_k: i32,
    table_step: Option<TableStep>,
    /// The lines decoded so far.
    row: usize,
    line: Vec<i32>,
}

impl Subband<'_> {
    fn next_line(&mut self) -> Result<()> {
        let Some(decoder) = &mut self.decoder else {
            self.line.fill(0);
            return Ok(());
        };
        if self.updates_q && self.table_step.is_none() {
            decoder.update_q(&mut self.q, &mut self.q_k)?;
        }
        decoder.decode_line(&mut self.line[..self.width])?;
        self.row += 1;
        if self.width == 0 {
            return Ok(());
        }
        if let Some(step) = &self.table_step {
            return step.apply(&mut self.line[..self.width], self.height, self.row - 1);
        }
        if self.q < 0 {
            return Err("a CRX quantisation step below the table".into());
        }
        let (step, octave) = (Q_STEP[(self.q % 6) as usize], self.q / 6);
        let scale = if octave >= 6 {
            step.wrapping_mul(1i32.wrapping_shl((octave + 26) as u32))
        } else {
            step >> (6 - octave)
        };
        if scale != 1 {
            for value in &mut self.line[..self.width] {
                *value = value.wrapping_mul(scale);
            }
        }
        Ok(())
    }
}

impl TableStep {
    /// Multiply line `row` of a band `height` lines tall back to scale,
    /// column by column, as LibRaw 0.21.3 does — its row of the table
    /// included, which counts from the band's end add-on where the start's
    /// would be expected.
    fn apply(&self, line: &mut [i32], height: usize, row: usize) -> Result<()> {
        let Shape {
            col_start,
            col_end,
            row_start,
            row_end,
            shift,
            ..
        } = self.shape;
        let table_row = if row < row_start {
            Some(0)
        } else if row + row_end < height {
            row.checked_sub(row_end)
        } else {
            height.checked_sub(row_end + row_start + 1)
        }
        .ok_or("a CRX band row before its step table")?;
        let table = &self.steps.levels[self.level];
        let width = self.steps.width;
        let steps = table
            .get(width * table_row..width * (table_row + 1))
            .ok_or("a CRX band row past its step table")?;
        let inner_end = line.len().saturating_sub(col_end);
        let last = (inner_end.saturating_sub(col_start + 1)) >> shift;
        let scaled = |index: usize| -> Result<i32> {
            let step = *steps
                .get(index)
                .ok_or("a CRX band column past its step table")?;
            let value = (self.base as u32).wrapping_add(step.wrapping_mul(self.mult) >> 3) as i32;
            Ok(value.clamp(1, 0x16_8000))
        };
        for (i, value) in line.iter_mut().enumerate() {
            let index = if i < col_start {
                0
            } else if i < inner_end {
                (i - col_start) >> shift
            } else {
                last
            };
            *value = value.wrapping_mul(scaled(index)?);
        }
        Ok(())
    }
}

/// Where a level's low band comes from: the coded LL band, or a line of the
/// level beneath.
#[derive(Clone, Copy)]
enum Low {
    Coded,
    Beneath(usize),
}

/// One level of the inverse transform.
struct Level {
    width: usize,
    height: i32,
    line: i32,
    ready: i32,
    tap: usize,
    /// Which pool buffer each of the eight line slots is: 0–2 the horizontal
    /// results, 3–7 the ring of output lines.
    slots: [usize; 8],
    pool: [Vec<i32>; 8],
    low: Low,
}

impl Level {
    fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height: height as i32,
            line: 0,
            ready: 0,
            tap: 0,
            slots: [0, 1, 2, 3, 4, 5, 6, 7],
            pool: std::array::from_fn(|_| vec![0; width.max(1) + 2]),
            low: Low::Coded,
        }
    }

    fn ring(&self, offset: usize) -> usize {
        self.slots[(self.tap + offset) % 5 + 3]
    }
}

/// The inverse 5/3 step along a line: `low` and `high` interleaved back into
/// `out`, `width` values, with the border rules a tile's neighbours set.
fn horizontal(low: &[i32], high: &[i32], out: &mut [i32], width: usize, neighbours: u8) {
    if width <= 1 {
        out[0] = low[0];
        return;
    }
    let mut h = 0;
    out[0] = if neighbours & LEFT != 0 {
        h = 1;
        low[0].wrapping_sub((high[0].wrapping_add(high[1]).wrapping_add(2)) >> 2)
    } else {
        low[0].wrapping_sub((high[0].wrapping_add(1)) >> 1)
    };
    let mut l = 1;
    let mut o = 0;
    let mut i = 0;
    while (i as i64) < width as i64 - 3 {
        let delta = low[l].wrapping_sub((high[h].wrapping_add(high[h + 1]).wrapping_add(2)) >> 2);
        out[o + 1] = high[h].wrapping_add((delta.wrapping_add(out[o])) >> 1);
        out[o + 2] = delta;
        l += 1;
        h += 1;
        o += 2;
        i += 2;
    }
    if neighbours & RIGHT != 0 {
        let delta = low[l].wrapping_sub((high[h].wrapping_add(high[h + 1]).wrapping_add(2)) >> 2);
        out[o + 1] = high[h].wrapping_add((out[o].wrapping_add(delta)) >> 1);
        if width & 1 == 1 {
            out[o + 2] = delta;
        }
    } else if width & 1 == 1 {
        let delta = low[l].wrapping_sub((high[h].wrapping_add(1)) >> 1);
        out[o + 1] = high[h].wrapping_add((out[o].wrapping_add(delta)) >> 1);
        out[o + 2] = delta;
    } else {
        out[o + 1] = out[o].wrapping_add(high[h]);
    }
}

/// The whole of one plane-tile's inverse transform.
struct Transform<'a> {
    bands: Vec<Subband<'a>>,
    levels: Vec<Level>,
    neighbours: u8,
}

impl Transform<'_> {
    /// The low band of level `level`, as a line of its own.
    fn low_line(&self, level: usize) -> Vec<i32> {
        match self.levels[level].low {
            Low::Coded => self.bands[0].line.clone(),
            Low::Beneath(buffer) => self.levels[level - 1].pool[buffer].clone(),
        }
    }

    /// Hand up the next finished line of `level`, as its pool buffer.
    fn take_line(&mut self, level: usize) -> usize {
        let at = &mut self.levels[level];
        let buffer = at.slots[(at.tap + 5 - at.ready as usize) % 5 + 3];
        at.ready -= 1;
        buffer
    }

    /// Decode the coded lines `level` needs for its next step.
    fn decode(&mut self, level: usize) -> Result<()> {
        let at = &self.levels[level];
        if at.ready != 0 {
            return Ok(());
        }
        let band = 3 * level;
        if at.height - 3 <= at.line && self.neighbours & BOTTOM == 0 {
            if at.height & 1 == 1 {
                if level > 0 {
                    self.decode(level - 1)?;
                } else {
                    self.bands[band].next_line()?;
                }
                self.bands[band + 1].next_line()?;
            }
        } else {
            if level > 0 {
                self.decode(level - 1)?;
            } else {
                self.bands[band].next_line()?;
            }
            for offset in 1..=3 {
                self.bands[band + offset].next_line()?;
            }
        }
        Ok(())
    }

    /// Pull the level beneath's next line in as this level's low band.
    fn pull_low(&mut self, level: usize) -> Result<()> {
        if level > 0 {
            if self.levels[level - 1].ready == 0 {
                self.transform(level - 1)?;
            }
            let buffer = self.take_line(level - 1);
            self.levels[level].low = Low::Beneath(buffer);
        }
        Ok(())
    }

    /// One horizontal step of `level` into slot `slot`, from its low band
    /// and `high` (rows of LL/HL) or from bands 2 and 3 (rows of LH/HH).
    fn horizontal_into(&mut self, level: usize, buffer: usize, second_row: bool) {
        let band = 3 * level;
        let (low, high) = if second_row {
            (
                self.bands[band + 2].line.clone(),
                self.bands[band + 3].line.clone(),
            )
        } else {
            (self.low_line(level), self.bands[band + 1].line.clone())
        };
        let neighbours = self.neighbours;
        let at = &mut self.levels[level];
        let width = at.width;
        horizontal(&low, &high, &mut at.pool[buffer], width, neighbours);
    }

    /// Make the next two (or, at an odd end, three) output lines of `level`.
    fn transform(&mut self, level: usize) -> Result<()> {
        if self.levels[level].ready != 0 {
            return Ok(());
        }
        let near_end = self.levels[level].line >= self.levels[level].height - 3;
        if near_end {
            if self.neighbours & BOTTOM != 0 {
                return Ok(());
            }
            if self.levels[level].height & 1 == 1 {
                self.pull_low(level)?;
                let at = &mut self.levels[level];
                let (h0, h1, h2) = (at.ring(0), at.ring(1), at.ring(2));
                let l0 = at.slots[0];
                at.slots.swap(1, 2);
                self.horizontal_into(level, l0, false);
                let at = &mut self.levels[level];
                let (l0, l1) = (at.slots[0], at.slots[1]);
                for i in 0..at.width {
                    let (v0, v1, vh) = (at.pool[l0][i], at.pool[l1][i], at.pool[h0][i]);
                    let delta = v0.wrapping_sub((v1.wrapping_add(1)) >> 1);
                    at.pool[h1][i] = v1.wrapping_add((delta.wrapping_add(vh)) >> 1);
                    at.pool[h2][i] = delta;
                }
                at.ready += 3;
                at.line += 3;
                at.tap = (at.tap + 3) % 5;
            } else {
                let at = &mut self.levels[level];
                let l2 = at.slots[2];
                let (h0, h1) = (at.ring(0), at.ring(1));
                // Both slots end up the same buffer, as the line before last.
                at.slots[1] = l2;
                at.slots[2] = l2;
                for i in 0..at.width {
                    at.pool[h1][i] = at.pool[h0][i].wrapping_add(at.pool[l2][i]);
                }
                at.ready += 2;
                at.line += 2;
                at.tap = (at.tap + 2) % 5;
            }
            return Ok(());
        }

        self.pull_low(level)?;
        let at = &mut self.levels[level];
        let (l0, l1) = (at.slots[0], at.slots[1]);
        let (h0, h1, h2) = (at.ring(0), at.ring(1), at.ring(2));
        at.slots.swap(1, 2);
        self.horizontal_into(level, l0, false);
        self.horizontal_into(level, l1, true);
        let at = &mut self.levels[level];
        let (l0, l1, l2) = (at.slots[0], at.slots[1], at.slots[2]);
        for i in 0..at.width {
            let (v0, v1, v2, vh) = (
                at.pool[l0][i],
                at.pool[l1][i],
                at.pool[l2][i],
                at.pool[h0][i],
            );
            let delta = v0.wrapping_sub((v2.wrapping_add(v1).wrapping_add(2)) >> 2);
            at.pool[h1][i] = v1.wrapping_add((delta.wrapping_add(vh)) >> 1);
            at.pool[h2][i] = delta;
        }
        let step = if at.line >= at.height - 3 && at.height & 1 == 1 {
            3
        } else {
            2
        };
        at.ready += step;
        at.line += step;
        at.tap = (at.tap + step as usize) % 5;
        Ok(())
    }

    /// Start every level: its first lines, before any is handed up.
    fn initialize(&mut self) -> Result<()> {
        for level in 0..self.levels.len() {
            let band = 3 * level;
            if level > 0 {
                let buffer = self.take_line(level - 1);
                self.levels[level].low = Low::Beneath(buffer);
            } else {
                self.bands[band].next_line()?;
            }
            let h0 = self.levels[level].ring(0);
            if self.levels[level].height > 1 {
                for offset in 1..=3 {
                    self.bands[band + offset].next_line()?;
                }
                let (l0, l1, l2) = {
                    let at = &self.levels[level];
                    (at.slots[0], at.slots[1], at.slots[2])
                };
                if self.neighbours & TOP != 0 {
                    self.horizontal_into(level, l0, false);
                    self.horizontal_into(level, l1, true);
                    self.bands[band + 3].next_line()?;
                    self.bands[band + 2].next_line()?;
                    self.horizontal_into(level, l2, true);
                    let at = &mut self.levels[level];
                    for i in 0..at.width {
                        let value = at.pool[l0][i].wrapping_sub(
                            (at.pool[l1][i].wrapping_add(at.pool[l2][i]).wrapping_add(2)) >> 2,
                        );
                        at.pool[h0][i] = value;
                    }
                } else {
                    self.horizontal_into(level, l0, false);
                    self.horizontal_into(level, l2, true);
                    let at = &mut self.levels[level];
                    for i in 0..at.width {
                        let value =
                            at.pool[l0][i].wrapping_sub((at.pool[l2][i].wrapping_add(1)) >> 1);
                        at.pool[h0][i] = value;
                    }
                }
                self.decode(level)?;
                self.transform(level)?;
            } else {
                self.bands[band + 1].next_line()?;
                self.horizontal_into(level, h0, false);
                let at = &mut self.levels[level];
                at.line += 1;
                at.ready += 1;
                at.tap = (at.tap + 1) % 5;
            }
        }
        Ok(())
    }
}

/// A subband's size, and — for a newer body's steps — the coefficients it
/// carries past each side of its tile, and its level's shift into the
/// tile's step table.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Shape {
    width: usize,
    height: usize,
    col_start: usize,
    col_end: usize,
    row_start: usize,
    row_end: usize,
    shift: usize,
}

/// Each subband's shape, LL first, for a tile of `width × height` with the
/// given neighbours.
fn subband_shapes(levels: usize, width: usize, height: usize, neighbours: u8) -> Vec<Shape> {
    let row_extra = &EXTRA[0x30 * (levels - 1) + 6 * (width & 7)..];
    let column_extra = &EXTRA[0x30 * (levels - 1) + 6 * (height & 7)..];
    let mut shapes = vec![Shape::default(); 3 * levels + 1];
    let (mut band_width, mut band_height) = (width, height);
    let mut at = 3 * levels;
    for level in 0..levels {
        let (odd_width, odd_height) = (band_width & 1, band_height & 1);
        band_width = (band_width + odd_width) >> 1;
        band_height = (band_height + odd_height) >> 1;
        let (mut width0, mut width1, mut height0, mut height1) = (0, 0, 0, 0);
        let (mut col_start, mut row_start) = (0, 0);
        if neighbours & RIGHT != 0 {
            width0 = row_extra[2 * level];
            width1 = row_extra[2 * level + 1];
        }
        if neighbours & LEFT != 0 {
            width0 += 1;
            col_start = 1;
        }
        if neighbours & BOTTOM != 0 {
            height0 = column_extra[2 * level];
            height1 = column_extra[2 * level + 1];
        }
        if neighbours & TOP != 0 {
            height0 += 1;
            row_start = 1;
        }
        // LibRaw's level for the shift counts from 1 at the finest.
        let shift = 3usize.saturating_sub(level + 1);
        shapes[at] = Shape {
            width: band_width + width0 - odd_width,
            height: band_height + height0 - odd_height,
            col_start,
            col_end: width0 - col_start,
            row_start,
            row_end: height0 - row_start,
            shift,
        };
        shapes[at - 1] = Shape {
            width: band_width + width1,
            height: band_height + height0 - odd_height,
            col_start: 0,
            col_end: width1,
            row_start,
            row_end: height0 - row_start,
            shift,
        };
        shapes[at - 2] = Shape {
            width: band_width + width0 - odd_width,
            height: band_height + height1,
            col_start,
            col_end: width0 - col_start,
            row_start: 0,
            row_end: height1,
            shift,
        };
        at -= 3;
    }
    let extra_width = if neighbours & RIGHT != 0 {
        row_extra[2 * levels - 1]
    } else {
        0
    };
    let extra_height = if neighbours & BOTTOM != 0 {
        column_extra[2 * levels - 1]
    } else {
        0
    };
    shapes[0] = Shape {
        width: band_width + extra_width,
        height: band_height + extra_height,
        col_start: 0,
        col_end: extra_width,
        row_start: 0,
        row_end: extra_height,
        shift: 3usize.saturating_sub(levels),
    };
    shapes
}

/// Decode one plane of one C-RAW tile, handing each line of `width` values
/// to `emit`.
pub(super) fn decode(
    header: &Cmp1,
    sample: &[u8],
    piece: &PlaneTile,
    width: usize,
    height: usize,
    mut emit: impl FnMut(&[i32]),
) -> Result<()> {
    let levels = usize::from(header.levels);
    let shapes = subband_shapes(levels, width, height, piece.neighbours);
    if piece.subbands.len() != shapes.len() {
        return Err("a CRX plane with the wrong number of subbands".into());
    }
    let bands = piece
        .subbands
        .iter()
        .zip(&shapes)
        .enumerate()
        .map(|(index, (data, shape))| -> Result<Subband> {
            let SubbandData {
                data_start,
                data_size,
                updates_q,
                q,
                table_step,
            } = *data;
            let decoder = if data_size == 0 {
                None
            } else {
                let bytes = sample
                    .get(data_start..data_start.saturating_add(data_size))
                    .ok_or("a CRX subband past the end of its sample")?;
                Some(Band::new(
                    bytes,
                    shape.width,
                    shape.height,
                    piece.predicts && index == 0,
                    0,
                ))
            };
            // The LL band and the coarsest level's three take the coarsest
            // table; each finer level the next.
            let table_step = match (table_step, &piece.steps) {
                (Some((base, mult)), Some(steps)) => Some(TableStep {
                    steps: Arc::clone(steps),
                    level: index.saturating_sub(1) / 3,
                    base,
                    mult,
                    shape: *shape,
                }),
                (Some(_), None) => {
                    return Err("a CRX band that wants its tile's steps, and none".into());
                }
                _ => None,
            };
            Ok(Subband {
                width: shape.width,
                height: shape.height,
                decoder,
                updates_q,
                q,
                q_k: 0,
                table_step,
                row: 0,
                line: vec![0; shape.width.max(1) + 2],
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let level_sizes: Vec<(usize, usize)> = (0..levels)
        .map(|level| {
            if level + 1 == levels {
                (width, height)
            } else {
                let next = 3 * (level + 1);
                (shapes[next + 2].width, shapes[next + 1].height)
            }
        })
        .collect();
    let mut transform = Transform {
        bands,
        levels: level_sizes
            .iter()
            .map(|&(width, height)| Level::new(width, height))
            .collect(),
        neighbours: piece.neighbours,
    };
    transform.initialize()?;
    let top = levels - 1;
    for _ in 0..height {
        transform.decode(top)?;
        transform.transform(top)?;
        let buffer = transform.take_line(top);
        emit(&transform.levels[top].pool[buffer][..width]);
    }
    Ok(())
}
