//! CIPA MP Index. Offsets in both the IFD and the MP entries use the
//! TIFF byte-order marker as their origin, except the primary offset (0).
pub(super) struct Index {
    pub primary: u64,
    pub images: Vec<(u64, u64)>,
}

pub(super) fn parse(tiff: &[u8], origin: u64) -> Option<Index> {
    let little = match tiff.get(..4)? {
        b"II*\0" => true,
        b"MM\0*" => false,
        _ => return None,
    };
    let word = if little {
        u16::from_le_bytes
    } else {
        u16::from_be_bytes
    };
    let long = if little {
        u32::from_le_bytes
    } else {
        u32::from_be_bytes
    };
    let ifd = long(tiff.get(4..8)?.try_into().ok()?) as usize;
    let count = word(tiff.get(ifd..ifd + 2)?.try_into().ok()?) as usize;
    let end = ifd + 2 + count * 12;
    let mut images = None;
    let mut entries = None;
    for tag in tiff.get(ifd + 2..end)?.as_chunks::<12>().0 {
        let id = word(tag[..2].try_into().ok()?);
        let kind = word(tag[2..4].try_into().ok()?);
        let n = long(tag[4..8].try_into().ok()?) as usize;
        let value = long(tag[8..12].try_into().ok()?) as usize;
        match id {
            0xb001 if images.is_none() && kind == 4 && n == 1 => images = Some(value),
            0xb002 if entries.is_none() && kind == 7 && value >= end + 4 => {
                entries = Some(tiff.get(value..value.checked_add(n)?)?);
            }
            0xb001 | 0xb002 => return None,
            _ => {}
        }
    }
    let (count, entries) = (images?, entries?);
    if !(2..=33).contains(&count) || entries.len() != 16 * count {
        return None;
    }
    let mut result = Index {
        primary: 0,
        images: Vec::with_capacity(count - 1),
    };
    let mut total = 0;
    for (i, entry) in entries.as_chunks::<16>().0.iter().enumerate() {
        let attributes = long(entry[..4].try_into().ok()?);
        let size = u64::from(long(entry[4..8].try_into().ok()?));
        let offset = u64::from(long(entry[8..12].try_into().ok()?));
        if attributes & 0x07000000 != 0 || size < 8 {
            return None;
        }
        if i == 0 {
            if offset != 0 {
                return None;
            }
            result.primary = size;
        } else {
            total += size;
            result.images.push((origin.checked_add(offset)?, size));
        }
    }
    if total > super::MAX_SCAN {
        return None;
    }
    result.images.sort_unstable();
    let mut end = result.primary;
    for &(start, size) in &result.images {
        if start < end {
            return None;
        }
        end = start.checked_add(size)?;
    }
    Some(result)
}
