//! Encode both cropped images without applying the gain, then repack them.
use super::*;

pub(super) fn write(out: &mut impl Write, source: &Path, crop: JpegCrop) -> Result<(), String> {
    let (meta, [base_icc, map_icc]) =
        crate::gain::jpeg_profiles(source).ok_or(tr!(NoGainSource))?;
    // When WIC already color-managed the primary plane into sRGB, do not
    // re-inject the source linear/custom ICC profile (which would trigger a
    // second color transform on reopen). The gain map is always raw.
    let base_profile: &[u8] = if crop.base_managed { &[] } else { &base_icc };
    let (base, gain) = std::thread::scope(|scope| {
        let job = scope.spawn(|| encode_plane(crop.gain, &map_icc));
        let base = encode_plane(crop.base, base_profile);
        let gain = job.join().unwrap_or_else(|e| std::panic::resume_unwind(e));
        (base, gain)
    });
    let (base, gain) = (base?, gain?);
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
    restore_icc(bytes, profile).ok_or_else(|| tr!(JpegProfile).into())
}

// Keep only the source ICC APP2s. Never copy EXIF orientation or MPF offsets
// from the source into the cropped, already oriented images.
fn restore_icc(bytes: Vec<u8>, profile: &[u8]) -> Option<Vec<u8>> {
    if !bytes.starts_with(&[255, 216]) {
        return None;
    }
    let mut output = Vec::new();
    let mut keep = 2;
    if !profile.is_empty() {
        output.reserve_exact(bytes.len().checked_add(profile.len())?);
        output.extend_from_slice(&bytes[..2]);
        output.extend_from_slice(profile);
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
            if output.is_empty() {
                output.reserve_exact(bytes.len() - (end - start));
                output.extend_from_slice(&bytes[..2]);
            }
            output.extend_from_slice(&bytes[keep..start]);
            keep = end;
        }
        start = end;
    }
    if output.is_empty() {
        return Some(bytes);
    }
    output.extend_from_slice(&bytes[keep..]);
    Some(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::Pixels;

    fn linear_srgb_v2_icc() -> Vec<u8> {
        let mut icc = vec![0u8; 128];
        icc[8..12].copy_from_slice(&0x0210_0000u32.to_be_bytes());
        icc[12..16].copy_from_slice(b"mntr");
        icc[16..20].copy_from_slice(b"RGB ");
        icc[20..24].copy_from_slice(b"XYZ ");
        icc[24..36].copy_from_slice(&[0x07, 0xe8, 0, 1, 0, 1, 0, 0, 0, 0, 0, 0]);
        icc[36..40].copy_from_slice(b"acsp");
        icc[40..44].copy_from_slice(b"MSFT");
        let d50 = [0x0000_f6d6i32, 0x0001_0000, 0x0000_d32d];
        for (i, v) in d50.iter().enumerate() {
            icc[68 + i * 4..72 + i * 4].copy_from_slice(&v.to_be_bytes());
        }
        icc.extend_from_slice(&9u32.to_be_bytes());
        for (tag, off, len) in [
            (b"desc", 240u32, 100u32),
            (b"cprt", 340, 16),
            (b"wtpt", 356, 20),
            (b"rXYZ", 376, 20),
            (b"gXYZ", 396, 20),
            (b"bXYZ", 416, 20),
            (b"rTRC", 436, 12),
            (b"gTRC", 436, 12),
            (b"bTRC", 436, 12),
        ] {
            icc.extend_from_slice(tag);
            icc.extend_from_slice(&off.to_be_bytes());
            icc.extend_from_slice(&len.to_be_bytes());
        }
        icc.extend_from_slice(b"desc\0\0\0\0");
        icc.extend_from_slice(&10u32.to_be_bytes());
        icc.extend_from_slice(b"LinearRGB\0");
        icc.extend_from_slice(&[0u8; 78]);
        icc.extend_from_slice(b"text\0\0\0\0Public\0\0");
        icc.extend_from_slice(b"XYZ \0\0\0\0");
        for v in d50 {
            icc.extend_from_slice(&v.to_be_bytes());
        }
        for xyz in [
            [0.436066f32, 0.222488, 0.013916],
            [0.385147, 0.716873, 0.097076],
            [0.143066, 0.060608, 0.714096],
        ] {
            icc.extend_from_slice(b"XYZ \0\0\0\0");
            for v in xyz {
                icc.extend_from_slice(&((v * 65536.0).round() as i32).to_be_bytes());
            }
        }
        // curv count=0 => identity linear TRC (gamma 1.0)
        icc.extend_from_slice(b"curv\0\0\0\0\0\0\0\0");
        let total = icc.len() as u32;
        icc[0..4].copy_from_slice(&total.to_be_bytes());
        icc
    }

    #[test]
    fn repeated_icc_segments_are_removed_without_touching_other_markers() {
        let icc = b"\xff\xe2\0\x13ICC_PROFILE\0\x01\x01old";
        let soi = b"\xff\xd8";
        let marker = b"\xff\xe0\0\x04ok";
        let tail = b"\xff\xda\x01\x02";
        let bytes = [soi.as_slice(), icc, marker, icc, tail].concat();
        let result = restore_icc(bytes, &[]).unwrap();
        assert_eq!(result, [soi.as_slice(), marker, tail].concat());
        let ptr = result.as_ptr();
        let unchanged = restore_icc(result, &[]).unwrap();
        assert_eq!(unchanged.as_ptr(), ptr);
    }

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

    #[test]
    fn preserved_crop_does_not_double_convert_managed_linear_icc_base() {
        let icc = linear_srgb_v2_icc();
        let mut app2 = Vec::with_capacity(icc.len() + 18);
        app2.extend_from_slice(&[0xff, 0xe2]);
        app2.extend_from_slice(&((icc.len() + 16) as u16).to_be_bytes());
        app2.extend_from_slice(b"ICC_PROFILE\0\x01\x01");
        app2.extend_from_slice(&icc);

        let solid = |value: u8| Bitmap {
            format: ExportFormat::Jpeg,
            width: 8,
            height: 8,
            pixels: [value, value, value, 255].repeat(64),
        };
        let base_jpeg = encode_plane(solid(128), &app2).unwrap();
        let map_jpeg = encode_plane(solid(128), &[]).unwrap();
        let meta = crate::gain::Metadata {
            params: [[0.; 4], [2.; 4], [1.; 4], [0.015625; 4], [0.015625; 4]],
            headroom: [0.0, 2.0],
            use_base: true,
            apple: false,
            base_gamut: 0.0,
            alternate_gamut: 0.0,
            rec709: false,
            base_managed: false,
        };
        let mut packed = Vec::new();
        crate::gain::pack_jpeg(&mut packed, &base_jpeg, &map_jpeg, meta).unwrap();

        let dir = std::env::temp_dir();
        let pid = std::process::id();
        let source_path = dir.join(format!("hdr-preserve-linear-src-{pid}.jpg"));
        let output_path = dir.join(format!("hdr-preserve-linear-dst-{pid}.jpg"));
        fs::write(&source_path, &packed).unwrap();

        let first = crate::decode::load(&source_path).unwrap();
        let Pixels::Gain(pair) = first.pixels else {
            let _ = fs::remove_file(&source_path);
            panic!("expected gain pair from source Ultra HDR JPEG");
        };
        assert!(
            pair.meta.base_managed,
            "linear-ICC gain-map base must be flagged base_managed=true"
        );
        let Pixels::Rgba8(base_px) = pair.base.pixels else {
            let _ = fs::remove_file(&source_path);
            panic!("expected Rgba8 base");
        };
        let Pixels::Rgba8(map_px) = pair.map.pixels else {
            let _ = fs::remove_file(&source_path);
            panic!("expected Rgba8 gain map");
        };
        let first_gray = base_px[0];
        assert!(
            (180..=196).contains(&first_gray),
            "expected linear 128 -> sRGB ~188 on first open, got {first_gray}"
        );

        let crop = JpegCrop {
            base: Bitmap {
                format: ExportFormat::Jpeg,
                width: pair.base.width,
                height: pair.base.height,
                pixels: base_px,
            },
            gain: Bitmap {
                format: ExportFormat::Jpeg,
                width: pair.map.width,
                height: pair.map.height,
                pixels: map_px,
            },
            base_managed: pair.meta.base_managed,
        };
        let mut preserved = Vec::new();
        write(&mut preserved, &source_path, crop).unwrap();
        fs::write(&output_path, &preserved).unwrap();

        let (_, [src_base_icc, _]) = crate::gain::jpeg_profiles(&source_path).unwrap();
        let (_, [dst_base_icc, _]) = crate::gain::jpeg_profiles(&output_path).unwrap();
        assert!(src_base_icc.windows(9).any(|w| w == b"LinearRGB"));
        assert!(
            !dst_base_icc.windows(9).any(|w| w == b"LinearRGB"),
            "source linear ICC must not be re-injected into preserved managed base"
        );

        let second = crate::decode::load(&output_path).unwrap();
        let _ = fs::remove_file(&source_path);
        let _ = fs::remove_file(&output_path);

        let Pixels::Gain(reopened) = second.pixels else {
            panic!("expected gain pair after preserved crop");
        };
        assert!((reopened.meta.headroom[0] - 0.0).abs() < 0.01);
        assert!((reopened.meta.headroom[1] - 2.0).abs() < 0.01);
        assert!((reopened.meta.params[1][0] - 2.0).abs() < 0.01);

        let Pixels::Rgba8(reopened_base) = reopened.base.pixels else {
            panic!("expected Rgba8 base on reopen");
        };
        let Pixels::Rgba8(reopened_map) = reopened.map.pixels else {
            panic!("expected Rgba8 gain map on reopen");
        };
        let reopened_gray = reopened_base[0];
        assert!(
            (180..=196).contains(&reopened_gray) && first_gray.abs_diff(reopened_gray) <= 4,
            "reopened base gray must remain ~188 (first={first_gray}, reopened={reopened_gray}), not double-converted to ~223"
        );
        assert!(
            (120..=136).contains(&reopened_map[0]),
            "gain map pixel should stay ~128, got {}",
            reopened_map[0]
        );
    }
}
