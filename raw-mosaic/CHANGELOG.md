# Changelog

All notable changes to raw-mosaic are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this crate follows
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

* **`cr3::Cr3`, a pure-Rust decoder for Canon's lossless CR3.** It reads the
  ISO media container, the `CMT1`–`CMT3` TIFF blocks (make, model, ISO, shutter,
  focal length, the clock, the camera's temperature from the maker notes) and
  the CRX codec: four colour planes, tiles decoded side by side, each line
  predicted from the one above and coded with an adaptive Golomb–Rice code.
  * The crop is the sensor's active area as `CDI1` records it — on an EOS 90D
    6984 × 4660, the frame an ASIAIR writes from the same camera — and the
    black level is the masked border's, each colour's whole-number mean.
  * The clock keeps EXIF's sub-seconds and its UTC offset, which LibRaw drops.
  * C-RAW (the lossy, wavelet-coded kind) is refused with a reason.
  * On an EOS 90D frame it decodes in about 0.16 s (release, an M-series Mac),
    against LibRaw's 0.35 s.
* A small TIFF reader inside the crate, shared by the decoders to come.
* `tests/cr3_samples.rs` compares every CR3 in `RAW_MOSAIC_SAMPLES` with the
  `.libraw.txt` reference written beside it by nebula's LibRaw tool: the
  mosaic's hash and every field.

## [0.1.0] - 2026-12-14

### Added

* `Readout`, `RawDecoder`, and `dng::write_dng` behind `dng-writer`, moved from
  nebula's `camera_raw`.
