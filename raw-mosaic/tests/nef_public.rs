//! **Public NEF samples, decoded bit for bit as LibRaw 0.21.3 decodes them.**
//!
//! The files are not committed (19 to 33 MB each); they are raw.pixls.us
//! samples, CC0, fetched by hand into the folder `RAW_MOSAIC_SAMPLES` names
//! under the names below. What is committed is what LibRaw read from them,
//! once: the crop, the black level and an FNV-1a 64 hash of the cropped
//! mosaic as little-endian u16. Without the folder the test passes, saying
//! so.

use std::path::{Path, PathBuf};

use raw_mosaic::RawDecoder;
use raw_mosaic::nef::Nef;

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
    /// from its colour tables for some bodies instead (15846 on a D5100);
    /// this decoder reports only what the file says.
    white: u32,
    /// LibRaw's black level, in the sensor's own units.
    black: f64,
    mosaic_fnv1a64: u64,
}

const SAMPLES: [Sample; 9] = [
    Sample {
        name: "nikon-d5300-8366.NEF",
        source: "https://raw.pixls.us/getfile.php/8366/nice/Nikon - D5300 - 14bit compressed (Lossy (type 2)) (3:2).NEF",
        sha256: "8751a0a3bc491bb5c79ed6b32f83b3923b119ae9d950b851ad26db2a0fbb3b91",
        kind: "14-bit lossy, through the linearisation curve",
        size: (6016, 4016),
        pattern: [0, 1, 1, 2],
        white: 16383,
        black: 600.0,
        mosaic_fnv1a64: 0xf65d_4d6e_f587_9427,
    },
    Sample {
        name: "nikon-d5100-1597.NEF",
        source: "https://raw.pixls.us/getfile.php/1597/nice/Nikon - D5100 - 14bit 14bit compressed (Lossless) (3:2).nef",
        sha256: "3ce328830942381648be26b372a54b317fdb27b63c1aa9c2ee1fce076a2e1b4f",
        kind: "14-bit lossless, 44 columns of padding cut",
        size: (4948, 3280),
        pattern: [0, 1, 1, 2],
        white: 16383,
        black: 0.0,
        mosaic_fnv1a64: 0x0d54_028d_a0a5_26d1,
    },
    Sample {
        name: "nikon-d5100-1598.NEF",
        source: "https://raw.pixls.us/getfile.php/1598/nice/Nikon - D5100 - 14bit 14bit uncompressed (3:2).nef",
        sha256: "2fb2f1b87a3b89de5ba9e56527f21a912ca624f2fa2a594cef108ee8d7180412",
        kind: "14-bit uncompressed",
        size: (4948, 3280),
        pattern: [0, 1, 1, 2],
        white: 16383,
        black: 0.0,
        mosaic_fnv1a64: 0x0ede_ceb3_c840_251d,
    },
    Sample {
        name: "nikon-z6-3582.NEF",
        source: "https://raw.pixls.us/getfile.php/3582/nice/Nikon - Z 6 - 14bit 14bit lossless compressed (3:2).NEF",
        sha256: "c079345fc93f53a4f0d322f8ddaae505f920c36015f25b58befccaa61db1af31",
        kind: "mirrorless, 14-bit lossless",
        size: (6064, 4040),
        pattern: [0, 1, 1, 2],
        white: 16383,
        black: 1008.0,
        mosaic_fnv1a64: 0x0a0b_c735_68e1_25e0,
    },
    Sample {
        name: "nikon-d750-897.NEF",
        source: "https://raw.pixls.us/getfile.php/897/nice/Nikon - D750 - 12bit 12bit compressed (Lossless) (3:2).NEF",
        sha256: "baae8dfc05a81a4a4034831a49ed99d129e797858ad876d31173a46d33b7d3ea",
        kind: "12-bit lossless, its black level quartered",
        size: (6032, 4032),
        pattern: [0, 1, 1, 2],
        white: 4095,
        black: 150.0,
        mosaic_fnv1a64: 0x8591_25d7_4dda_641a,
    },
    Sample {
        name: "nikon-z6-3583.NEF",
        source: "https://raw.pixls.us/getfile.php/3583/nice/Nikon - Z 6 - 12bit 12bit uncompressed (3:2).NEF",
        sha256: "13c1ec5c2d020b3038d9cb660bc0e0b5a52cb9fe12561dec9ba0e9919e9cbee2",
        kind: "12-bit uncompressed: packed, each row padded to sixteen bytes",
        size: (6064, 4040),
        pattern: [0, 1, 1, 2],
        white: 4095,
        black: 252.0,
        mosaic_fnv1a64: 0x7e34_9d27_49e1_2274,
    },
    Sample {
        name: "nikon-d700-2256.NEF",
        source: "https://raw.pixls.us/getfile.php/2256/nice/Nikon - D700 - 12bit 12bit uncompressed (3:2).NEF",
        sha256: "0831d8103a2f2275e479095a75a1217b49e1d415ced439f43c331eb3927f2675",
        kind: "12-bit uncompressed, packed in strips, a left margin of two",
        size: (4284, 2844),
        pattern: [0, 1, 1, 2],
        white: 4095,
        black: 0.0,
        mosaic_fnv1a64: 0x7a62_4c35_419d_8a73,
    },
    Sample {
        name: "nikon-d200-824.nef",
        source: "https://raw.pixls.us/getfile.php/824/nice/Nikon - D200 - 12bit 12bit uncompressed (3:2).nef",
        sha256: "d468895b0b30a60d05a7f6468d69f2f15830dd49b2d82698b34245072a22e747",
        kind: "12-bit uncompressed, packed, an odd margin moved on",
        size: (3899, 2616),
        pattern: [1, 0, 2, 1],
        white: 4095,
        black: 0.0,
        mosaic_fnv1a64: 0x8437_a024_e3e6_3568,
    },
    Sample {
        name: "nikon-d100-2996.NEF",
        source: "https://raw.pixls.us/getfile.php/2996/nice/Nikon - D100 - 12bit 12bit compressed (Uncompressed) (3:2).NEF",
        sha256: "1889abfd1ed64048c90b0c3384e1e0be9bbb021692249427e90848d5d1e9c8f0",
        kind: "the D100's packing: a byte of nothing after every ten photosites",
        size: (3037, 2024),
        pattern: [1, 0, 2, 1],
        white: 4095,
        black: 0.0,
        mosaic_fnv1a64: 0x5084_a8fe_b923_0223,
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
        eprintln!("RAW_MOSAIC_SAMPLES is not set: the public NEF samples were not read");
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
fn the_public_nef_samples_decode_as_libraw_decodes_them() {
    let Some(folder) = folder() else { return };
    for sample in &SAMPLES {
        let Some(path) = present(&folder, sample) else {
            continue;
        };
        let header = Nef.read(&path, false).unwrap();
        let readout = Nef.read(&path, true).unwrap();
        let name = format!("{} ({})", sample.name, sample.kind);
        assert_eq!((readout.width, readout.height), sample.size, "{name}");
        assert_eq!((header.width, header.height), sample.size, "{name}");
        assert_eq!(readout.pattern, Some(sample.pattern), "{name}");
        assert_eq!(header.pattern, Some(sample.pattern), "{name}");
        assert_eq!(readout.white_level, sample.white, "{name}");
        assert_eq!(readout.black_level, Some(sample.black), "{name}");
        // The maker notes give the black level without a pixel, where they
        // give one at all.
        if sample.black > 0.0 {
            assert_eq!(header.black_level, Some(sample.black), "{name}");
        }
        assert_eq!(readout.make, "Nikon", "{name}");
        let mosaic = readout.mosaic.as_deref().unwrap();
        assert_eq!(
            fnv1a64(mosaic),
            sample.mosaic_fnv1a64,
            "{name}: the mosaic is not LibRaw's"
        );
    }
}

/// A NEF with its coded data damaged reads as an error or as wrong pixels —
/// never as a crash.
#[test]
fn a_damaged_nef_is_an_error_and_not_a_crash() {
    let Some(folder) = folder() else { return };
    let Some(path) = present(&folder, &SAMPLES[0]) else {
        return;
    };
    let original = std::fs::read(&path).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let damaged = dir.path().join("damaged.NEF");
    let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
    for round in 0..3 {
        let mut bytes = original.clone();
        for _ in 0..64 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            // Into the raw image's coded data, which ends the file.
            let at = bytes.len() / 2 + (state as usize) % (bytes.len() / 2);
            bytes[at] ^= (state >> 32) as u8 | 1;
        }
        std::fs::write(&damaged, &bytes).unwrap();
        if let Err(error) = Nef.read(&damaged, true) {
            assert!(!error.to_string().is_empty(), "round {round}");
        }
    }
    // A file cut short anywhere is an error.
    std::fs::write(&damaged, &original[..original.len() / 2]).unwrap();
    assert!(Nef.read(&damaged, true).is_err());
}
