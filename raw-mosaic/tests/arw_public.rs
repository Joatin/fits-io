//! **Public ARW samples, decoded bit for bit as LibRaw 0.21.3 decodes them.**
//!
//! The files are not committed (16 to 50 MB each); they are raw.pixls.us
//! samples, CC0, fetched by hand into the folder `RAW_MOSAIC_SAMPLES` names
//! under the names below. What is committed is what LibRaw read from them,
//! once: the crop, the black level and an FNV-1a 64 hash of the cropped
//! mosaic as little-endian u16. Without the folder the test passes, saying
//! so.

use std::path::{Path, PathBuf};

use raw_mosaic::RawDecoder;
use raw_mosaic::arw::Arw;

struct Sample {
    /// The name it is saved under in the samples folder.
    name: &'static str,
    /// Where it comes from, and its sha-256 there.
    source: &'static str,
    sha256: &'static str,
    kind: &'static str,
    size: (usize, usize),
    pattern: [u8; 4],
    /// The readout's own range; LibRaw reports the A100's colour-table
    /// clipping level, 4075, instead.
    white: u32,
    black: f64,
    /// The sensor temperature LibRaw reads from the maker notes.
    temperature: Option<f64>,
    mosaic_fnv1a64: u64,
}

const SAMPLES: [Sample; 6] = [
    Sample {
        name: "sony-ilce-7m3-2414.ARW",
        source: "https://raw.pixls.us/getfile.php/2414/nice/Sony - ILCE-7M3 - 14bit 14bit compressed (3:2).ARW",
        sha256: "250784580ea527442c09004417bb0eead484f2bf3ee8f9121a776ac65bb50d0f",
        kind: "compressed (lossy), through the tone curve",
        size: (6024, 4024),
        pattern: [0, 1, 1, 2],
        white: 16383,
        black: 512.0,
        temperature: Some(28.0),
        mosaic_fnv1a64: 0xcd05_9857_e1e6_be3a,
    },
    Sample {
        name: "sony-ilce-7m3-2418.ARW",
        source: "https://raw.pixls.us/getfile.php/2418/nice/Sony - ILCE-7M3 - 14bit 14bit uncompressed (3:2).ARW",
        sha256: "ece80551abf64949dbe826985a80f1d9b265401ee4ea6b989e1829549616fdcd",
        kind: "uncompressed",
        size: (6024, 4024),
        pattern: [0, 1, 1, 2],
        white: 16383,
        black: 512.0,
        temperature: Some(25.0),
        mosaic_fnv1a64: 0x03d6_bfee_df78_2e73,
    },
    Sample {
        name: "sony-ilce-7m4-6929.ARW",
        source: "https://raw.pixls.us/getfile.php/6929/nice/Sony - ILCE-7M4 - 14bit (4:3).ARW",
        sha256: "851b43c2116c4139104a5036f83ac3b6a148789b2142214dd7192c13972b25b6",
        kind: "lossless, in tiles",
        size: (7028, 4688),
        pattern: [0, 1, 1, 2],
        white: 16383,
        black: 512.0,
        temperature: None,
        mosaic_fnv1a64: 0x6414_0337_539b_3c23,
    },
    Sample {
        name: "sony-nex-6-782.ARW",
        source: "https://raw.pixls.us/getfile.php/782/nice/Sony - NEX-6 - 12bit 12bit compressed (3:2).ARW",
        sha256: "bf4c6d21136aa4fd626212fe72b962b6404e3fca45cdc3b6afbed8e73fee2cf8",
        kind: "an older body, compressed, its black level only in the SR2 block",
        size: (4920, 3276),
        pattern: [0, 1, 1, 2],
        white: 16383,
        black: 512.0,
        temperature: None,
        mosaic_fnv1a64: 0xe4eb_9968_0384_0422,
    },
    Sample {
        name: "sony-dslr-a700-2521.ARW",
        source: "https://raw.pixls.us/getfile.php/2521/nice/Sony - DSLR-A700 - 8bit 8bit compressed (3:2).ARW",
        sha256: "3159e28892bf0771d01525cd4b6190f9c15bbb19fa2fab6d2515ced0594e8f40",
        kind: "an A-mount body's compressed ARW, its right columns cut",
        size: (4256, 2856),
        pattern: [0, 1, 1, 2],
        white: 16383,
        black: 512.0,
        temperature: None,
        mosaic_fnv1a64: 0x8d03_fc72_a439_dd25,
    },
    Sample {
        name: "sony-dslr-a100-2346.ARW",
        source: "https://raw.pixls.us/getfile.php/2346/nice/Sony - DSLR-A100 - compressed (3:2).ARW",
        sha256: "4df7981ac4baec9648b4f106751ea4b09a6e27bc70a15f8ef09bec051fec362d",
        kind: "the first ARW: Huffman-coded, column by column",
        size: (3881, 2607),
        pattern: [1, 0, 2, 1],
        white: 4095,
        black: 0.0,
        temperature: None,
        mosaic_fnv1a64: 0x2ee1_4ccd_b967_96ce,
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
        eprintln!("RAW_MOSAIC_SAMPLES is not set: the public ARW samples were not read");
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
fn the_public_arw_samples_decode_as_libraw_decodes_them() {
    let Some(folder) = folder() else { return };
    for sample in &SAMPLES {
        let Some(path) = present(&folder, sample) else {
            continue;
        };
        let header = Arw.read(&path, false).unwrap();
        let readout = Arw.read(&path, true).unwrap();
        let name = format!("{} ({})", sample.name, sample.kind);
        assert_eq!((readout.width, readout.height), sample.size, "{name}");
        assert_eq!((header.width, header.height), sample.size, "{name}");
        for read in [&header, &readout] {
            assert_eq!(read.pattern, Some(sample.pattern), "{name}");
            assert_eq!(read.white_level, sample.white, "{name}");
            assert_eq!(read.black_level, Some(sample.black), "{name}");
            assert_eq!(read.sensor_temp_c, sample.temperature, "{name}");
        }
        assert_eq!(readout.make, "Sony", "{name}");
        let mosaic = readout.mosaic.as_deref().unwrap();
        assert_eq!(
            fnv1a64(mosaic),
            sample.mosaic_fnv1a64,
            "{name}: the mosaic is not LibRaw's"
        );
    }
}

/// An ARW with its coded data damaged reads as an error or as wrong pixels
/// — never as a crash: the lossy blocks, the lossless tiles and the A100's
/// Huffman code.
#[test]
fn a_damaged_arw_is_an_error_and_not_a_crash() {
    let Some(folder) = folder() else { return };
    let dir = tempfile::tempdir().unwrap();
    let damaged = dir.path().join("damaged.ARW");
    let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
    for sample in [&SAMPLES[0], &SAMPLES[2], &SAMPLES[5]] {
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
            if let Err(error) = Arw.read(&damaged, true) {
                assert!(
                    !error.to_string().is_empty(),
                    "{} round {round}",
                    sample.name
                );
            }
        }
        // A file cut short anywhere in its image is an error.
        std::fs::write(&damaged, &original[..original.len() / 2]).unwrap();
        assert!(Arw.read(&damaged, true).is_err(), "{}", sample.name);
    }
}

/// The NEX-6 keeps its black level only in the scrambled SR2 block, and
/// LibRaw's default for its layout is the same 512: the block, unscrambled,
/// is what says so.
#[test]
fn the_sr2_block_unscrambles_to_its_black_levels() {
    let Some(folder) = folder() else { return };
    let Some(path) = present(&folder, &SAMPLES[3]) else {
        return;
    };
    let levels = raw_mosaic::arw::sr2_black_levels(&path).unwrap();
    assert_eq!(levels, vec![(0x7310, [512; 4])]);
}
