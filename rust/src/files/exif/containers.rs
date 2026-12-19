//! Locate a bounded TIFF block without decoding image data. In particular,
//! HEIF and AVIF may describe their EXIF item in multiple file extents.
use super::{Snapshot, tiff};
use crate::decode::Container;
use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Cursor, Read, Seek, SeekFrom};

const MAX_EXIF: u64 = 4 << 20;
const MAX_META: u64 = 16 << 20;
const MAX_BOXES: usize = 8192;

pub(super) fn read(input: &mut (impl Read + Seek), len: u64) -> Option<Snapshot> {
    let mut header = [0; 512];
    let probe = &mut header[..len.min(512) as usize];
    input.read_exact(probe).ok()?;
    match Container::detect(probe) {
        Container::Tiff => tiff::read(input),
        Container::Jpeg => {
            input.seek(SeekFrom::Start(2)).ok()?;
            jpeg(BufReader::new(input.take((1 << 20) - 2)))
        }
        Container::Png => chunks(input, len, false),
        Container::WebP => {
            let size = u32::from_le_bytes(probe[4..8].try_into().ok()?);
            chunks(input, len.min(u64::from(size) + 8), true)
        }
        Container::Jxl if !probe.starts_with(b"\xff\x0a") => {
            let mut pos = 12;
            let mut remaining = MAX_EXIF;
            for _ in 0..MAX_BOXES {
                let (kind, start, size) = next_box(input, &mut pos, len)?;
                if &kind == b"Exif" && (8..=remaining).contains(&size) {
                    remaining -= size;
                    if let Some(tags) = from_item(&bytes(input, start, size, MAX_EXIF)?) {
                        return Some(tags);
                    }
                }
            }
            None
        }
        Container::Avif | Container::Heif => {
            let (start, size) = find_box(input, 0, len, b"meta")?;
            let meta = bytes(input, start, size, MAX_META)?;
            heif(input, len, &meta)
        }
        _ => None,
    }
}

fn bytes(input: &mut (impl Read + Seek), pos: u64, size: u64, limit: u64) -> Option<Vec<u8>> {
    if size > limit {
        return None;
    }
    input.seek(SeekFrom::Start(pos)).ok()?;
    let mut buf = vec![0; size as usize];
    input.read_exact(&mut buf).ok()?;
    Some(buf)
}

fn from_item(payload: &[u8]) -> Option<Snapshot> {
    // TIFF at the start, Exif\0\0, an offset relative to the item or
    // following the offset field, or a FullBox followed by the offset.
    let offset = |at: usize| -> Option<usize> {
        let n = u32::from_be_bytes(payload.get(at..at + 4)?.try_into().ok()?);
        Some(n as usize)
    };
    let first = offset(0)?;
    let mut starts = [0, first, first.checked_add(4)?, offset(4)?.checked_add(8)?];
    if payload.starts_with(b"Exif\0\0") {
        starts[0] = 6;
    }
    for start in starts {
        if let Some(data) = payload.get(start..)
            && let Some(magic) = data.get(..4)
            && matches!(magic, b"II*\0" | b"MM\0*")
        {
            return tiff::read(&mut Cursor::new(data)).filter(|tags| *tags != Snapshot::default());
        }
    }
    None
}

// Stop at the first APP1 Exif segment or the start of the compressed scan.
// The 1 MiB probe limit is independent of the buffer, which holds one segment.
fn jpeg(mut input: impl BufRead) -> Option<Snapshot> {
    let mut segment = Vec::new();
    while input.skip_until(0xff).ok()? > 0 {
        let mut marker = [0xff];
        while marker[0] == 0xff {
            input.read_exact(&mut marker).ok()?;
        }
        match marker[0] {
            0xd9 | 0xda => return None,
            0x00 | 0x01 | 0xd0..=0xd8 => continue,
            _ => {}
        }
        let mut length = [0; 2];
        input.read_exact(&mut length).ok()?;
        segment.resize(u16::from_be_bytes(length).checked_sub(2)? as usize, 0);
        input.read_exact(&mut segment).ok()?;
        if marker[0] == 0xe1 && segment.starts_with(b"Exif\0\0") {
            return from_item(&segment);
        }
    }
    None
}

fn chunks(input: &mut (impl Read + Seek), end: u64, webp: bool) -> Option<Snapshot> {
    let mut pos = if webp { 12 } else { 8 };
    for _ in 0..MAX_BOXES {
        if end.checked_sub(pos)? < 8 {
            return None;
        }
        input.seek(SeekFrom::Start(pos)).ok()?;
        let mut header = [0; 8];
        input.read_exact(&mut header).ok()?;
        pos += 8;
        let (exif, size, tail) = if webp {
            let n = u32::from_le_bytes(header[4..].try_into().ok()?) as u64;
            (&header[..4] == b"EXIF", n, n & 1) // RIFF word alignment
        } else {
            if &header[4..] == b"IEND" {
                return None;
            }
            let n = u32::from_be_bytes(header[..4].try_into().ok()?) as u64;
            (&header[4..] == b"eXIf", n, 4) // skip PNG CRC
        };
        if size + tail > end - pos {
            return None;
        }
        if exif {
            return from_item(&bytes(input, pos, size, MAX_EXIF)?);
        }
        pos += size + tail;
    }
    None
}

fn next_box(
    input: &mut (impl Read + Seek),
    pos: &mut u64,
    end: u64,
) -> Option<([u8; 4], u64, u64)> {
    let left = end.checked_sub(*pos)?;
    if left < 8 {
        return None;
    }
    input.seek(SeekFrom::Start(*pos)).ok()?;
    let mut header = [0; 8];
    input.read_exact(&mut header).ok()?;
    let name = header[4..].try_into().ok()?;
    let (size, skip) = match u32::from_be_bytes(header[..4].try_into().ok()?) {
        0 => (left, 8),
        1 if left >= 16 => {
            input.read_exact(&mut header).ok()?;
            (u64::from_be_bytes(header), 16)
        }
        n => (u64::from(n), 8),
    };
    if size < skip || size > left {
        return None;
    }
    let payload = *pos + skip;
    *pos += size;
    Some((name, payload, size - skip))
}

fn find_box(
    input: &mut (impl Read + Seek),
    mut pos: u64,
    end: u64,
    name: &[u8; 4],
) -> Option<(u64, u64)> {
    for _ in 0..MAX_BOXES {
        let (kind, start, len) = next_box(input, &mut pos, end)?;
        if &kind == name {
            return Some((start, len));
        }
    }
    None
}

fn meta_box<'a>(meta: &'a [u8], name: &[u8; 4]) -> Option<&'a [u8]> {
    let (start, size) = find_box(&mut Cursor::new(meta), 4, meta.len() as u64, name)?;
    meta.get(start as usize..(start + size) as usize)
}

// Read a variable-width, unsigned big-endian ISO BMFF field.
fn number(data: &mut &[u8], n: usize) -> Option<u64> {
    let bytes = data.split_off(..n)?;
    Some(bytes.iter().fold(0, |v, &b| (v << 8) | u64::from(b)))
}

fn exif_ids(info: &[u8]) -> Option<BTreeSet<u64>> {
    let width = if *info.first()? == 0 { 2 } else { 4 };
    let mut pos = 4 + width as u64;
    let count = number(&mut info.get(4..)?, width)?;
    let mut cursor = Cursor::new(info);
    let mut ids = BTreeSet::new();
    for _ in 0..count.min(MAX_BOXES as u64) {
        let (kind, start, len) = next_box(&mut cursor, &mut pos, info.len() as u64)?;
        if &kind != b"infe" {
            continue;
        }
        let entry = info.get(start as usize..(start + len) as usize)?;
        let mut data = entry.get(4..)?;
        let id = match entry[0] {
            2 => number(&mut data, 2)?,
            3 => number(&mut data, 4)?,
            _ => continue,
        };
        if data.get(2..6) == Some(b"Exif".as_slice()) {
            ids.insert(id);
        }
    }
    (!ids.is_empty()).then_some(ids)
}

fn heif(input: &mut (impl Read + Seek), len: u64, meta: &[u8]) -> Option<Snapshot> {
    let wanted = exif_ids(meta_box(meta, b"iinf")?)?;
    let iloc = meta_box(meta, b"iloc")?;
    let version = *iloc.first()?;
    if version > 2 {
        return None;
    }
    let mut data = iloc.get(4..)?;
    let a = *data.split_off_first()? as usize;
    let b = *data.split_off_first()? as usize;
    let offset = a >> 4;
    let length = a & 15;
    let base = b >> 4;
    let index = if version == 0 { 0 } else { b & 15 };
    if ![offset, length, base, index]
        .iter()
        .all(|n| matches!(n, 0 | 4 | 8))
    {
        return None;
    }
    let width = if version == 2 { 4 } else { 2 };
    let count = number(&mut data, width)?;
    let mut remaining_bytes = MAX_EXIF;
    let mut remaining_extents = MAX_BOXES;
    let stride = index + offset + length;
    for _ in 0..count.min(MAX_BOXES as u64) {
        let id = number(&mut data, width)?;
        let method = if version == 0 {
            0
        } else {
            number(&mut data, 2)? & 15
        };
        let reference = number(&mut data, 2)?;
        let start = number(&mut data, base)?;
        let count = number(&mut data, 2)? as usize;
        let mut extents = data.split_off(..count.checked_mul(stride)?)?;
        // Only use extents in this file. Never resolve external references.
        if !wanted.contains(&id) || method != 0 || reference != 0 {
            continue;
        }
        remaining_extents = remaining_extents.checked_sub(count)?;
        let mut spans = Vec::with_capacity(count);
        let mut total = 0u64;
        let mut valid = true;
        for _ in 0..count {
            number(&mut extents, index)?;
            let off = number(&mut extents, offset)?;
            let n = number(&mut extents, length)?;
            let Some(pos) = start.checked_add(off) else {
                valid = false;
                break;
            };
            let Some(avail) = len.checked_sub(pos) else {
                valid = false;
                break;
            };
            let Some(next_total) = total.checked_add(n) else {
                valid = false;
                break;
            };
            if n > avail || next_total > remaining_bytes {
                valid = false;
                break;
            }
            total = next_total;
            spans.push((pos, n));
        }
        if !valid || total == 0 {
            continue;
        }
        remaining_bytes -= total;
        let mut contents = Vec::with_capacity(total as usize);
        let mut ok = true;
        for (pos, n) in spans {
            let old = contents.len();
            contents.resize(old + n as usize, 0);
            if input.seek(SeekFrom::Start(pos)).is_err()
                || input.read_exact(&mut contents[old..]).is_err()
            {
                ok = false;
                break;
            }
        }
        if ok && let Some(tags) = from_item(&contents) {
            return Some(tags);
        }
    }
    None
}
