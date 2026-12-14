//! **Camera raw files — a DSLR's or a mirrorless camera's CR3, CR2, NEF, ARW,
//! DNG and the rest — read as the FITS frame an ASIAIR would have written from
//! them.**
//!
//! A raw file is turned into the FITS frame the capture software would have
//! written, in memory, so everything that reads FITS reads it unchanged. What
//! that frame holds, and why:
//!
//! - **The sensor's own numbers, and nothing done to them.** The mosaic as the
//!   camera read it out: no black level taken off, no white balance, no
//!   demosaic, no curve. A stacker takes its zero from bias frames and its
//!   colour from the stars, and a decoder that "helped" with either would be
//!   measured twice.
//! - **Shifted onto sixteen bits**, `value << (16 − bits)`, where `bits` is the
//!   width of the file's own white level. That is what an ASIAIR does with a
//!   Canon's fourteen-bit readout — its 90D frames are the readout ×4, every
//!   value a multiple of four. So the raw file and the FITS file of the same
//!   exposure are the same numbers, and a bias from one calibrates the other.
//! - **Cropped to the light-sensitive area** the decoder reports, with the
//!   colour pattern read at the crop's own corner.
//! - **The header a stacker groups on**: `IMAGETYP` and `OBJECT` as the caller
//!   decides them ([`FrameCards`]: a raw file has no frame type of its own),
//!   then `EXPTIME`, `ISOSPEED`, `INSTRUME`, `BAYERPAT`, `DATE-OBS`, `CCD-TEMP`
//!   where the camera writes one, and the lens's `FOCALLEN` where an electronic
//!   lens reported one. The camera's black and white levels ride along as
//!   `BLKLEVEL` / `WHTLEVEL`, in the same sixteen-bit units, for a reader to
//!   check a bias against.
//!
//! **Decoding is behind [`RawDecoder`]** (from the `raw-mosaic` crate), and
//! everything after it is here, the same whichever decoder read the file. This
//! crate ships no decoder: install one with [`set_decoder`] before the first
//! read, or a read fails with the reason.

use std::error::Error;
use std::path::Path;
use std::sync::{Arc, OnceLock};

use chrono::{FixedOffset, NaiveDateTime};

use crate::FitsSlice;
use crate::header::{BayerPattern, ImageType};

pub use raw_mosaic::{RawDecoder, Readout};

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

/// The FITS block every header and data unit is padded to.
const BLOCK: usize = 2880;
const CARD: usize = 80;

/// The longest string value written, quotes doubled, so the card keeps room
/// for its closing quote.
const LONGEST_STRING: usize = 60;

/// What a raw file says about itself, in the units the FITS frame uses.
#[derive(Debug, Clone, PartialEq)]
pub struct RawMeta {
    /// The frame's width: the light-sensitive area's.
    pub width: u32,
    /// The frame's height.
    pub height: u32,
    /// The colour pattern at the cropped frame's own corner; `None` for a
    /// sensor with no colour mosaic.
    pub bayer: Option<BayerPattern>,
    /// How far each value is shifted to sit on sixteen bits: two for a
    /// fourteen-bit readout.
    pub shift: u32,
    /// The camera's own black level, the mean over its pattern, after the
    /// shift. Reported, never subtracted.
    pub black_level: Option<f64>,
    /// The camera's white level, after the shift.
    pub white_level: Option<f64>,
    /// The camera's name, maker first unless the model already says it.
    pub camera: Option<String>,
    /// The ISO the exposure was taken at.
    pub iso: Option<u32>,
    /// How long the shutter was open.
    pub exposure_seconds: Option<f64>,
    /// When the exposure started, as `DATE-OBS` writes it.
    pub observed: Option<String>,
    /// The lens's focal length.
    pub focal_length_mm: Option<f64>,
    /// The sensor's temperature, as `CCD-TEMP` carries an ASIAIR's.
    pub sensor_temp_c: Option<f64>,
}

/// The cards a raw file cannot say about itself, so the caller decides them:
/// what kind of frame it is, the target, and who made the header.
///
/// A camera writes no frame type and no target; a capture program's file
/// names, or the folders a night is laid out in, usually do — but which
/// convention to trust is the caller's, not a FITS library's.
#[derive(Debug, Clone, PartialEq)]
pub struct FrameCards {
    /// `IMAGETYP`, written as [`ImageType`]'s `Display` spells it (`Light`).
    pub image_type: ImageType,
    /// The comment on `IMAGETYP`: where the caller got it from.
    pub image_type_comment: Option<String>,
    /// `OBJECT`, the target; left out when `None`.
    pub object: Option<String>,
    /// The comment on `OBJECT`.
    pub object_comment: Option<String>,
    /// `CREATOR`; `fits-io` when `None`.
    pub creator: Option<String>,
}

impl Default for FrameCards {
    /// A light, with no target: what a FITS file without `IMAGETYP` reads as.
    fn default() -> Self {
        Self {
            image_type: ImageType::Light,
            image_type_comment: None,
            object: None,
            object_comment: None,
            creator: None,
        }
    }
}

/// One header card, padded to eighty columns.
fn card(keyword: &str, value: &str, comment: &str) -> String {
    let mut body = if value.is_empty() {
        format!("{keyword:<8}")
    } else if comment.is_empty() {
        format!("{keyword:<8}= {value:>20}")
    } else {
        format!("{keyword:<8}= {value:>20} / {comment}")
    };
    // Cut on a character boundary: a comment may not be ASCII.
    while body.len() > CARD {
        body.pop();
    }
    format!("{body:<CARD$}")
}

/// A FITS string value: quoted, at least eight wide, each quote doubled as the
/// standard escapes it, and only the printable ASCII a header may hold.
fn quoted(value: &str) -> String {
    let mut escaped = String::new();
    for c in value.chars() {
        let (text, width) = match c {
            '\'' => ("''".to_string(), 2),
            ' '..='~' => (c.to_string(), 1),
            _ => ("_".to_string(), 1),
        };
        // A doubled quote is never cut in half.
        if escaped.len() + width > LONGEST_STRING {
            break;
        }
        escaped.push_str(&text);
    }
    format!("'{escaped:<8}'")
}

fn pattern_name(pattern: BayerPattern) -> &'static str {
    match pattern {
        BayerPattern::RGGB => "RGGB",
        BayerPattern::BGGR => "BGGR",
        BayerPattern::GRBG => "GRBG",
        BayerPattern::GBRG => "GBRG",
    }
}

/// The FITS header an ASIAIR would have written for this frame.
fn header(meta: &RawMeta, cards: &FrameCards) -> String {
    let mut text = String::new();
    let mut push = |keyword: &str, value: &str, comment: &str| {
        text.push_str(&card(keyword, value, comment));
    };
    push("SIMPLE", "T", "file does conform to FITS standard");
    push("BITPIX", "16", "number of bits per data pixel");
    push("NAXIS", "2", "number of data axes");
    push("NAXIS1", &meta.width.to_string(), "length of data axis 1");
    push("NAXIS2", &meta.height.to_string(), "length of data axis 2");
    push(
        "BZERO",
        "32768",
        "offset data range to that of unsigned short",
    );
    push("BSCALE", "1", "default scaling factor");
    push(
        "CREATOR",
        &quoted(cards.creator.as_deref().unwrap_or("fits-io")),
        "read from a camera raw file",
    );
    push(
        "IMAGETYP",
        &quoted(&cards.image_type.to_string()),
        cards.image_type_comment.as_deref().unwrap_or_default(),
    );
    if let Some(object) = &cards.object {
        push(
            "OBJECT",
            &quoted(object),
            cards.object_comment.as_deref().unwrap_or_default(),
        );
    }
    if let Some(seconds) = meta.exposure_seconds {
        push("EXPTIME", &format!("{seconds}"), "Exposure time in seconds");
    }
    if let Some(iso) = meta.iso {
        push("ISOSPEED", &iso.to_string(), "ISO from the camera's EXIF");
    }
    if let Some(camera) = &meta.camera {
        push("INSTRUME", &quoted(camera), "Camera model");
    }
    if let Some(pattern) = meta.bayer {
        push("BAYERPAT", &quoted(pattern_name(pattern)), "Bayer pattern");
    }
    if let Some(observed) = &meta.observed {
        push("DATE-OBS", &quoted(observed), "Image exposure start time");
    }
    if let Some(focal) = meta.focal_length_mm {
        push("FOCALLEN", &format!("{focal}"), "the lens's, from EXIF");
    }
    if let Some(celsius) = meta.sensor_temp_c {
        push("CCD-TEMP", &format!("{celsius}"), "sensor temperature in C");
    }
    if let Some(black) = meta.black_level {
        push(
            "BLKLEVEL",
            &format!("{black}"),
            "camera's black level, 16-bit ADU",
        );
    }
    if let Some(white) = meta.white_level {
        push(
            "WHTLEVEL",
            &format!("{white}"),
            "camera's white level, 16-bit ADU",
        );
    }
    push("END", "", "");
    while !text.len().is_multiple_of(BLOCK) {
        text.push(' ');
    }
    text
}

/// The whole FITS file in memory: the header, and the pixels when there are
/// any. Without pixels it is the header alone, which reads every card and
/// says the size of an image it does not hold — what a scan wants.
///
/// `pixels` is the readout in the sensor's own units, `width × height` values
/// row by row from the top; each is shifted by [`RawMeta::shift`] onto sixteen
/// bits.
pub fn fits_bytes(meta: &RawMeta, cards: &FrameCards, pixels: Option<&[u16]>) -> Result<Vec<u8>> {
    let header = header(meta, cards);
    let mut bytes = header.into_bytes();
    if let Some(pixels) = pixels {
        let count = meta.width as usize * meta.height as usize;
        if pixels.len() != count {
            return Err(format!(
                "{} values for a {}×{} frame",
                pixels.len(),
                meta.width,
                meta.height
            )
            .into());
        }
        bytes.reserve(count * 2 + BLOCK);
        for &value in pixels {
            let wide = (u32::from(value) << meta.shift).min(u32::from(u16::MAX));
            let stored = (wide as i32 - 32768) as i16;
            bytes.extend_from_slice(&stored.to_be_bytes());
        }
        while !bytes.len().is_multiple_of(BLOCK) {
            bytes.push(0);
        }
    }
    Ok(bytes)
}

/// The camera's clock as `DATE-OBS` spells it, made UTC by the offset when the
/// file carries one. With none the clock is taken as UTC: a camera's clock is
/// usually local, which shifts every frame of a night by the same hours and so
/// changes no grouping.
pub fn date_obs(taken: NaiveDateTime, offset: Option<FixedOffset>) -> Option<String> {
    use chrono::TimeZone;
    let utc = match offset {
        Some(offset) => offset.from_local_datetime(&taken).single()?.naive_utc(),
        None => taken,
    };
    Some(utc.format("%Y-%m-%dT%H:%M:%S%.6f").to_string())
}

static DECODER: OnceLock<Arc<dyn RawDecoder>> = OnceLock::new();

/// Use `decoder` for every raw file this process reads. The first one set
/// stays; returns whether this one was taken.
pub fn set_decoder(decoder: Arc<dyn RawDecoder>) -> bool {
    DECODER.set(decoder).is_ok()
}

fn read_readout(path: &Path, pixels: bool) -> Result<Readout> {
    match DECODER.get() {
        Some(decoder) => decoder.read(path, pixels),
        None => Err("a camera raw file, and no decoder is installed to read it \
                     (fits_io::raw::set_decoder)"
            .into()),
    }
}

/// A decoder's readout in the units the FITS frame uses. See the module's
/// documentation for each choice.
pub fn meta_of(readout: &Readout) -> Result<RawMeta> {
    if readout.width == 0 || readout.height == 0 {
        return Err("a frame with no light-sensitive area".into());
    }
    if let Some(mosaic) = &readout.mosaic
        && mosaic.len() != readout.width * readout.height
    {
        return Err("the decoder returned a mosaic of the wrong size".into());
    }
    let bayer = match readout.pattern {
        None => None,
        Some([0, 1, 1, 2]) => Some(BayerPattern::RGGB),
        Some([2, 1, 1, 0]) => Some(BayerPattern::BGGR),
        Some([1, 0, 2, 1]) => Some(BayerPattern::GRBG),
        Some([1, 2, 0, 1]) => Some(BayerPattern::GBRG),
        Some(other) => {
            return Err(format!("a colour pattern that is not a Bayer tile: {other:?}").into());
        }
    };
    // The readout's width, from the file's own white level: 16 383 — or
    // 13 000 at an ISO that clips early — is fourteen bits.
    let white = if readout.white_level == 0 {
        65_535
    } else {
        readout.white_level
    };
    let bits = (u32::BITS - white.leading_zeros()).clamp(1, 16);
    let shift = 16 - bits;
    let scale = f64::from(1u32 << shift);
    let (make, model) = (readout.make.trim(), readout.model.trim());
    let camera = if model.is_empty() {
        (!make.is_empty()).then(|| make.to_string())
    } else if make.is_empty()
        || model
            .to_ascii_lowercase()
            .starts_with(&make.to_ascii_lowercase())
    {
        Some(model.to_string())
    } else {
        Some(format!("{make} {model}"))
    };
    Ok(RawMeta {
        width: u32::try_from(readout.width)?,
        height: u32::try_from(readout.height)?,
        bayer,
        shift,
        black_level: readout.black_level.map(|black| black * scale),
        white_level: Some(f64::from(white) * scale),
        camera,
        iso: readout.iso.filter(|iso| *iso > 0),
        exposure_seconds: readout
            .exposure_seconds
            .filter(|s| *s > 0.0 && s.is_finite()),
        observed: readout
            .taken
            .and_then(|taken| date_obs(taken, readout.taken_offset)),
        focal_length_mm: readout
            .focal_length_mm
            .filter(|mm| *mm > 0.0 && mm.is_finite()),
        sensor_temp_c: readout.sensor_temp_c.filter(|c| c.is_finite()),
    })
}

/// Read a raw file's header only, through the installed decoder — no pixel is
/// decompressed. What a scan of hundreds of files asks for.
pub fn read_header(path: &Path, cards: &FrameCards) -> Result<FitsSlice> {
    let readout = read_readout(path, false)?;
    FitsSlice::from_vec(fits_bytes(&meta_of(&readout)?, cards, None)?)
}

/// Read a raw file whole, through the installed decoder: the header and the
/// mosaic.
pub fn read_frame(path: &Path, cards: &FrameCards) -> Result<FitsSlice> {
    let readout = read_readout(path, true)?;
    let mosaic = readout
        .mosaic
        .as_deref()
        .ok_or("the decoder returned no pixels")?;
    FitsSlice::from_vec(fits_bytes(&meta_of(&readout)?, cards, Some(mosaic))?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Fits;
    use crate::hdu::{HDU, ImageHDU};

    fn meta() -> RawMeta {
        RawMeta {
            width: 6,
            height: 4,
            bayer: Some(BayerPattern::RGGB),
            shift: 2,
            black_level: Some(8192.0),
            white_level: Some(65532.0),
            camera: Some("Canon EOS 90D".into()),
            iso: Some(800),
            exposure_seconds: Some(180.0),
            observed: date_obs(clock("2026-08-27 06:28:32.36"), FixedOffset::east_opt(7200)),
            focal_length_mm: None,
            sensor_temp_c: Some(16.0),
        }
    }

    fn light(object: &str) -> FrameCards {
        FrameCards {
            image_type: ImageType::Light,
            image_type_comment: Some("from the path".into()),
            object: Some(object.into()),
            object_comment: Some("the folder the frames are in".into()),
            creator: None,
        }
    }

    /// The frame a raw file becomes reads back as the numbers an ASIAIR would
    /// have written: the readout ×4 on sixteen bits, and the header a stacker
    /// reads.
    #[test]
    fn a_raw_frame_reads_back_as_the_fits_an_asiair_writes() {
        let meta = meta();
        let mut readout: Vec<u16> = (0..24).map(|i| 2048 + i * 100).collect();
        readout[23] = 16383; // a saturated photosite reaches the top
        let fits = FitsSlice::from_vec(fits_bytes(&meta, &light("M 31"), Some(&readout)).unwrap())
            .unwrap();
        let hdu = fits.primary_hdu();
        assert_eq!(hdu.images_width(), 6);
        assert_eq!(hdu.images_height(), 4);
        assert_eq!(hdu.images_bayer_pattern(), Some(BayerPattern::RGGB));
        assert_eq!(hdu.images_type(), Some(&ImageType::Light));
        let header = hdu.header();
        assert_eq!(header.object(), Some("M 31"));
        assert_eq!(header.instrument(), Some("Canon EOS 90D"));
        assert_eq!(header.exposure_time().unwrap().as_secs_f64(), 180.0);
        assert_eq!(
            header.date_observed().unwrap().to_rfc3339(),
            "2026-08-27T04:28:32.360+00:00"
        );
        assert!(header.card("ISOSPEED").is_some());

        let image = hdu.read_image(0).unwrap().unwrap();
        let values = image.normalized().into_raw();
        assert_eq!(values.len(), 24);
        for (value, raw) in values.iter().zip(&readout) {
            let adu = value * 65535.0;
            let expected = (f64::from(*raw) * 4.0).min(65535.0);
            assert!((adu - expected).abs() < 1e-6, "{adu} against {expected}");
        }
        assert!((values[0] * 65535.0 - 8192.0).abs() < 1e-6);
    }

    /// The header alone says the size of an image it does not hold, and a read
    /// of it fails rather than inventing pixels.
    #[test]
    fn a_header_alone_reads_every_card_and_no_pixel() {
        let cards = FrameCards {
            image_type: ImageType::Bias,
            ..FrameCards::default()
        };
        let fits = FitsSlice::from_vec(fits_bytes(&meta(), &cards, None).unwrap()).unwrap();
        let hdu = fits.primary_hdu();
        assert_eq!(hdu.images_width(), 6);
        assert_eq!(hdu.images_type(), Some(&ImageType::Bias));
        assert_eq!(hdu.header().object(), None);
        assert!(hdu.read_image(0).is_err());
    }

    #[test]
    fn a_wrong_count_of_values_is_refused() {
        assert!(fits_bytes(&meta(), &FrameCards::default(), Some(&[0u16; 5])).is_err());
    }

    fn clock(text: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.f").unwrap()
    }

    #[test]
    fn camera_clocks_become_utc_where_the_file_says_how() {
        let taken = clock("2025-11-17 20:01:34.5");
        assert_eq!(
            date_obs(taken, FixedOffset::east_opt(3600)).as_deref(),
            Some("2025-11-17T19:01:34.500000")
        );
        assert_eq!(
            date_obs(taken, None).as_deref(),
            Some("2025-11-17T20:01:34.500000")
        );
        assert_eq!(
            date_obs(taken, FixedOffset::west_opt(5 * 3600 + 1800)).as_deref(),
            Some("2025-11-18T01:31:34.500000")
        );
    }

    /// The shared half of every decoder: the shift from the white level, the
    /// pattern's name, the camera's name, and a refusal for what is not a
    /// Bayer tile or not the size it says.
    #[test]
    fn a_readout_becomes_the_frame_a_fits_reader_expects() {
        let readout = Readout {
            width: 4,
            height: 2,
            pattern: Some([1, 2, 0, 1]),
            white_level: 4095,
            black_level: Some(256.0),
            make: "Nikon".into(),
            model: "D5300".into(),
            iso: Some(1600),
            exposure_seconds: Some(30.0),
            taken: Some(clock("2025-01-02 22:00:00")),
            mosaic: Some(vec![300; 8]),
            ..Readout::default()
        };
        let meta = meta_of(&readout).unwrap();
        assert_eq!(meta.bayer, Some(BayerPattern::GBRG));
        assert_eq!(meta.shift, 4, "twelve bits: four places up");
        assert_eq!(meta.black_level, Some(4096.0));
        assert_eq!(meta.camera.as_deref(), Some("Nikon D5300"));
        let canon = Readout {
            make: "Canon".into(),
            model: "Canon EOS 90D".into(),
            white_level: 16383,
            ..readout.clone()
        };
        let meta = meta_of(&canon).unwrap();
        assert_eq!(meta.camera.as_deref(), Some("Canon EOS 90D"));
        assert_eq!(meta.shift, 2);
        assert!(
            meta_of(&Readout {
                pattern: Some([0, 1, 3, 2]),
                ..readout.clone()
            })
            .is_err()
        );
        assert!(
            meta_of(&Readout {
                mosaic: Some(vec![0; 7]),
                ..readout.clone()
            })
            .is_err()
        );
        assert_eq!(
            meta_of(&Readout {
                pattern: None,
                ..readout
            })
            .unwrap()
            .bayer,
            None
        );
    }

    #[test]
    fn odd_characters_in_a_name_do_not_break_the_header() {
        let fits =
            FitsSlice::from_vec(fits_bytes(&meta(), &light("Måne's ö-nebula"), None).unwrap())
                .unwrap();
        assert_eq!(
            fits.primary_hdu().header().object(),
            Some("M_ne's _-nebula")
        );
    }

    /// The standard's doubled quote, now that `fits-io` reads it back whole.
    #[test]
    fn an_apostrophe_in_a_target_survives() {
        let fits =
            FitsSlice::from_vec(fits_bytes(&meta(), &light("Barnard's Loop"), None).unwrap())
                .unwrap();
        assert_eq!(fits.primary_hdu().header().object(), Some("Barnard's Loop"));
    }

    /// A long name is cut, never in the middle of a doubled quote, and the
    /// card still closes its string.
    #[test]
    fn a_long_name_full_of_quotes_is_cut_on_a_whole_quote() {
        let name = "'".repeat(40);
        let fits = FitsSlice::from_vec(fits_bytes(&meta(), &light(&name), None).unwrap()).unwrap();
        assert_eq!(
            fits.primary_hdu().header().object(),
            Some("'".repeat(LONGEST_STRING / 2).as_str())
        );
    }

    /// The caller's cards are written as given, and with none the frame is a
    /// light made by fits-io.
    #[test]
    fn the_callers_cards_are_written_as_given() {
        let cards = FrameCards {
            image_type: ImageType::Flat,
            image_type_comment: Some("from the path".into()),
            object: None,
            object_comment: None,
            creator: Some("nebula camera_raw".into()),
        };
        let fits = FitsSlice::from_vec(fits_bytes(&meta(), &cards, None).unwrap()).unwrap();
        let header = fits.primary_hdu().header();
        assert_eq!(fits.primary_hdu().images_type(), Some(&ImageType::Flat));
        assert_eq!(
            header
                .card("CREATOR")
                .map(|v| v.value_to_string())
                .as_deref(),
            Some("nebula camera_raw")
        );

        let fits = FitsSlice::from_vec(fits_bytes(&meta(), &FrameCards::default(), None).unwrap())
            .unwrap();
        assert_eq!(fits.primary_hdu().images_type(), Some(&ImageType::Light));
        assert_eq!(
            fits.primary_hdu()
                .header()
                .card("CREATOR")
                .map(|v| v.value_to_string())
                .as_deref(),
            Some("fits-io")
        );
    }

    /// A decoder that makes up a frame, as a test's or a platform's would.
    struct Made;

    impl RawDecoder for Made {
        fn read(&self, _path: &Path, pixels: bool) -> raw_mosaic::Result<Readout> {
            Ok(Readout {
                width: 2,
                height: 2,
                pattern: Some([0, 1, 1, 2]),
                white_level: 16383,
                make: "Canon".into(),
                model: "Canon EOS 90D".into(),
                mosaic: pixels.then(|| vec![1, 2, 3, 4]),
                ..Readout::default()
            })
        }
    }

    /// The process-wide registry: before a decoder, a read says why it cannot;
    /// after, it reads through it, and the first decoder set stays. One test,
    /// because the registry is the process's.
    #[test]
    fn a_read_goes_through_the_installed_decoder_and_says_when_there_is_none() {
        let path = Path::new("/night/IMG_0001.CR3");
        let error = read_header(path, &FrameCards::default()).unwrap_err();
        assert!(error.to_string().contains("set_decoder"), "{error}");

        assert!(set_decoder(Arc::new(Made)));
        assert!(!set_decoder(Arc::new(Made)), "the first decoder stays");

        let header = read_header(path, &FrameCards::default()).unwrap();
        assert_eq!(header.primary_hdu().images_width(), 2);
        assert!(header.primary_hdu().read_image(0).is_err());

        let frame = read_frame(path, &FrameCards::default()).unwrap();
        let values = frame
            .primary_hdu()
            .read_image(0)
            .unwrap()
            .unwrap()
            .normalized()
            .into_raw();
        let adu: Vec<u32> = values
            .iter()
            .map(|v| (v * 65535.0).round() as u32)
            .collect();
        assert_eq!(adu, vec![4, 8, 12, 16]);
    }
}
