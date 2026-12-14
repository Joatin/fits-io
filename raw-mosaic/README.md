# raw-mosaic

A camera raw file's sensor readout — the mosaic as the camera read it out, with
its colour pattern, black and white levels, and what the camera said about the
exposure — behind one decoder trait.

* `Readout`: the whole of what a raw decoder delivers. No black level taken off,
  no white balance, no demosaic, no curve.
* `RawDecoder`: one file in, its `Readout` out; the mosaic only when asked for.
* `dng::write_dng` (feature `dng-writer`): a minimal DNG writer, so a test can
  hand a decoder a real file without committing one.

This crate depends on no image or FITS library. [`fits-io`](https://crates.io/crates/fits-io)'s
`raw` feature turns a `Readout` into the FITS frame an ASIAIR would have written.

Licensed under either of Apache License 2.0 or MIT, at your option.
