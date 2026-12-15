//! **The CR3 container**: ISO base media boxes, as an MP4 holds them, with
//! Canon's own inside.
//!
//! What a decoder needs from it: the four TIFF blocks in Canon's `uuid` box
//! (`CMT1` the main IFD, `CMT2` EXIF, `CMT3` the maker notes, `CMT4` GPS) and,
//! for each track, the `CMP1` header of a raw image and where its one sample
//! lies in the file. The layout is the one lclevy's `canon_cr3` notes
//! describe: `moov/uuid(Canon)/CMTn`, and
//! `moov/trak/mdia/minf/stbl/{stsd/CRAW/CMP1, stsz, co64}`.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

use crate::Result;

use super::crx::Cmp1;

/// Canon's `uuid` under `moov`, which holds the metadata blocks.
const CANON_UUID: [u8; 16] = [
    0x85, 0xc0, 0xb6, 0x87, 0x82, 0x0f, 0x11, 0xe0, 0x81, 0x11, 0xf4, 0xce, 0x46, 0x2b, 0x6a, 0x48,
];

/// The largest `moov` read whole: a camera's is tens of kilobytes; anything
/// near this is not a CR3.
const LARGEST_MOOV: u64 = 64 << 20;

/// One track: a raw image's header, when it is one, and its first sample.
#[derive(Debug, Clone, Default)]
pub(crate) struct Track {
    pub(crate) cmp1: Option<Cmp1>,
    /// The sensor's light-sensitive area from `CDI1`'s `IAD1`: left, top,
    /// right, bottom, inclusive.
    pub(crate) active_area: Option<[u16; 4]>,
    pub(crate) sample_offset: Option<u64>,
    pub(crate) sample_size: Option<u64>,
    /// A `CTMD` track: timed metadata, records of maker-note tags.
    pub(crate) metadata: bool,
}

/// What the container holds that a decoder reads.
#[derive(Debug, Clone, Default)]
pub(crate) struct Container {
    /// `CMT1`–`CMT4`, as found.
    pub(crate) cmt: [Option<Vec<u8>>; 4],
    pub(crate) tracks: Vec<Track>,
}

impl Container {
    /// The timed-metadata track, `CTMD`.
    pub(crate) fn metadata_track(&self) -> Option<&Track> {
        self.tracks.iter().find(|track| track.metadata)
    }

    /// The full-size raw track: of the tracks with a raw header, the one with
    /// the most bits (width × height × bits per sample), the first of equals.
    pub(crate) fn raw_track(&self) -> Option<&Track> {
        let mut best: Option<&Track> = None;
        for track in &self.tracks {
            let Some(cmp1) = &track.cmp1 else { continue };
            let better = best
                .and_then(|best| best.cmp1.as_ref())
                .is_none_or(|current| cmp1.bit_count() > current.bit_count());
            if better {
                best = Some(track);
            }
        }
        best
    }
}

/// A box's header: its type and where its content lies.
struct BoxHeader {
    kind: [u8; 4],
    content_start: u64,
    end: u64,
}

/// Read the box header at `at`, inside a parent ending at `end`.
fn header_at(
    read: &mut impl FnMut(u64, usize) -> Result<Vec<u8>>,
    at: u64,
    end: u64,
) -> Result<Option<BoxHeader>> {
    if at + 8 > end {
        return Ok(None);
    }
    let head = read(at, 8)?;
    let size = u64::from(u32::from_be_bytes(head[..4].try_into()?));
    let kind: [u8; 4] = head[4..8].try_into()?;
    let (size, header) = match size {
        0 => (end - at, 8),
        1 => {
            let wide = read(at + 8, 8)?;
            (u64::from_be_bytes(wide[..].try_into()?), 16)
        }
        size => (size, 8),
    };
    if size < header || at + size > end {
        return Err(format!(
            "a box ({}) that runs past its parent",
            String::from_utf8_lossy(&kind)
        )
        .into());
    }
    Ok(Some(BoxHeader {
        kind,
        content_start: at + header,
        end: at + size,
    }))
}

/// Read the container: the top level from the file, then `moov` whole.
pub(crate) fn read(file: &mut File) -> Result<Container> {
    let length = file.seek(SeekFrom::End(0))?;
    let mut read_file = |at: u64, length: usize| -> Result<Vec<u8>> {
        file.seek(SeekFrom::Start(at))?;
        let mut bytes = vec![0; length];
        file.read_exact(&mut bytes)?;
        Ok(bytes)
    };

    let mut at = 0;
    let mut first = true;
    while let Some(header) = header_at(&mut read_file, at, length)? {
        if first {
            if &header.kind != b"ftyp" {
                return Err("not a CR3: the file does not start with an ftyp box".into());
            }
            let brand = read_file(header.content_start, 4)?;
            if brand != b"crx " {
                return Err("not a CR3: an ISO media file of another brand".into());
            }
            first = false;
        }
        if &header.kind == b"moov" {
            let size = header.end - header.content_start;
            if size > LARGEST_MOOV {
                return Err("a moov box too large for a CR3".into());
            }
            let moov = read_file(header.content_start, size as usize)?;
            return parse_moov(&moov);
        }
        at = header.end;
    }
    Err("not a CR3: no moov box".into())
}

/// The boxes inside `data[start..end]`, as (type, content start, end).
fn children(data: &[u8], start: usize, end: usize) -> Result<Vec<([u8; 4], usize, usize)>> {
    let mut read = |at: u64, length: usize| -> Result<Vec<u8>> {
        data.get(at as usize..at as usize + length)
            .map(<[u8]>::to_vec)
            .ok_or_else(|| "a box cut short".into())
    };
    let mut boxes = Vec::new();
    let mut at = start as u64;
    while let Some(header) = header_at(&mut read, at, end as u64)? {
        boxes.push((
            header.kind,
            header.content_start as usize,
            header.end as usize,
        ));
        at = header.end;
    }
    Ok(boxes)
}

fn child(boxes: &[([u8; 4], usize, usize)], kind: &[u8; 4]) -> Option<(usize, usize)> {
    boxes
        .iter()
        .find(|(found, _, _)| found == kind)
        .map(|(_, start, end)| (*start, *end))
}

fn be32(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

fn parse_moov(moov: &[u8]) -> Result<Container> {
    let mut container = Container::default();
    for (kind, start, end) in children(moov, 0, moov.len())? {
        match &kind {
            b"uuid" if moov.get(start..start + 16) == Some(&CANON_UUID[..]) => {
                for (kind, start, end) in children(moov, start + 16, end)? {
                    let slot = match &kind {
                        b"CMT1" => 0,
                        b"CMT2" => 1,
                        b"CMT3" => 2,
                        b"CMT4" => 3,
                        _ => continue,
                    };
                    container.cmt[slot] = Some(moov[start..end].to_vec());
                }
            }
            b"trak" => container.tracks.push(parse_track(moov, start, end)?),
            _ => {}
        }
    }
    Ok(container)
}

fn parse_track(moov: &[u8], start: usize, end: usize) -> Result<Track> {
    let mut track = Track::default();
    let stbl = (|| -> Result<Option<(usize, usize)>> {
        let Some((start, end)) = child(&children(moov, start, end)?, b"mdia") else {
            return Ok(None);
        };
        let Some((start, end)) = child(&children(moov, start, end)?, b"minf") else {
            return Ok(None);
        };
        Ok(child(&children(moov, start, end)?, b"stbl"))
    })()?;
    let Some((start, end)) = stbl else {
        return Ok(track);
    };
    let boxes = children(moov, start, end)?;

    // stsd: version and flags, an entry count, then sample entries. A raw
    // image's entry is `CRAW`: 82 bytes of its own, then boxes, `CMP1` among
    // them.
    if let Some((start, end)) = child(&boxes, b"stsd") {
        for (kind, entry_start, entry_end) in children(moov, start + 8, end)? {
            if &kind == b"CTMD" {
                track.metadata = true;
            }
            if &kind != b"CRAW" {
                continue;
            }
            let entries = children(moov, entry_start + 82, entry_end)?;
            if let Some((start, end)) = child(&entries, b"CMP1") {
                track.cmp1 = Some(Cmp1::parse(&moov[start..end])?);
            }
            if let Some((start, end)) = child(&entries, b"CDI1") {
                track.active_area = active_area(&moov[start..end]);
            }
        }
    }
    // stsz: version and flags, a size for every sample (or 0), the count,
    // then each size when they differ. Only the first sample is read: a
    // still photograph has one.
    if let Some((start, _)) = child(&boxes, b"stsz") {
        let fixed = be32(moov, start + 4).ok_or("an stsz box cut short")?;
        let size = if fixed != 0 {
            fixed
        } else {
            be32(moov, start + 12).ok_or("an stsz box cut short")?
        };
        track.sample_size = Some(u64::from(size));
    }
    // co64: version and flags, a count, then 64-bit chunk offsets.
    if let Some((start, _)) = child(&boxes, b"co64") {
        let high = be32(moov, start + 8).ok_or("a co64 box cut short")?;
        let low = be32(moov, start + 12).ok_or("a co64 box cut short")?;
        track.sample_offset = Some(u64::from(high) << 32 | u64::from(low));
    }
    Ok(track)
}

/// `CDI1`'s image area description, `IAD1`, in the layout that lists six
/// areas: the active one is the sixth, four big-endian words.
fn active_area(cdi1: &[u8]) -> Option<[u16; 4]> {
    let size = u64::from_be_bytes(cdi1.get(..8)?.try_into().ok()?);
    if cdi1.get(8..12)? != b"IAD1" || size != 0x38 {
        return None;
    }
    let at = 12 + 5 * 8;
    let word = |i: usize| -> Option<u16> {
        Some(u16::from_be_bytes(
            cdi1.get(at + 2 * i..at + 2 * i + 2)?.try_into().ok()?,
        ))
    };
    Some([word(0)?, word(1)?, word(2)?, word(3)?])
}
