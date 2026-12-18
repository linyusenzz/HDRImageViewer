//! libheif 1.23 primary images and ISO gain maps. The decoder owns the pixels until
//! D3D11 has consumed the initial texture data. No full-size CPU copy is made.
use crate::decode::{Image, Load, Origin, Pixels, plane_size};
use std::{
    ffi::{CStr, CString, c_char, c_void},
    path::Path,
    ptr,
    sync::Arc,
};

mod encode;
mod properties;
pub use encode::{avif, heic};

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
            tr!(HeifProcessing).into()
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
    matrix: i32,
    full_range: u8,
}

crate::native::native_api! {
    Api, "libheif.dll";
    heif_context_alloc() -> Handle;
    heif_context_free(Handle);
    heif_context_set_maximum_image_size_limit(Handle, i32);
    heif_context_read_from_file(Handle, *const c_char, Handle) -> Error;
    heif_context_read_from_memory_without_copy(Handle, *const c_void, usize, Handle) -> Error;
    heif_context_get_primary_image_handle(Handle, *mut Handle) -> Error;
    heif_image_handle_get_item_id(Handle) -> u32;
    heif_image_handle_get_list_of_auxiliary_image_IDs(Handle,i32,*mut u32,i32)->i32;
    heif_image_handle_get_auxiliary_image_handle(Handle,u32,*mut Handle)->Error;
    heif_image_handle_get_auxiliary_type(Handle,*mut *const c_char)->Error;
    heif_image_handle_release_auxiliary_type(Handle,*mut *const c_char);
    heif_image_handle_get_list_of_metadata_block_IDs(Handle,*const c_char,*mut u32,i32)->i32;
    heif_image_handle_get_metadata_size(Handle,u32)->usize;
    heif_image_handle_get_metadata(Handle,u32,*mut c_void)->Error;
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
            return Err(tr!(NoHeifObject).into());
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
    // Fields drop in declaration order. libheif 1.23.5 charges image memory
    // to the address of its context's security limits. If that address is
    // reused before image_release, the old image debits the new context.
    // The handle retains the native context. Drop it after the image, then
    // the input borrowed by read_from_memory_without_copy, shared with any map.
    _image: Owned,
    handle: Owned,
    input: Option<Arc<Vec<u8>>>,
    data: *const c_void,
    width: u32,
    height: u32,
    stride: u32,
    pub bits: u32,
    nclx: Option<[i32; 4]>,
    pub pq: bool,
    pub hlg: bool,
    pub rec709: bool,
    pub bt2020: bool,
    pub p3: bool,
    bt709: bool,
}

// SAFETY: decoding and metadata access finish before handoff. Each plane
// uniquely owns its image and handle. The handles share libheif's ref-counted
// context and only release it after handoff. The shared input is immutable.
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
    if !(1..=crate::decode::MAX_SOURCE_SIDE as i32).contains(&w)
        || !(1..=crate::decode::MAX_SOURCE_SIDE as i32).contains(&h)
        || stride < w as usize * pixel_size
        || stride > MAX_BYTES / h as usize
    {
        return Err(format!(
            "HEIF · {} ({w} × {h}, stride = {stride} B)",
            tr!(InvalidData)
        ));
    }
    Ok(())
}

#[cfg(test)]
pub fn decode(path: &Path) -> Result<Image, String> {
    read(path, None, &mut Origin::default(), None)?
        .ready()
        .ok_or_else(|| tr!(LoadingCancelled).into())
}

pub fn decode_for_view(
    path: &Path,
    input: std::io::BufReader<std::fs::File>,
    origin: &mut Origin,
    limit: Option<u64>,
) -> Result<Load<Image>, String> {
    use std::io::Read;
    // Reuse the probe handle for small stills. Keep large and motion-photo
    // containers on libheif's seekable path instead of reading the whole file.
    const LIMIT: u64 = 2 << 20;
    if let Ok(len @ 1..=LIMIT) = input.get_ref().metadata().map(|m| m.len()) {
        let mut bytes = Vec::with_capacity(len as usize);
        input
            .take(len)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        if bytes.len() != len as usize {
            return Err(tr!(FileChanged).into());
        }
        return read(path, Some(bytes), origin, limit);
    }
    drop(input);
    read(path, None, origin, limit)
}

fn read(
    path: &Path,
    bytes: Option<Vec<u8>>,
    origin: &mut Origin,
    limit: Option<u64>,
) -> Result<Load<Image>, String> {
    let api = Api::get()?;
    let input = bytes.map(Arc::new);
    // SAFETY: the input outlives the local context on every error path.
    // Each returned plane retains the same buffer and its own image handle.
    // The file API accepts UTF-8 on Windows.
    unsafe {
        let context = Owned::new((api.heif_context_alloc)(), api.heif_context_free)?;
        // libheif squares this value to limit total area. Keep the same
        // security limit even when a long side spans multiple textures.
        (api.heif_context_set_maximum_image_size_limit)(context.0, 16384);
        if let Some(data) = &input {
            (api.heif_context_read_from_memory_without_copy)(
                context.0,
                data.as_ptr().cast(),
                data.len(),
                ptr::null_mut(),
            )
            .check()?;
        } else {
            let file =
                CString::new(path.to_str().ok_or(tr!(BadPath))?).map_err(|e| e.to_string())?;
            (api.heif_context_read_from_file)(context.0, file.as_ptr(), ptr::null_mut()).check()?;
        }
        let mut raw = ptr::null_mut();
        (api.heif_context_get_primary_image_handle)(context.0, &mut raw).check()?;
        let handle = Owned::new(raw, api.heif_image_handle_release)?;
        let primary = match decode_plane(api, handle, &input, limit)? {
            Load::Ready(image) => image,
            skipped => return Ok(skipped),
        };
        let Pixels::Heif(base) = &primary.pixels else {
            unreachable!()
        };
        let id = (api.heif_image_handle_get_item_id)(base.handle.0);
        *origin = Origin::Heif {
            primary: id,
            nclx: base.nclx,
            map: None,
            tmap: None,
        };
        if !base.pq
            && !base.hlg
            && let Some((map, mut meta, map_id, tmap)) = decode_map(api, &context, base, path)
        {
            *origin = Origin::Heif {
                primary: id,
                nclx: base.nclx,
                map: Some(map_id),
                tmap,
            };
            meta.base_gamut = if base.bt2020 {
                2.0
            } else if base.p3 || (meta.apple && !base.bt709) {
                1.0
            } else {
                0.0
            };
            meta.rec709 = base.rec709;
            return Ok(Load::Ready(crate::gain::Pair::combine(primary, map, meta)));
        }
        Ok(Load::Ready(primary))
    }
}

fn decode_map(
    api: &Api,
    context: &Owned,
    base: &Plane,
    path: &Path,
) -> Option<(Image, crate::gain::Metadata, u32, Option<u32>)> {
    let primary = &base.handle;
    // SAFETY: the primary handle remains live for all auxiliary lookups.
    // Either type of auxiliary plane retains its own handle and shared input.
    unsafe {
        if let Some((item, id, mut meta)) = tmap(api, context, primary) {
            let mut raw = ptr::null_mut();
            if (api.heif_context_get_image_handle)(context.0, id, &mut raw).code == 0
                && let Ok(aux) = Owned::new(raw, api.heif_image_handle_release)
                && let Ok(Load::Ready(map)) = decode_plane(api, aux, &base.input, None)
            {
                if !meta.use_base
                    && let Some(gamut) = properties::alternate(path, item)
                {
                    meta.alternate_gamut = gamut;
                }
                return Some((map, meta, id, Some(item)));
            }
        }
        let mut ids = [0; 32];
        let n = (api.heif_image_handle_get_list_of_auxiliary_image_IDs)(
            primary.0,
            0,
            ids.as_mut_ptr(),
            ids.len() as i32,
        );
        for &id in ids.get(..n as usize)? {
            let mut raw = ptr::null_mut();
            if (api.heif_image_handle_get_auxiliary_image_handle)(primary.0, id, &mut raw).code != 0
            {
                continue;
            }
            let aux = Owned::new(raw, api.heif_image_handle_release).ok()?;
            let mut kind = ptr::null();
            if (api.heif_image_handle_get_auxiliary_type)(aux.0, &mut kind).code != 0
                || kind.is_null()
            {
                continue;
            }
            let apple = CStr::from_ptr(kind)
                .to_bytes()
                .eq_ignore_ascii_case(crate::apple::AUX);
            (api.heif_image_handle_release_auxiliary_type)(aux.0, &mut kind);
            if apple {
                let ratio = apple_headroom(api, primary)
                    .or_else(|| apple_headroom(api, &aux))
                    .unwrap_or(8.0);
                return Some((
                    decode_plane(api, aux, &base.input, None).ok()?.ready()?,
                    crate::apple::metadata(ratio),
                    id,
                    None,
                ));
            }
        }
    }
    None
}

fn apple_headroom(api: &Api, handle: &Owned) -> Option<f32> {
    // Read only bounded XMP and Exif blocks. libheif writes exactly the
    // advertised metadata size into the supplied output.
    unsafe {
        for kind in [c"mime", c"Exif"] {
            let mut ids = [0; 16];
            let n = (api.heif_image_handle_get_list_of_metadata_block_IDs)(
                handle.0,
                kind.as_ptr(),
                ids.as_mut_ptr(),
                ids.len() as i32,
            );
            for &id in ids.get(..n as usize)? {
                let size = (api.heif_image_handle_get_metadata_size)(handle.0, id);
                if !(1..=4 * 1024 * 1024).contains(&size) {
                    continue;
                }
                let mut data = vec![0u8; size];
                if (api.heif_image_handle_get_metadata)(handle.0, id, data.as_mut_ptr().cast()).code
                    != 0
                {
                    continue;
                }
                let ratio = if kind == c"mime" {
                    crate::apple::xmp(&data)
                } else {
                    crate::apple::maker(&data)
                };
                if ratio.is_some() {
                    return ratio;
                }
            }
        }
    }
    None
}

fn tmap(api: &Api, context: &Owned, primary: &Owned) -> Option<(u32, u32, crate::gain::Metadata)> {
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
                    return Some((id, map, meta));
                }
            }
        }
    }
    None
}

fn decode_plane(
    api: &Api,
    handle: Owned,
    input: &Option<Arc<Vec<u8>>>,
    limit: Option<u64>,
) -> Result<Load<Image>, String> {
    // SAFETY: the handle remains live through destruction of its decoded image.
    unsafe {
        let depth = (api.heif_image_handle_get_luma_bits_per_pixel)(handle.0);
        let (chroma, size) = match depth {
            8 => (RGBA8, 4),
            9..=16 => (RGBA16_LE, 8),
            _ => return Err(format!("HEIF · {} ({depth} bit)", tr!(BadImage))),
        };
        let w = (api.heif_image_handle_get_width)(handle.0);
        let h = (api.heif_image_handle_get_height)(handle.0);
        dimensions(w, h, size, w.max(0) as usize * size)?;
        // Use the declared primary only for speculative admission. The
        // cache checks the actual decoded dimensions and any map together.
        if let Some(available) = limit {
            let bytes = plane_size(w as u32, h as u32, size as u64, false);
            if bytes > available {
                return Ok(Load::OverBudget(bytes));
            }
        }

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
            return Err(format!(
                "HEIF RGBA · {} ({bits}/{storage} bit)",
                tr!(InvalidData)
            ));
        }

        let mut profile = ptr::null_mut();
        let mut status = (api.heif_image_handle_get_nclx_color_profile)(handle.0, &mut profile);
        if status.code != 0 {
            status = (api.heif_image_get_nclx_color_profile)(image.0, &mut profile);
        }
        let nclx = if status.code == 0 && !profile.is_null() {
            let tags = [
                (*profile).primaries,
                (*profile).transfer,
                (*profile).matrix,
                (*profile).full_range as i32,
            ];
            (api.heif_nclx_color_profile_free)(profile);
            Some(tags)
        } else {
            None
        };
        let [primaries, transfer, ..] = nclx.unwrap_or([2, 2, 2, 0]);
        let plane = Plane {
            _image: image,
            handle,
            input: input.clone(),
            nclx,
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
            bt709: primaries == 1,
        };
        Ok(Load::Ready(Image {
            width: plane.width(),
            height: plane.height(),
            pixels: Pixels::Heif(plane),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires the pinned avifenc encoder and libheif"]
    fn apple_auxiliary_is_distinct_from_alpha_and_reads_primary_headroom() {
        use std::{fs, process::Command};
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let folder = std::env::temp_dir().join(format!("hdr-apple-{}", std::process::id()));
        fs::create_dir(&folder).unwrap();
        let xmp = folder.join("apple.xmp");
        fs::write(
            &xmp,
            br#"<x xmlns:a="http://ns.apple.com/HDRGainMap/1.0/" a:HDRGainMapHeadroom="4"/>"#,
        )
        .unwrap();
        let avif = folder.join("aux.avif");
        let status = Command::new(repo.join("external/encoders/x64/avifenc.exe"))
            .args(["--speed", "10", "--xmp"])
            .arg(&xmp)
            .arg(repo.join("Assets/TitleBarIcon.png"))
            .arg(&avif)
            .output()
            .unwrap();
        assert!(
            status.status.success(),
            "{}",
            String::from_utf8_lossy(&status.stderr)
        );
        assert!(matches!(decode(&avif).unwrap().pixels, Pixels::Heif(_)));
        // Reuse a real auxiliary monochrome codestream, with an Apple auxC
        // type and zero subtype bytes. Keep all box extents/offsets intact.
        let mut bytes = fs::read(&avif).unwrap();
        let alpha = b"urn:mpeg:mpegB:cicp:systems:auxiliary:alpha";
        let start = bytes.windows(alpha.len()).position(|s| s == alpha).unwrap();
        bytes[start..start + alpha.len()].fill(0);
        bytes[start..start + crate::apple::AUX.len()].copy_from_slice(crate::apple::AUX);
        fs::write(&avif, bytes).unwrap();
        let Pixels::Gain(pair) = decode(&avif).unwrap().pixels else {
            panic!("Apple auxiliary missing")
        };
        assert!(pair.meta.apple);
        assert_eq!(pair.meta.headroom, [0.0, 2.0]);
        assert_eq!(pair.map.width, pair.base.width);
        // This test uses libheif's file reader. Releasing both native planes
        // must close its input stream before the temporary file is removed.
        drop(pair);
        fs::remove_file(avif).unwrap();
        fs::remove_file(xmp).unwrap();
        fs::remove_dir(folder).unwrap();
    }

    #[test]
    fn rejects_unsafe_layouts() {
        assert!(dimensions(4000, 3000, 8, 32064).is_ok());
        assert!(dimensions(4000, 3000, 8, 31999).is_err());
        assert!(dimensions(2, 2, 8, usize::MAX).is_err());
        assert!(dimensions(2, 0, 8, 32).is_err());
        assert!(dimensions(16385, 1, 4, 66000).is_ok());
        assert!(dimensions(131073, 1, 4, 524292).is_err());
        assert!(dimensions(16384, 16384, 8, 16384 * 8).is_err());
    }

    #[test]
    #[ignore = "requires HDR_VIEWER_INTEGRATION release sample files"]
    fn rejected_prefetch_never_decodes_the_primary_payload() {
        let dir = Path::new(&std::env::var_os("HDR_VIEWER_INTEGRATION").unwrap()).join("codecs");
        for name in ["codec-Pq.avif", "codec-Hlg.heic"] {
            let path = dir.join(name);
            let required = decode(&path).unwrap().texture_bytes();
            // Leave all metadata, offsets and box lengths intact. A decoder
            // that starts reading the compressed pixels will fail this test.
            let mut bytes = std::fs::read(&path).unwrap();
            let end = bytes.len() as u64;
            let mut offset = 0;
            loop {
                let (kind, body) =
                    crate::bmff::atom(&mut std::io::Cursor::new(&bytes), offset, end, true)
                        .unwrap();
                offset = body.end().unwrap();
                if &kind == b"mdat" {
                    bytes[body.start as usize..offset as usize].fill(0x80);
                    break;
                }
            }
            let damaged = |limit| read(&path, Some(bytes.clone()), &mut Origin::default(), limit);
            assert!(
                matches!(
                    damaged(Some(required - 1)), Ok(Load::OverBudget(n)) if n == required
                ),
                "{name}"
            );
            assert!(damaged(Some(required)).is_err(), "{name}");
            assert!(damaged(None).is_err(), "{name}");
        }
    }

    #[test]
    #[ignore = "requires HDR_VIEWER_INTEGRATION release sample files"]
    fn overlapping_decodes_keep_native_accounting_and_input_alive() {
        let dir = std::path::PathBuf::from(std::env::var_os("HDR_VIEWER_INTEGRATION").unwrap())
            .join("codecs");
        let api = Api::get().unwrap();
        let pq = dir.join("codec-Pq.avif");
        let gain = dir.join("gainmap-Rgb.avif");
        let input = Some(Arc::new(std::fs::read(&gain).unwrap()));
        // Reproduce the order of a prefetched frame arriving during the next
        // decode on one thread, without relying on worker timing. Releasing
        // the PQ plane used to underflow the new context's allocation count.
        let previous = decode(&pq).unwrap();
        // SAFETY: input outlives the context, and each image has its own handle.
        unsafe {
            let ctx = Owned::new((api.heif_context_alloc)(), api.heif_context_free).unwrap();
            let bytes = input.as_ref().unwrap();
            (api.heif_context_read_from_memory_without_copy)(
                ctx.0,
                bytes.as_ptr().cast(),
                bytes.len(),
                ptr::null_mut(),
            )
            .check()
            .unwrap();
            drop(previous);
            let mut raw = ptr::null_mut();
            (api.heif_context_get_primary_image_handle)(ctx.0, &mut raw)
                .check()
                .unwrap();
            let handle = Owned::new(raw, api.heif_image_handle_release).unwrap();
            assert!(matches!(
                decode_plane(api, handle, &input, None),
                Ok(Load::Ready(_))
            ));
        }
        // Either plane can outlive the other, even on a different thread.
        for base_first in [false, true] {
            let bytes = std::fs::read(&gain).unwrap();
            let address = bytes.as_ptr();
            let image = read(&gain, Some(bytes), &mut Origin::default(), None)
                .unwrap()
                .ready()
                .unwrap();
            let Pixels::Gain(pair) = image.pixels else {
                panic!("missing gain map")
            };
            let (Pixels::Heif(base), Pixels::Heif(map)) = (pair.base.pixels, pair.map.pixels)
            else {
                panic!("expected two native planes")
            };
            let data = base.input.as_ref().unwrap();
            assert_eq!(data.as_ptr(), address);
            assert!(Arc::ptr_eq(data, map.input.as_ref().unwrap()));
            let weak = Arc::downgrade(data);
            let (first, last) = if base_first { (base, map) } else { (map, base) };
            drop(first);
            assert_eq!(weak.strong_count(), 1);
            std::thread::spawn(move || drop(last)).join().unwrap();
            assert_eq!(weak.strong_count(), 0);
        }
    }

    #[test]
    #[ignore = "Set HDR_VIEWER_HEIF_SAMPLES to a directory with 10-bit pq.avif and hlg-test.heic"]
    fn native_planes_survive_decoder_and_worker() {
        let dir = std::path::PathBuf::from(std::env::var_os("HDR_VIEWER_HEIF_SAMPLES").unwrap());
        for (name, pq) in [("pq.avif", true), ("hlg-test.heic", false)] {
            let path = dir.join(name);
            let direct = decode(&path).unwrap();
            let image = std::thread::spawn(move || {
                let data = std::fs::read(&path).unwrap();
                read(&path, Some(data), &mut Origin::default(), None)
                    .unwrap()
                    .ready()
                    .unwrap()
            })
            .join()
            .unwrap();
            let Pixels::Heif(plane) = image.pixels else {
                panic!()
            };
            assert_eq!((plane.pq, plane.hlg, plane.bt2020), (pq, !pq, true));
            assert_eq!(plane.bits, 10);
            assert!(plane.stride() >= plane.width() * 8);
            // Check a real pixel after the worker and local context are gone.
            let sample = unsafe { ptr::read_unaligned(plane.data().cast::<[u16; 4]>()) };
            assert!(sample.iter().all(|v| *v <= 1023));
            assert_eq!(sample[3], 1023);
            let Pixels::Heif(other) = direct.pixels else {
                panic!()
            };
            assert_eq!(
                (plane.width, plane.height, plane.bits, plane.nclx),
                (other.width, other.height, other.bits, other.nclx)
            );
            for y in 0..plane.height as usize {
                // Compare visible samples only. Allocator padding is unspecified.
                fn row(p: &Plane, y: usize) -> &[u8] {
                    assert!(y < p.height as usize && p.bits == 10);
                    // SAFETY: the active 10-bit RGBA sample area is within
                    // the plane's validated stride, for this borrowed row.
                    unsafe {
                        std::slice::from_raw_parts(
                            p.data.cast::<u8>().add(y * p.stride as usize),
                            p.width as usize * 8,
                        )
                    }
                }
                assert!(row(&plane, y) == row(&other, y), "{name} row {y}");
            }
        }
    }
}
