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

use crate::canon::{Metadata, SensorArea, cropped, even_crop, masked_black, pattern_at};
use crate::tiff::{Ifd, Tiff};
use crate::{RawDecoder, Readout, Result};

/// Reads CR3 files: Canon's mirrorless and later DSLR raw format.
#[derive(Debug, Clone, Copy, Default)]
pub struct Cr3;

fn ifd_of(block: Option<&Vec<u8>>) -> Option<Ifd<'_>> {
    Tiff::new(block?).ok()?.first_ifd().ok()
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
    let even = |left, top, right, bottom| even_crop(left, top, right, bottom, width, height);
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
            let area = (left, top, crop_width, crop_height);
            (Some(cropped(&full, width, area)), black)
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
}
