//! Bounds-checked ISO BMFF box headers for HEIF and motion photos.
use std::io::{Read, Seek, SeekFrom};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Span {
    pub start: u64,
    pub len: u64,
}

impl Span {
    pub fn end(self) -> Option<u64> {
        self.start.checked_add(self.len)
    }
}

// Only callers that allow an atom to extend to EOF accept zero size.
pub fn atom(
    input: &mut (impl Read + Seek),
    at: u64,
    end: u64,
    allow_zero: bool,
) -> Option<([u8; 4], Span)> {
    let remaining = end.checked_sub(at)?;
    if remaining < 8 {
        return None;
    }
    let mut header = [0; 8];
    input.seek(SeekFrom::Start(at)).ok()?;
    input.read_exact(&mut header).ok()?;
    let kind = header[4..].try_into().ok()?;
    let size = u32::from_be_bytes(header[..4].try_into().ok()?);
    let (size, n) = match size {
        0 if allow_zero => (remaining, 8),
        1 if remaining >= 16 => {
            input.read_exact(&mut header).ok()?;
            (u64::from_be_bytes(header), 16)
        }
        n => (u64::from(n), 8),
    };
    if size < n || size > remaining {
        return None;
    }
    Some((
        kind,
        Span {
            start: at + n,
            len: size - n,
        },
    ))
}
