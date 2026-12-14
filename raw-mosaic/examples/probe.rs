//! Read a raw file through raw-mosaic's own decoder and print what came out,
//! with an FNV-1a 64 hash of the mosaic to compare with LibRaw's.
//!
//! `cargo run --release -p raw-mosaic --example probe -- FILE [--pixels]`

use std::path::PathBuf;
use std::time::Instant;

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

fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut args = std::env::args().skip(1);
    let path = PathBuf::from(args.next().ok_or("give a file")?);
    let pixels = args.any(|arg| arg == "--pixels");
    let start = Instant::now();
    let mut readout = Cr3.read(&path, pixels)?;
    let elapsed = start.elapsed();
    let mosaic = readout.mosaic.take();
    println!("{readout:#?}");
    if let Some(mosaic) = mosaic {
        println!("mosaic_fnv1a64 = \"{:016x}\"", fnv1a64(&mosaic));
        println!("first values: {:?}", &mosaic[..8]);
        let (min, max) = mosaic
            .iter()
            .fold((u16::MAX, 0), |(lo, hi), v| (lo.min(*v), hi.max(*v)));
        println!("min {min} max {max}");
        let mut sorted = mosaic.clone();
        sorted.sort_unstable();
        let darkest = sorted[sorted.len() / 10_000];
        println!(
            "darkest 0.01 %: {darkest} (16-bit {})",
            u32::from(darkest) * 4
        );
    }
    println!("read in {elapsed:?}");
    Ok(())
}
