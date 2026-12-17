//! OpenEXR's interleaved Imf::Rgba buffer is already RGBA16F.
use crate::decode::{Image, Pixels, pixel_count};
use std::{
    ffi::c_void,
    fs::File,
    io::{BufRead, BufReader, Read, Seek},
    path::Path,
    ptr::NonNull,
};
use windows::core::HSTRING;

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

pub fn decode(path: &Path) -> Result<Image, String> {
    read(path, None)
}

pub fn preview(path: &Path, side: i32) -> Result<Image, String> {
    read(path, Some(side))
}

fn read(path: &Path, limit: Option<i32>) -> Result<Image, String> {
    let api = Api::get()?;
    let wide = HSTRING::from(path);
    let mut output = Raw {
        width: 0,
        height: 0,
        rgba: std::ptr::null_mut(),
    };
    let mut error = [0u16; 512];
    // All three arguments live until return. Failure leaves a cleared output.
    let status = unsafe {
        if let Some(side) = limit {
            (api.hdriv_exr_decode_rgba16f_preview)(
                wide.as_ptr(),
                side,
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
    let mut plane = Plane {
        pixels: NonNull::new(output.rgba).ok_or(tr!(EmptyExr))?,
        free: api.hdriv_exr_free,
        gamut: 0.0,
        white: 1.0,
        size: (width, height),
    };
    pixel_count(width, height, 8)?;
    if let Some((gamut, white)) = File::open(path)
        .ok()
        .and_then(|f| profile(BufReader::new(f)))
    {
        (plane.gamut, plane.white) = (gamut, white);
    }
    Ok(Image {
        width,
        height,
        pixels: Pixels::Exr(plane),
    })
}

fn name(reader: &mut impl BufRead) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(256).read_until(0, &mut bytes).ok()?;
    (bytes.pop() == Some(0)).then_some(bytes)
}

fn profile(mut reader: impl BufRead + Seek) -> Option<(f32, f32)> {
    let mut header = [0; 8];
    reader.read_exact(&mut header).ok()?;
    if header[..4] != [0x76, 0x2f, 0x31, 0x01] {
        return None;
    }
    let (mut gamut, mut white) = (0.0, 1.0);
    for _ in 0..4096 {
        let key = name(&mut reader)?;
        if key.is_empty() {
            return Some((gamut, white));
        }
        let kind = name(&mut reader)?;
        let mut size = [0; 4];
        reader.read_exact(&mut size).ok()?;
        let len = u32::from_le_bytes(size);
        if len > 16 * 1024 * 1024 {
            return None;
        }
        if key == b"chromaticities" && kind == key && len == 32 {
            let mut data = [0; 32];
            reader.read_exact(&mut data).ok()?;
            let xy = data.as_chunks::<4>().0;
            for (id, primaries) in [
                (1.0, [0.68, 0.32, 0.265, 0.69, 0.15, 0.06, 0.3127, 0.3290]),
                (
                    2.0,
                    [0.708, 0.292, 0.17, 0.797, 0.131, 0.046, 0.3127, 0.3290],
                ),
                (
                    3.0,
                    [
                        0.7347, 0.2653, 0.1596, 0.8404, 0.0366, 0.0001, 0.3457, 0.3585,
                    ],
                ),
            ] {
                if xy
                    .iter()
                    .zip(primaries)
                    .all(|(v, p)| (f32::from_le_bytes(*v) - p).abs() < 0.015)
                {
                    gamut = id;
                }
            }
        } else if key == b"colorInteropID" && kind == b"string" && len <= 4096 {
            let mut data = vec![0; len as usize];
            reader.read_exact(&mut data).ok()?;
            let hint = String::from_utf8_lossy(&data)
                .to_ascii_lowercase()
                .replace([' ', '.'], "");
            for (id, key) in [
                (2.0, "rec2020"),
                (2.0, "bt2020"),
                (3.0, "romm"),
                (3.0, "prophoto"),
            ] {
                if hint.contains(key) {
                    gamut = id;
                }
                if hint.contains(&format!("linear{key}")) {
                    white = 203.0 / 80.0;
                }
            }
        } else {
            reader.seek_relative(i64::from(len)).ok()?;
        }
    }
    None
}
