//! **Public CR3 samples, decoded bit for bit as LibRaw 0.21.3 decodes them.**
//!
//! The files are not committed (they are 19 and 35 MB); they are raw.pixls.us
//! samples, CC0, fetched by hand into the folder `RAW_MOSAIC_SAMPLES` names
//! under the names below. What is committed is what LibRaw read from them,
//! once: the crop, the black level and an FNV-1a 64 hash of the cropped
//! mosaic as little-endian u16. Without the folder the test passes, saying
//! so.

use std::path::{Path, PathBuf};

use raw_mosaic::RawDecoder;
use raw_mosaic::cr3::Cr3;

struct Sample {
    /// The name it is saved under in the samples folder.
    name: &'static str,
    /// Where it comes from, and its sha-256 there.
    source: &'static str,
    sha256: &'static str,
    kind: &'static str,
    /// LibRaw's black level, in the sensor's own units.
    black: f64,
    mosaic_fnv1a64: u64,
}

const SAMPLES: [Sample; 2] = [
    Sample {
        name: "canon-eos-90d-4650.CR3",
        source: "https://raw.pixls.us/getfile.php/4650/nice/Canon - EOS 90D - 3:2.CR3",
        sha256: "c8c918b2d1a53e64d7d5009ebac89a920dbba5f766c2f396bb4ec95312b21034",
        kind: "C-RAW: three wavelet levels, two tiles",
        black: 512.0,
        mosaic_fnv1a64: 0x7c0b_2313_dd68_3fc5,
    },
    Sample {
        name: "canon-eos-90d-4649.CR3",
        source: "https://raw.pixls.us/getfile.php/4649/nice/Canon - EOS 90D - 3:2.CR3",
        sha256: "e47981d90142291a2bd7ba5a3dea51a25fff72ad3dad83dd2d2698f3ef5f59a8",
        kind: "lossless",
        black: 512.0,
        mosaic_fnv1a64: 0x4985_a212_c8cb_4f91,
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
        eprintln!("RAW_MOSAIC_SAMPLES is not set: the public CR3 samples were not read");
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
fn the_public_90d_samples_decode_as_libraw_decodes_them() {
    let Some(folder) = folder() else { return };
    for sample in &SAMPLES {
        let Some(path) = present(&folder, sample) else {
            continue;
        };
        let readout = Cr3.read(&path, true).unwrap();
        let name = format!("{} ({})", sample.name, sample.kind);
        assert_eq!((readout.width, readout.height), (6984, 4660), "{name}");
        assert_eq!(readout.pattern, Some([0, 1, 1, 2]), "{name}");
        assert_eq!(readout.white_level, 16383, "{name}");
        assert_eq!(readout.black_level, Some(sample.black), "{name}");
        assert_eq!(readout.make, "Canon", "{name}");
        assert_eq!(readout.model, "Canon EOS 90D", "{name}");
        let mosaic = readout.mosaic.as_deref().unwrap();
        assert_eq!(
            fnv1a64(mosaic),
            sample.mosaic_fnv1a64,
            "{name}: the mosaic is not LibRaw's"
        );
    }
}

/// A C-RAW file with its coded data damaged reads as an error or as wrong
/// pixels — never as a crash, here or in a decoding thread.
#[test]
fn a_damaged_c_raw_file_is_an_error_and_not_a_crash() {
    let Some(folder) = folder() else { return };
    let Some(path) = present(&folder, &SAMPLES[0]) else {
        return;
    };
    let original = std::fs::read(&path).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let damaged = dir.path().join("damaged.CR3");
    // Past the container and the tile headers: into the coded subbands.
    let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
    for round in 0..3 {
        let mut bytes = original.clone();
        for _ in 0..64 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let at = 2_000_000 + (state as usize) % (bytes.len() - 2_000_000);
            bytes[at] ^= (state >> 32) as u8 | 1;
        }
        std::fs::write(&damaged, &bytes).unwrap();
        if let Err(error) = Cr3.read(&damaged, true) {
            assert!(
                !error.to_string().contains("panicked"),
                "round {round}: {error}"
            );
        }
    }
}
