//! ISO gain maps in a JPEG XL jhgm box, optionally wrapped in brob.
use crate::{color, gain::Metadata};
use std::{
    ffi::c_void,
    io::{BufRead, Read, Seek},
    ptr,
};

type Context = *mut c_void;
crate::native::native_api! {
    Brotli,"libbrotlidec.dll";
    BrotliDecoderCreateInstance(Context,Context,Context)->Context;
    BrotliDecoderDestroyInstance(Context);
    BrotliDecoderDecompressStream(Context,*mut usize,*mut *const u8,*mut usize,*mut *mut u8,*mut usize)->i32;
}

const LIMIT: usize = 128 << 20;

fn expand(mut input: impl BufRead, cancelled: &dyn Fn() -> bool) -> Option<Vec<u8>> {
    let api = Brotli::get().ok()?;
    let mut output = Vec::<u8>::new();
    // The decoder uses default allocators. Each call receives a fresh writable
    // slice and updates the unread input pointer inside the original buffer.
    unsafe {
        let n = ptr::null_mut();
        let raw = (api.BrotliDecoderCreateInstance)(n, n, n);
        if raw.is_null() {
            return None;
        }
        let _state = super::Owned(raw, api.BrotliDecoderDestroyInstance);
        while output.len() < LIMIT && !cancelled() {
            let chunk = input.fill_buf().ok()?;
            let mut left = chunk.len();
            let mut next = chunk.as_ptr();
            let start = output.len();
            let capacity = (LIMIT - start).min(super::CHUNK);
            output.reserve(capacity);
            let mut dest = output.spare_capacity_mut().as_mut_ptr().cast();
            let mut space = capacity;
            let status = (api.BrotliDecoderDecompressStream)(
                raw,
                &mut left,
                &mut next,
                &mut space,
                &mut dest,
                n.cast(),
            );
            let consumed = chunk.len().checked_sub(left)?;
            input.consume(consumed);
            // Only expose the bytes actually initialized by Brotli.
            output.set_len(start + capacity.checked_sub(space)?);
            match status {
                1 => return Some(output),
                2 if consumed > 0 => continue,
                3 if space == 0 => continue,
                _ => return None,
            }
        }
    }
    None
}

// Seek over the codestream and unrelated metadata. Only the gain map, which
// may appear before or after the primary image, needs a contiguous buffer.
pub(super) fn read_payload(
    input: &mut (impl BufRead + Seek),
    mut remaining: u64,
    cancelled: &dyn Fn() -> bool,
) -> Option<Vec<u8>> {
    input.rewind().ok()?;
    for _ in 0..4096 {
        if remaining < 8 || cancelled() {
            return None;
        }
        let mut header = [0; 8];
        input.read_exact(&mut header).ok()?;
        let (start, end) = match u32::from_be_bytes(header[..4].try_into().ok()?) {
            0 => (8, remaining),
            1 if remaining >= 16 => {
                let mut extended = [0; 8];
                input.read_exact(&mut extended).ok()?;
                (16, u64::from_be_bytes(extended))
            }
            n => (8, u64::from(n)),
        };
        remaining = remaining.checked_sub(end)?;
        let mut len = end.checked_sub(start)?;
        match &header[4..] {
            b"jhgm" if len <= LIMIT as u64 => {
                let mut data = Vec::with_capacity(len as usize);
                while data.len() < len as usize {
                    if cancelled() {
                        return None;
                    }
                    let n = (len as usize - data.len()).min(super::CHUNK);
                    if input.by_ref().take(n as u64).read_to_end(&mut data).ok()? != n {
                        return None;
                    }
                }
                return Some(data);
            }
            b"brob" if len >= 4 => {
                let mut kind = [0; 4];
                input.read_exact(&mut kind).ok()?;
                len -= 4;
                if &kind == b"jhgm" {
                    return expand(input.take(len), cancelled);
                }
            }
            _ => {}
        }
        if remaining != 0 {
            input.seek_relative(i64::try_from(len).ok()?).ok()?;
        }
    }
    None
}

#[cfg(test)]
pub(super) fn payload(bytes: &[u8]) -> Option<Vec<u8>> {
    read_payload(
        &mut std::io::Cursor::new(bytes),
        bytes.len() as u64,
        &|| false,
    )
}

pub(super) fn parse(mut bytes: &[u8]) -> Option<(Metadata, &[u8])> {
    if *bytes.split_off_first()? != 0 {
        return None;
    }
    let size = u16::from_be_bytes(bytes.split_off(..2)?.try_into().ok()?) as usize;
    let mut metadata = Metadata::iso(bytes.split_off(..size)?)?;
    let n = *bytes.split_off_first()? as usize;
    let encoding = bytes.split_off(..n)?;
    let size = u32::from_be_bytes(bytes.split_off(..4)?.try_into().ok()?) as usize;
    let profile = bytes.split_off(..size)?;
    // With both optional fields absent, keep the release viewer's Display P3
    // default from Metadata::iso. Explicit colour data still has to resolve.
    if !metadata.use_base && (!encoding.is_empty() || !profile.is_empty()) {
        metadata.alternate_gamut = compact(encoding).or_else(|| {
            color::icc(profile)
                .or_else(|| super::compressed_icc(profile))
                .map(|c| c.gamut)
        })?;
    }
    if !bytes.starts_with(b"\xff\x0a") && !bytes.starts_with(b"\0\0\0\x0cJXL ") {
        let len = u32::from_be_bytes(bytes.split_off(..4)?.try_into().ok()?) as usize;
        bytes = bytes.get(..len)?;
    }
    (!bytes.is_empty()).then_some((metadata, bytes))
}

struct Bits<'a>(&'a [u8], usize);
impl Bits<'_> {
    fn read(&mut self, n: usize) -> Option<i32> {
        let mut value = 0;
        for i in 0..n {
            let b = self.0.get(self.1 / 8)?;
            value |= i32::from((b >> (self.1 % 8)) & 1) << i;
            self.1 += 1;
        }
        Some(value)
    }

    fn code(&mut self) -> Option<i32> {
        match self.read(2)? {
            2 => Some(2 + self.read(4)?),
            3 => Some(18 + self.read(6)?),
            v => Some(v),
        }
    }

    fn coordinate(&mut self) -> Option<f64> {
        let n = match self.read(2)? {
            0 => self.read(19)?,
            1 => 524288 + self.read(19)?,
            2 => 1048576 + self.read(20)?,
            _ => 2097152 + self.read(21)?,
        };
        Some(f64::from((n >> 1) ^ -(n & 1)) * 1e-6)
    }
}

fn compact(encoding: &[u8]) -> Option<f32> {
    let mut bits = Bits(encoding, 0);
    if bits.read(1)? != 0 {
        return Some(0.0);
    }
    if bits.read(1)? != 0 || bits.code()? != 0 {
        return None;
    }
    if bits.code()? == 2 {
        bits.coordinate()?;
        bits.coordinate()?;
    }
    let id = bits.code()?;
    let mut xy = [0.0; 6];
    if id == 2 {
        for v in &mut xy {
            *v = bits.coordinate()?;
        }
    }
    super::gamut(id, xy)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absent_alternate_colour_does_not_mask_invalid_fields() {
        let mut header = vec![0, 0, 61, 0, 0, 0, 0, 0];
        for v in [0u32, 2, 0, 2, 1, 0, 0] {
            header.extend(v.to_be_bytes());
            header.extend(1u32.to_be_bytes());
        }
        let codes = b"\xff\x0a";
        let make = |fields: &[u8]| [header.as_slice(), fields, codes].concat();
        let empty = make(&[0; 5]);
        let (meta, map) = parse(&empty).unwrap();
        assert!(!meta.use_base);
        assert_eq!(meta.alternate_gamut, 1.0);
        assert_eq!(map, codes);
        let bt2020 = make(&[3, 0x90, 0xc7, 0x0d, 0, 0, 0, 0]);
        assert_eq!(parse(&bt2020).unwrap().0.alternate_gamut, 2.0);
        // Keep support for uncompressed ICC data in this field.
        let mut raw = vec![0; 128];
        raw.extend(b"\0\0\0\x01cicp\0\0\0\x90\0\0\0\x0ccicp\0\0\0\0\x09\x10\0\x01");
        let mut fields = vec![0];
        fields.extend((raw.len() as u32).to_be_bytes());
        fields.extend(raw);
        assert_eq!(parse(&make(&fields)).unwrap().0.alternate_gamut, 2.0);
        // A recognized compact encoding takes precedence over the ICC.
        fields.splice(..1, [1, 1]);
        assert_eq!(parse(&make(&fields)).unwrap().0.alternate_gamut, 0.0);
        assert!(parse(&make(&[1, 0x90, 0, 0, 0, 0])).is_none());
        assert!(parse(&make(&[0, 0, 0, 0, 1, 0])).is_none());
        assert!(parse(&make(&[0, 0, 0, 0, 3])).is_none());
        for n in 0..empty.len() {
            assert!(parse(&empty[..n]).is_none());
        }
    }

    #[test]
    fn compact_primaries_and_malformed_boxes() {
        assert_eq!(compact(&[1]), Some(0.0));
        assert_eq!(compact(&[0x90, 0xc7, 0x0d]), Some(2.0));
        assert_eq!(compact(&[0x90, 0xc9, 0x0d]), Some(1.0));
        assert!(compact(&[0x90]).is_none());
        assert!(payload(b"\0\0\0\x01jhgm").is_none());
        assert!(payload(b"\0\0\0\x04jhgm").is_none());
        assert!(parse(&[0, 0, 255]).is_none());
    }
}
