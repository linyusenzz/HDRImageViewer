//! OpenEXR's interleaved Imf::Rgba buffer is already RGBA16F.
use crate::decode::{Image, Load, Pixels, pixel_count, plane_size};
use std::{
    ffi::c_void,
    fs::File,
    io::{BufRead, BufReader, Read, Seek},
    path::Path,
    ptr::NonNull,
    sync::OnceLock,
};
use windows::core::HSTRING;

const ADOBE_WHITE_SCALE: f32 = 203.0 / 80.0;
const HALF_ONE: u16 = 0x3c00;
const HALF_MAX_FINITE: u16 = 0x7bff;

#[repr(C)]
struct Raw {
    width: i32,
    height: i32,
    rgba: *mut u16,
}

crate::native::native_api! {
    Api, "HdrImageViewer.Native.dll";
    hdriv_exr_decode_rgba16f(*const u16,*mut Raw,*mut u16,i32) -> i32;
    hdriv_exr_decode_rgba16f_preview(*const u16, i32, *mut Raw, *mut u16, i32) -> i32;
    hdriv_exr_free(*mut c_void);
    hdriv_exr_encode_rgba16f(*const u16, i32, i32, *const u16, *mut u16, i32) -> i32;
}

pub struct Plane {
    pixels: NonNull<u16>,
    free: unsafe extern "C" fn(*mut c_void),
    pub gamut: f32,
    pub white: f32,
    size: (u32, u32),
}

// SAFETY: the allocation is uniquely owned, read-only, and released by the
// bridge's free function without any thread-affine decoder state.
unsafe impl Send for Plane {}

impl Plane {
    pub fn size(&self) -> (u32, u32) {
        self.size
    }
    pub fn data(&self) -> *const c_void {
        self.pixels.as_ptr().cast()
    }
}

impl Drop for Plane {
    fn drop(&mut self) {
        // The bridge allocated these pixels and transferred ownership on success.
        unsafe { (self.free)(self.pixels.as_ptr().cast()) }
    }
}

fn check(status: i32, error: &[u16]) -> Result<(), String> {
    if status == 0 {
        return Ok(());
    }
    let end = error.iter().position(|&c| c == 0).unwrap_or(error.len());
    Err(format!(
        "OpenEXR ({status}) {}",
        String::from_utf16_lossy(&error[..end])
    ))
}

pub(crate) fn half_to_f32(bits: u16) -> f32 {
    let sign = u32::from(bits & 0x8000) << 16;
    let exp = u32::from((bits >> 10) & 0x1f);
    let mant = u32::from(bits & 0x03ff);
    match exp {
        0 => {
            if mant == 0 {
                f32::from_bits(sign)
            } else {
                let value = mant as f32 * (1.0 / 16_777_216.0);
                f32::from_bits(sign | value.to_bits())
            }
        }
        31 => {
            if mant == 0 {
                f32::from_bits(sign | 0x7f80_0000)
            } else {
                f32::from_bits(sign | 0x7fc0_0000 | (mant << 13))
            }
        }
        _ => f32::from_bits(sign | ((exp + 112) << 23) | (mant << 13)),
    }
}

/// IEEE 754 binary16 round-to-nearest-even encoding with NaN -> 0 and ±Inf / overflow -> ±65504.
#[inline]
pub(crate) fn f32_to_half(value: f32) -> u16 {
    if value.is_nan() {
        return 0;
    }
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let abs = bits & 0x7fff_ffff;
    // Clamp magnitude >= 65504.0 (0x477f_e000, including ±Inf) to ±65504.0 (0x7bff).
    if abs >= 0x477f_e000 {
        return sign | HALF_MAX_FINITE;
    }
    if abs >= 0x3880_0000 {
        let rounded = abs - 0x3800_0000 + 0x0fff + ((abs >> 13) & 1);
        return sign | (rounded >> 13) as u16;
    }
    // Values <= 2^-25 round to signed zero under round-to-nearest-even.
    if abs <= 0x3300_0000 {
        return sign;
    }
    let exp = abs >> 23;
    let mant = (abs & 0x007f_ffff) | 0x0080_0000;
    let shift = 126 - exp;
    let round_bias = (1u32 << (shift - 1)) - 1 + ((mant >> shift) & 1);
    let sub = (mant + round_bias) >> shift;
    sign | sub as u16
}

#[inline]
fn sanitize_rgb(bits: u16) -> u16 {
    if (bits & 0x7c00) == 0x7c00 {
        if (bits & 0x03ff) != 0 {
            0x0000
        } else {
            (bits & 0x8000) | HALF_MAX_FINITE
        }
    } else {
        bits
    }
}

#[inline]
fn sanitize_alpha(bits: u16) -> u16 {
    if (bits & 0x7c00) == 0x7c00 {
        if (bits & 0x03ff) != 0 {
            HALF_ONE
        } else {
            (bits & 0x8000) | HALF_MAX_FINITE
        }
    } else {
        bits
    }
}

fn adobe_scale_lut() -> &'static [u16; 65536] {
    static TABLE: OnceLock<Vec<u16>> = OnceLock::new();
    let slice: &'static [u16] = TABLE.get_or_init(|| {
        (0..=u16::MAX)
            .map(|h| {
                if (h & 0x7c00) == 0x7c00 {
                    sanitize_rgb(h)
                } else {
                    f32_to_half(half_to_f32(h) * ADOBE_WHITE_SCALE)
                }
            })
            .collect()
    });
    slice.try_into().unwrap()
}

fn transform_pixels(words: &mut [u16], adobe_white: bool) {
    crate::decode::parallel_pixels(words.as_chunks_mut::<4>().0, |pixels| {
        transform_chunk(pixels, adobe_white)
    });
}

fn transform_chunk(pixels: &mut [[u16; 4]], adobe_white: bool) {
    if adobe_white {
        let lut = adobe_scale_lut();
        for pixel in pixels {
            pixel[0] = lut[pixel[0] as usize];
            pixel[1] = lut[pixel[1] as usize];
            pixel[2] = lut[pixel[2] as usize];
            if (pixel[3] & 0x7c00) == 0x7c00 {
                pixel[3] = sanitize_alpha(pixel[3]);
            }
        }
    } else {
        for pixel in pixels {
            if ((pixel[0] & 0x7c00) == 0x7c00)
                | ((pixel[1] & 0x7c00) == 0x7c00)
                | ((pixel[2] & 0x7c00) == 0x7c00)
                | ((pixel[3] & 0x7c00) == 0x7c00)
            {
                pixel[0] = sanitize_rgb(pixel[0]);
                pixel[1] = sanitize_rgb(pixel[1]);
                pixel[2] = sanitize_rgb(pixel[2]);
                pixel[3] = sanitize_alpha(pixel[3]);
            }
        }
    }
}

pub fn encode(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<(), String> {
    let count = pixel_count(width, height, 8)?;
    let pixels = rgba.as_ptr().cast::<u16>();
    if count * 8 != rgba.len() || !pixels.is_aligned() {
        return Err(tr!(BadExr).into());
    }
    let api = Api::get()?;
    let wide = HSTRING::from(path);
    let mut error = [0u16; 512];
    // SAFETY: contiguous little-endian RGBA16F with four aligned half
    // components per pixel. The synchronous encoder retains no pointers.
    let status = unsafe {
        (api.hdriv_exr_encode_rgba16f)(
            wide.as_ptr(),
            width as i32,
            height as i32,
            pixels,
            error.as_mut_ptr(),
            error.len() as i32,
        )
    };
    check(status, &error)
}

pub fn read(
    path: &Path,
    input: BufReader<File>,
    max_side: Option<u32>,
    limit: Option<u64>,
    cancelled: &dyn Fn() -> bool,
) -> Result<Load<Image>, String> {
    let header = parse_header(input).unwrap_or_default();
    if max_side.is_none()
        && let Some((width, height)) = header.dimensions
    {
        pixel_count(width, height, 8)?;
        if let Some(available) = limit {
            let bytes = plane_size(width, height, 8, false);
            if bytes > available {
                return Ok(Load::OverBudget(bytes));
            }
        }
    }
    let api = Api::get()?;
    let wide = HSTRING::from(path);
    let mut output = Raw {
        width: 0,
        height: 0,
        rgba: std::ptr::null_mut(),
    };
    let mut error = [0u16; 512];
    crate::decode::check_cancelled(cancelled)?;
    // All three arguments live until return. Failure leaves a cleared output.
    let status = unsafe {
        if let Some(side) = max_side {
            (api.hdriv_exr_decode_rgba16f_preview)(
                wide.as_ptr(),
                side as i32,
                &mut output,
                error.as_mut_ptr(),
                error.len() as i32,
            )
        } else {
            (api.hdriv_exr_decode_rgba16f)(
                wide.as_ptr(),
                &mut output,
                error.as_mut_ptr(),
                error.len() as i32,
            )
        }
    };
    check(status, &error)?;
    let (width, height) = (output.width as u32, output.height as u32);
    let plane = Plane {
        pixels: NonNull::new(output.rgba).ok_or(tr!(EmptyExr))?,
        free: api.hdriv_exr_free,
        gamut: header.gamut,
        // Adobe 203-nit RGB pixels are pre-scaled to 80-nit scRGB units below,
        // keeping ViewModeParams.z at user exposure (1.0) to match C#.
        white: 1.0,
        size: (width, height),
    };
    let count = pixel_count(width, height, 8)?;
    // SAFETY: the native bridge returned a uniquely owned RGBA16F buffer of
    // `count * 4` aligned u16 samples. No shared view exists yet.
    let words = unsafe { std::slice::from_raw_parts_mut(plane.pixels.as_ptr(), count * 4) };
    crate::decode::check_cancelled(cancelled)?;
    transform_pixels(words, header.adobe_white);
    Ok(Load::Ready(Image {
        width,
        height,
        has_alpha: header.has_alpha.unwrap_or(true),
        pixels: Pixels::Exr(plane),
    }))
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Header {
    gamut: f32,
    adobe_white: bool,
    dimensions: Option<(u32, u32)>,
    has_alpha: Option<bool>,
}

fn name(reader: &mut impl BufRead) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(256).read_until(0, &mut bytes).ok()?;
    (bytes.pop() == Some(0)).then_some(bytes)
}

fn parse_header(mut reader: impl BufRead + Seek) -> Option<Header> {
    let mut magic = [0; 8];
    reader.read_exact(&mut magic).ok()?;
    if magic[..4] != [0x76, 0x2f, 0x31, 0x01] {
        return None;
    }
    let mut header = Header::default();
    let close = |actual: &[f32], expected: &[f32]| {
        actual
            .iter()
            .zip(expected)
            .all(|(v, p)| (*v - *p).abs() <= 0.015)
    };
    for _ in 0..4096 {
        let key = name(&mut reader)?;
        if key.is_empty() {
            return Some(header);
        }
        let kind = name(&mut reader)?;
        let mut size = [0; 4];
        reader.read_exact(&mut size).ok()?;
        let len = u32::from_le_bytes(size);
        if len > 16 * 1024 * 1024 {
            return None;
        }
        if key == b"channels" && kind == b"chlist" {
            // RgbaInputFile reads the default layer. A channel is a NUL-terminated
            // name followed by 16 bytes of type, linearity and sampling fields.
            // Only skip scanning when the complete list proves A is absent.
            let mut list = (&mut reader).take(u64::from(len));
            while let Some(channel) = name(&mut list) {
                if channel.is_empty() {
                    header.has_alpha = (list.limit() == 0).then_some(false);
                    break;
                }
                if channel == b"A" {
                    header.has_alpha = Some(true);
                    break;
                }
                if list.read_exact(&mut [0; 16]).is_err() {
                    break;
                }
            }
            let remaining = list.limit();
            reader.seek_relative(remaining as i64).ok()?;
        } else if key == b"chromaticities" && kind == key && len >= 32 {
            let mut data = [0; 32];
            reader.read_exact(&mut data).ok()?;
            if len > 32 {
                reader.seek_relative(i64::from(len - 32)).ok()?;
            }
            let xy: [f32; 8] = std::array::from_fn(|i| {
                f32::from_le_bytes(data[i * 4..i * 4 + 4].try_into().unwrap())
            });
            // Match C# NativeExrDecoder: BT.2020 checks RGB primaries regardless
            // of white point; Display P3 and ProPhoto check white point too.
            if close(&xy, &[0.68, 0.32, 0.265, 0.69, 0.15, 0.06, 0.3127, 0.3290]) {
                header.gamut = 1.0;
            } else if close(&xy[..6], &[0.708, 0.292, 0.17, 0.797, 0.131, 0.046]) {
                header.gamut = 2.0;
            } else if close(
                &xy,
                &[
                    0.7347, 0.2653, 0.1596, 0.8404, 0.0366, 0.0001, 0.3457, 0.3585,
                ],
            ) {
                header.gamut = 3.0;
            }
        } else if key == b"dataWindow" && kind == b"box2i" && len >= 16 {
            let mut data = [0; 16];
            reader.read_exact(&mut data).ok()?;
            if len > 16 {
                reader.seek_relative(i64::from(len - 16)).ok()?;
            }
            let min_x = i32::from_le_bytes(data[0..4].try_into().unwrap());
            let min_y = i32::from_le_bytes(data[4..8].try_into().unwrap());
            let max_x = i32::from_le_bytes(data[8..12].try_into().unwrap());
            let max_y = i32::from_le_bytes(data[12..16].try_into().unwrap());
            let w = i64::from(max_x) - i64::from(min_x) + 1;
            let h = i64::from(max_y) - i64::from(min_y) + 1;
            if (1..=i64::from(u32::MAX)).contains(&w) && (1..=i64::from(u32::MAX)).contains(&h) {
                header.dimensions = Some((w as u32, h as u32));
            }
        } else if key == b"colorInteropID" && kind == b"string" && len <= 4096 {
            let mut data = vec![0; len as usize];
            reader.read_exact(&mut data).ok()?;
            let hint = String::from_utf8_lossy(&data)
                .to_ascii_lowercase()
                .replace([' ', '.', '\0', '\t', '\r', '\n'], "");
            for (id, tag) in [
                (2.0, "rec2020"),
                (2.0, "bt2020"),
                (3.0, "romm"),
                (3.0, "prophoto"),
            ] {
                if hint.contains(tag) {
                    header.gamut = id;
                }
                if hint.contains(&format!("linear{tag}")) {
                    header.adobe_white = true;
                }
            }
        } else {
            reader.seek_relative(i64::from(len)).ok()?;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn make_exr_header(attrs: &[(&str, &str, &[u8])]) -> Vec<u8> {
        let mut bytes = vec![0x76, 0x2f, 0x31, 0x01, 0x02, 0, 0, 0];
        for &(key, kind, payload) in attrs {
            bytes.extend_from_slice(key.as_bytes());
            bytes.push(0);
            bytes.extend_from_slice(kind.as_bytes());
            bytes.push(0);
            bytes.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            bytes.extend_from_slice(payload);
        }
        bytes.push(0);
        bytes
    }

    fn box2i(min_x: i32, min_y: i32, max_x: i32, max_y: i32) -> [u8; 16] {
        let mut out = [0; 16];
        out[0..4].copy_from_slice(&min_x.to_le_bytes());
        out[4..8].copy_from_slice(&min_y.to_le_bytes());
        out[8..12].copy_from_slice(&max_x.to_le_bytes());
        out[12..16].copy_from_slice(&max_y.to_le_bytes());
        out
    }

    fn chromaticities(values: [f32; 8]) -> [u8; 32] {
        let mut out = [0; 32];
        for (i, v) in values.into_iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
        out
    }

    #[test]
    fn channel_list_detects_default_alpha_and_bounds_malformed_entries() {
        let channels = |names: &[&str]| {
            let mut list = Vec::new();
            for name in names {
                list.extend_from_slice(name.as_bytes());
                list.extend_from_slice(&[0; 17]);
            }
            list.push(0);
            list
        };
        let parse = |list: &[u8]| {
            let window = box2i(0, 0, 9, 9);
            let raw = make_exr_header(&[
                ("channels", "chlist", list),
                ("dataWindow", "box2i", &window),
            ]);
            let header = parse_header(Cursor::new(raw)).unwrap();
            assert_eq!(header.dimensions, Some((10, 10)));
            header.has_alpha
        };
        assert_eq!(parse(&channels(&["A", "B", "G", "R"])), Some(true));
        assert_eq!(parse(&channels(&["B", "G", "R", "layer.A"])), Some(false));
        assert_eq!(parse(b"truncated"), None);
        assert_eq!(parse(b"R\0short"), None);
    }

    #[test]
    fn half_conversion_round_trips_all_finite_values_and_clamps_extremes() {
        for bits in 0u16..=u16::MAX {
            if (bits & 0x7c00) != 0x7c00 {
                assert_eq!(f32_to_half(half_to_f32(bits)), bits, "bits={bits:#06x}");
            }
        }
        // Round-to-nearest-even ties and subnormal-to-normal carry.
        assert_eq!(f32_to_half(f32::from_bits(0x3300_0000)), 0x0000);
        assert_eq!(f32_to_half(f32::from_bits(0x3300_0001)), 0x0001);
        assert_eq!(f32_to_half(f32::from_bits(0x33c0_0000)), 0x0002);
        assert_eq!(f32_to_half(f32::from_bits(0x3420_0000)), 0x0002);
        assert_eq!(f32_to_half(f32::from_bits(0x387f_e000)), 0x0400);
        assert_eq!(f32_to_half(f32::from_bits(0x3fff_f000)), 0x4000);
        // Extremes and non-finite inputs.
        assert_eq!(f32_to_half(f32::NAN), 0x0000);
        assert_eq!(f32_to_half(f32::INFINITY), HALF_MAX_FINITE);
        assert_eq!(f32_to_half(f32::NEG_INFINITY), 0x8000 | HALF_MAX_FINITE);
        assert_eq!(f32_to_half(100_000.0), HALF_MAX_FINITE);
        assert_eq!(f32_to_half(-100_000.0), 0x8000 | HALF_MAX_FINITE);
    }

    #[test]
    fn header_parses_data_window_relaxed_bt2020_and_adobe_203_nit_interop() {
        // BT.2020 with non-D65 white point (D50) must still match BT.2020 like C#.
        let bt2020_d50 = chromaticities([0.708, 0.292, 0.17, 0.797, 0.131, 0.046, 0.3457, 0.3585]);
        let window = box2i(-10, -5, 629, 314);
        let raw = make_exr_header(&[
            ("chromaticities", "chromaticities", &bt2020_d50),
            ("dataWindow", "box2i", &window),
        ]);
        let parsed = parse_header(Cursor::new(raw)).unwrap();
        assert_eq!(parsed.gamut, 2.0);
        assert!(!parsed.adobe_white);
        assert_eq!(parsed.dimensions, Some((640, 320)));

        // Display P3 with D65 and ProPhoto with D50.
        let p3 = chromaticities([0.68, 0.32, 0.265, 0.69, 0.15, 0.06, 0.3127, 0.3290]);
        let parsed = parse_header(Cursor::new(make_exr_header(&[(
            "chromaticities",
            "chromaticities",
            &p3,
        )])))
        .unwrap();
        assert_eq!(parsed.gamut, 1.0);
        assert!(!parsed.adobe_white);

        // Adobe 203-nit colorInteropID variants vs OpenEXR scene-linear interop IDs.
        for (interop, gamut, adobe) in [
            ("Linear Rec. 2020", 2.0, true),
            ("Linear Rec2020", 2.0, true),
            ("Linear BT.2020", 2.0, true),
            ("Linear ProPhoto RGB", 3.0, true),
            ("Linear ROMM RGB", 3.0, true),
            ("lin_rec2020_scene", 2.0, false),
            ("Linear Display P3", 0.0, false),
        ] {
            let raw = make_exr_header(&[("colorInteropID", "string", interop.as_bytes())]);
            let parsed = parse_header(Cursor::new(raw)).unwrap();
            assert_eq!(
                (parsed.gamut, parsed.adobe_white),
                (gamut, adobe),
                "{interop}"
            );
        }
    }

    #[test]
    fn adobe_203_nit_transform_prescales_rgb_clamps_and_sanitizes() {
        let mut words = vec![
            0x3c00, 0x3800, 0xbc00, 0x3800, // [1.0, 0.5, -1.0, 0.5]
            0x78e2, 0xf8e2, 0x0000, 0x3c00, // [~40000, ~-40000, 0.0, 1.0]
            0x7e00, 0x7c00, 0xfc00, 0x7c01, // [qNaN, +Inf, -Inf, NaN A]
            0xfe01, 0x0000, 0x8000, 0x7c00, // [sNaN, +0.0, -0.0, +Inf A]
            0x0000, 0x0000, 0x0000, 0xfc00, // [0, 0, 0, -Inf A]
        ];
        transform_pixels(&mut words, true);
        assert!((half_to_f32(words[0]) - ADOBE_WHITE_SCALE).abs() < 0.002);
        assert!((half_to_f32(words[1]) - ADOBE_WHITE_SCALE * 0.5).abs() < 0.002);
        assert!((half_to_f32(words[2]) + ADOBE_WHITE_SCALE).abs() < 0.002);
        assert_eq!(words[3], 0x3800); // alpha untouched
        assert_eq!(&words[4..8], &[HALF_MAX_FINITE, 0xfbff, 0x0000, HALF_ONE]);
        assert_eq!(&words[8..12], &[0x0000, HALF_MAX_FINITE, 0xfbff, HALF_ONE]);
        assert_eq!(&words[12..16], &[0x0000, 0x0000, 0x8000, HALF_MAX_FINITE]);
        assert_eq!(&words[16..20], &[0x0000, 0x0000, 0x0000, 0xfbff]);
    }

    #[test]
    fn sanitize_non_adobe_pixels_replaces_nan_and_inf_without_altering_finite() {
        let mut words = vec![
            0x0001, 0x8000, 0x3c00, 0x7bff, // all finite
            0x7c01, 0x7e00, 0xfe00, 0xffff, // all NaN
            0x7c00, 0xfc00, 0x4000, 0x7c00, // ±Inf RGB, +Inf A
            0x3c00, 0x3c00, 0x3c00, 0xfc00, // -Inf A
        ];
        transform_pixels(&mut words, false);
        assert_eq!(&words[0..4], &[0x0001, 0x8000, 0x3c00, 0x7bff]);
        assert_eq!(&words[4..8], &[0x0000, 0x0000, 0x0000, HALF_ONE]);
        assert_eq!(
            &words[8..12],
            &[HALF_MAX_FINITE, 0xfbff, 0x4000, HALF_MAX_FINITE]
        );
        assert_eq!(&words[12..16], &[0x3c00, 0x3c00, 0x3c00, 0xfbff]);
    }

    #[test]
    fn parallel_transform_preserves_exact_half_words() {
        let input = [
            [0x3c00, 0x7c00, 0x7fff, 0xfc00],
            [0xc00, 0xf102, 0x0001, 0x3a01],
        ];
        for adobe in [false, true] {
            let mut expected = input;
            transform_chunk(&mut expected, adobe);
            let mut words = input.as_flattened().repeat(500_003);
            transform_pixels(&mut words, adobe);
            assert!(
                words
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .all(|p| p == expected.as_flattened())
            );
        }
    }

    #[test]
    fn prefetch_limit_rejects_oversized_exr_from_data_window_before_decode() {
        let path = std::env::temp_dir().join(format!("hdr-exr-limit-{}.exr", std::process::id()));
        for (w, h) in [(4000u32, 2000u32), (20_001u32, 4u32)] {
            let win = box2i(0, 0, w as i32 - 1, h as i32 - 1);
            let header = make_exr_header(&[("dataWindow", "box2i", &win)]);
            std::fs::write(&path, &header).unwrap();
            let required = plane_size(w, h, 8, false);
            let input = BufReader::new(File::open(&path).unwrap());
            let loaded = read(&path, input, None, Some(required - 1), &|| false).unwrap();
            assert!(
                matches!(loaded, Load::OverBudget(bytes) if bytes == required),
                "{w}x{h}"
            );
        }
        // >1 GiB EXR fails dimension validation early before calling native OpenEXR.
        let huge = box2i(0, 0, 19_999, 19_999);
        std::fs::write(&path, make_exr_header(&[("dataWindow", "box2i", &huge)])).unwrap();
        let input = BufReader::new(File::open(&path).unwrap());
        let res = read(&path, input, None, None, &|| false);
        let _ = std::fs::remove_file(&path);
        assert!(res.is_err());
    }
}
