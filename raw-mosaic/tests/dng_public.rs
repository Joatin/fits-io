//! **Public DNG samples, decoded bit for bit as LibRaw 0.21.3 decodes them.**
//!
//! The files are not committed (13 to 35 MB each); they are raw.pixls.us
//! samples, CC0, fetched by hand into the folder `RAW_MOSAIC_SAMPLES` names
//! under the names below. What is committed is what LibRaw read from them,
//! once: the crop, the levels, the names and an FNV-1a 64 hash of the cropped
//! mosaic as little-endian u16. Without the folder the test passes, saying
//! so.

use std::path::{Path, PathBuf};

use raw_mosaic::RawDecoder;
use raw_mosaic::dng::Dng;

struct Sample {
    /// The name it is saved under in the samples folder.
    name: &'static str,
    /// Where it comes from, and its sha-256 there.
    source: &'static str,
    sha256: &'static str,
    kind: &'static str,
    size: (usize, usize),
    pattern: [u8; 4],
    white: u32,
    /// LibRaw's black level, the mean over its pattern.
    black: f64,
    make: &'static str,
    model: &'static str,
    iso: u32,
    mosaic_fnv1a64: u64,
}

const SAMPLES: [Sample; 5] = [
    Sample {
        name: "adobe-canon-eos-5d3-1024.dng",
        source: "https://raw.pixls.us/getfile.php/1024/nice/Adobe DNG Converter - Canon EOS 5D Mark III - 16bit 16bit Lossless JPEG compression (3:2).DNG",
        sha256: "3118116735d4f6dd01fd9d6a80ee9aac52a2c2debdc6dcd112bd5e3059044a55",
        kind: "Adobe's converter: lossless JPEG tiles, a 2×2 black pattern",
        size: (5796, 3870),
        pattern: [0, 1, 1, 2],
        white: 15000,
        black: 2047.25,
        make: "Canon",
        model: "EOS 5D Mark III",
        iso: 200,
        mosaic_fnv1a64: 0x9427_eb8d_f018_1013,
    },
    Sample {
        name: "pentax-k-3-1074.dng",
        source: "https://raw.pixls.us/getfile.php/1074/nice/Pentax - K-3 - 14bit (3:2).DNG",
        sha256: "23adc89df282c3b09d6721cb4a6330b0c6ac8b2cb93e66526be2b2f86e01039d",
        kind: "written by the camera: one lossless JPEG strip",
        size: (6028, 4024),
        pattern: [0, 1, 1, 2],
        white: 16317,
        black: 0.75,
        make: "Pentax",
        model: "K-3",
        iso: 100,
        mosaic_fnv1a64: 0xeb6d_8bb2_ff6e_b8e4,
    },
    Sample {
        name: "leica-m10-1603.dng",
        source: "https://raw.pixls.us/getfile.php/1603/nice/Leica - M10 - 16bit 16bit uncompressed (3:2).dng",
        sha256: "26be5e06dfb53a2938dab3ca8f06024533a9c0dd0c652938f39eb48bc325f95e",
        kind: "written by the camera: the raw image in the main IFD",
        size: (5984, 3992),
        pattern: [0, 1, 1, 2],
        white: 15000,
        black: 0.0,
        make: "Leica",
        model: "M10",
        iso: 100,
        mosaic_fnv1a64: 0x1594_dd1c_ca00_d124,
    },
    Sample {
        name: "raspberrypi-imx477-4169.dng",
        source: "https://raw.pixls.us/getfile.php/4169/nice/RaspberryPi - RP_imx477 - 12bit (4:3).dng",
        sha256: "57be25b3d1dc98a84a3e79ffb2486b06d2747d22d16fc6c9baac0262331d34b8",
        kind: "the Raspberry Pi HQ camera: twelve bits packed, BGGR",
        size: (4056, 3040),
        pattern: [2, 1, 1, 0],
        white: 4095,
        black: 256.0,
        make: "RaspberryPi",
        model: "RP_imx477",
        // LibRaw reads no ISO: the Pi writes it in the main IFD, not in EXIF.
        iso: 100,
        mosaic_fnv1a64: 0xa512_e3e3_4d46_7cb8,
    },
    Sample {
        name: "google-pixel-4a-4176.dng",
        source: "https://raw.pixls.us/getfile.php/4176/nice/Google - Pixel 4a - 16bit (4:3).dng",
        sha256: "11b38186ee3455376291bcdb3049728a3f9dcd94b9e82ff76855d9f3430e44be",
        kind: "a phone: lossless JPEG tiles, a black level per channel",
        size: (4032, 3024),
        pattern: [0, 1, 1, 2],
        white: 16368,
        black: 1022.5,
        make: "Google",
        model: "Pixel 4a",
        iso: 55,
        mosaic_fnv1a64: 0xac05_6154_d440_cb2d,
    },
];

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

fn folder() -> Option<PathBuf> {
    let folder = std::env::var_os("RAW_MOSAIC_SAMPLES").map(PathBuf::from);
    if folder.is_none() {
        eprintln!("RAW_MOSAIC_SAMPLES is not set: the public DNG samples were not read");
    }
    folder
}

fn present(folder: &Path, sample: &Sample) -> Option<PathBuf> {
    let path = folder.join(sample.name);
    if path.exists() {
        Some(path)
    } else {
        eprintln!(
            "{} is missing: fetch it from {} (sha-256 {})",
            path.display(),
            sample.source,
            sample.sha256
        );
        None
    }
}

#[test]
fn the_public_dng_samples_decode_as_libraw_decodes_them() {
    let Some(folder) = folder() else { return };
    for sample in &SAMPLES {
        let Some(path) = present(&folder, sample) else {
            continue;
        };
        let header = Dng.read(&path, false).unwrap();
        let readout = Dng.read(&path, true).unwrap();
        let name = format!("{} ({})", sample.name, sample.kind);
        for read in [&header, &readout] {
            assert_eq!((read.width, read.height), sample.size, "{name}");
            assert_eq!(read.pattern, Some(sample.pattern), "{name}");
            assert_eq!(read.white_level, sample.white, "{name}");
            assert_eq!(read.black_level, Some(sample.black), "{name}");
            assert_eq!(read.make, sample.make, "{name}");
            assert_eq!(read.model, sample.model, "{name}");
            assert_eq!(read.iso, Some(sample.iso), "{name}");
            assert!(read.taken.is_some(), "{name}");
        }
        assert_eq!(header.mosaic, None, "{name}");
        let mosaic = readout.mosaic.as_deref().unwrap();
        assert_eq!(
            fnv1a64(mosaic),
            sample.mosaic_fnv1a64,
            "{name}: the mosaic is not LibRaw's"
        );
    }
}

/// A DNG with its coded data damaged reads as an error or as wrong pixels
/// — never as a crash: lossless JPEG tiles and packed twelve-bit both.
#[test]
fn a_damaged_dng_is_an_error_and_not_a_crash() {
    let Some(folder) = folder() else { return };
    let dir = tempfile::tempdir().unwrap();
    let damaged = dir.path().join("damaged.dng");
    let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
    for sample in [&SAMPLES[0], &SAMPLES[3]] {
        let Some(path) = present(&folder, sample) else {
            continue;
        };
        let original = std::fs::read(&path).unwrap();
        for round in 0..3 {
            let mut bytes = original.clone();
            for _ in 0..64 {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                // Into the raw image's data, in the file's second half.
                let at = bytes.len() / 2 + (state as usize) % (bytes.len() / 2);
                bytes[at] ^= (state >> 32) as u8 | 1;
            }
            std::fs::write(&damaged, &bytes).unwrap();
            if let Err(error) = Dng.read(&damaged, true) {
                assert!(
                    !error.to_string().is_empty(),
                    "{} round {round}",
                    sample.name
                );
            }
        }
        // A file cut short anywhere in its image is an error.
        std::fs::write(&damaged, &original[..original.len() / 2]).unwrap();
        assert!(Dng.read(&damaged, true).is_err(), "{}", sample.name);
    }
}
