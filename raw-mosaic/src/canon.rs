//! **What Canon's raw files say about themselves**, the same in a CR2 and a
//! CR3: EXIF's exposure and clock, the maker notes' temperature and sensor
//! area, and the black level of the masked border.

use chrono::{FixedOffset, NaiveDateTime};

use crate::tiff::Ifd;

/// EXIF tags read here.
pub(crate) mod tag {
    pub(crate) const MAKE: u16 = 0x010f;
    pub(crate) const MODEL: u16 = 0x0110;
    pub(crate) const DATE_TIME: u16 = 0x0132;
    pub(crate) const EXPOSURE_TIME: u16 = 0x829a;
    pub(crate) const ISO: u16 = 0x8827;
    pub(crate) const RECOMMENDED_EXPOSURE_INDEX: u16 = 0x8832;
    pub(crate) const DATE_TIME_ORIGINAL: u16 = 0x9003;
    pub(crate) const OFFSET_TIME_ORIGINAL: u16 = 0x9011;
    pub(crate) const FOCAL_LENGTH: u16 = 0x920a;
    pub(crate) const SUB_SEC_TIME_ORIGINAL: u16 = 0x9291;

    /// Canon's maker notes.
    pub(crate) const SHOT_INFO: u16 = 0x0004;
    pub(crate) const CAMERA_INFO: u16 = 0x000d;
    pub(crate) const SENSOR_INFO: u16 = 0x00e0;
    pub(crate) const COLOR_DATA: u16 = 0x4001;
}

/// The light-sensitive area, from Canon's `SensorInfo`: its borders on the
/// full readout, inclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SensorArea {
    pub(crate) sensor_width: usize,
    pub(crate) sensor_height: usize,
    pub(crate) left: usize,
    pub(crate) top: usize,
    pub(crate) right: usize,
    pub(crate) bottom: usize,
}

/// What the TIFF blocks say, before any pixel.
#[derive(Debug, Clone, Default)]
pub(crate) struct Metadata {
    pub(crate) make: String,
    pub(crate) model: String,
    pub(crate) iso: Option<u32>,
    pub(crate) exposure_seconds: Option<f64>,
    pub(crate) taken: Option<NaiveDateTime>,
    pub(crate) taken_offset: Option<FixedOffset>,
    pub(crate) focal_length_mm: Option<f64>,
    pub(crate) sensor_temp_c: Option<f64>,
    pub(crate) area: Option<SensorArea>,
    /// The black level of each colour, red, green, green, blue, as the
    /// maker notes' `ColorData` records it on the bodies whose layout of it
    /// LibRaw knows.
    pub(crate) channel_black: Option<[u16; 4]>,
}

/// EXIF's clock, `2022:12:10 14:03:22`, with its sub-seconds when given.
pub(crate) fn clock(text: &str, sub_seconds: Option<&str>) -> Option<NaiveDateTime> {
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
pub(crate) fn offset(text: &str) -> Option<FixedOffset> {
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

impl Metadata {
    /// The main IFD's make, model and clock.
    pub(crate) fn read_main(&mut self, ifd0: &Ifd) {
        self.make = ifd0.ascii(tag::MAKE).unwrap_or_default();
        self.model = ifd0.ascii(tag::MODEL).unwrap_or_default();
        self.taken = ifd0
            .ascii(tag::DATE_TIME)
            .and_then(|text| clock(&text, None));
    }

    /// EXIF's exposure, ISO, clock and focal length.
    pub(crate) fn read_exif(&mut self, exif: &Ifd) {
        self.exposure_seconds = exif.rational(tag::EXPOSURE_TIME).filter(|s| *s > 0.0);
        // 65 535 is EXIF's "higher than this field holds".
        self.iso = exif
            .integer(tag::ISO)
            .filter(|iso| *iso > 0 && *iso < 65_535)
            .or_else(|| {
                exif.integer(tag::RECOMMENDED_EXPOSURE_INDEX)
                    .filter(|iso| *iso > 0)
            })
            .and_then(|iso| u32::try_from(iso).ok());
        if let Some(text) = exif.ascii(tag::DATE_TIME_ORIGINAL) {
            let sub_seconds = exif.ascii(tag::SUB_SEC_TIME_ORIGINAL);
            self.taken = clock(&text, sub_seconds.as_deref()).or(self.taken);
        }
        self.taken_offset = exif
            .ascii(tag::OFFSET_TIME_ORIGINAL)
            .and_then(|text| offset(&text));
        self.focal_length_mm = exif.rational(tag::FOCAL_LENGTH).filter(|mm| *mm > 0.0);
    }

    /// Canon's maker notes: the temperature and the sensor area.
    pub(crate) fn read_notes(&mut self, notes: &Ifd) {
        self.sensor_temp_c = temperature(notes);
        self.area = sensor_area(notes);
        self.channel_black = channel_black(notes);
    }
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

/// The four colours' black levels in `ColorData`, whose length says where:
/// LibRaw 0.21.3's offsets for the CR3 bodies, in 16-bit words, as data. A
/// first place that reads all zero gives way to a second, as in LibRaw.
pub(crate) fn channel_black(notes: &Ifd) -> Option<[u16; 4]> {
    let entry = notes.entry(tag::COLOR_DATA)?;
    let (first, second) = match entry.count {
        // M50, R, RP, 250D, SX70 HS, M6 Mark II, M200, 90D, G5 X Mark II,
        // G7 X Mark III, 850D.
        1816 | 1820 | 1824 => (0x0047 + 0x02d1, 0x0047 + 0x0102),
        // R5 CRM, 1D X Mark III, R5, R6.
        1770 | 2024 | 3656 => (0x0055 + 0x02d1, 0x0055 + 0x0102),
        // R3, R7, R10.
        3973 | 3778 => (0x0069 + 0x0213, 0x0069 + 0x0102),
        _ => return None,
    };
    let words = notes.integers(tag::COLOR_DATA)?;
    let levels = |at: usize| -> Option<[u16; 4]> {
        let four = words.get(at..at + 4)?;
        Some([four[0], four[1], four[2], four[3]].map(|w| w as u16))
    };
    // LibRaw's test is that their whole-number mean is not zero. Ours also
    // wants four levels that agree, within a sixteenth: a body newer than
    // LibRaw's table may keep the same length of `ColorData` laid out
    // otherwise — an EOS R6 Mark III's reads 0, 58, 113, 145 there, where
    // LibRaw takes their mean, 79, for the black level — and then the
    // masked border says it instead.
    let set = |four: &[u16; 4]| {
        let (low, high) = (four.iter().min(), four.iter().max());
        let mean = four.iter().map(|w| u32::from(*w)).sum::<u32>() / 4;
        mean != 0
            && matches!((low, high), (Some(&low), Some(&high)) if low > 0 && high - low <= high / 16)
    };
    levels(first)
        .filter(set)
        .or_else(|| levels(second).filter(set))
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

/// A crop from borders (`right` and `bottom` exclusive) on a `width ×
/// height` readout, moved onto even photosites and whole 2×2 tiles; `None`
/// when the borders do not fit.
pub(crate) fn even_crop(
    left: usize,
    top: usize,
    right: usize,
    bottom: usize,
    width: usize,
    height: usize,
) -> Option<(usize, usize, usize, usize)> {
    let (left, top) = ((left + 1) & !1, (top + 1) & !1);
    (left < right && top < bottom && right <= width && bottom <= height)
        .then(|| (left, top, (right - left) & !1, (bottom - top) & !1))
}

/// The colours at the crop's corner: the readout's pattern, moved by the
/// crop's own offset.
pub(crate) fn pattern_at(pattern: [u8; 4], left: usize, top: usize) -> [u8; 4] {
    let at = |x: usize, y: usize| pattern[((y + top) % 2) * 2 + (x + left) % 2];
    [at(0, 0), at(1, 0), at(0, 1), at(1, 1)]
}

/// The camera's black level, from the masked columns either side of the
/// crop, as LibRaw takes it: each colour's mean, whole numbers, then their
/// mean. `masks` are LibRaw's four adjustments of those columns for a layout
/// — the left band's start and end moved in, the right band's start and end
/// moved in — all zero for most bodies.
pub(crate) fn masked_black(
    mosaic: &[u16],
    width: usize,
    (left, top, crop_width, crop_height): (usize, usize, usize, usize),
    masks: [usize; 4],
) -> Option<f64> {
    // Two columns of margin either side of each masked band, which is dark
    // but not always settled at its edges.
    let columns = [
        (masks[0] + 2, left.saturating_sub(masks[1] + 2)),
        (
            left + crop_width + masks[2] + 2,
            width.saturating_sub(masks[3]),
        ),
    ];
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

/// The crop's rows out of the whole readout.
pub(crate) fn cropped(
    full: &[u16],
    width: usize,
    (left, top, crop_width, crop_height): (usize, usize, usize, usize),
) -> Vec<u16> {
    let mut out = Vec::with_capacity(crop_width * crop_height);
    for row in top..top + crop_height {
        out.extend_from_slice(&full[row * width + left..row * width + left + crop_width]);
    }
    out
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

    #[test]
    fn the_pattern_moves_with_an_odd_crop() {
        assert_eq!(pattern_at([0, 1, 1, 2], 0, 0), [0, 1, 1, 2]);
        assert_eq!(pattern_at([0, 1, 1, 2], 1, 0), [1, 0, 2, 1]);
        assert_eq!(pattern_at([0, 1, 1, 2], 1, 1), [2, 1, 1, 0]);
    }
}
