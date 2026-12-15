//! Read a raw file through raw-mosaic's own decoder and print what came out,
//! with an FNV-1a 64 hash of the mosaic to compare with LibRaw's.
//!
//! `cargo run --release -p raw-mosaic --example probe -- FILE [--pixels] [--within W H]`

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
    let rest: Vec<String> = args.collect();
    let pixels = rest.iter().any(|arg| arg == "--pixels");
    let pgm = rest
        .iter()
        .position(|arg| arg == "--pgm")
        .and_then(|at| rest.get(at + 1))
        .map(PathBuf::from);
    let start = Instant::now();
    let cr2 = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("cr2"));
    if cr2 && rest.iter().any(|arg| arg == "--whole") {
        let (width, height, whole) = raw_mosaic::cr2::whole_readout(&path)?;
        println!(
            "whole {width}x{height} full_fnv1a64 = \"{:016x}\"",
            fnv1a64(&whole)
        );
        // Each 2x2 position's mean, and how alike neighbouring positions are.
        let mut sums = [0f64; 4];
        let mut diffs = [0f64; 2];
        let mut n = 0f64;
        for y in ((height / 4) & !1..3 * height / 4).step_by(2) {
            for x in ((width / 4) & !1..3 * width / 4).step_by(2) {
                let v = |dy: usize, dx: usize| f64::from(whole[(y + dy) * width + x + dx]);
                for (i, (dy, dx)) in [(0, 0), (0, 1), (1, 0), (1, 1)].into_iter().enumerate() {
                    sums[i] += v(dy, dx);
                }
                diffs[0] += (v(0, 0) - v(1, 1)).abs();
                diffs[1] += (v(0, 1) - v(1, 0)).abs();
                n += 1.0;
            }
        }
        println!(
            "position means {:?}; |(0,0)-(1,1)| {:.1}  |(0,1)-(1,0)| {:.1}",
            sums.map(|s| (s / n).round()),
            diffs[0] / n,
            diffs[1] / n
        );
    }
    let nef = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("nef"));
    let arw = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("arw"));
    let dng = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("dng"));
    let mut readout = if dng {
        raw_mosaic::dng::Dng.read(&path, pixels)?
    } else if arw {
        raw_mosaic::arw::Arw.read(&path, pixels)?
    } else if cr2 {
        raw_mosaic::cr2::Cr2.read(&path, pixels)?
    } else if nef {
        raw_mosaic::nef::Nef.read(&path, pixels)?
    } else {
        Cr3.read(&path, pixels)?
    };
    let elapsed = start.elapsed();
    let mosaic = readout.mosaic.take();
    println!("{readout:#?}");
    if let Some(mosaic) = mosaic {
        println!("mosaic_fnv1a64 = \"{:016x}\"", fnv1a64(&mosaic));
        // `--within W H`: the hash of the top-left W × H only, to hold a
        // crop against a smaller one of LibRaw's.
        if let Some(at) = rest.iter().position(|arg| arg == "--within") {
            let size = |i: usize| rest.get(at + i).and_then(|v| v.parse::<usize>().ok());
            if let (Some(w), Some(h)) = (size(1), size(2)) {
                let inner: Vec<u16> = (0..h)
                    .flat_map(|row| mosaic[row * readout.width..row * readout.width + w].to_vec())
                    .collect();
                println!(
                    "within {w}x{h} mosaic_fnv1a64 = \"{:016x}\"",
                    fnv1a64(&inner)
                );
            }
        }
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
        if let Some(pgm) = pgm {
            // One green of each 2x2 tile, a square-root stretch, as 8-bit PGM:
            // the whole frame at half size, then a full-size crop where the
            // two tiles of a 90D meet.
            let (width, height) = (readout.width, readout.height);
            let black = readout.black_level.unwrap_or(0.0);
            let white = f64::from(readout.white_level);
            let tone = |v: u16| {
                let x = ((f64::from(v) - black) / (white - black)).clamp(0.0, 1.0);
                (x.sqrt() * 255.0) as u8
            };
            let mut out = format!("P5 {} {} 255\n", width / 2, height / 2).into_bytes();
            for y in 0..height / 2 {
                for x in 0..width / 2 {
                    out.push(tone(mosaic[(2 * y) * width + 2 * x + 1]));
                }
            }
            std::fs::write(&pgm, out)?;
            let seam = 3564 - 144;
            let (x0, y0, w, h) = (seam - 200, height / 2 - 200, 400, 400);
            let mut crop = format!("P5 {w} {h} 255\n").into_bytes();
            for y in y0..y0 + h {
                for x in x0..x0 + w {
                    crop.push(tone(mosaic[y * width + x]));
                }
            }
            std::fs::write(pgm.with_extension("seam.pgm"), crop)?;
        }
    }
    println!("read in {elapsed:?}");
    Ok(())
}
