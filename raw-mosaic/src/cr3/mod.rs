//! **Canon's CR3**, read in pure Rust: the ISO media container, the
//! metadata in its TIFF blocks and Canon's maker notes, and the lossless CRX
//! codec.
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

use chrono::{FixedOffset, NaiveDateTime};

use crate::tiff::{Ifd, Tiff};
use crate::{RawDecoder, Readout, Result};

/// Reads CR3 files: Canon's mirrorless and later DSLR raw format.
#[derive(Debug, Clone, Copy, Default)]
pub struct Cr3;

/// EXIF tags read here.
mod tag {
    pub const MAKE: u16 = 0x010f;
    pub const MODEL: u16 = 0x0110;
    pub const DATE_TIME: u16 = 0x0132;
    pub const EXPOSURE_TIME: u16 = 0x829a;
    pub const ISO: u16 = 0x8827;
    pub const RECOMMENDED_EXPOSURE_INDEX: u16 = 0x8832;
    pub const DATE_TIME_ORIGINAL: u16 = 0x9003;
    pub const OFFSET_TIME_ORIGINAL: u16 = 0x9011;
    pub const FOCAL_LENGTH: u16 = 0x920a;
    pub const SUB_SEC_TIME_ORIGINAL: u16 = 0x9291;

    /// Canon's maker notes.
    pub const SHOT_INFO: u16 = 0x0004;
    pub const CAMERA_INFO: u16 = 0x000d;
    pub const SENSOR_INFO: u16 = 0x00e0;
}

/// The light-sensitive area, from Canon's `SensorInfo`: its borders on the
/// full readout, inclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SensorArea {
    sensor_width: usize,
    sensor_height: usize,
    left: usize,
    top: usize,
    right: usize,
    bottom: usize,
}

/// What the TIFF blocks say, before any pixel.
#[derive(Debug, Clone, Default)]
struct Metadata {
    make: String,
    model: String,
    iso: Option<u32>,
    exposure_seconds: Option<f64>,
    taken: Option<NaiveDateTime>,
    taken_offset: Option<FixedOffset>,
    focal_length_mm: Option<f64>,
    sensor_temp_c: Option<f64>,
    area: Option<SensorArea>,
}

fn ifd_of(block: Option<&Vec<u8>>) -> Option<Ifd<'_>> {
    Tiff::new(block?).ok()?.first_ifd().ok()
}

/// EXIF's clock, `2022:12:10 14:03:22`, with its sub-seconds when given.
fn clock(text: &str, sub_seconds: Option<&str>) -> Option<NaiveDateTime> {
    let taken = NaiveDateTime::parse_from_str(text.trim(), "%Y:%m:%d %H:%M:%S").ok()?;
    let fraction = sub_seconds
        .map(str::trim)
        .filter(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
        .map(|digits| {
            let digits = &digits[..digits.len().min(9)];
            let nanos: u32 = digits.parse().unwrap_or(0);
            nanos * 10u32.pow(9 - digits.len() as u32)
        });
    Some(match fraction {
        Some(nanos) => taken + chrono::Duration::nanoseconds(i64::from(nanos)),
        None => taken,
    })
}

/// EXIF's `+02:00`.
fn offset(text: &str) -> Option<FixedOffset> {
    let text = text.trim();
    let sign = match text.as_bytes().first()? {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let (hours, minutes) = text[1..].split_once(':')?;
    let seconds = hours.parse::<i32>().ok()? * 3600 + minutes.parse::<i32>().ok()? * 60;
    FixedOffset::east_opt(sign * seconds)
}

fn metadata(container: &container::Container) -> Metadata {
    let mut meta = Metadata::default();
    if let Some(ifd0) = ifd_of(container.cmt[0].as_ref()) {
        meta.make = ifd0.ascii(tag::MAKE).unwrap_or_default();
        meta.model = ifd0.ascii(tag::MODEL).unwrap_or_default();
        meta.taken = ifd0
            .ascii(tag::DATE_TIME)
            .and_then(|text| clock(&text, None));
    }
    if let Some(exif) = ifd_of(container.cmt[1].as_ref()) {
        meta.exposure_seconds = exif.rational(tag::EXPOSURE_TIME).filter(|s| *s > 0.0);
        // 65 535 is EXIF's "higher than this field holds".
        meta.iso = exif
            .integer(tag::ISO)
            .filter(|iso| *iso > 0 && *iso < 65_535)
            .or_else(|| {
                exif.integer(tag::RECOMMENDED_EXPOSURE_INDEX)
                    .filter(|iso| *iso > 0)
            })
            .and_then(|iso| u32::try_from(iso).ok());
        if let Some(text) = exif.ascii(tag::DATE_TIME_ORIGINAL) {
            let sub_seconds = exif.ascii(tag::SUB_SEC_TIME_ORIGINAL);
            meta.taken = clock(&text, sub_seconds.as_deref()).or(meta.taken);
        }
        meta.taken_offset = exif
            .ascii(tag::OFFSET_TIME_ORIGINAL)
            .and_then(|text| offset(&text));
        meta.focal_length_mm = exif.rational(tag::FOCAL_LENGTH).filter(|mm| *mm > 0.0);
    }
    if let Some(notes) = ifd_of(container.cmt[2].as_ref()) {
        meta.sensor_temp_c = temperature(&notes);
        meta.area = sensor_area(&notes);
    }
    meta
}

/// The camera's temperature: `CameraInfo`'s, where its length says which
/// word holds it, else `ShotInfo`'s, which counts from −128 °C.
fn temperature(notes: &Ifd) -> Option<f64> {
    let camera_info = notes
        .entry(tag::CAMERA_INFO)
        .filter(|entry| entry.kind == 4)
        .and_then(|entry| {
            let words = notes.integers(tag::CAMERA_INFO)?;
            let count = entry.count as usize;
            // Canon lays CameraInfo out differently on every body; these are
            // the lengths whose temperature word is known.
            let from_end = match count {
                94 | 138 | 148 | 156 | 162 | 167 | 171 | 264 => 3,
                count if count > 400 => 3,
                72 => 1,
                85 | 93 => 2,
                96 | 104 => 4,
                _ => return None,
            };
            words
                .get(count.checked_sub(from_end)?)
                .map(|w| *w as i32 as f64)
        });
    let shot_info = notes
        .integers(tag::SHOT_INFO)
        .and_then(|words| words.get(12).copied())
        .filter(|raw| *raw != 0)
        .map(|raw| (raw as i16 as f64) - 128.0);
    camera_info
        .or(shot_info)
        .filter(|celsius| *celsius > -273.0 && *celsius < 200.0)
}

fn sensor_area(notes: &Ifd) -> Option<SensorArea> {
    let words = notes.integers(tag::SENSOR_INFO)?;
    let word = |index: usize| words.get(index).map(|w| *w as usize);
    Some(SensorArea {
        sensor_width: word(1)?,
        sensor_height: word(2)?,
        left: word(5)?,
        top: word(6)?,
        right: word(7)?,
        bottom: word(8)?,
    })
}

/// The light-sensitive area on a `width × height` readout, as (left, top,
/// width, height).
///
/// **`CDI1`'s active area first**: it is where the masked border ends, the
/// frame an ASIAIR writes from the same camera (6984 × 4660 on a 90D). Else
/// Canon's `SensorInfo` borders, as LibRaw reads them. Either way the left
/// and top land on an even photosite and the size is whole 2×2 tiles, so the
/// colour pattern is the readout's own.
fn crop(
    active: Option<[u16; 4]>,
    area: Option<SensorArea>,
    width: usize,
    height: usize,
) -> (usize, usize, usize, usize) {
    let even = |left: usize, top: usize, right: usize, bottom: usize| {
        let (left, top) = ((left + 1) & !1, (top + 1) & !1);
        (left < right && top < bottom && right <= width && bottom <= height)
            .then(|| (left, top, (right - left) & !1, (bottom - top) & !1))
    };
    if let Some([left, top, right, bottom]) = active
        && let Some(crop) = even(
            usize::from(left),
            usize::from(top),
            usize::from(right) + 1,
            usize::from(bottom) + 1,
        )
    {
        return crop;
    }
    if let Some(area) = area
        && area.sensor_width == width
        && area.sensor_height == height
        && let Some(crop) = even(area.left, area.top, area.right, area.bottom)
    {
        return crop;
    }
    (0, 0, width, height)
}

/// The colours at the crop's corner: the readout's pattern, moved by the
/// crop's own offset.
fn pattern_at(pattern: [u8; 4], left: usize, top: usize) -> [u8; 4] {
    let at = |x: usize, y: usize| pattern[((y + top) % 2) * 2 + (x + left) % 2];
    [at(0, 0), at(1, 0), at(0, 1), at(1, 1)]
}

/// The camera's black level, from the masked columns left of the crop: each
/// colour's mean, whole numbers, then their mean.
fn masked_black(
    mosaic: &[u16],
    width: usize,
    left: usize,
    top: usize,
    crop_width: usize,
    crop_height: usize,
) -> Option<f64> {
    // Two columns of margin either side of the masked area, which is dark
    // but not always settled at its edges.
    let columns = [(2, left.saturating_sub(2)), (left + crop_width + 2, width)];
    let mut sums = [0u64; 4];
    let mut counts = [0u64; 4];
    for row in top..top + crop_height {
        for &(start, end) in &columns {
            for column in start..end.min(width) {
                // Index the four photosites of the tile, so the two greens
                // stay two colours.
                let index = (row % 2) * 2 + column % 2;
                sums[index] += u64::from(mosaic[row * width + column]);
                counts[index] += 1;
            }
        }
    }
    if counts.contains(&0) {
        return None;
    }
    let means: Vec<u64> = sums
        .iter()
        .zip(&counts)
        .map(|(sum, count)| sum / count)
        .collect();
    Some(means.iter().sum::<u64>() as f64 / 4.0)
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
        let meta = metadata(&container);

        let (width, height) = (header.width as usize, header.height as usize);
        let (left, top, crop_width, crop_height) =
            crop(track.active_area, meta.area, width, height);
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
            let black = masked_black(&full, width, left, top, crop_width, crop_height);
            let mut cropped = Vec::with_capacity(crop_width * crop_height);
            for row in top..top + crop_height {
                cropped
                    .extend_from_slice(&full[row * width + left..row * width + left + crop_width]);
            }
            (Some(cropped), black)
        } else {
            (None, None)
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

    #[test]
    fn exif_clocks_read_with_their_sub_seconds_and_offset() {
        let taken = clock("2022:12:10 14:03:22", Some("36")).unwrap();
        assert_eq!(taken.to_string(), "2022-12-10 14:03:22.360");
        assert_eq!(offset("+02:00"), FixedOffset::east_opt(7200));
        assert_eq!(offset("-05:30"), FixedOffset::west_opt(5 * 3600 + 1800));
        assert_eq!(offset("   "), None);
        assert!(clock("2022:12:10", None).is_none());
    }

    /// A 90D's own numbers: `CDI1`'s active area, and the `SensorInfo`
    /// borders that are used only without one.
    #[test]
    fn the_crop_is_the_active_area_on_whole_tiles() {
        let active = Some([144, 72, 7127, 4731]);
        let area = SensorArea {
            sensor_width: 7128,
            sensor_height: 4732,
            left: 156,
            top: 84,
            right: 7115,
            bottom: 4723,
        };
        assert_eq!(crop(active, Some(area), 7128, 4732), (144, 72, 6984, 4660));
        assert_eq!(crop(None, Some(area), 7128, 4732), (156, 84, 6958, 4638));
        assert_eq!(
            crop(Some([143, 71, 7127, 4731]), None, 7128, 4732),
            (144, 72, 6984, 4660)
        );
        // Borders for another size are not this readout's.
        assert_eq!(crop(None, Some(area), 1624, 1080), (0, 0, 1624, 1080));
        assert_eq!(
            crop(Some([0, 0, 9000, 9000]), None, 1624, 1080),
            (0, 0, 1624, 1080)
        );
    }

    #[test]
    fn the_pattern_moves_with_an_odd_crop() {
        assert_eq!(pattern_at([0, 1, 1, 2], 0, 0), [0, 1, 1, 2]);
        assert_eq!(pattern_at([0, 1, 1, 2], 1, 0), [1, 0, 2, 1]);
        assert_eq!(pattern_at([0, 1, 1, 2], 1, 1), [2, 1, 1, 0]);
    }
}
