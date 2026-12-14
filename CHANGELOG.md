# Changelog

All notable changes to this crate are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this crate follows
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.2.2] - Unreleased

### Added

* **Camera raw files, behind the new `raw` feature.** `fits_io::raw` turns a
  DSLR's or mirrorless camera's raw readout into the FITS frame an ASIAIR would
  have written, in memory: the sensor's own numbers shifted onto sixteen bits,
  cropped to the light-sensitive area, with `IMAGETYP`, `OBJECT`, `EXPTIME`,
  `ISOSPEED`, `INSTRUME`, `BAYERPAT`, `DATE-OBS`, `FOCALLEN`, `CCD-TEMP`,
  `BLKLEVEL` and `WHTLEVEL`. `read_header` and `read_frame` return a
  `FitsSlice`; `FrameCards` carries the frame type and target, which a raw file
  cannot say about itself. Decoding is behind `RawDecoder` from the new
  [`raw-mosaic`](raw-mosaic) crate, and no decoder ships: install one with
  `raw::set_decoder`, or a read fails saying so. The feature is pure Rust and
  changes nothing for anyone who does not enable it.
* The repository is now a Cargo workspace, with `raw-mosaic` 0.1.0 beside
  fits-io: `Readout`, `RawDecoder`, and a minimal DNG writer for tests behind
  its `dng-writer` feature. It does not depend on fits-io.

### Fixed

* **A string with a quote in it reads back whole.** The standard escapes a
  quote inside a string by doubling it, and fits-io wrote it that way but read
  `'Barnard''s Loop'` as `Barnard`: the string ended at the first quote. It now
  reads as `Barnard's Loop`, with any comment after it intact.
* A long string written across `CONTINUE` cards no longer splits a doubled
  quote between two cards.

## [0.2.1] - 2026-09-09

### Fixed

* **The header spellings N.I.N.A. and PixInsight write are read.** A card that
  failed to parse failed the whole header, so a single unexpected spelling made
  a file unreadable rather than one keyword unavailable — every frame N.I.N.A.
  writes and every master PixInsight integrates was rejected outright.
  * `SITELAT` and `SITELONG` take a sexagesimal string (`'30 34 00.000'`,
    `'-104 5 00.000'`) as well as decimal degrees. The sign is applied to the
    whole angle, so `-0 30 00` is half a degree south.
  * `XBINNING`, `YBINNING`, `CCDXBIN`, `CCDYBIN`, `XORGSUBF`, `YORGSUBF`,
    `FOCUSPOS`, `IMAGEW` and `IMAGEH` take a whole number written with a decimal
    point (`XBINNING = 1.`), which is what PixInsight writes. A value with a
    fraction is still refused.
  * `IMAGETYP` is matched on letters and digits alone, with a trailing `frame`
    or `field` dropped, so `'Master Flat'`, `'MASTER_DARK'`, `'Light Frame'` and
    `'Flat Field'` are recognised. `'Dark Flat'` is deliberately left
    `Unknown` — a flat-dark is neither a dark nor a flat.
* Where one of those convention keywords still cannot be read, the card degrades
  to the plain keyword-and-value pair an unknown keyword becomes, rather than
  failing the file. The structural keywords are unchanged and still fail loudly.
* `YORGSUBF` is parsed into `Card::SubframeYPositionInBinnedPixels` rather than
  the X variant, so `Header::subframe_y_position_in_binned_pixels` no longer
  returns `None` for every file.

## [0.2.0] - 2026-08-31

### Added

#### Header editing

* `Header::set_card` and `Header::remove_card` set and remove a card by keyword,
  for the keywords this crate has no accessor of its own for. A keyword of up to
  eight conventional characters is written as an ordinary card and a longer one
  as a `HIERARCH` card; a string too long for one card is written across
  `CONTINUE` cards. Setting a keyword the crate does know leaves its typed
  accessor returning the new value.
* `Header::card`, `Header::contains_card` and `Header::card_keys` read back what
  a header holds.
* `Header::add_comment`, `Header::add_history`, `Header::comments` and
  `Header::history` handle the two repeatable keywords, splitting text too long
  for one card across as many as it needs.
* `Value` is exported, along with `From` conversions from the Rust types a card
  can hold and `Value::with_comment`.

#### Writing compressed images

* `ImageHDU::compress` and `ImageHDU::decompress` store an HDU's image
  tile-compressed and back again, the way `fpack` does. Every algorithm this
  crate reads it now also writes: `RICE_1`, `HCOMPRESS_1`, `PLIO_1`, `GZIP_1`,
  `GZIP_2` and `NOCOMPRESS`. The tile shape, the coding block size, the
  HCOMPRESS scale factor and the dithering are all settable through
  `CompressionOptions`.
* A floating point image can be quantised first, in steps given outright or as a
  fraction of the tile's own estimated noise, with `SUBTRACTIVE_DITHER_1` or
  `SUBTRACTIVE_DITHER_2` dithering.
* A compressed image is written as the binary table extension the convention
  stores it in. An image compressed in the primary HDU moves into the first
  extension when the file is written, since the primary HDU cannot hold a table.

#### Reading compressed images

* Compressed images of any number of axes, rather than two.
* `ZQUANTIZ` dithering is undone on the way in. A dithered floating point image
  written by `fpack` previously came back wrong by up to half a quantisation
  step, in a pattern rather than at random.
* `ZBLANK` marks a pixel the image does not define, which comes back as `NaN`.
* HCOMPRESS `SMOOTH` is honoured rather than refused, matching the reference
  implementation value for value.

#### World coordinates

* Nine more projections: `SIN`, `STG`, `ARC`, `ZEA`, `CAR`, `MER`, `CEA`, `AIT`
  and `MOL`, alongside `TAN`.
* `SIP` and `TPV` distortions, applied and inverted — between them, what most
  plate solvers write.
* `LONPOLE` and `LATPOLE` orient the projection, through the standard's own
  rotation rather than a formula that assumed the usual orientation.
* `Wcs::pixel_to_world_axis` and `Wcs::world_to_pixel_axis` read a cube's third
  axis and beyond, linear or `-LOG`, with `Wcs::axis_count`, `Wcs::axis_type`
  and `Wcs::axis_unit` describing them.
* `Wcs::is_celestial` and `Wcs::celestial_pole`.

#### Tables

* A row may be a map of column names to values, which is what a `HashMap` row
  is and what `#[serde(flatten)]` produces — so a row made of nested structs now
  writes as columns of its own.
* Rows whose columns arrive in different orders, as a `HashMap`'s do, are lined
  up rather than reported as rows that disagree.

### Fixed

* Rice decoding read a block stored verbatim at the wrong width, and its bit
  reader could not hold a whole 32-bit value. A tile with a high-entropy block
  in it — noise, or any data whose differences are as large as its values —
  decoded to the wrong numbers.
* A compressed cube handed back its whole array for every plane rather than the
  plane that was asked for.

### Changed

* `Wcs` is no longer `Copy`, since it now carries a description of every axis.
* `Projection` has a variant per projection rather than two.
* A celestial axis whose `CUNITn` is not degrees is refused rather than read as
  though it were.
