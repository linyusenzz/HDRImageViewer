//! Encode both cropped images without applying the gain, then repack them.
use super::*;

pub(super) fn write(out: &mut impl Write, source: &Path, crop: JpegCrop) -> Result<(), String> {
    let (meta, [base_icc, map_icc]) =
        crate::gain::jpeg_profiles(source).ok_or("原文件没有支持保真裁剪的 JPEG 增益图")?;
    let base = encode_plane(crop.base, &base_icc)?;
    let gain = encode_plane(crop.gain, &map_icc)?;
    crate::gain::pack_jpeg(out, &base, &gain, meta)
}

fn encode_plane(mut plane: Bitmap, profile: &[u8]) -> Result<Vec<u8>, String> {
    // Staging contains RGBA codes. WinRT uses BGRA for JPEG. Do this on
    // the worker so the UI has no per-pixel conversion work.
    for pixel in plane.pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let mut bytes = Vec::new();
    write_image(&mut bytes, plane)?;
    restore_icc(bytes, profile).ok_or_else(|| "裁剪后 JPEG 颜色配置写入失败".into())
}

// Keep only the source ICC APP2s. Never copy EXIF orientation or MPF offsets
// from the source into the cropped, already oriented images.
fn restore_icc(mut bytes: Vec<u8>, profile: &[u8]) -> Option<Vec<u8>> {
    if !bytes.starts_with(&[255, 216]) {
        return None;
    }
    let mut start = 2;
    loop {
        if *bytes.get(start)? != 255 {
            return None;
        }
        let mut at = start + 1;
        while *bytes.get(at)? == 255 {
            at += 1
        }
        let marker = bytes[at];
        at += 1;
        if marker == 0xda || marker == 0xd9 {
            break;
        }
        if matches!(marker, 0x01 | 0xd0..=0xd7) {
            start = at;
            continue;
        }
        let len = u16::from_be_bytes(*bytes.get(at..)?.first_chunk::<2>()?) as usize;
        let end = at + len;
        let payload = bytes.get(at + 2..end)?;
        if marker == 0xe2 && payload.starts_with(b"ICC_PROFILE\0") {
            bytes.drain(start..end);
        } else {
            start = end
        }
    }
    bytes.splice(2..2, profile.iter().copied());
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn replace_only_the_profile() {
        let mut input = b"\xff\xd8\xff\xe0\0\x04ok".to_vec();
        input.extend_from_slice(b"\xff\xe2\0\x13ICC_PROFILE\0\x01\x01old\xff\xda\x01\x02");
        let result = restore_icc(input, b"\xff\xe2\0\x13ICC_PROFILE\0\x01\x01new").unwrap();
        assert_eq!(
            &result,
            b"\xff\xd8\xff\xe2\0\x13ICC_PROFILE\0\x01\x01new\xff\xe0\0\x04ok\xff\xda\x01\x02"
        );
        assert!(restore_icc(vec![255, 216, 255, 226, 0, 1], &[]).is_none());
    }
}
