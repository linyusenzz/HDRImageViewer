//! libheif 1.23 primary images and ISO gain maps. The decoder owns the pixels until
//! D3D11 has consumed the initial texture data. No full-size CPU copy is made.
use crate::decode::{Image, Pixels};
use std::{
    ffi::{CStr, CString, c_char, c_void},
    path::{Path, PathBuf},
    ptr,
    sync::OnceLock,
};
use windows::{
    Win32::System::LibraryLoader::{
        GetProcAddress, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
        LoadLibraryExW,
    },
    core::{HSTRING, PCSTR},
};

const RGB: i32 = 1;
const RGBA8: i32 = 11;
const RGBA16_LE: i32 = 15;
const INTERLEAVED: i32 = 10;
const MAX_BYTES: usize = 1 << 30;
type Handle = *mut c_void;

#[repr(C)]
struct Error {
    code: i32,
    subcode: i32,
    message: *const c_char,
}

impl Error {
    fn check(self) -> Result<(), String> {
        if self.code == 0 {
            return Ok(());
        }
        // libheif owns the NUL-terminated message. Copy it before the next call.
        let message = if self.message.is_null() {
            "图像解码失败".into()
        } else {
            unsafe { CStr::from_ptr(self.message) }.to_string_lossy()
        };
        Err(format!(
            "libheif ({}.{}) {message}",
            self.code, self.subcode
        ))
    }
}

// Only the version-1 prefix of heif_color_profile_nclx is read.
#[repr(C)]
struct Nclx {
    version: u8,
    primaries: i32,
    transfer: i32,
}

fn library_path() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir = exe.parent().ok_or("无法定位程序目录")?;
    let relative = r"encoders\x64\libheif.dll";
    let path = dir.join(relative);
    if path.is_file() {
        return Ok(path);
    }
    #[cfg(test)]
    if let Some(dir) = dir.parent() {
        let staged = dir.join(relative);
        if staged.is_file() {
            return Ok(staged);
        }
    }
    #[cfg(any(test, debug_assertions))]
    {
        let dev = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(r"..\external")
            .join(relative);
        if dev.is_file() {
            return Ok(dev);
        }
    }
    Err(format!("找不到解码器 {}", path.display()))
}

// Keep the DLL loaded for the process lifetime so function pointers, including
// the destructor carried by a Plane, stay valid across worker/UI handoff.
macro_rules! heif_api {
    ($($name:ident($($arg:ty),*) $(-> $out:ty)?;)+) => {
        #[allow(non_snake_case)] // Resolve the exact C export names, including item_IDs.
        struct Api { $($name: unsafe extern "C" fn($($arg),*) $(-> $out)?,)+ }
        impl Api {
            fn load() -> Result<Self, String> {
                let path = library_path()?;
                // SAFETY: only the app's pinned library is used. Signatures
                // below follow libheif 1.23's C headers, with opaque pointers.
                unsafe {
                    let dll = LoadLibraryExW(&HSTRING::from(path.as_path()), None,
                        LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32)
                        .map_err(|e| format!("无法加载 {}：{e}", path.display()))?;
                    Ok(Self { $($name: {
                        let symbol = concat!(stringify!($name), "\0");
                        let addr = GetProcAddress(dll, PCSTR(symbol.as_ptr()))
                            .ok_or_else(|| format!("libheif 缺少 {}", stringify!($name)))?;
                        std::mem::transmute::<unsafe extern "system" fn() -> isize,
                            unsafe extern "C" fn($($arg),*) $(-> $out)?>(addr)
                    },)+ })
                }
            }
        }
    }
}

heif_api! {
    heif_context_alloc() -> Handle;
    heif_context_free(Handle);
    heif_context_set_maximum_image_size_limit(Handle, i32);
    heif_context_read_from_file(Handle, *const c_char, Handle) -> Error;
    heif_context_get_primary_image_handle(Handle, *mut Handle) -> Error;
    heif_image_handle_get_item_id(Handle) -> u32;
    heif_context_get_number_of_items(Handle) -> i32;
    heif_context_get_list_of_item_IDs(Handle, *mut u32, i32) -> i32;
    heif_item_get_item_type(Handle, u32) -> u32;
    heif_context_get_item_references(Handle, u32, i32, *mut u32, *mut *mut u32) -> usize;
    heif_release_item_references(Handle, *mut *mut u32);
    heif_item_get_item_data(Handle, u32, *mut i32, *mut *mut u8, *mut usize) -> Error;
    heif_release_item_data(Handle, *mut *mut u8);
    heif_context_get_image_handle(Handle, u32, *mut Handle) -> Error;
    heif_image_handle_release(Handle);
    heif_image_handle_get_width(Handle) -> i32;
    heif_image_handle_get_height(Handle) -> i32;
    heif_image_handle_get_luma_bits_per_pixel(Handle) -> i32;
    heif_image_handle_get_nclx_color_profile(Handle, *mut *mut Nclx) -> Error;
    heif_decode_image(Handle, *mut Handle, i32, i32, Handle) -> Error;
    heif_image_release(Handle);
    heif_image_get_width(Handle, i32) -> i32;
    heif_image_get_height(Handle, i32) -> i32;
    heif_image_get_bits_per_pixel(Handle, i32) -> i32;
    heif_image_get_bits_per_pixel_range(Handle, i32) -> i32;
    heif_image_get_plane_readonly2(Handle, i32, *mut usize) -> *const c_void;
    heif_image_get_nclx_color_profile(Handle, *mut *mut Nclx) -> Error;
    heif_nclx_color_profile_free(*mut Nclx);
}

struct Owned(Handle, unsafe extern "C" fn(Handle));

impl Owned {
    fn new(ptr: Handle, release: unsafe extern "C" fn(Handle)) -> Result<Self, String> {
        if ptr.is_null() {
            return Err("libheif 返回空对象".into());
        }
        Ok(Self(ptr, release))
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: unique non-null handle paired with its matching release.
        unsafe { (self.1)(self.0) }
    }
}

pub struct Plane {
    _image: Owned,
    data: *const c_void,
    width: u32,
    height: u32,
    stride: u32,
    pub bits: u32,
    pub pq: bool,
    pub hlg: bool,
    pub rec709: bool,
    pub bt2020: bool,
    pub p3: bool,
}

// SAFETY: only the decoded, immutable, independently owned heif_image crosses
// threads. No access to its decoder or input context is required to free it.
unsafe impl Send for Plane {}

impl Plane {
    pub fn width(&self) -> u32 {
        self.width
    }
    pub fn height(&self) -> u32 {
        self.height
    }
    pub fn stride(&self) -> u32 {
        self.stride
    }
    pub fn data(&self) -> *const c_void {
        self.data
    }
}

fn dimensions(w: i32, h: i32, pixel_size: usize, stride: usize) -> Result<(), String> {
    if !(1..=16384).contains(&w)
        || !(1..=16384).contains(&h)
        || stride < w as usize * pixel_size
        || stride > MAX_BYTES / h as usize
    {
        return Err(format!(
            "HEIF 图像尺寸或行跨度无效（{w} × {h}，{stride} 字节）"
        ));
    }
    Ok(())
}

pub fn decode(path: &Path) -> Result<Image, String> {
    static API: OnceLock<Result<Api, String>> = OnceLock::new();
    let api = API.get_or_init(Api::load).as_ref().map_err(Clone::clone)?;
    // libheif's Windows file reader accepts UTF-8, including Chinese paths.
    let file = CString::new(path.to_str().ok_or("无法转换图片路径")?).map_err(|e| e.to_string())?;
    // SAFETY: all calls use matching live libheif handles, initialized output
    // pointers and null/default option structs. No pixel bytes are read here.
    unsafe {
        let context = Owned::new((api.heif_context_alloc)(), api.heif_context_free)?;
        (api.heif_context_set_maximum_image_size_limit)(context.0, 16384);
        (api.heif_context_read_from_file)(context.0, file.as_ptr(), ptr::null_mut()).check()?;
        let mut raw = ptr::null_mut();
        (api.heif_context_get_primary_image_handle)(context.0, &mut raw).check()?;
        let handle = Owned::new(raw, api.heif_image_handle_release)?;
        let primary = decode_plane(api, &handle)?;
        if let Pixels::Heif(base) = &primary.pixels
            && !base.pq
            && !base.hlg
            && let Some((map_id, mut meta)) = tmap(api, &context, &handle)
        {
            let mut aux = ptr::null_mut();
            if (api.heif_context_get_image_handle)(context.0, map_id, &mut aux).code == 0
                && let Ok(aux) = Owned::new(aux, api.heif_image_handle_release)
                && let Ok(map) = decode_plane(api, &aux)
            {
                meta.base_gamut = if base.bt2020 {
                    2.0
                } else if base.p3 {
                    1.0
                } else {
                    0.0
                };
                meta.rec709 = base.rec709;
                return Ok(crate::gain::Pair::combine(primary, map, meta));
            }
        }
        Ok(primary)
    }
}

fn tmap(api: &Api, context: &Owned, primary: &Owned) -> Option<(u32, crate::gain::Metadata)> {
    let ctx = context.0;
    // SAFETY: all arrays originate from this live context. Copy just the two
    // IDs and the parsed fractions, releasing each array with its matching API.
    unsafe {
        let count = (api.heif_context_get_number_of_items)(ctx);
        if !(3..=65536).contains(&count) {
            return None;
        }
        let mut items = vec![0; count as usize];
        let n = (api.heif_context_get_list_of_item_IDs)(ctx, items.as_mut_ptr(), count);
        let primary_id = (api.heif_image_handle_get_item_id)(primary.0);
        for &id in items.get(..n as usize)? {
            if (api.heif_item_get_item_type)(ctx, id) != u32::from_be_bytes(*b"tmap") {
                continue;
            }
            for i in 0..32 {
                let mut kind = 0;
                let mut refs = ptr::null_mut();
                let len = (api.heif_context_get_item_references)(ctx, id, i, &mut kind, &mut refs);
                let pair = if len == 2 && !refs.is_null() && kind == u32::from_be_bytes(*b"dimg") {
                    Some((*refs, *refs.add(1)))
                } else {
                    None
                };
                (api.heif_release_item_references)(ctx, &mut refs);
                if len == 0 {
                    break;
                }
                let Some((base, map)) = pair else { continue };
                if base != primary_id || map == base {
                    continue;
                }
                let mut data = ptr::null_mut();
                let mut size = 0;
                let status =
                    (api.heif_item_get_item_data)(ctx, id, ptr::null_mut(), &mut data, &mut size);
                let metadata = if status.code == 0
                    && !data.is_null()
                    && (2..=4096).contains(&size)
                    && *data == 0
                {
                    crate::gain::Metadata::iso(std::slice::from_raw_parts(data.add(1), size - 1))
                } else {
                    None
                };
                (api.heif_release_item_data)(ctx, &mut data);
                if let Some(meta) = metadata {
                    return Some((map, meta));
                }
            }
        }
    }
    None
}

fn decode_plane(api: &Api, handle: &Owned) -> Result<Image, String> {
    // SAFETY: handle remains live until the independent image has been acquired.
    unsafe {
        let depth = (api.heif_image_handle_get_luma_bits_per_pixel)(handle.0);
        let (chroma, size) = match depth {
            8 => (RGBA8, 4),
            9..=16 => (RGBA16_LE, 8),
            _ => return Err(format!("不支持的 HEIF 位深：{depth}")),
        };
        let w = (api.heif_image_handle_get_width)(handle.0);
        let h = (api.heif_image_handle_get_height)(handle.0);
        dimensions(w, h, size, w.max(0) as usize * size)?;

        let mut raw = ptr::null_mut();
        (api.heif_decode_image)(handle.0, &mut raw, RGB, chroma, ptr::null_mut()).check()?;
        let image = Owned::new(raw, api.heif_image_release)?;
        // The transformed plane can differ from the container dimensions.
        let width = (api.heif_image_get_width)(image.0, INTERLEAVED);
        let height = (api.heif_image_get_height)(image.0, INTERLEAVED);
        let storage = (api.heif_image_get_bits_per_pixel)(image.0, INTERLEAVED);
        let bits = (api.heif_image_get_bits_per_pixel_range)(image.0, INTERLEAVED);
        let mut stride = 0;
        let data = (api.heif_image_get_plane_readonly2)(image.0, INTERLEAVED, &mut stride);
        dimensions(width, height, size, stride)?;
        if data.is_null()
            || !matches!((bits, storage), (8, 32) | (9..=16, 64))
            || storage != (size * 8) as i32
        {
            return Err(format!("无效的 HEIF RGBA 缓冲区（{bits}/{storage} 位）"));
        }

        let mut profile = ptr::null_mut();
        let mut status = (api.heif_image_handle_get_nclx_color_profile)(handle.0, &mut profile);
        if status.code != 0 {
            status = (api.heif_image_get_nclx_color_profile)(image.0, &mut profile);
        }
        let (primaries, transfer) = if status.code == 0 && !profile.is_null() {
            let tags = ((*profile).primaries, (*profile).transfer);
            (api.heif_nclx_color_profile_free)(profile);
            tags
        } else {
            (2, 2) // unspecified
        };
        let plane = Plane {
            _image: image,
            data,
            width: width as u32,
            height: height as u32,
            stride: stride as u32,
            bits: bits as u32,
            pq: transfer == 16,
            hlg: transfer == 18,
            rec709: matches!(transfer, 1 | 6),
            bt2020: primaries == 9,
            p3: primaries == 12,
        };
        Ok(Image {
            width: plane.width(),
            height: plane.height(),
            pixels: Pixels::Heif(plane),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_unsafe_layouts() {
        assert!(dimensions(4000, 3000, 8, 32064).is_ok());
        assert!(dimensions(4000, 3000, 8, 31999).is_err());
        assert!(dimensions(2, 2, 8, usize::MAX).is_err());
        assert!(dimensions(2, 0, 8, 32).is_err());
        assert!(dimensions(16385, 1, 4, 66000).is_err());
        assert!(dimensions(16384, 16384, 8, 16384 * 8).is_err());
    }

    #[test]
    #[ignore = "Set HDR_VIEWER_HEIF_SAMPLES to a directory with 10-bit pq.avif and hlg-test.heic"]
    fn native_planes_survive_decoder_and_worker() {
        let dir = PathBuf::from(std::env::var_os("HDR_VIEWER_HEIF_SAMPLES").unwrap());
        for (name, pq) in [("pq.avif", true), ("hlg-test.heic", false)] {
            let path = dir.join(name);
            let image = std::thread::spawn(move || decode(&path).unwrap())
                .join()
                .unwrap();
            let Pixels::Heif(plane) = image.pixels else {
                panic!()
            };
            assert_eq!((plane.pq, plane.hlg, plane.bt2020), (pq, !pq, true));
            assert_eq!(plane.bits, 10);
            assert!(plane.stride() >= plane.width() * 8);
            // Check a real pixel after both the context and worker are gone.
            let sample = unsafe { ptr::read_unaligned(plane.data().cast::<[u16; 4]>()) };
            assert!(sample.iter().all(|v| *v <= 1023));
            assert_eq!(sample[3], 1023);
        }
    }
}
