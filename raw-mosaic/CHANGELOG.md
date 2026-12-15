# Changelog

All notable changes to raw-mosaic are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this crate follows
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

To be released as 0.1.1: everything below is added beside 0.1.0's API.

### Added

* **`cr3::Cr3`, a pure-Rust decoder for Canon's CR3, lossless and C-RAW.** It
  reads the ISO media container, the `CMT1`–`CMT3` TIFF blocks (make, model, ISO, shutter,
  focal length, the clock, the camera's temperature from the maker notes) and
  the CRX codec: four colour planes, tiles decoded side by side, each line
  predicted from the one above and coded with an adaptive Golomb–Rice code,
  and for C-RAW a three-level 5/3 wavelet undone line by line.
  * **Bit for bit LibRaw's mosaic** on four EOS 90D files: a public C-RAW and
    a public lossless sample (hashes in `tests/cr3_public.rs`), and the
    owner's two lossless frames.
  * The crop is the sensor's active area as `CDI1` records it — on an EOS 90D
    6984 × 4660, the frame an ASIAIR writes from the same camera — and the
    black level is the masked border's, each colour's whole-number mean.
  * The clock keeps EXIF's sub-seconds and its UTC offset, which LibRaw drops.
  * The newer bodies' C-RAW (`CMP1` version 2, a quantisation table per tile)
    is refused with a reason.
  * On an EOS 90D frame it decodes in about 0.11–0.16 s lossless and 0.33 s
    C-RAW (release, an M-series Mac), against LibRaw's 0.35 s lossless.
* **`cr2::Cr2`, a pure-Rust decoder for Canon's CR2.** It reads the TIFF, EXIF
  and Canon's maker notes, decodes the raw image's lossless JPEG and lays its
  samples out slice by slice.
  * **Bit for bit LibRaw's mosaic, crop, pattern and black level** on four
    public CC0 samples — EOS 1000D (12-bit), 600D, 6D and 80D (hashes in
    `tests/cr2_public.rs`).
  * A CR2 does not record where its light-sensitive area starts or which
    colour it starts on, so both come from a table of 28 Canon CR2 sensor
    layouts: LibRaw 0.21.3's numbers, taken as data. A 600D's readout starts
    on green, which the table's odd margin says and the pixels confirm. A
    readout size the table does not know is refused with a reason.
  * The white level is the readout's own range (16383 for fourteen bits).
    LibRaw reports a per-camera clipping level from its colour tables
    instead; the shift onto sixteen bits is the same either way.
  * sRAW and mRAW are refused: they hold a demosaiced image, not the mosaic.
  * A file cut short is an error, not zeros.
* **`nef::Nef`, a pure-Rust decoder for Nikon's NEF.** It reads the raw image's
  sub-IFD, EXIF and Nikon's maker notes, and decodes the compressed kinds —
  each photosite predicted from the one two to its left and Huffman coded from
  six fixed tables, a lossy file then passed through its linearisation curve
  (and switching tables at the row the maker notes name) — and sixteen-bit
  uncompressed images.
  * **Bit for bit LibRaw's mosaic, crop, pattern and black level** on five
    public CC0 samples: D5300 14-bit lossy, D5100 14-bit lossless and
    uncompressed, Z 6 14-bit lossless and D750 12-bit lossless (hashes in
    `tests/nef_public.rs`).
  * The black level is the maker notes', quartered for a twelve-bit coded
    image as LibRaw quarters it, and known on a header read.
  * Columns some bodies record past the image (44 on a D5100) are cut by
    model, with LibRaw's numbers, as for CR2.
  * The camera is `Nikon` and `D5300`, as LibRaw names it, not EXIF's
    `NIKON CORPORATION` and `NIKON D5300`, so the FITS header's `INSTRUME`
    is unchanged.
  * Packed uncompressed layouts, sRAW and the "High Efficiency" codec are
    refused with a reason.
* **`arw::Arw`, a pure-Rust decoder for Sony's ARW.** It reads the raw image's
  sub-IFD, EXIF, Sony's maker notes and its SR2 private block, and decodes
  all three ways Sony stores the image: the lossy compressed blocks (sixteen
  photosites of a colour from their least and greatest value and seven-bit
  steps, then the raw IFD's tone curve), sixteen-bit uncompressed, and the
  lossless kind's 512 × 512 tiles of lossless JPEG.
  * **Bit for bit LibRaw's mosaic, crop, pattern, black level and sensor
    temperature** on four public CC0 samples: ILCE-7M3 compressed and
    uncompressed, ILCE-7M4 lossless and NEX-6 compressed (hashes in
    `tests/arw_public.rs`).
  * The black level is the raw IFD's where recent bodies give it, else the
    SR2 block's: a block Sony scrambles with a key-driven pad, unscrambled
    here. It is known on a header read.
  * The sensor temperature comes from a maker note behind Sony's byte cipher,
    read as a signed byte: LibRaw reads it unsigned, so a sub-zero night
    would differ — none of the samples is one.
  * Columns some bodies record past the image (24 on an ILCE-7M3) are cut by
    raw width and model, with LibRaw's numbers, as for CR2 and NEF.
  * Packed layouts, the DSLR-A100's first ARW and pixel-shift ARQ files are
    refused with a reason.
* **`dng::Dng`, a pure-Rust decoder for Adobe's DNG**, always built: the
  `dng` module was the writer alone, behind `dng-writer`, which still gates
  the writer. The raw image is the first full-size colour mosaic in IFD order,
  as LibRaw picks it; its tiles or strips are lossless JPEG or uncompressed
  (sixteen-bit words, or packed to any width up to sixteen bits), through the
  linearisation table when there is one, cropped to `ActiveArea`.
  * **Bit for bit LibRaw's mosaic, crop, pattern, white level and black level**
    on five public CC0 samples, one of each kind of maker: Adobe's converter
    (a Canon EOS 5D Mark III), Pentax K-3 and Leica M10 written by the camera,
    the Raspberry Pi HQ camera and a Google Pixel 4a (hashes in
    `tests/dng_public.rs`).
  * The black level is the mean over `BlackLevelRepeatDim`'s pattern plus the
    mean row and column deltas, at the tags' exact value: LibRaw truncates
    rational levels to whole numbers, which none of the samples shows.
  * The maker is named as LibRaw names it (`RICOH IMAGING COMPANY, LTD.` with
    a `PENTAX K-3` is Pentax K-3), with LibRaw's table of company names as
    data.
  * EXIF fields in the main IFD itself are read where EXIF has none: the
    Raspberry Pi's ISO 100, which LibRaw does not report.
  * A monochrome sensor's DNG — linear raw of one sample a photosite, as a
    Leica Monochrom and `write_dng` with no pattern store it — reads with no
    pattern, as LibRaw reads it (checked against LibRaw on a frame from
    `write_dng`; no public Monochrom sample yet).
  * Linear DNGs of three samples (demosaiced), lossy JPEG, JPEG XL, deflate,
    floating point, more than one sample a photosite and any pattern other
    than 2×2 red, green and blue are refused with a reason.
* A lossless JPEG decoder (ITU T.81 process 14), written from the standard,
  for CR2, ARW and DNG.
* A small TIFF reader inside the crate, shared by the decoders.
* `tests/cr3_public.rs` checks the public CC0 samples against LibRaw's hashes,
  committed; the samples themselves are fetched by hand.
* `tests/cr3_samples.rs` compares every CR3 in `RAW_MOSAIC_SAMPLES` with the
  `.libraw.txt` reference written beside it by nebula's LibRaw tool: the
  mosaic's hash and every field.

## [0.1.0] - 2026-12-14

### Added

* `Readout`, `RawDecoder`, and `dng::write_dng` behind `dng-writer`, moved from
  nebula's `camera_raw`.
