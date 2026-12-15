//! **A small TIFF reader**: one block of bytes, its byte order, and its IFDs'
//! entries read on demand.
//!
//! Raw formats are TIFF underneath or carry TIFF inside — a CR3's `CMT1`–`CMT4`
//! blocks, Canon's maker notes, every CR2, NEF, ARW and DNG — so this is shared
//! by every decoder. It reads what a decoder asks for and nothing else: no
//! image data, no tag names, no interpretation.

use crate::Result;

/// The value types TIFF defines, as far as a decoder reads them.
const BYTE: u16 = 1;
const ASCII: u16 = 2;
const SHORT: u16 = 3;
const LONG: u16 = 4;
const RATIONAL: u16 = 5;
const SBYTE: u16 = 6;
const UNDEFINED: u16 = 7;
const SSHORT: u16 = 8;
const SLONG: u16 = 9;
const SRATIONAL: u16 = 10;
const FLOAT: u16 = 11;
const DOUBLE: u16 = 12;

/// A TIFF block: the bytes every offset in it counts from, and their order.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Tiff<'a> {
    data: &'a [u8],
    big_endian: bool,
}

impl<'a> Tiff<'a> {
    /// A block that starts with its own header: `II*\0` or `MM\0*`, then the
    /// first IFD's offset.
    pub(crate) fn new(data: &'a [u8]) -> Result<Self> {
        let big_endian = match data.get(..4) {
            Some(b"II*\0") => false,
            Some(b"MM\0*") => true,
            _ => return Err("not a TIFF block: no II*/MM* header".into()),
        };
        Ok(Self { data, big_endian })
    }

    /// A block with no header of its own, in a byte order the caller knows:
    /// Canon's maker notes inside a CR2's EXIF are one.
    #[allow(dead_code)]
    pub(crate) fn with_order(data: &'a [u8], big_endian: bool) -> Self {
        Self { data, big_endian }
    }

    /// The first IFD, where the header points.
    pub(crate) fn first_ifd(&self) -> Result<Ifd<'a>> {
        let offset = self.u32_at(4).ok_or("a TIFF header cut short")?;
        self.ifd(offset as usize)
    }

    /// The IFD at `offset` from the block's start.
    pub(crate) fn ifd(&self, offset: usize) -> Result<Ifd<'a>> {
        let count = self
            .u16_at(offset)
            .ok_or("an IFD that starts past the end of its block")? as usize;
        let table = offset + 2;
        if table + count * 12 > self.data.len() {
            return Err("an IFD whose entries run past the end of its block".into());
        }
        let entries = (0..count)
            .map(|index| {
                let at = table + index * 12;
                Entry {
                    tag: self.u16_at(at).unwrap_or_default(),
                    kind: self.u16_at(at + 2).unwrap_or_default(),
                    count: self.u32_at(at + 4).unwrap_or_default(),
                    field: at + 8,
                }
            })
            .collect();
        let next = self.u32_at(table + count * 12).unwrap_or(0);
        Ok(Ifd {
            tiff: *self,
            entries,
            next: next as usize,
        })
    }

    pub(crate) fn u16_at(&self, at: usize) -> Option<u16> {
        let bytes: [u8; 2] = self.data.get(at..at + 2)?.try_into().ok()?;
        Some(if self.big_endian {
            u16::from_be_bytes(bytes)
        } else {
            u16::from_le_bytes(bytes)
        })
    }

    pub(crate) fn u32_at(&self, at: usize) -> Option<u32> {
        let bytes: [u8; 4] = self.data.get(at..at + 4)?.try_into().ok()?;
        Some(if self.big_endian {
            u32::from_be_bytes(bytes)
        } else {
            u32::from_le_bytes(bytes)
        })
    }
}

/// One IFD entry: where its value sits is worked out when it is read.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Entry {
    pub(crate) tag: u16,
    pub(crate) kind: u16,
    pub(crate) count: u32,
    /// Where the entry's four value-or-offset bytes are.
    field: usize,
}

impl Entry {
    fn width(&self) -> Option<usize> {
        Some(match self.kind {
            BYTE | ASCII | SBYTE | UNDEFINED => 1,
            SHORT | SSHORT => 2,
            LONG | SLONG | FLOAT => 4,
            RATIONAL | SRATIONAL | DOUBLE => 8,
            _ => return None,
        })
    }
}

/// An IFD's entries, in the order the file lists them.
#[derive(Debug, Clone)]
pub(crate) struct Ifd<'a> {
    tiff: Tiff<'a>,
    entries: Vec<Entry>,
    /// The next IFD's offset, zero for none.
    #[allow(dead_code)]
    pub(crate) next: usize,
}

impl<'a> Ifd<'a> {
    pub(crate) fn entry(&self, tag: u16) -> Option<Entry> {
        self.entries.iter().find(|entry| entry.tag == tag).copied()
    }

    /// The block this IFD is read from.
    #[allow(dead_code)]
    pub(crate) fn tiff(&self) -> Tiff<'a> {
        self.tiff
    }

    /// An entry's value bytes, in the file's byte order: inline when four
    /// bytes hold them, else wherever the entry points.
    pub(crate) fn bytes(&self, entry: &Entry) -> Option<&'a [u8]> {
        let length = entry.width()?.checked_mul(entry.count as usize)?;
        let start = if length <= 4 {
            entry.field
        } else {
            self.tiff.u32_at(entry.field)? as usize
        };
        self.tiff.data.get(start..start.checked_add(length)?)
    }

    /// The IFD a pointer tag (EXIF's `0x8769`) points at.
    pub(crate) fn pointed(&self, tag: u16) -> Option<Ifd<'a>> {
        let offset = usize::try_from(self.integer(tag)?).ok()?;
        self.tiff.ifd(offset).ok()
    }

    /// The IFD that is a tag's value itself, where it starts in the block:
    /// a maker note whose offsets count from the block's start, as Canon's
    /// do in a CR2.
    pub(crate) fn embedded(&self, tag: u16) -> Option<Ifd<'a>> {
        let entry = self.entry(tag)?;
        let length = entry.width()? * entry.count as usize;
        let start = if length <= 4 {
            entry.field
        } else {
            self.tiff.u32_at(entry.field)? as usize
        };
        self.tiff.ifd(start).ok()
    }

    /// A text value, cut at its first NUL and trimmed.
    pub(crate) fn ascii(&self, tag: u16) -> Option<String> {
        let entry = self.entry(tag)?;
        if !matches!(entry.kind, ASCII | BYTE | UNDEFINED) {
            return None;
        }
        let bytes = self.bytes(&entry)?;
        let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
        let text = String::from_utf8_lossy(&bytes[..end]).trim().to_string();
        (!text.is_empty()).then_some(text)
    }

    /// Whole numbers, of any integer type, widened.
    pub(crate) fn integers(&self, tag: u16) -> Option<Vec<i64>> {
        let entry = self.entry(tag)?;
        let bytes = self.bytes(&entry)?;
        let tiff = Tiff::with_order(bytes, self.tiff.big_endian);
        let count = entry.count as usize;
        Some(match entry.kind {
            BYTE | UNDEFINED => bytes.iter().map(|b| i64::from(*b)).collect(),
            SBYTE => bytes.iter().map(|b| i64::from(*b as i8)).collect(),
            SHORT => (0..count)
                .filter_map(|i| tiff.u16_at(i * 2).map(i64::from))
                .collect(),
            SSHORT => (0..count)
                .filter_map(|i| tiff.u16_at(i * 2).map(|v| i64::from(v as i16)))
                .collect(),
            LONG => (0..count)
                .filter_map(|i| tiff.u32_at(i * 4).map(i64::from))
                .collect(),
            SLONG => (0..count)
                .filter_map(|i| tiff.u32_at(i * 4).map(|v| i64::from(v as i32)))
                .collect(),
            _ => return None,
        })
    }

    /// The first whole number of an entry.
    pub(crate) fn integer(&self, tag: u16) -> Option<i64> {
        self.integers(tag)?.first().copied()
    }

    /// Every value of a numeric entry as a real number, whatever its type: a
    /// DNG's levels come as whole numbers, rationals or floats. A rational
    /// with a zero denominator reads as zero.
    pub(crate) fn reals(&self, tag: u16) -> Option<Vec<f64>> {
        let entry = self.entry(tag)?;
        let bytes = self.bytes(&entry)?;
        let tiff = Tiff::with_order(bytes, self.tiff.big_endian);
        let count = entry.count as usize;
        let ratio = |numerator: f64, denominator: f64| {
            if denominator == 0.0 {
                0.0
            } else {
                numerator / denominator
            }
        };
        Some(match entry.kind {
            RATIONAL => (0..count)
                .filter_map(|i| {
                    let (n, d) = (tiff.u32_at(i * 8)?, tiff.u32_at(i * 8 + 4)?);
                    Some(ratio(f64::from(n), f64::from(d)))
                })
                .collect(),
            SRATIONAL => (0..count)
                .filter_map(|i| {
                    let (n, d) = (tiff.u32_at(i * 8)?, tiff.u32_at(i * 8 + 4)?);
                    Some(ratio(f64::from(n as i32), f64::from(d as i32)))
                })
                .collect(),
            FLOAT => (0..count)
                .filter_map(|i| {
                    tiff.u32_at(i * 4)
                        .map(|bits| f64::from(f32::from_bits(bits)))
                })
                .collect(),
            DOUBLE => (0..count)
                .filter_map(|i| {
                    let high = u64::from(tiff.u32_at(i * 8)?);
                    let low = u64::from(tiff.u32_at(i * 8 + 4)?);
                    let bits = if self.tiff.big_endian {
                        high << 32 | low
                    } else {
                        low << 32 | high
                    };
                    Some(f64::from_bits(bits))
                })
                .collect(),
            _ => self
                .integers(tag)?
                .into_iter()
                .map(|value| value as f64)
                .collect(),
        })
    }

    /// The first value of a rational entry, as a number; `None` for a zero
    /// denominator.
    pub(crate) fn rational(&self, tag: u16) -> Option<f64> {
        let entry = self.entry(tag)?;
        let bytes = self.bytes(&entry)?;
        let tiff = Tiff::with_order(bytes, self.tiff.big_endian);
        let (numerator, denominator) = (tiff.u32_at(0)?, tiff.u32_at(4)?);
        if denominator == 0 {
            return None;
        }
        Some(match entry.kind {
            RATIONAL => f64::from(numerator) / f64::from(denominator),
            SRATIONAL => f64::from(numerator as i32) / f64::from(denominator as i32),
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A little-endian block with one IFD of four entries: a short, an inline
    /// ASCII, an ASCII stored elsewhere, and a rational.
    fn block() -> Vec<u8> {
        let mut data = b"II*\0".to_vec();
        data.extend_from_slice(&8u32.to_le_bytes());
        data.extend_from_slice(&4u16.to_le_bytes());
        let entry = |data: &mut Vec<u8>, tag: u16, kind: u16, count: u32, field: [u8; 4]| {
            data.extend_from_slice(&tag.to_le_bytes());
            data.extend_from_slice(&kind.to_le_bytes());
            data.extend_from_slice(&count.to_le_bytes());
            data.extend_from_slice(&field);
        };
        let far = 8 + 2 + 4 * 12 + 4;
        entry(&mut data, 0x0100, SHORT, 1, [0x40, 0x1f, 0, 0]);
        entry(&mut data, 0x010f, ASCII, 4, *b"Abc\0");
        entry(&mut data, 0x0110, ASCII, 14, (far as u32).to_le_bytes());
        entry(
            &mut data,
            0x829a,
            RATIONAL,
            1,
            (far as u32 + 14).to_le_bytes(),
        );
        data.extend_from_slice(&0u32.to_le_bytes());
        data.extend_from_slice(b"Canon EOS 90D\0");
        data.extend_from_slice(&1u32.to_le_bytes());
        data.extend_from_slice(&125u32.to_le_bytes());
        data
    }

    #[test]
    fn entries_read_inline_and_through_their_offset() {
        let data = block();
        let ifd = Tiff::new(&data).unwrap().first_ifd().unwrap();
        assert_eq!(ifd.integer(0x0100), Some(8000));
        assert_eq!(ifd.ascii(0x010f).as_deref(), Some("Abc"));
        assert_eq!(ifd.ascii(0x0110).as_deref(), Some("Canon EOS 90D"));
        assert_eq!(ifd.rational(0x829a), Some(1.0 / 125.0));
        assert_eq!(ifd.integer(0x9999), None);
    }

    #[test]
    fn a_block_cut_short_is_an_error_and_not_a_panic() {
        let data = block();
        for end in 0..data.len() {
            let Ok(tiff) = Tiff::new(&data[..end]) else {
                continue;
            };
            if let Ok(ifd) = tiff.first_ifd() {
                let _ = ifd.ascii(0x0110);
                let _ = ifd.rational(0x829a);
            }
        }
        assert!(Tiff::new(b"PK\x03\x04").is_err());
    }
}
