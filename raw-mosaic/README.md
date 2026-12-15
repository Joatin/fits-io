# raw-mosaic

A camera raw file's sensor readout — the mosaic as the camera read it out, with
its colour pattern, black and white levels, and what the camera said about the
exposure — behind one decoder trait.

* `Readout`: the whole of what a raw decoder delivers. No black level taken off,
  no white balance, no demosaic, no curve.
* `RawDecoder`: one file in, its `Readout` out; the mosaic only when asked for.
* `cr3::Cr3`: Canon's CR3, read in pure Rust: the container, EXIF and Canon's
  maker notes, and the CRX codec: lossless, and C-RAW of the older bodies and
  the newer ones' (a quantisation table per tile). The crop and the black level
  follow LibRaw's rules — its table of Canon layouts, else Canon's own borders
  and `ColorData` — with Canon's inclusive borders kept whole (an EOS R8 reads
  6000 × 4000, where LibRaw cuts a column and a row). The clock carries EXIF's
  UTC offset and sub-seconds. Bit for bit what LibRaw reads, on ten bodies'
  samples.
* `cr2::Cr2`: Canon's CR2, read in pure Rust: the TIFF, EXIF and Canon's maker
  notes, and the slices of lossless JPEG. The crop and the colour pattern come
  from a table of Canon's CR2 sensor layouts (LibRaw's numbers); sRAW and mRAW
  are refused, being no mosaic. Bit for bit what LibRaw reads.
* `nef::Nef`: Nikon's NEF, read in pure Rust: lossless and lossy Huffman
  coding through the linearisation curve, sixteen-bit uncompressed, and
  twelve-bit uncompressed packed as the D100, the D200 and D700, and today's
  bodies (each row padded) pack it. The black level comes from the maker
  notes, so a header read knows it. sRAW and the "High Efficiency" codec are
  refused. Bit for bit what LibRaw reads.
* `arw::Arw`: Sony's ARW, read in pure Rust: the lossy compressed blocks
  through their tone curve, sixteen-bit uncompressed, and lossless JPEG tiles.
  The black level comes from the raw IFD or Sony's scrambled SR2 block,
  unscrambled here, and the sensor temperature from the maker notes. The
  DSLR-A100's first ARW reads too. Packed layouts and pixel-shift ARQ are
  refused. Bit for bit what LibRaw reads.
* `dng::Dng`: Adobe's DNG, read in pure Rust: lossless JPEG or uncompressed
  tiles and strips, through the linearisation table, cropped to the active
  area, the black level from the DNG's own tags. Adobe's converter, cameras'
  own DNGs, phones, the Raspberry Pi HQ camera and monochrome sensors' DNGs
  all read; demosaiced linear, lossy, JPEG XL, deflate and floating-point
  DNGs are refused. Bit for bit what
  LibRaw reads.
* `dng::write_dng` (feature `dng-writer`): a minimal DNG writer, so a test can
  hand a decoder a real file without committing one.

This crate depends on no image or FITS library. [`fits-io`](https://crates.io/crates/fits-io)'s
`raw` feature turns a `Readout` into the FITS frame an ASIAIR would have written.

Licensed under either of Apache License 2.0 or MIT, at your option.
