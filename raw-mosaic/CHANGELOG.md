# Changelog

All notable changes to raw-mosaic are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this crate follows
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.2] - 2026-12-15

### Added

* **`cr3::Cr3` reads the newer Canon bodies' C-RAW** (`CMP1` version 2: the
  1D X Mark III, R5, R6, R7, R50, R5 Mark II, R6 Mark III and the rest): each
  tile's own table of quantisation steps, Golomb–Rice coded and predicted
  row by row, applied column by column to every subband. **Bit for bit
  LibRaw's mosaic** on an EOS-1D X Mark III, R7 and R50, in 0.13–0.18 s.
* **`nef::Nef` reads twelve-bit uncompressed NEFs**, which are packed: two
  photosites in three bytes, as the D700 and D200 write them in strips, as
  today's bodies write them with each row padded to sixteen bytes (the
  Z 6's 12-bit uncompressed), and as the D100 writes them with a byte of
  nothing after every ten. **Bit for bit LibRaw's** on a Z 6, D700, D200 and
  D100, black level included (a twelve-bit image's, recorded for fourteen
  bits, quartered as LibRaw quarters it for these layouts too).
* **`arw::Arw` reads the DSLR-A100's first ARW**: Huffman-coded differences
  summed column by column from the right, its coded data where the sub-IFD
  pointer would be, as LibRaw reads it. Bit for bit LibRaw's mosaic; the
  white level is the readout's range, 4095, where LibRaw gives its colour
  table's 4075. An A700's 8-bit compressed ARW, thought a gap, already read
  bit for bit and is a sample now.

### Changed

* **`cr3::Cr3`'s crop and black level follow LibRaw's rules**, so the newer
  bodies match it too: a readout size in LibRaw's table of Canon layouts
  (its numbers, as data) takes the table's crop and the masked columns the
  table names; any other takes the `SensorInfo` borders Canon states and the
  black level of each colour from `ColorData` — read, as LibRaw reads it,
  from the `CTMD` track's maker notes. Bit for bit LibRaw's on an EOS R6, RP,
  R10, R7, R50 and 1D X Mark III, and on both 90Ds as before.
  * **Where ours differs on purpose.** Canon's borders are inclusive and
    LibRaw takes the right and bottom as exclusive: on an EOS R8 we read
    the 6000 × 4000 Canon states, where LibRaw cuts 5999 × 3999 — the same
    photosites, one column and one row more. And a body newer than LibRaw
    0.21.3 may share a `ColorData` length laid out otherwise: on an EOS R6
    Mark III LibRaw reads levels of 0, 58, 113 and 145 (a black of 79);
    levels that do not agree within a sixteenth are not taken, and the
    masked columns left of `CDI1`'s active area give 511.5 instead.
  * The black level from `ColorData` comes with a header-only read as well.

### Fixed

* `nef::Nef`'s per-model cuts took the left margin off the width as well as
  moving the crop by it: LibRaw cuts the width whatever the margin. Bodies
  with a margin (the D3, D3S, D700, D3100, D4, Df) read two to six columns
  short; none of the earlier samples had one.

## [0.1.1] - 2026-12-15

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
    is refused with a reason (read since 0.1.2).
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
