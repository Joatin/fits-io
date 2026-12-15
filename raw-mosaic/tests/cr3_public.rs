//! **Public CR3 samples, decoded bit for bit as LibRaw 0.21.3 decodes them.**
//!
//! The files are not committed (10 to 35 MB each); they are raw.pixls.us
//! samples, CC0, fetched by hand into the folder `RAW_MOSAIC_SAMPLES` names
//! under the names below. What is committed is what LibRaw read from them,
//! once: the crop, the black level and an FNV-1a 64 hash of the cropped
//! mosaic as little-endian u16 — and, where we differ from LibRaw on
//! purpose, what LibRaw read and how ours relates to it. Without the folder
//! the test passes, saying so.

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
    size: (usize, usize),
    model: &'static str,
    /// The black level, in the sensor's own units: LibRaw's, but where
    /// `libraw_black` says otherwise.
    black: f64,
    mosaic_fnv1a64: u64,
    /// Where LibRaw's crop is smaller — one column and one row short of
    /// the borders Canon states — its size and its hash, which is the hash
    /// of that much of ours.
    libraw_crop: Option<(usize, usize, u64)>,
    /// Where LibRaw's black level is not the camera's.
    libraw_black: Option<f64>,
}

// A row of the table, written out in its fields' order.
#[allow(clippy::too_many_arguments)]
const fn sample(
    name: &'static str,
    source: &'static str,
    sha256: &'static str,
    kind: &'static str,
    size: (usize, usize),
    model: &'static str,
    black: f64,
    mosaic_fnv1a64: u64,
) -> Sample {
    Sample {
        name,
        source,
        sha256,
        kind,
        size,
        model,
        black,
        mosaic_fnv1a64,
        libraw_crop: None,
        libraw_black: None,
    }
}

const SAMPLES: [Sample; 10] = [
    sample(
        "canon-eos-90d-4650.CR3",
        "https://raw.pixls.us/getfile.php/4650/nice/Canon - EOS 90D - 3:2.CR3",
        "c8c918b2d1a53e64d7d5009ebac89a920dbba5f766c2f396bb4ec95312b21034",
        "C-RAW: three wavelet levels, two tiles",
        (6984, 4660),
        "Canon EOS 90D",
        512.0,
        0x7c0b_2313_dd68_3fc5,
    ),
    sample(
        "canon-eos-90d-4649.CR3",
        "https://raw.pixls.us/getfile.php/4649/nice/Canon - EOS 90D - 3:2.CR3",
        "e47981d90142291a2bd7ba5a3dea51a25fff72ad3dad83dd2d2698f3ef5f59a8",
        "lossless",
        (6984, 4660),
        "Canon EOS 90D",
        512.0,
        0x4985_a212_c8cb_4f91,
    ),
    sample(
        "canon-eos-1dx3-4654.CR3",
        "https://raw.pixls.us/getfile.php/4654/nice/Canon - EOS-1D X Mark III - 3:2.CR3",
        "e5755d1414a2dd51fb0120b272058f00b0199861646070c00304d927eb119560",
        "a newer body's C-RAW: the tile's own step table",
        (5496, 3670),
        "Canon EOS-1D X Mark III",
        512.0,
        0xf903_e913_d821_ebe1,
    ),
    sample(
        "canon-eos-r7-5634.CR3",
        "https://raw.pixls.us/getfile.php/5634/nice/Canon - EOS R7 - 3:2.CR3",
        "10a18e3f01ca9cd93408496d3853388ef140830548bfeed4237e40f967eb9d5c",
        "a newer body's C-RAW, the 90D's sensor",
        (6984, 4660),
        "Canon EOS R7",
        512.0,
        0x0167_77c4_1e27_f8b3,
    ),
    sample(
        "canon-eos-r50-6646.CR3",
        "https://raw.pixls.us/getfile.php/6646/nice/Canon - EOS R50 - CRAW (3:2).CR3",
        "b79af9ffa184dd740e8af7a9f451f7150053d7e456b3435ca2e43bbbf5f65026",
        "a newer body's C-RAW, LibRaw's masks of the R10",
        (6000, 4000),
        "Canon EOS R50",
        512.0,
        0x4d77_c2e7_9924_f88b,
    ),
    sample(
        "canon-eos-r6-4662.CR3",
        "https://raw.pixls.us/getfile.php/4662/nice/Canon - EOS R6 - 3:2.CR3",
        "81fab349ae9080fd0172583b7fd5ea36806e95ffa434909d2ccc6527dde34ee6",
        "lossless, a readout size in LibRaw's table",
        (5496, 3670),
        "Canon EOS R6",
        512.0,
        0xdeb8_cbf9_b27e_303b,
    ),
    sample(
        "canon-eos-rp-4674.CR3",
        "https://raw.pixls.us/getfile.php/4674/nice/Canon - EOS RP - 3:2.CR3",
        "dcbd0f6f9929de2e2331b0fd10a9d01e7cfd04c5a5e4038456de1647d714cdf2",
        "lossless, two tiles",
        (6264, 4180),
        "Canon EOS RP",
        512.0,
        0xfe57_cf02_8ace_a9e8,
    ),
    sample(
        "canon-eos-r10-5907.CR3",
        "https://raw.pixls.us/getfile.php/5907/nice/Canon - EOS R10 - 3:2.CR3",
        "15d017f0770b3da17180077617ffe07b786a1ec2cb36297f81a82a27a54756db",
        "lossless, the black level from masks of its own",
        (6000, 4000),
        "Canon EOS R10",
        511.0,
        0x2644_8759_ecc7_48e6,
    ),
    Sample {
        libraw_crop: Some((5999, 3999, 0x8818_9b14_955c_1678)),
        ..sample(
            "canon-eos-r8-6585.CR3",
            "https://raw.pixls.us/getfile.php/6585/nice/Canon - EOS R8 - 3:2.CR3",
            "7d5c6dbb11ff7e6ee58715d90a20f5d801e8b103f4711ff6ea329ceafcef254c",
            "lossless, not in LibRaw's table: Canon's borders and ColorData",
            (6000, 4000),
            "Canon EOS R8",
            512.0,
            0x1bbb_3623_8785_431c,
        )
    },
    Sample {
        libraw_crop: Some((6959, 4639, 0x016b_75a0_0762_f5c4)),
        // LibRaw 0.21.3 reads ColorData by its length, which this body
        // shares with the R7 and lays out otherwise: 0, 58, 113, 145.
        libraw_black: Some(79.0),
        ..sample(
            "canon-eos-r6m3-8961.CR3",
            "https://raw.pixls.us/getfile.php/8961/nice/Canon - EOS R6 Mark III - RAW (3:2).CR3",
            "e491e4bb960961b5fa299361bf698310a80cbe7b15d30d8dad3bb21bc5457dab",
            "lossless, a body newer than LibRaw 0.21.3: the masked border's black",
            (6960, 4640),
            "Canon EOS R6 Mark III",
            511.5,
            0x34fc_038c_ca05_f741,
        )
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
fn the_public_samples_decode_as_libraw_decodes_them() {
    let Some(folder) = folder() else { return };
    for sample in &SAMPLES {
        let Some(path) = present(&folder, sample) else {
            continue;
        };
        let header = Cr3.read(&path, false).unwrap();
        let readout = Cr3.read(&path, true).unwrap();
        let name = format!("{} ({})", sample.name, sample.kind);
        for read in [&header, &readout] {
            assert_eq!((read.width, read.height), sample.size, "{name}");
            assert_eq!(read.pattern, Some([0, 1, 1, 2]), "{name}");
            assert_eq!(read.white_level, 16383, "{name}");
            assert_eq!(read.make, "Canon", "{name}");
            assert_eq!(read.model, sample.model, "{name}");
        }
        // The masked border's black needs the pixels; ColorData's does not.
        if header.black_level.is_some() {
            assert_eq!(header.black_level, readout.black_level, "{name}");
        }
        assert_eq!(readout.black_level, Some(sample.black), "{name}");
        assert_ne!(sample.libraw_black, Some(sample.black), "{name}");
        let mosaic = readout.mosaic.as_deref().unwrap();
        assert_eq!(
            fnv1a64(mosaic),
            sample.mosaic_fnv1a64,
            "{name}: the mosaic is not what it was"
        );
        if let Some((width, height, hash)) = sample.libraw_crop {
            let within: Vec<u16> = mosaic
                .chunks_exact(readout.width)
                .take(height)
                .flat_map(|row| row[..width].iter().copied())
                .collect();
            assert_eq!(
                fnv1a64(&within),
                hash,
                "{name}: LibRaw's part is not LibRaw's"
            );
        }
    }
}

/// A C-RAW file with its coded data damaged reads as an error or as wrong
/// pixels — never as a crash, here or in a decoding thread: an older body's
/// and a newer one's, whose step tables are coded too.
#[test]
fn a_damaged_c_raw_file_is_an_error_and_not_a_crash() {
    let Some(folder) = folder() else { return };
    let dir = tempfile::tempdir().unwrap();
    let damaged = dir.path().join("damaged.CR3");
    let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
    for sample in [&SAMPLES[0], &SAMPLES[3]] {
        let Some(path) = present(&folder, sample) else {
            continue;
        };
        let original = std::fs::read(&path).unwrap();
        // Past the container and the tile headers: into the coded data.
        let start = original.len() / 3;
        for round in 0..3 {
            let mut bytes = original.clone();
            for _ in 0..64 {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                let at = start + (state as usize) % (bytes.len() - start);
                bytes[at] ^= (state >> 32) as u8 | 1;
            }
            std::fs::write(&damaged, &bytes).unwrap();
            if let Err(error) = Cr3.read(&damaged, true) {
                assert!(
                    !error.to_string().contains("panicked"),
                    "{} round {round}: {error}",
                    sample.name
                );
            }
        }
    }
}
