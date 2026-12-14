//! **Canon's CR2**, read in pure Rust: a TIFF whose fourth image is the
//! sensor's readout, coded as lossless JPEG and cut into vertical slices.
//!
//! The JPEG's rows are not the sensor's rows. The camera encodes two or four
//! interleaved components per JPEG column, and lays the decoded samples out
//! slice by slice: `slices[0]` slices `slices[1]` photosites wide, then one
//! `slices[2]` wide, each filled top to bottom before the next starts (tag
//! `0xc640`; lclevy's `cr2_poster` draws it). With no slice tag, the samples
//! fill the readout row by row.
//!
//! **Where the light-sensitive area starts, and which colour it starts on, a
//! CR2 does not say.** Canon's `SensorInfo` gives a smaller, recommended
//! area, and nothing in the file gives the pattern. Both come from a table
//! of layouts by readout size — the numbers LibRaw 0.21.3 uses, taken as data by
//! the owner's decision (2026-12-14) — so a frame here is the frame LibRaw
//! and the capture programs built on it produce. A readout size the table
//! does not know is refused with a reason rather than guessed.
//!
//! sRAW and mRAW, which hold a demosaiced, subsampled image rather than the
//! mosaic, are refused with a reason.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::canon::{Metadata, cropped, masked_black, pattern_at};
use crate::ljpeg;
use crate::tiff::{Ifd, Tiff};
use crate::{RawDecoder, Readout, Result};

/// Reads CR2 files: Canon's DSLR raw format from 2004 to the CR3.
#[derive(Debug, Clone, Copy, Default)]
pub struct Cr2;

const STRIP_OFFSETS: u16 = 0x0111;
const STRIP_BYTE_COUNTS: u16 = 0x0117;
const EXIF: u16 = 0x8769;
const MAKER_NOTE: u16 = 0x927c;
const SLICES: u16 = 0xc640;

/// How much of the file is read for its header: the IFDs and the maker
/// notes sit near the start, well before the image data.
const HEADER_BYTES: u64 = 1 << 20;

/// Canon's CR2 sensor layouts by readout size: the readout's width and
/// height, the light-sensitive area's left and top margins, and what is cut
/// off its right and bottom. The colour pattern is red, green / green, blue
/// at the margins' corner.
///
/// Taken from LibRaw 0.21.3's table of Canon layouts (`identify.cpp`),
/// keeping the EOS bodies that write CR2 and leaving out the rows that also
/// set masks or patterns of their own.
#[rustfmt::skip]
pub(crate) const LAYOUTS: [[u16; 6]; 28] = [
    [3516, 2328, 42, 14, 0, 0],   // EOS 350D
    [3596, 2360, 74, 12, 0, 0],   // EOS-1D Mark II, 20D, 1D Mark II N, 30D
    [3944, 2622, 30, 18, 6, 2],   // EOS 40D
    [3948, 2622, 42, 18, 0, 2],   // EOS 400D, 1000D
    [4312, 2876, 22, 18, 0, 2],   // EOS 450D
    [4352, 2874, 62, 18, 0, 0],   // EOS 1100D
    [4476, 2954, 90, 34, 0, 0],   // EOS 5D
    [4832, 3204, 62, 26, 0, 0],   // EOS 500D
    [4832, 3228, 62, 51, 0, 0],   // EOS 50D
    [5108, 3349, 98, 13, 0, 0],   // EOS-1Ds Mark II
    [5120, 3318, 142, 45, 62, 0], // EOS-1D Mark IV
    [5280, 3528, 72, 52, 0, 0],   // EOS 650D, 700D, 100D, M, M2, M10
    [5344, 3516, 142, 51, 0, 0],  // EOS 550D, 600D, 60D, 1200D, 1300D, 3000D
    [5344, 3584, 126, 100, 0, 2], // EOS-1D X, 1D C
    [5360, 3516, 158, 51, 0, 0],  // EOS 7D
    [5568, 3708, 72, 38, 0, 0],   // EOS 7D Mark II, 6D, 70D, 1D X Mark II
    [5712, 3774, 62, 20, 10, 2],  // EOS-1Ds Mark III
    [5792, 3804, 158, 51, 0, 0],  // EOS 5D Mark II
    [5920, 3950, 122, 80, 2, 0],  // EOS 5D Mark III
    [6096, 4051, 76, 35, 0, 0],   // EOS 1500D
    [6096, 4056, 72, 34, 0, 0],   // EOS 760D, 750D, M3
    [6288, 4056, 264, 36, 0, 0],  // EOS 80D, 800D, 77D, 200D, M5, M6, M100
    [6384, 4224, 120, 44, 0, 0],  // EOS 6D Mark II
    [6880, 4544, 136, 42, 0, 0],  // EOS 5D Mark IV
    [8896, 5920, 160, 64, 0, 0],  // EOS 5DS, 5DS R
    [4480, 3366, 80, 50, 0, 0],   // PowerShot G1 X Mark II
    [4496, 3366, 80, 50, 12, 0],  // PowerShot G1 X
    [4152, 2772, 192, 12, 0, 0],  // PowerShot SX1 IS
];

/// The light-sensitive area and its pattern on a `width × height` readout:
/// (left, top, width, height) and the colours at its corner.
///
/// An odd margin moves on by one photosite, as LibRaw moves it, and the
/// pattern moves with it — on a 600D the readout itself starts on green.
pub(crate) fn layout(width: usize, height: usize) -> Option<(Area, [u8; 4])> {
    let row = LAYOUTS
        .iter()
        .find(|row| usize::from(row[0]) == width && usize::from(row[1]) == height)?;
    let [_, _, left, top, cut_width, cut_height] = row.map(usize::from);
    let crop_width = width.checked_sub(left + cut_width)?;
    let crop_height = height.checked_sub(top + cut_height)?;
    // Red, green / green, blue at the table's corner: the readout's own
    // pattern is that, moved back to (0, 0).
    let readout_pattern = pattern_at([0, 1, 1, 2], left, top);
    let (left, crop_width) = if left % 2 == 1 {
        (left + 1, crop_width - 1)
    } else {
        (left, crop_width)
    };
    let (top, crop_height) = if top % 2 == 1 {
        (top + 1, crop_height - 1)
    } else {
        (top, crop_height)
    };
    Some((
        (left, top, crop_width, crop_height),
        pattern_at(readout_pattern, left, top),
    ))
}

/// A crop as (left, top, width, height).
type Area = (usize, usize, usize, usize);

/// Read `length` bytes at `at`, fewer at the end of the file.
fn read_at(file: &mut File, at: u64, length: u64) -> Result<Vec<u8>> {
    file.seek(SeekFrom::Start(at))?;
    let mut bytes = Vec::new();
    file.take(length).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Where the raw image's JPEG is, and how its samples are laid out.
struct RawImage {
    offset: u64,
    length: u64,
    slices: Option<[usize; 3]>,
}

/// The raw image's IFD: the one carrying the slice tag, else the last IFD
/// of the chain — the fourth in every CR2.
fn raw_image(tiff: &Tiff) -> Result<RawImage> {
    let mut ifd = Some(tiff.first_ifd()?);
    let mut chosen: Option<Ifd> = None;
    let mut seen = 0;
    while let Some(current) = ifd {
        seen += 1;
        if seen > 16 {
            break;
        }
        let next = current.next;
        let sliced = current.entry(SLICES).is_some();
        if current.entry(STRIP_OFFSETS).is_some() && (sliced || chosen.is_none() || next == 0) {
            let stop = sliced;
            chosen = Some(current);
            if stop {
                break;
            }
        }
        ifd = (next != 0).then(|| tiff.ifd(next).ok()).flatten();
    }
    let raw = chosen.ok_or("a CR2 with no raw image")?;
    let offset = raw
        .integer(STRIP_OFFSETS)
        .ok_or("a CR2 raw image with no offset")?;
    let length = raw
        .integer(STRIP_BYTE_COUNTS)
        .ok_or("a CR2 raw image with no length")?;
    let slices = raw.integers(SLICES).and_then(|words| {
        let words: Vec<usize> = words.iter().map(|w| *w as usize).collect();
        (words.len() >= 3 && words[0] > 0).then(|| [words[0], words[1], words[2]])
    });
    Ok(RawImage {
        offset: u64::try_from(offset)?,
        length: u64::try_from(length)?,
        slices,
    })
}

fn metadata(tiff: &Tiff) -> Result<Metadata> {
    let mut meta = Metadata::default();
    let ifd0 = tiff.first_ifd()?;
    meta.read_main(&ifd0);
    if let Some(exif) = ifd0.pointed(EXIF) {
        meta.read_exif(&exif);
        if let Some(notes) = exif.embedded(MAKER_NOTE) {
            meta.read_notes(&notes);
        }
    }
    Ok(meta)
}

/// The readout's size from the JPEG's: its columns hold `components`
/// photosites each, and a frame more than four times wider than high is
/// two rows to a JPEG row.
fn readout_size(frame: &ljpeg::Frame) -> (usize, usize) {
    let mut width = frame.width * frame.components;
    let mut height = frame.height;
    if width > 4 * height {
        width /= 2;
        height *= 2;
    }
    (width, height)
}

/// Lay the JPEG's samples out on the readout, slice by slice.
fn unslice(
    samples: &[u16],
    width: usize,
    height: usize,
    slices: Option<[usize; 3]>,
) -> Result<Vec<u16>> {
    let mut readout = vec![0u16; width * height];
    match slices {
        None => {
            let count = samples.len().min(readout.len());
            readout[..count].copy_from_slice(&samples[..count]);
        }
        Some([count, slice_width, last_width]) => {
            if slice_width == 0 || last_width == 0 {
                return Err("a CR2 slice of no width".into());
            }
            if count * slice_width + last_width != width {
                return Err("CR2 slices that do not add up to the readout".into());
            }
            let mut source = samples.iter();
            for slice in 0..=count {
                let (start, slice_width) = if slice < count {
                    (slice * slice_width, slice_width)
                } else {
                    (count * slice_width, last_width)
                };
                for row in 0..height {
                    let at = row * width + start;
                    for (target, value) in readout[at..at + slice_width].iter_mut().zip(&mut source)
                    {
                        *target = *value;
                    }
                }
            }
        }
    }
    Ok(readout)
}

impl RawDecoder for Cr2 {
    fn read(&self, path: &Path, pixels: bool) -> Result<Readout> {
        let mut file = File::open(path)?;
        let mut header = read_at(&mut file, 0, HEADER_BYTES)?;
        // Should an IFD or the maker notes lie past the first megabyte, read
        // the whole file rather than fail.
        let parsed = (|| -> Result<_> {
            let tiff = Tiff::new(&header)?;
            Ok((raw_image(&tiff)?, metadata(&tiff)?))
        })();
        let (raw, meta) = match parsed {
            Ok(parsed) => parsed,
            Err(_) => {
                header = read_at(&mut file, 0, u64::MAX)?;
                let tiff = Tiff::new(&header)?;
                if tiff.first_ifd()?.ascii(0x010f).as_deref() != Some("Canon") {
                    return Err("not a Canon CR2".into());
                }
                (raw_image(&tiff)?, metadata(&tiff)?)
            }
        };
        if header.get(8..10) != Some(b"CR") {
            return Err("not a CR2: no CR mark after the TIFF header".into());
        }

        let jpeg_start = read_at(&mut file, raw.offset, 1 << 16)?;
        let frame = ljpeg::frame(&jpeg_start)?;
        if frame.first_sampling != 0x11 {
            return Err("an sRAW or mRAW CR2: a demosaiced image, not the sensor's mosaic".into());
        }
        let (width, height) = readout_size(&frame);
        let (area, pattern) = layout(width, height).ok_or_else(|| {
            format!(
                "a CR2 readout of {width} × {height}, a sensor layout this decoder does not know"
            )
        })?;
        let (left, top, crop_width, crop_height) = area;

        let (mosaic, black_level) = if pixels {
            let data = read_at(&mut file, raw.offset, raw.length)?;
            if (data.len() as u64) < raw.length {
                return Err("a CR2 cut short: its raw image runs past the end of the file".into());
            }
            let image = ljpeg::decode(&data)?;
            let full = unslice(&image.samples, width, height, raw.slices)?;
            let black = masked_black(&full, width, left, top, crop_width, crop_height);
            (Some(cropped(&full, width, area)), black)
        } else {
            (None, None)
        };

        Ok(Readout {
            width: crop_width,
            height: crop_height,
            pattern: Some(pattern),
            white_level: (1u32 << frame.bits) - 1,
            black_level,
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

/// The whole readout, masked border and all, `width × height` row by row:
/// for comparing the decode itself with another decoder's, crop aside.
#[doc(hidden)]
pub fn whole_readout(path: &Path) -> Result<(usize, usize, Vec<u16>)> {
    let mut file = File::open(path)?;
    let header = read_at(&mut file, 0, u64::MAX)?;
    let raw = raw_image(&Tiff::new(&header)?)?;
    let data = read_at(&mut file, raw.offset, raw.length)?;
    let image = ljpeg::decode(&data)?;
    let frame = ljpeg::Frame {
        width: image.width,
        height: image.height,
        components: image.components,
        bits: image.bits,
        first_sampling: 0x11,
    };
    let (width, height) = readout_size(&frame);
    Ok((
        width,
        height,
        unslice(&image.samples, width, height, raw.slices)?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The four public samples' layouts, as LibRaw 0.21.3 reports them.
    #[test]
    fn layouts_are_libraws_with_odd_margins_moved_on() {
        assert_eq!(
            layout(3948, 2622),
            Some(((42, 18, 3906, 2602), [0, 1, 1, 2]))
        );
        assert_eq!(
            layout(5344, 3516),
            Some(((142, 52, 5202, 3464), [1, 2, 0, 1]))
        );
        assert_eq!(
            layout(5568, 3708),
            Some(((72, 38, 5496, 3670), [0, 1, 1, 2]))
        );
        assert_eq!(
            layout(6288, 4056),
            Some(((264, 36, 6024, 4020), [0, 1, 1, 2]))
        );
        assert_eq!(
            layout(6096, 4051),
            Some(((76, 36, 6020, 4015), [1, 2, 0, 1]))
        );
        assert_eq!(layout(1234, 567), None);
    }

    #[test]
    fn slices_fill_top_to_bottom_one_after_another() {
        // A 5 × 2 readout as two slices of 2 and a last one of 1.
        let samples: Vec<u16> = (0..10).collect();
        let readout = unslice(&samples, 5, 2, Some([2, 2, 1])).unwrap();
        assert_eq!(readout, [0, 1, 4, 5, 8, 2, 3, 6, 7, 9]);
        assert!(unslice(&samples, 5, 2, Some([2, 2, 2])).is_err());
        assert_eq!(unslice(&samples, 5, 2, None).unwrap(), samples);
    }
}
