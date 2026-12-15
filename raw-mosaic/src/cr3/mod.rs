//! **Canon's CR3**, read in pure Rust: the ISO media container, the
//! metadata in its TIFF blocks and Canon's maker notes, and the CRX codec,
//! lossless and C-RAW.
//!
//! What it delivers is a [`Readout`]: the light-sensitive area of the mosaic,
//! its pattern, the camera's levels, and the exposure as EXIF and the maker
//! notes record it — including the clock's UTC offset and its sub-seconds,
//! which EXIF carries and LibRaw does not read.

mod container;
mod crx;
mod wavelet;

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::canon::{Metadata, cropped, even_crop, masked_black, pattern_at};
use crate::tiff::{Ifd, Tiff};
use crate::{RawDecoder, Readout, Result};

/// Reads CR3 files: Canon's mirrorless and later DSLR raw format.
#[derive(Debug, Clone, Copy, Default)]
pub struct Cr3;

fn ifd_of(block: Option<&Vec<u8>>) -> Option<Ifd<'_>> {
    Tiff::new(block?).ok()?.first_ifd().ok()
}

/// The largest `CTMD` sample read: a still's is a few kilobytes.
const LARGEST_CTMD: u64 = 1 << 20;

/// The maker-note blocks in a `CTMD` sample, as LibRaw reads them: records
/// of a 32-bit size and a 16-bit type; in records of type 7 and 8, from
/// their twelfth byte, boxes of a 32-bit length and a 32-bit tag, and in a
/// box tagged `0x927c` (EXIF's MakerNote) a TIFF of Canon's maker notes.
/// All little-endian.
fn ctmd_notes(sample: &[u8]) -> Vec<&[u8]> {
    let le32 = |at: usize| {
        sample
            .get(at..at + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
    };
    let mut notes = Vec::new();
    let mut record = 0;
    while record + 6 < sample.len() {
        let (Some(size), Some(kind)) = (
            le32(record),
            sample
                .get(record + 4..record + 6)
                .map(|b| u16::from_le_bytes([b[0], b[1]])),
        ) else {
            break;
        };
        let Some(record_end) = record
            .checked_add(size)
            .filter(|end| size >= 1 && *end <= sample.len())
        else {
            break;
        };
        if kind == 7 || kind == 8 {
            let mut at = record + 12;
            while at + 8 < record_end {
                let (Some(length), Some(tag)) = (le32(at), le32(at + 4)) else {
                    break;
                };
                if length < 8 || at + length > record_end {
                    break;
                }
                if tag == 0x927c {
                    notes.push(&sample[at + 8..at + length]);
                }
                at += length;
            }
        }
        record = record_end;
    }
    notes
}

/// The `CTMD` track's maker notes' `ColorData` black levels, the first
/// that has them.
fn ctmd_channel_black(file: &mut File, container: &container::Container) -> Option<[u16; 4]> {
    let track = container.metadata_track()?;
    let (offset, size) = (track.sample_offset?, track.sample_size?);
    if size > LARGEST_CTMD {
        return None;
    }
    file.seek(SeekFrom::Start(offset)).ok()?;
    let mut sample = vec![0; usize::try_from(size).ok()?];
    file.read_exact(&mut sample).ok()?;
    ctmd_notes(&sample).into_iter().find_map(|block| {
        let ifd = Tiff::new(block).ok()?.first_ifd().ok()?;
        crate::canon::channel_black(&ifd)
    })
}

fn metadata(container: &container::Container) -> Metadata {
    let mut meta = Metadata::default();
    if let Some(ifd0) = ifd_of(container.cmt[0].as_ref()) {
        meta.read_main(&ifd0);
    }
    if let Some(exif) = ifd_of(container.cmt[1].as_ref()) {
        meta.read_exif(&exif);
    }
    if let Some(notes) = ifd_of(container.cmt[2].as_ref()) {
        meta.read_notes(&notes);
    }
    meta
}

/// Canon's sensor layouts by readout size, LibRaw 0.21.3's table as data:
/// the readout's width and height, the light-sensitive area's left and top
/// margins, what is cut off its right and bottom, and the four adjustments of
/// the masked columns the black level is measured on (see
/// [`masked_black`]). The rows that also set a colour pattern of their own —
/// PowerShots that write CR2 — are left out.
#[rustfmt::skip]
const LAYOUTS: &[[u16; 10]] = &[
    [1944, 1416, 0, 0, 48, 0, 0, 0, 0, 0],
    [2144, 1560, 4, 8, 52, 2, 0, 0, 0, 25],
    [2224, 1456, 48, 6, 0, 2, 0, 0, 0, 0],
    [2376, 1728, 12, 6, 52, 2, 0, 0, 0, 0],
    [2672, 1968, 12, 6, 44, 2, 0, 0, 0, 0],
    [3152, 2068, 64, 12, 0, 0, 16, 0, 0, 0],
    [3160, 2344, 44, 12, 4, 4, 0, 0, 0, 0],
    [3344, 2484, 4, 6, 52, 6, 0, 0, 0, 0],
    [3516, 2328, 42, 14, 0, 0, 0, 0, 0, 0],
    [3596, 2360, 74, 12, 0, 0, 0, 0, 0, 0],
    [3744, 2784, 52, 12, 8, 12, 0, 0, 0, 0],
    [3944, 2622, 30, 18, 6, 2, 0, 0, 0, 0],
    [3948, 2622, 42, 18, 0, 2, 0, 0, 0, 0],
    [3984, 2622, 76, 20, 0, 2, 14, 0, 0, 0],
    [4032, 2656, 112, 44, 10, 0, 0, 0, 0, 0],  // EOS RP, APS-C crop
    [4104, 3048, 48, 12, 24, 12, 0, 0, 0, 0],
    [4116, 2178, 4, 2, 0, 0, 0, 0, 0, 0],
    [4152, 2772, 192, 12, 0, 0, 0, 0, 0, 0],
    [4160, 3124, 104, 11, 8, 65, 0, 0, 0, 0],
    [4312, 2876, 22, 18, 0, 2, 0, 0, 0, 0],
    [4352, 2850, 144, 46, 0, 0, 0, 0, 0, 0],   // EOS R, APS-C crop
    [4352, 2874, 62, 18, 0, 0, 0, 0, 0, 0],
    [4476, 2954, 90, 34, 0, 0, 0, 0, 0, 0],
    [4480, 3366, 80, 50, 0, 0, 0, 0, 0, 0],
    [4496, 3366, 80, 50, 12, 0, 0, 0, 0, 0],
    [4768, 3516, 96, 16, 0, 0, 0, 16, 0, 0],
    [4832, 3204, 62, 26, 0, 0, 0, 0, 0, 0],
    [4832, 3228, 62, 51, 0, 0, 0, 0, 0, 0],
    [5108, 3349, 98, 13, 0, 0, 0, 0, 0, 0],
    [5120, 3318, 142, 45, 62, 0, 0, 0, 0, 0],
    [5280, 3528, 72, 52, 0, 0, 0, 0, 0, 0],
    [5344, 3516, 142, 51, 0, 0, 0, 0, 0, 0],
    [5344, 3584, 126, 100, 0, 2, 0, 0, 0, 0],
    [5344, 3950, 98, 18, 0, 0, 0, 24, 0, 0],   // PowerShot SX70 HS
    [5360, 3516, 158, 51, 0, 0, 0, 0, 0, 0],
    [5568, 3708, 72, 38, 0, 0, 0, 0, 0, 0],    // EOS R6, 1D X Mark III
    [5712, 3774, 62, 20, 10, 2, 0, 0, 0, 0],
    [5792, 3804, 158, 51, 0, 0, 0, 0, 0, 0],
    [5920, 3950, 122, 80, 2, 0, 0, 0, 0, 0],
    [6096, 4051, 76, 35, 0, 0, 0, 0, 0, 0],
    [6096, 4056, 72, 34, 0, 0, 0, 0, 0, 0],
    [6288, 4056, 264, 36, 0, 0, 0, 0, 0, 0],   // EOS M50, 250D, 850D, R100
    [6384, 4224, 120, 44, 0, 0, 0, 0, 0, 0],   // EOS RP
    [6880, 4544, 136, 42, 0, 0, 0, 0, 0, 0],
    [6888, 4546, 146, 48, 0, 0, 0, 0, 0, 0],   // EOS R
    [7128, 4732, 144, 72, 0, 0, 0, 0, 0, 0],   // EOS 90D, M6 Mark II, R7
    [8896, 5920, 160, 64, 0, 0, 0, 0, 0, 0],
    [6192, 4152, 160, 120, 0, 0, 0, 0, 0, 0],  // EOS R3
    [6192, 4060, 168, 52, 24, 8, 16, 48, 32, 0], // EOS R10, R50
];

/// A right-band adjustment that leaves no column in the band.
const NO_RIGHT_BAND: usize = 1 << 16;

/// Where the black level comes from.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Black {
    /// The masked columns either side of the crop, with a layout's
    /// adjustments of them.
    Masked([usize; 4]),
    /// The maker notes' black level of each colour.
    Channels([u16; 4]),
}

/// The light-sensitive area on a `width × height` readout, as (left, top,
/// width, height), and where its black level comes from — LibRaw's order:
///
/// 1. **LibRaw's table**, for a readout size in it; the black level from
///    the masked border.
/// 2. Else **Canon's `SensorInfo` borders**, read as the inclusive borders
///    they are: on an EOS R8 the 6000 × 4000 Canon states, where LibRaw cuts
///    off the last column and row (5999 × 3999). The black level from
///    `ColorData` where LibRaw knows its layout, else the masked border.
/// 3. Else **`CDI1`'s active area**; else the whole readout.
///
/// The left and top land on an even photosite and the size is whole 2×2
/// tiles, so the colour pattern is the readout's own — except where the
/// table's own margin is odd, which moves on by one, as LibRaw moves it.
fn layout(
    active: Option<[u16; 4]>,
    meta: &Metadata,
    width: usize,
    height: usize,
) -> ((usize, usize, usize, usize), Black) {
    if let Some(row) = LAYOUTS
        .iter()
        .find(|row| usize::from(row[0]) == width && usize::from(row[1]) == height)
    {
        let row = row.map(usize::from);
        let (left, top) = (row[2], row[3]);
        if let (Some(crop_width), Some(crop_height)) = (
            width.checked_sub(left + row[4]),
            height.checked_sub(top + row[5]),
        ) {
            let (left, crop_width) = (left + left % 2, crop_width - left % 2);
            let (top, crop_height) = (top + top % 2, crop_height - top % 2);
            return (
                (left, top, crop_width, crop_height),
                Black::Masked([row[6], row[7], row[8], row[9]]),
            );
        }
    }
    // Without the table, the masked columns are measured on the left only,
    // and only up to where `CDI1`'s active area starts: between there and
    // the border Canon states lie columns that see light (an EOS R6 Mark
    // III's twelve read 700 against a black of 512), and so do the columns
    // right of the crop.
    let masked = |crop_left: usize| {
        let inset = active.map_or(0, |[left, ..]| crop_left.saturating_sub(usize::from(left)));
        Black::Masked([0, inset, NO_RIGHT_BAND, 0])
    };
    let black = |crop_left| {
        meta.channel_black
            .map_or_else(|| masked(crop_left), Black::Channels)
    };
    let even = |left, top, right, bottom| even_crop(left, top, right, bottom, width, height);
    if let Some(area) = meta.area
        && area.sensor_width == width
        && area.sensor_height == height
        && let Some(crop) = even(area.left, area.top, area.right + 1, area.bottom + 1)
    {
        return (crop, black(crop.0));
    }
    if let Some([left, top, right, bottom]) = active
        && let Some(crop) = even(
            usize::from(left),
            usize::from(top),
            usize::from(right) + 1,
            usize::from(bottom) + 1,
        )
    {
        return (crop, black(crop.0));
    }
    ((0, 0, width, height), black(0))
}

/// The four colours' black levels' mean, exactly.
fn channel_mean(levels: [u16; 4]) -> f64 {
    levels.iter().map(|level| f64::from(*level)).sum::<f64>() / 4.0
}

impl RawDecoder for Cr3 {
    fn read(&self, path: &Path, pixels: bool) -> Result<Readout> {
        let mut file = File::open(path)?;
        let container = container::read(&mut file)?;
        let track = container
            .raw_track()
            .ok_or("a CR3 with no raw image track")?;
        let header = track
            .cmp1
            .as_ref()
            .ok_or("a CR3 track with no CMP1 header")?;
        let mut meta = metadata(&container);
        if meta.channel_black.is_none() {
            meta.channel_black = ctmd_channel_black(&mut file, &container);
        }

        let (width, height) = (header.width as usize, header.height as usize);
        let (area, black) = layout(track.active_area, &meta, width, height);
        let (left, top, crop_width, crop_height) = area;
        let readout_pattern = header.pattern();

        let (mosaic, black_level) = if pixels {
            let offset = track
                .sample_offset
                .ok_or("a CR3 track with no sample offset")?;
            let size = track.sample_size.ok_or("a CR3 track with no sample size")?;
            file.seek(SeekFrom::Start(offset))?;
            let mut sample = vec![0; usize::try_from(size)?];
            file.read_exact(&mut sample)?;
            let full = crx::decode(header, &sample)?;
            let black_level = match black {
                Black::Masked(masks) => masked_black(&full, width, area, masks),
                Black::Channels(levels) => Some(channel_mean(levels)),
            };
            (Some(cropped(&full, width, area)), black_level)
        } else {
            let black_level = match black {
                Black::Masked(_) => None,
                Black::Channels(levels) => Some(channel_mean(levels)),
            };
            (None, black_level)
        };

        Ok(Readout {
            width: crop_width,
            height: crop_height,
            pattern: Some(pattern_at(readout_pattern, left, top)),
            white_level: (1u32 << header.bits) - 1,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canon::SensorArea;

    fn meta(area: Option<SensorArea>, channel_black: Option<[u16; 4]>) -> Metadata {
        Metadata {
            area,
            channel_black,
            ..Metadata::default()
        }
    }

    /// A readout size in LibRaw's table takes the table's crop and masks,
    /// whatever else the file says: a 90D's and an R10's.
    #[test]
    fn a_readout_in_the_table_takes_its_crop_and_masks() {
        let none = meta(None, Some([512; 4]));
        assert_eq!(
            layout(Some([0, 0, 10, 10]), &none, 7128, 4732),
            ((144, 72, 6984, 4660), Black::Masked([0; 4]))
        );
        assert_eq!(
            layout(None, &none, 6192, 4060),
            ((168, 52, 6000, 4000), Black::Masked([16, 48, 32, 0]))
        );
    }

    /// An R8's own numbers: Canon's borders, inclusive, give 6000 × 4000,
    /// and `ColorData` the black level; without `SensorInfo`, `CDI1`.
    #[test]
    fn otherwise_canons_borders_are_the_crop() {
        let area = SensorArea {
            sensor_width: 6188,
            sensor_height: 4120,
            left: 168,
            top: 108,
            right: 6167,
            bottom: 4107,
        };
        assert_eq!(
            layout(
                Some([156, 96, 6179, 4117]),
                &meta(Some(area), Some([512; 4])),
                6188,
                4120
            ),
            ((168, 108, 6000, 4000), Black::Channels([512; 4]))
        );
        assert_eq!(
            layout(Some([155, 95, 6179, 4117]), &meta(None, None), 6188, 4120),
            // The crop moves on to an even column; the masked band still
            // ends where `CDI1` starts.
            (
                (156, 96, 6024, 4022),
                Black::Masked([0, 1, NO_RIGHT_BAND, 0])
            )
        );
        // Without `ColorData`, the masked columns stop where `CDI1` starts.
        assert_eq!(
            layout(
                Some([156, 96, 6179, 4117]),
                &meta(Some(area), None),
                6188,
                4120
            ),
            (
                (168, 108, 6000, 4000),
                Black::Masked([0, 12, NO_RIGHT_BAND, 0])
            )
        );
        // Borders for another size are not this readout's.
        assert_eq!(
            layout(None, &meta(Some(area), None), 1624, 1080),
            ((0, 0, 1624, 1080), Black::Masked([0, 0, NO_RIGHT_BAND, 0]))
        );
    }
}
