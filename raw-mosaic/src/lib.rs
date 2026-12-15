//! **A camera raw file's sensor readout**: the mosaic as the camera read it
//! out — no black level taken off, no white balance, no demosaic, no curve —
//! with its colour pattern, its levels and what the camera said about the
//! exposure.
//!
//! This crate holds the one thing every raw decoder has to deliver,
//! [`Readout`], and the trait a decoder implements, [`RawDecoder`]. It does not
//! depend on any image or FITS library: what a reader does with a readout —
//! `fits-io`'s `raw` feature turns one into the FITS frame an ASIAIR would
//! have written — is the reader's business.
//!
//! The decoders written here, one module each: [`cr3`], [`cr2`], [`nef`] and [`arw`] so far.
//!
//! With the `dng-writer` feature, [`dng`] writes a minimal DNG, so a test can
//! hand a decoder a real file without committing one.
#![deny(missing_docs)]

use std::error::Error;
use std::path::Path;

use chrono::{FixedOffset, NaiveDateTime};

/// What a decoder's read returns: a readout, or why there is none.
pub type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

pub mod arw;
mod canon;
pub mod cr2;
pub mod cr3;
#[cfg(feature = "dng-writer")]
pub mod dng;
mod ljpeg;
pub mod nef;
mod tiff;

/// What a decoder read out of one raw file, before anything touched it.
///
/// **The whole of what a decoder has to provide**, and nothing of what a
/// reader does with it: the shift onto sixteen bits, the Bayer pattern's name,
/// the camera's name, the clock's spelling and any header are worked out from
/// this the same way whichever decoder filled it in.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Readout {
    /// The width of the light-sensitive area the decoder delivers, masked
    /// border cut off.
    pub width: usize,
    /// The height of that area.
    pub height: usize,
    /// The colours at (0, 0), (1, 0), (0, 1) and (1, 1) of that area — 0 red,
    /// 1 green, 2 blue — or `None` for a sensor with no colour mosaic.
    pub pattern: Option<[u8; 4]>,
    /// The file's white level, in the sensor's own units: 16 383 for a
    /// fourteen-bit readout.
    pub white_level: u32,
    /// The camera's black level, the mean over its pattern, in the sensor's own
    /// units. Reported, never subtracted.
    pub black_level: Option<f64>,
    /// The camera's maker, as the file spells it.
    pub make: String,
    /// The camera's model, as the file spells it.
    pub model: String,
    /// The ISO the exposure was taken at.
    pub iso: Option<u32>,
    /// How long the shutter was open.
    pub exposure_seconds: Option<f64>,
    /// The camera's clock when the exposure started.
    pub taken: Option<NaiveDateTime>,
    /// The clock's offset from UTC, when the file says.
    pub taken_offset: Option<FixedOffset>,
    /// The lens's focal length, where an electronic lens reported one.
    pub focal_length_mm: Option<f64>,
    /// The sensor's temperature, from the maker notes where the camera writes
    /// one.
    pub sensor_temp_c: Option<f64>,
    /// `width × height` values row by row from the top, when pixels were asked
    /// for.
    pub mosaic: Option<Vec<u16>>,
}

/// A camera raw decoder: one file in, its sensor readout out.
///
/// **A trait so the decoder is a choice and not a dependency of everything
/// else**: a platform's own, a test's, or one of a format's own written in
/// Rust.
pub trait RawDecoder: Send + Sync {
    /// Read `path`; the mosaic only when `pixels` is asked for, since a scan
    /// reads hundreds of headers and no pixels.
    fn read(&self, path: &Path, pixels: bool) -> Result<Readout>;
}
