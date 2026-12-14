//! **Public CR2 samples, decoded bit for bit as LibRaw 0.21.3 decodes them.**
//!
//! The files are not committed (10 to 35 MB each); they are raw.pixls.us
//! samples, CC0, fetched by hand into the folder `RAW_MOSAIC_SAMPLES` names
//! under the names below. What is committed is what LibRaw read from them,
//! once: the crop, the black level and an FNV-1a 64 hash of the cropped
//! mosaic as little-endian u16. Without the folder the test passes, saying
//! so.

use std::path::{Path, PathBuf};

use raw_mosaic::RawDecoder;
use raw_mosaic::cr2::Cr2;

struct Sample {
    /// The name it is saved under in the samples folder.
    name: &'static str,
    /// Where it comes from, and its sha-256 there.
    source: &'static str,
    sha256: &'static str,
    kind: &'static str,
    size: (usize, usize),
    pattern: [u8; 4],
    /// The readout's own range. LibRaw reports a per-camera clipping level
    /// from its colour tables instead (3651 on a 1000D, 13584 on a 600D,
    /// 15490 on a 6D); this decoder reports only what the file says.
    white: u32,
    /// LibRaw's black level, in the sensor's own units.
    black: f64,
    mosaic_fnv1a64: u64,
}

const SAMPLES: [Sample; 4] = [
    Sample {
        name: "canon-eos-1000d-1616.CR2",
        source: "https://raw.pixls.us/getfile.php/1616/nice/Canon - EOS 1000D - RAW (3:2).CR2",
        sha256: "08b0843a7968315b68bd3c71a96c952ebf275d5b5eba4b6094ae8b103522584c",
        kind: "12-bit, one slice",
        size: (3906, 2602),
        pattern: [0, 1, 1, 2],
        white: 4095,
        black: 255.0,
        mosaic_fnv1a64: 0x8b1f_a018_0f50_a087,
    },
    Sample {
        name: "canon-eos-600d-1586.CR2",
        source: "https://raw.pixls.us/getfile.php/1586/nice/Canon - EOS 600D - RAW (3:2).CR2",
        sha256: "1b0892df5ba5fa418e945f0519d490aeecaaf7e74860a08b5dc47e3e9976a288",
        kind: "two slices and a narrower last, an odd margin, the readout starting green",
        size: (5202, 3464),
        pattern: [1, 2, 0, 1],
        white: 16383,
        black: 2048.0,
        mosaic_fnv1a64: 0x976b_5713_1548_7edb,
    },
    Sample {
        name: "canon-eos-6d-799.CR2",
        source: "https://raw.pixls.us/getfile.php/799/nice/Canon - EOS 6D - RAW.CR2",
        sha256: "360842779d08fe4805b4a2fe4979f06fdc6da982c85c3acb181f25bcf4c9f536",
        kind: "full frame",
        size: (5496, 3670),
        pattern: [0, 1, 1, 2],
        white: 16383,
        black: 2047.0,
        mosaic_fnv1a64: 0x9488_873f_845a_8e57,
    },
    Sample {
        name: "canon-eos-80d-1294.CR2",
        source: "https://raw.pixls.us/getfile.php/1294/nice/Canon - EOS 80D - RAW (3:2).CR2",
        sha256: "8f28465cee09844ffad95dbd3ec91923717a329c5ec4f3f405f5b4fce83aaea3",
        kind: "the last generation, a black level differing by colour",
        size: (6024, 4020),
        pattern: [0, 1, 1, 2],
        white: 16383,
        black: 511.5,
        mosaic_fnv1a64: 0x7b1f_6df4_1444_a7e1,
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
fn the_public_cr2_samples_decode_as_libraw_decodes_them() {
    let Some(folder) = folder() else { return };
    for sample in &SAMPLES {
        let Some(path) = present(&folder, sample) else {
            continue;
        };
        let header = Cr2.read(&path, false).unwrap();
        let readout = Cr2.read(&path, true).unwrap();
        let name = format!("{} ({})", sample.name, sample.kind);
        assert_eq!((readout.width, readout.height), sample.size, "{name}");
        assert_eq!((header.width, header.height), sample.size, "{name}");
        assert_eq!(readout.pattern, Some(sample.pattern), "{name}");
        assert_eq!(header.pattern, Some(sample.pattern), "{name}");
        assert_eq!(readout.white_level, sample.white, "{name}");
        assert_eq!(readout.black_level, Some(sample.black), "{name}");
        assert_eq!(
            header.black_level, None,
            "{name}: black is known only from pixels"
        );
        assert_eq!(readout.make, "Canon", "{name}");
        let mosaic = readout.mosaic.as_deref().unwrap();
        assert_eq!(
            fnv1a64(mosaic),
            sample.mosaic_fnv1a64,
            "{name}: the mosaic is not LibRaw's"
        );
    }
}

/// A CR2 with its coded data damaged reads as an error or as wrong pixels —
/// never as a crash.
#[test]
fn a_damaged_cr2_is_an_error_and_not_a_crash() {
    let Some(folder) = folder() else { return };
    let Some(path) = present(&folder, &SAMPLES[1]) else {
        return;
    };
    let original = std::fs::read(&path).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let damaged = dir.path().join("damaged.CR2");
    let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
    for round in 0..3 {
        let mut bytes = original.clone();
        for _ in 0..64 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            // Past the IFDs and previews: into the raw image's coded data.
            let at = 4_000_000 + (state as usize) % (bytes.len() - 4_000_000);
            bytes[at] ^= (state >> 32) as u8 | 1;
        }
        std::fs::write(&damaged, &bytes).unwrap();
        if let Err(error) = Cr2.read(&damaged, true) {
            assert!(!error.to_string().is_empty(), "round {round}");
        }
    }
    // A file cut short anywhere is an error.
    std::fs::write(&damaged, &original[..original.len() / 2]).unwrap();
    assert!(Cr2.read(&damaged, true).is_err());
}
