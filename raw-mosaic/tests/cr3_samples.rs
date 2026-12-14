//! **Every CR3 in `RAW_MOSAIC_SAMPLES` against LibRaw's reading of it.**
//!
//! The samples are never committed: personal photographs stay where they are,
//! and public ones are fetched by hand. Beside each `X.CR3` lies
//! `X.CR3.libraw.txt`, written once by nebula's LibRaw tool (`key = value`,
//! one a line), so this test has no C++ in it. A sample without one is
//! reported and skipped; with no folder set, the test passes saying so.
//!
//! **The mosaic must hash the same** (FNV-1a 64 over the cropped mosaic as
//! little-endian u16), and every field must match — except where this decoder
//! reads more than LibRaw does: EXIF's sub-seconds and UTC offset, which
//! LibRaw drops, so the clock is compared to the second.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use raw_mosaic::RawDecoder;
use raw_mosaic::cr3::Cr3;

fn fnv1a64(values: &[u16]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for value in values {
        for byte in value.to_le_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    hash
}

/// `key = value` lines; strings lose their quotes, `#` starts a comment.
fn reference(path: &Path) -> HashMap<String, String> {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            let (key, value) = line.split_once('=')?;
            let value = value.trim();
            let value = match value.strip_prefix('"') {
                Some(quoted) => quoted.split('"').next().unwrap_or_default(),
                None => value.split('#').next().unwrap_or_default().trim(),
            };
            Some((key.trim().to_string(), value.to_string()))
        })
        .collect()
}

fn samples() -> Vec<PathBuf> {
    let Ok(folder) = std::env::var("RAW_MOSAIC_SAMPLES") else {
        eprintln!("RAW_MOSAIC_SAMPLES is not set: no CR3 compared with LibRaw");
        return Vec::new();
    };
    let mut found: Vec<PathBuf> = std::fs::read_dir(&folder)
        .unwrap()
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| {
            path.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("cr3"))
        })
        .collect();
    found.sort();
    found
}

#[test]
fn every_sample_reads_as_libraw_reads_it() {
    for path in samples() {
        let mut reference_path = path.clone().into_os_string();
        reference_path.push(".libraw.txt");
        let reference_path = PathBuf::from(reference_path);
        if !reference_path.exists() {
            eprintln!("{}: no .libraw.txt beside it, skipped", path.display());
            continue;
        }
        let expected = reference(&reference_path);
        let field = |key: &str| expected.get(key).map(String::as_str);
        let name = path.display();

        let header = Cr3.read(&path, false).unwrap();
        let readout = Cr3.read(&path, true).unwrap();
        assert_eq!(header.mosaic, None, "{name}: a header read holds no pixels");
        assert_eq!(
            header.black_level, None,
            "{name}: black is known only from pixels"
        );

        assert_eq!(
            Some(readout.width.to_string().as_str()),
            field("width"),
            "{name}"
        );
        assert_eq!(
            Some(readout.height.to_string().as_str()),
            field("height"),
            "{name}"
        );
        let pattern: String = readout
            .pattern
            .map(|p| p.iter().map(|c| char::from(b'0' + c)).collect())
            .unwrap_or_else(|| "none".into());
        assert_eq!(Some(pattern.as_str()), field("pattern"), "{name}");
        assert_eq!(
            Some(readout.white_level.to_string().as_str()),
            field("white_level"),
            "{name}"
        );
        let black: f64 = field("black_level").unwrap().parse().unwrap();
        assert_eq!(readout.black_level, Some(black), "{name}");
        assert_eq!(Some(readout.make.as_str()), field("make"), "{name}");
        assert_eq!(Some(readout.model.as_str()), field("model"), "{name}");
        assert_eq!(
            readout.iso.map(|iso| iso.to_string()).as_deref(),
            field("iso"),
            "{name}"
        );
        // LibRaw holds the shutter as an f32; the rational read here is exact.
        let shutter: f64 = field("shutter_raw").unwrap().parse().unwrap();
        let exposure = readout.exposure_seconds.unwrap();
        assert!(
            (exposure - shutter).abs() <= shutter * 1e-6,
            "{name}: {exposure} s against LibRaw's {shutter} s"
        );
        if let Some(focal) = field("focal_length_mm") {
            assert_eq!(
                readout.focal_length_mm,
                Some(focal.parse().unwrap()),
                "{name}"
            );
        }
        if let Some(celsius) = field("sensor_temp_c") {
            assert_eq!(
                readout.sensor_temp_c,
                Some(celsius.parse().unwrap()),
                "{name}"
            );
        }
        // More than LibRaw reads: the sub-seconds, so compare to the second.
        let taken = readout
            .taken
            .unwrap()
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();
        assert_eq!(Some(taken.as_str()), field("taken"), "{name}");

        let mosaic = readout.mosaic.as_deref().unwrap();
        assert_eq!(mosaic.len(), readout.width * readout.height);
        assert_eq!(
            Some(format!("{:016x}", fnv1a64(mosaic)).as_str()),
            field("mosaic_fnv1a64"),
            "{name}: the mosaic is not LibRaw's"
        );
        eprintln!("{name}: identical to LibRaw's reading");
    }
}

#[test]
fn a_file_that_is_not_a_cr3_is_refused_with_a_reason() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("not.cr3");
    std::fs::write(&path, b"\0\0\0\x18ftypisom\0\0\0\0isomiso2").unwrap();
    let error = Cr3.read(&path, false).unwrap_err().to_string();
    assert!(error.contains("not a CR3"), "{error}");
    std::fs::write(&path, b"short").unwrap();
    assert!(Cr3.read(&path, false).is_err());
}
