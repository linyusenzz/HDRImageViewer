//! libheif 1.23 primary images and ISO gain maps. The decoder owns the pixels until
//! D3D11 has consumed the initial texture data. No full-size CPU copy is made.
use crate::decode::{Image, Load, Origin, Pixels, check_cancelled, plane_size};
use std::{
    ffi::{CStr, CString, c_char, c_void},
    path::Path,
    ptr,
    sync::Arc,
};

mod encode;
mod planar;
mod profile;
mod properties;
pub use encode::{avif, heic};
pub(crate) use planar::{Sampling, Yuv};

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
    heif_image_handle_get_list_of_thumbnail_IDs(Handle,*mut u32,i32)->i32;
    heif_image_handle_get_thumbnail(Handle,u32,*mut Handle)->Error;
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
    heif_image_handle_has_alpha_channel(Handle) -> i32;
    heif_image_handle_get_luma_bits_per_pixel(Handle) -> i32;
    heif_image_handle_get_preferred_decoding_colorspace(Handle, *mut i32, *mut i32) -> Error;
    heif_image_handle_get_nclx_color_profile(Handle, *mut *mut Nclx) -> Error;
    heif_image_handle_get_raw_color_profile_size(Handle) -> usize;
    heif_image_handle_get_raw_color_profile(Handle, *mut c_void) -> Error;
    heif_decode_image(Handle, *mut Handle, i32, i32, Handle) -> Error;
    heif_decoding_options_alloc() -> Handle;
    heif_decoding_options_free(Handle);
    heif_image_get_colorspace(Handle) -> i32;
    heif_image_get_chroma_format(Handle) -> i32;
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
    // Planar and interleaved storage are mutually exclusive.
    yuv: Option<Box<Yuv>>,
    data: *const c_void,
    width: u32,
    height: u32,
    stride: u32,
    pub bits: u32,
    pub has_alpha: bool,
    nclx: Option<[i32; 4]>,
    icc: bool,
    pub pq: bool,
    pub hlg: bool,
    pub rec709: bool,
    pub bt2020: bool,
    pub p3: bool,
    #[cfg(test)]
    bt709: bool,
    gamut: Option<f32>,
    linear: bool,
}

// SAFETY: decoding and metadata access finish before handoff. Each plane
// uniquely owns its image and handle. The handles share libheif's ref-counted
// context and only release it after handoff. The shared input is immutable.
unsafe impl Send for Plane {}

impl Plane {
    pub(crate) fn yuv(&self) -> Option<&Yuv> {
        self.yuv.as_deref()
    }

    #[cfg(test)]
    fn base_gamut(&self) -> Option<f32> {
        self.gamut
    }

    pub fn profile_gamut(&self) -> Option<f32> {
        self.gamut
    }

    pub fn is_linear(&self) -> bool {
        self.linear
    }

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
    read(path, None, &mut Origin::default(), Request::Full(None))?
        .ready()
        .ok_or_else(|| tr!(LoadingCancelled).into())
}

pub enum Request {
    Display(Option<u64>),
    #[cfg(test)]
    Full(Option<u64>),
    Filmstrip,
    Embedded,
}

/// The main decoder is already running. Probe the seekable container and
/// accept a small, matching thumbnail only, never another primary plane.
pub(crate) fn opening_thumbnail(path: &Path, cancelled: &dyn Fn() -> bool) -> Option<Image> {
    read_checked(
        path,
        None,
        &mut Origin::default(),
        Request::Embedded,
        cancelled,
    )
    .ok()?
    .ready()
}

pub fn decode_for_view(
    path: &Path,
    input: std::io::BufReader<std::fs::File>,
    origin: &mut Origin,
    request: Request,
    cancelled: &dyn Fn() -> bool,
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
        return read_checked(path, Some(bytes), origin, request, cancelled);
    }
    drop(input);
    read_checked(path, None, origin, request, cancelled)
}

#[cfg(test)]
fn read(
    path: &Path,
    bytes: Option<Vec<u8>>,
    origin: &mut Origin,
    request: Request,
) -> Result<Load<Image>, String> {
    read_checked(path, bytes, origin, request, &|| false)
}

fn read_checked(
    path: &Path,
    bytes: Option<Vec<u8>>,
    origin: &mut Origin,
    request: Request,
    cancelled: &dyn Fn() -> bool,
) -> Result<Load<Image>, String> {
    check_cancelled(cancelled)?;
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
        check_cancelled(cancelled)?;
        let id = (api.heif_image_handle_get_item_id)(handle.0);
        let limit = match request {
            Request::Display(limit) => limit,
            #[cfg(test)]
            Request::Full(limit) => limit,
            Request::Filmstrip | Request::Embedded => {
                let embedded = matches!(request, Request::Embedded);
                let limit = embedded.then_some(8 * 1024 * 1024);
                if let Some(mut thumb) = thumbnail(api, &handle, &input, limit, cancelled)? {
                    let Pixels::Heif(plane) = &mut thumb.pixels else {
                        unreachable!()
                    };
                    if needs_p3(api, &context, &handle, plane) {
                        plane.gamut = Some(1.);
                        plane.p3 = true;
                    }
                    *origin = Origin::Heif {
                        primary: id,
                        nclx: handle_nclx(api, &handle),
                        icc: (api.heif_image_handle_get_raw_color_profile_size)(handle.0) != 0,
                        map: None,
                        tmap: None,
                    };
                    return Ok(Load::Ready(thumb));
                }
                if embedded {
                    return Err(tr!(MissingData).into());
                }
                None
            }
        };
        check_cancelled(cancelled)?;
        // Filmstrip first tries the embedded thumbnail above. If it needs
        // the primary, convert only the sample taps used by the small BMP.
        if matches!(request, Request::Display(_) | Request::Filmstrip)
            && let Some(planar) = planar::decode(api, &context, &handle, limit, cancelled)?
        {
            return Ok(match planar {
                Load::Ready(decoded) => {
                    *origin = Origin::Heif {
                        primary: id,
                        nclx: Some(decoded.tags),
                        icc: false,
                        map: None,
                        tmap: None,
                    };
                    Load::Ready(decoded.finish(handle, input))
                }
                Load::OverBudget(bytes) => Load::OverBudget(bytes),
                Load::Offline => Load::Offline,
            });
        }
        check_cancelled(cancelled)?;
        let mut primary = match decode_plane(api, handle, &input, limit)? {
            Load::Ready(image) => image,
            skipped => return Ok(skipped),
        };
        check_cancelled(cancelled)?;
        let cost = primary.texture_bytes();
        let Pixels::Heif(base) = &mut primary.pixels else {
            unreachable!()
        };
        *origin = Origin::Heif {
            primary: id,
            nclx: base.nclx,
            icc: base.icc,
            map: None,
            tmap: None,
        };
        if matches!(request, Request::Filmstrip) {
            if needs_p3(api, &context, &base.handle, base) {
                base.gamut = Some(1.);
                base.p3 = true;
            }
            return Ok(Load::Ready(primary));
        }
        let remaining = limit.map(|available| available - cost);
        let result = decode_map(api, &context, base, path, remaining, cancelled);
        check_cancelled(cancelled)?;
        let (map, mut meta, map_id, tmap) = match result {
            Ok(Some(pair)) => pair,
            Ok(None) => return Ok(Load::Ready(primary)),
            Err(bytes) => return Ok(Load::OverBudget(cost + bytes)),
        };
        *origin = Origin::Heif {
            primary: id,
            nclx: base.nclx,
            icc: base.icc,
            map: Some(map_id),
            tmap,
        };
        meta.base_gamut = base
            .profile_gamut()
            .unwrap_or(if meta.apple { 1. } else { 0. });
        meta.rec709 = base.rec709;
        Ok(Load::Ready(crate::gain::Pair::combine(primary, map, meta)))
    }
}

fn nclx_tags(api: &Api, profile: *mut Nclx) -> Option<[i32; 4]> {
    if profile.is_null() {
        return None;
    }
    // SAFETY: both nclx getters return a fresh profile with this release.
    unsafe {
        let tags = [
            (*profile).primaries,
            (*profile).transfer,
            (*profile).matrix,
            (*profile).full_range as i32,
        ];
        (api.heif_nclx_color_profile_free)(profile);
        Some(tags)
    }
}

fn handle_nclx(api: &Api, handle: &Owned) -> Option<[i32; 4]> {
    let mut profile = ptr::null_mut();
    // SAFETY: this handle stays live throughout the query.
    let status = unsafe { (api.heif_image_handle_get_nclx_color_profile)(handle.0, &mut profile) };
    if status.code == 0 {
        nclx_tags(api, profile)
    } else {
        None
    }
}

// Only trust fully declared transfers for quick album filtering. A tmap,
// vendor auxiliary or missing transfer needs the ordinary decoder.
pub(crate) fn album_info(path: &Path, classify: bool) -> Option<crate::decode::facts::Info> {
    let api = Api::get().ok()?;
    let file = CString::new(path.to_str()?).ok()?;
    // SAFETY: the primary handle drops before the parent context, and
    // the seekable file stays alive throughout every metadata query.
    unsafe {
        let context = Owned::new((api.heif_context_alloc)(), api.heif_context_free).ok()?;
        (api.heif_context_set_maximum_image_size_limit)(context.0, 16384);
        (api.heif_context_read_from_file)(context.0, file.as_ptr(), ptr::null_mut())
            .check()
            .ok()?;
        let mut raw = ptr::null_mut();
        (api.heif_context_get_primary_image_handle)(context.0, &mut raw)
            .check()
            .ok()?;
        let primary = Owned::new(raw, api.heif_image_handle_release).ok()?;
        let w = u32::try_from((api.heif_image_handle_get_width)(primary.0)).ok()?;
        let h = u32::try_from((api.heif_image_handle_get_height)(primary.0)).ok()?;
        if w == 0 || h == 0 {
            return None;
        }
        let hdr = if classify {
            let tags = handle_nclx(api, &primary)?;
            if tmap(api, &context, &primary).is_some()
                || auxiliaries(api, &primary, false).next().is_some()
            {
                return None;
            }
            match profile::resolve(api, &primary, Some(tags), true).transfer {
                16 | 18 | 8 => true,
                1 | 6 | 13 | 14 | 15 => false,
                _ => return None,
            }
        } else {
            false
        };
        Some(crate::decode::facts::Info::new(w, h, hdr, false))
    }
}

fn thumbnail_size([w, h]: [i32; 2], [tw, th]: [i32; 2]) -> bool {
    // Allow rounding to integral dimensions, but never a differently cropped
    // or rotated thumbnail. Preserve the primary aspect in the filmstrip.
    tw.max(th) >= 240
        && tw > 0
        && th > 0
        && tw <= w
        && th <= h
        && (i64::from(w) * i64::from(th) - i64::from(h) * i64::from(tw)).abs()
            <= i64::from(w.max(h))
}

fn thumbnail_color(a: profile::Resolved, b: profile::Resolved) -> bool {
    a.gamut == b.gamut && a.transfer == b.transfer && (a.gamut.is_some() || (!a.icc && !b.icc))
}

fn thumbnail_allowed(color: profile::Resolved, depth: i32) -> bool {
    // A high-bit-depth primary can carry HDR tags only in the compressed
    // stream. Don't infer those from a separate thumbnail stream.
    (color.gamut.is_some() && !matches!(color.transfer, 0 | 2))
        || (depth == 8 && !color.icc && matches!(color.transfer, 0 | 1 | 2 | 6 | 13 | 14 | 15))
}

fn decoded_color(expected: profile::Resolved, gamut: Option<f32>, flags: [bool; 4]) -> bool {
    let transfer = expected.transfer;
    expected.gamut == gamut
        && flags
            == [
                transfer == 16,
                transfer == 18,
                matches!(transfer, 1 | 6 | 14 | 15),
                transfer == 8,
            ]
}

fn thumbnail(
    api: &Api,
    primary: &Owned,
    input: &Option<Arc<Vec<u8>>>,
    limit: Option<u64>,
    cancelled: &dyn Fn() -> bool,
) -> Result<Option<Image>, String> {
    // SAFETY: thumbnail handles share the live native context. Each returned
    // plane owns its own handle and retains the shared input.
    unsafe {
        let mut ids = [0; 32];
        let n = (api.heif_image_handle_get_list_of_thumbnail_IDs)(
            primary.0,
            ids.as_mut_ptr(),
            ids.len() as i32,
        );
        if n <= 0 {
            return Ok(None);
        }
        let size = |h: &Owned| {
            [
                (api.heif_image_handle_get_width)(h.0),
                (api.heif_image_handle_get_height)(h.0),
            ]
        };
        let color = |h: &Owned| {
            let nclx = handle_nclx(api, h);
            profile::resolve(api, h, nclx, nclx.is_some())
        };
        let dimensions = size(primary);
        let alpha = (api.heif_image_handle_has_alpha_channel)(primary.0);
        let depth = (api.heif_image_handle_get_luma_bits_per_pixel)(primary.0);
        let mut primary_color = None;
        for &id in ids.iter().take(n as usize) {
            check_cancelled(cancelled)?;
            let mut raw = ptr::null_mut();
            if (api.heif_image_handle_get_thumbnail)(primary.0, id, &mut raw).code != 0 {
                continue;
            }
            let Ok(thumb) = Owned::new(raw, api.heif_image_handle_release) else {
                continue;
            };
            let thumbnail_dims = size(&thumb);
            if (limit.is_some() && thumbnail_dims[0].max(thumbnail_dims[1]) > 1024)
                || !thumbnail_size(dimensions, thumbnail_dims)
                || (api.heif_image_handle_has_alpha_channel)(thumb.0) != alpha
            {
                continue;
            }
            let expected = *primary_color.get_or_insert_with(|| color(primary));
            if !thumbnail_allowed(expected, depth) {
                return Ok(None);
            }
            if !thumbnail_color(expected, color(&thumb)) {
                continue;
            }
            check_cancelled(cancelled)?;
            if let Ok(Load::Ready(image)) = decode_plane(api, thumb, input, limit)
                && thumbnail_size(dimensions, [image.width as i32, image.height as i32])
                && let Pixels::Heif(p) = &image.pixels
                && decoded_color(expected, p.gamut, [p.pq, p.hlg, p.rec709, p.linear])
            {
                check_cancelled(cancelled)?;
                return Ok(Some(image));
            }
        }
    }
    Ok(None)
}

fn needs_p3(api: &Api, context: &Owned, primary: &Owned, plane: &Plane) -> bool {
    !plane.pq
        && !plane.hlg
        && plane.gamut.is_none()
        && tmap(api, context, primary).is_none()
        && auxiliaries(api, primary, true)
            .next()
            .is_some_and(|(_, meta, _)| meta.apple)
}

fn should_attach_gain_map(hdr_base: bool, meta: &crate::gain::Metadata) -> bool {
    !hdr_base || meta.headroom[0] > meta.headroom[1]
}

type Gain = (Image, crate::gain::Metadata, u32, Option<u32>);

// An invalid optional map falls back to the base. Budget rejection must
// instead reach the cache with the full texture cost.
fn auxiliary_plane(
    api: &Api,
    aux: Owned,
    base: &Plane,
    limit: Option<u64>,
) -> Result<Option<Image>, u64> {
    match decode_plane(api, aux, &base.input, limit) {
        Ok(Load::Ready(image)) => Ok(Some(image)),
        Ok(Load::OverBudget(bytes)) => Err(bytes),
        _ => Ok(None),
    }
}

fn decode_tmap(
    api: &Api,
    context: &Owned,
    base: &Plane,
    path: &Path,
    limit: Option<u64>,
    cancelled: &dyn Fn() -> bool,
) -> Result<Option<Gain>, u64> {
    // SAFETY: the primary handle remains live for all tmap/auxiliary lookups.
    // The auxiliary plane retains its own handle and shared input.
    unsafe {
        let Some((item, id, mut meta)) = tmap(api, context, &base.handle) else {
            return Ok(None);
        };
        if !should_attach_gain_map(base.pq || base.hlg, &meta) {
            return Ok(None);
        }
        let mut raw = ptr::null_mut();
        if (api.heif_context_get_image_handle)(context.0, id, &mut raw).code == 0
            && let Ok(aux) = Owned::new(raw, api.heif_image_handle_release)
            && !cancelled()
            && let Some(map) = auxiliary_plane(api, aux, base, limit)?
        {
            if !meta.use_base
                && !cancelled()
                && let Some(gamut) =
                    properties::alternate(path, base.input.as_deref().map(Vec::as_slice), item)
            {
                meta.alternate_gamut = gamut;
            }
            return Ok(Some((map, meta, id, Some(item))));
        }
    }
    Ok(None)
}

fn decode_map(
    api: &Api,
    context: &Owned,
    base: &Plane,
    path: &Path,
    limit: Option<u64>,
    cancelled: &dyn Fn() -> bool,
) -> Result<Option<Gain>, u64> {
    let tmap = decode_tmap(api, context, base, path, limit, cancelled)?;
    if tmap.is_some() || base.pq || base.hlg || cancelled() {
        return Ok(tmap);
    }
    for (aux, mut meta, id) in auxiliaries(api, &base.handle, false) {
        if cancelled() {
            break;
        }
        if let Some(map) = auxiliary_plane(api, aux, base, limit)? {
            if !meta.use_base
                && let Pixels::Heif(p) = &map.pixels
                && let Some(gamut) = p.profile_gamut()
            {
                meta.alternate_gamut = gamut;
            }
            return Ok(Some((map, meta, id, None)));
        }
    }
    Ok(None)
}

fn auxiliaries(
    api: &Api,
    primary: &Owned,
    gamut_only: bool,
) -> impl Iterator<Item = (Owned, crate::gain::Metadata, u32)> {
    // SAFETY: both references outlive this lazy iterator and its metadata reads.
    unsafe {
        let mut ids = [0; 32];
        let n = (api.heif_image_handle_get_list_of_auxiliary_image_IDs)(
            primary.0,
            0,
            ids.as_mut_ptr(),
            ids.len() as i32,
        );
        let mut primary_mime = None;
        let headroom = move |handle: &Owned| {
            if gamut_only {
                return None;
            }
            metadata_blocks(api, handle, c"Exif", usize::MAX)
                .find_map(|bytes| crate::apple::maker(&bytes))
        };
        let mime = |handle: &Owned| {
            metadata_blocks(api, handle, c"mime", 16 * 1024 * 1024).collect::<Vec<_>>()
        };
        ids.into_iter()
            .take(n.max(0) as usize)
            .filter_map(move |id| {
                let mut raw = ptr::null_mut();
                if (api.heif_image_handle_get_auxiliary_image_handle)(primary.0, id, &mut raw).code
                    != 0
                {
                    return None;
                }
                let aux = Owned::new(raw, api.heif_image_handle_release).ok()?;
                let mut kind = ptr::null();
                if (api.heif_image_handle_get_auxiliary_type)(aux.0, &mut kind).code != 0
                    || kind.is_null()
                {
                    return None;
                }
                let aux_kind = classify_aux_type(CStr::from_ptr(kind).to_bytes());
                (api.heif_image_handle_release_auxiliary_type)(aux.0, &mut kind);
                let is_apple_aux = aux_kind?;
                let primary_xmp = primary_mime.get_or_insert_with(|| mime(primary));
                let aux_xmp = mime(&aux);
                let meta = resolve_aux_metadata(
                    is_apple_aux,
                    primary_xmp.iter().map(Vec::as_slice),
                    aux_xmp.iter().map(Vec::as_slice),
                    || headroom(primary),
                    || headroom(&aux),
                )?;
                Some((aux, meta, id))
            })
    }
}

fn contains_ascii_ignore_case(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty()
        && haystack
            .windows(needle.len())
            .any(|w| w.eq_ignore_ascii_case(needle))
}

fn classify_aux_type(aux_type: &[u8]) -> Option<bool> {
    if contains_ascii_ignore_case(aux_type, crate::apple::AUX) {
        Some(true)
    } else if contains_ascii_ignore_case(aux_type, b"gain") {
        Some(false)
    } else {
        None
    }
}

fn resolve_aux_metadata<'a>(
    is_apple_aux: bool,
    primary_mime: impl IntoIterator<Item = &'a [u8]>,
    aux_mime: impl IntoIterator<Item = &'a [u8]>,
    primary_exif: impl FnOnce() -> Option<f32>,
    aux_exif: impl FnOnce() -> Option<f32>,
) -> Option<crate::gain::Metadata> {
    let mut apple_xmp = None;
    for block in primary_mime.into_iter().chain(aux_mime) {
        if let Some(meta) = xmp_gain_metadata(block) {
            return Some(meta);
        }
        if apple_xmp.is_none() {
            apple_xmp = crate::apple::xmp(block);
        }
    }
    if let Some(ratio) = apple_xmp {
        return Some(crate::apple::metadata(ratio));
    }
    if is_apple_aux {
        let ratio = primary_exif().or_else(aux_exif).unwrap_or(8.0);
        return Some(crate::apple::metadata(ratio));
    }
    None
}

fn xmp_gain_metadata(bytes: &[u8]) -> Option<crate::gain::Metadata> {
    let text = String::from_utf8_lossy(crate::apple::xmp_slice(bytes)?);
    crate::gain::Metadata::xmp(&text)
}

fn metadata_blocks(
    api: &Api,
    handle: &Owned,
    kind: &CStr,
    mut remaining: usize,
) -> impl Iterator<Item = Vec<u8>> {
    // SAFETY: the borrowed handle remains live and immutable. On success
    // libheif copies exactly the reported size. Publish only those bytes.
    unsafe {
        let mut ids = [0; 16];
        let n = (api.heif_image_handle_get_list_of_metadata_block_IDs)(
            handle.0,
            kind.as_ptr(),
            ids.as_mut_ptr(),
            ids.len() as i32,
        );
        ids.into_iter()
            .take(n.max(0) as usize)
            .filter_map(move |id| {
                let size = (api.heif_image_handle_get_metadata_size)(handle.0, id);
                if !(1..=4 * 1024 * 1024).contains(&size) || size > remaining {
                    return None;
                }
                let mut data = Vec::<u8>::with_capacity(size);
                if (api.heif_image_handle_get_metadata)(handle.0, id, data.as_mut_ptr().cast()).code
                    != 0
                {
                    return None;
                }
                data.set_len(size);
                remaining -= size;
                Some(data)
            })
    }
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
        // The auxiliary receives only the unused part of the primary's budget.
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

        if let Some(available) = limit
            && (width, height) != (w, h)
        {
            let bytes = plane_size(width as u32, height as u32, size as u64, false);
            if bytes > available {
                return Ok(Load::OverBudget(bytes));
            }
        }
        let declared = handle_nclx(api, &handle);
        let nclx = declared.or_else(|| {
            let mut profile = ptr::null_mut();
            let status = (api.heif_image_get_nclx_color_profile)(image.0, &mut profile);
            if status.code == 0 {
                nclx_tags(api, profile)
            } else {
                None
            }
        });
        let resolved = profile::resolve(api, &handle, nclx, declared.is_some());
        let plane = Plane {
            _image: image,
            yuv: None,
            // Requesting interleaved RGBA also produces an alpha byte for
            // opaque photos. Ask about the source before moving its handle.
            has_alpha: (api.heif_image_handle_has_alpha_channel)(handle.0) != 0,
            handle,
            input: input.clone(),
            // Never label libheif's inferred stream defaults as a box
            // supplied by the container in the diagnostic panel.
            nclx: declared,
            icc: resolved.icc,
            data,
            width: width as u32,
            height: height as u32,
            stride: stride as u32,
            bits: bits as u32,
            pq: resolved.transfer == 16,
            hlg: resolved.transfer == 18,
            rec709: matches!(resolved.transfer, 1 | 6 | 14 | 15),
            bt2020: resolved.gamut == Some(2.0),
            p3: resolved.gamut == Some(1.0),
            #[cfg(test)]
            bt709: resolved.gamut == Some(0.0),
            gamut: resolved.gamut,
            linear: resolved.transfer == 8,
        };
        Ok(Load::Ready(Image {
            width: plane.width(),
            height: plane.height(),
            has_alpha: plane.has_alpha,
            pixels: Pixels::Heif(plane),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumbnail_preserves_geometry_transfer_and_gamut() {
        assert!(thumbnail_size([4000, 3000], [240, 180]));
        assert!(thumbnail_size([3000, 4000], [181, 240]));
        assert!(!thumbnail_size([4000, 3000], [239, 179]));
        assert!(!thumbnail_size([4000, 3000], [240, 240]));
        assert!(!thumbnail_size([4000, 3000], [180, 240]));
        let p3 = profile::Resolved {
            icc: true,
            gamut: Some(1.),
            transfer: 13,
        };
        assert!(thumbnail_color(p3, profile::Resolved { icc: false, ..p3 }));
        assert!(!thumbnail_color(
            p3,
            profile::Resolved { transfer: 16, ..p3 }
        ));
        assert!(!thumbnail_color(
            p3,
            profile::Resolved { gamut: None, ..p3 }
        ));
        assert!(!thumbnail_color(
            p3,
            profile::Resolved {
                gamut: Some(0.),
                ..p3
            }
        ));
        let untagged = profile::Resolved {
            icc: false,
            gamut: None,
            transfer: 2,
        };
        assert!(thumbnail_allowed(untagged, 8));
        assert!(!thumbnail_allowed(untagged, 10));
        assert!(!thumbnail_allowed(
            profile::Resolved {
                icc: true,
                ..untagged
            },
            8
        ));
        assert!(decoded_color(p3, Some(1.), [false; 4]));
        assert!(!decoded_color(p3, Some(0.), [false; 4]));
        for i in 0..4 {
            let mut flags = [false; 4];
            flags[i] = true;
            assert!(!decoded_color(p3, Some(1.), flags));
        }
    }

    #[test]
    fn gain_map_admission_includes_both_planes_and_honors_cancellation() {
        use crate::renderer::output::{Bitmap, ExportFormat, GainCodec};
        let mut encoded = Vec::new();
        let codec = GainCodec::Avif;
        crate::gain::encode(
            &mut encoded,
            Bitmap {
                format: ExportFormat::Gain(codec, false),
                width: 64,
                height: 64,
                pixels: [0, 60, 0, 60, 0, 60, 0, 60].repeat(64 * 64),
            },
            codec,
            false,
        )
        .unwrap();
        let load = |request, cancel: &dyn Fn() -> bool| {
            read_checked(
                Path::new("test.avif"),
                Some(encoded.clone()),
                &mut Origin::default(),
                request,
                cancel,
            )
        };
        let full = load(Request::Full(None), &|| false)
            .unwrap()
            .ready()
            .unwrap();
        let Pixels::Gain(pair) = &full.pixels else {
            panic!("missing gain map")
        };
        let required = full.texture_bytes();
        let preview = load(Request::Filmstrip, &|| false)
            .unwrap()
            .ready()
            .unwrap();
        assert!(matches!(preview.pixels, Pixels::Heif(_)));
        assert_eq!(preview.texture_bytes(), pair.base.texture_bytes());
        assert!(
            matches!(load(Request::Full(Some(required - 1)), &|| false), Ok(Load::OverBudget(n)) if n == required)
        );
        assert!(
            matches!(load(Request::Full(Some(required)), &|| false), Ok(Load::Ready(img)) if img.texture_bytes() == required)
        );
        let calls = std::cell::Cell::new(0);
        let cancelled = || {
            calls.set(calls.get() + 1);
            calls.get() >= 5
        };
        assert!(load(Request::Full(None), &cancelled).is_err());
    }

    #[test]
    #[ignore = "requires the pinned heif-enc encoder and libheif"]
    fn embedded_thumbnail_decodes_instead_of_primary() {
        use std::{fs, process::Command};
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let stem = std::env::temp_dir().join(format!("hdr-thumb-{}", std::process::id()));
        let png = stem.with_extension("png");
        let heic = stem.with_extension("heic");
        let mut encoder = png::Encoder::new(fs::File::create(&png).unwrap(), 512, 320);
        encoder.set_color(png::ColorType::Rgb);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&vec![125; 512 * 320 * 3])
            .unwrap();
        let result = Command::new(repo.join("external/encoders/x64/heif-enc.exe"))
            .args(["-t", "256", "-o"])
            .arg(&heic)
            .arg(&png)
            .output()
            .unwrap();
        fs::remove_file(png).unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let embedded = opening_thumbnail(&heic, &|| false).unwrap();
        assert_eq!((embedded.width, embedded.height), (256, 160));
        assert!(opening_thumbnail(&heic, &|| true).is_none());
        drop(embedded);
        let bytes = fs::read(&heic).unwrap();
        fs::remove_file(&heic).unwrap();
        let image = read(
            &heic,
            Some(bytes),
            &mut Origin::default(),
            Request::Filmstrip,
        )
        .unwrap()
        .ready()
        .unwrap();
        assert_eq!((image.width, image.height), (256, 160));
    }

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
        assert!(matches!(decode(&avif).unwrap().pixels, Pixels::Heif(p) if p.has_alpha));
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
        assert!(matches!(&pair.base.pixels, Pixels::Heif(p) if !p.has_alpha));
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
    fn aux_type_classification_and_xmp_precedence() {
        assert_eq!(classify_aux_type(crate::apple::AUX), Some(true));
        assert_eq!(
            classify_aux_type(b"URN:COM:APPLE:PHOTO:2020:AUX:HDRGAINMAP"),
            Some(true)
        );
        assert_eq!(
            classify_aux_type(b"urn:com:adobe:photo:2023:aux:hdrgainmap"),
            Some(false)
        );
        assert_eq!(classify_aux_type(b"urn:example:aux:GainMap"), Some(false));
        assert_eq!(
            classify_aux_type(b"urn:mpeg:mpegB:cicp:systems:auxiliary:alpha"),
            None
        );
        assert_eq!(classify_aux_type(b""), None);

        let adobe = br#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
            <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
            <rdf:Description xmlns:hdrgm="http://ns.adobe.com/hdr-gain-map/1.0/"
                hdrgm:Version="1.0" hdrgm:GainMapMin="-0.5" hdrgm:GainMapMax="3.0"
                hdrgm:Gamma="1.5" hdrgm:OffsetSDR="0.015625" hdrgm:OffsetHDR="0.03125"
                hdrgm:HDRCapacityMin="0" hdrgm:HDRCapacityMax="3.0" hdrgm:UseBaseColorSpace="false"/>
            </rdf:RDF></x:xmpmeta>"#;
        let iso = br#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
            <rdf:Description xmlns:iso="http://ns.iso.org/iso21496-1/1.0/"
                iso:Version="1.0" iso:OffsetSdr="0.01" iso:OffsetHdr="0.02"
                iso:HdrCapacityMin="0.25" iso:HdrCapacityMax="2.5">
                <iso:GainMapMax><rdf:Seq><rdf:li>1.5</rdf:li><rdf:li>2.0</rdf:li><rdf:li>2.5</rdf:li></rdf:Seq></iso:GainMapMax>
            </rdf:Description></rdf:RDF>"#;
        let version_only =
            br#"<x xmlns:g="http://ns.adobe.com/hdr-gain-map/1.0/" g:Version="1.0"/>"#;
        let apple_aux_xmp =
            br#"<x xmlns:a="http://ns.apple.com/HDRGainMap/1.0/" a:HDRGainMapHeadroom="4"/>"#;

        let parsed_adobe = xmp_gain_metadata(adobe).unwrap();
        assert!(!parsed_adobe.apple);
        assert!(!parsed_adobe.use_base);
        assert_eq!(parsed_adobe.params[0][0], -0.5);
        assert_eq!(parsed_adobe.params[1][0], 3.0);
        assert_eq!(parsed_adobe.params[2][0], 1.5);
        assert_eq!(parsed_adobe.headroom, [0.0, 3.0]);

        let parsed_iso = xmp_gain_metadata(iso).unwrap();
        assert!(!parsed_iso.apple);
        assert!(parsed_iso.use_base);
        assert_eq!(parsed_iso.params[1], [1.5, 2.0, 2.5, 0.0]);
        assert_eq!(parsed_iso.params[3][0], 0.01);
        assert_eq!(parsed_iso.params[4][0], 0.02);
        assert_eq!(parsed_iso.headroom, [0.25, 2.5]);

        assert!(xmp_gain_metadata(version_only).is_none());

        // Aux mime XMP beats primary Exif MakerNote (HDR-18).
        let from_aux_xmp = resolve_aux_metadata(
            true,
            std::iter::empty(),
            [apple_aux_xmp.as_slice()],
            || Some(7.37),
            || Some(6.0),
        )
        .unwrap();
        assert!(from_aux_xmp.apple);
        assert_eq!(from_aux_xmp.headroom, [0.0, 2.0]);

        // Adobe/ISO XMP beats Apple aux linear fallback even on Apple auxC (HDR-12).
        let adobe_on_apple = resolve_aux_metadata(
            true,
            [apple_aux_xmp.as_slice()],
            [iso.as_slice()],
            || Some(7.37),
            || None,
        )
        .unwrap();
        assert!(!adobe_on_apple.apple);
        assert_eq!(adobe_on_apple.headroom, [0.25, 2.5]);

        // Generic "gain" auxC accepts valid Adobe/ISO XMP and rejects missing/version-only XMP.
        let generic_ok = resolve_aux_metadata(
            false,
            [adobe.as_slice()],
            std::iter::empty(),
            || Some(7.37),
            || None,
        )
        .unwrap();
        assert!(!generic_ok.apple);
        assert_eq!(generic_ok.headroom, [0.0, 3.0]);

        assert!(
            resolve_aux_metadata(
                false,
                [version_only.as_slice()],
                std::iter::empty(),
                || Some(7.37),
                || Some(5.0),
            )
            .is_none()
        );

        // Apple auxC falls back to primary Exif -> aux Exif -> 8.0 when no XMP is present.
        let from_primary_exif = resolve_aux_metadata(
            true,
            std::iter::empty(),
            std::iter::empty(),
            || Some(4.0),
            || Some(2.0),
        )
        .unwrap();
        assert!(from_primary_exif.apple);
        assert_eq!(from_primary_exif.headroom, [0.0, 2.0]);

        let from_default = resolve_aux_metadata(
            true,
            std::iter::empty(),
            std::iter::empty(),
            || None,
            || None,
        )
        .unwrap();
        assert!(from_default.apple);
        assert_eq!(from_default.headroom, [0.0, 3.0]);
    }

    #[test]
    fn pq_and_hlg_base_attach_only_inverse_tmap_gain_maps() {
        let iso_meta = |base_headroom: u32, alt_headroom: u32, min_n: i32, max_n: i32| {
            let mut bytes = vec![0, 0, 0, 0, 0x40];
            for n in [base_headroom, alt_headroom] {
                bytes.extend(n.to_be_bytes());
                bytes.extend(1u32.to_be_bytes());
            }
            for n in [min_n, max_n, 1, 0, 0] {
                bytes.extend(n.to_be_bytes());
                bytes.extend(1u32.to_be_bytes());
            }
            crate::gain::Metadata::iso(&bytes).unwrap()
        };
        let forward = iso_meta(0, 2, 0, 2);
        let inverse = iso_meta(2, 0, -2, 0);
        let equal = iso_meta(1, 1, 0, 0);

        assert!(!inverse.base_managed);
        assert!(inverse.headroom[0] > inverse.headroom[1]);
        // SDR base accepts forward, inverse, and equal gain maps.
        assert!(should_attach_gain_map(false, &forward));
        assert!(should_attach_gain_map(false, &inverse));
        assert!(should_attach_gain_map(false, &equal));
        // PQ / HLG base attaches ONLY inverse gain maps (headroom[0] > headroom[1]).
        assert!(!should_attach_gain_map(true, &forward));
        assert!(should_attach_gain_map(true, &inverse));
        assert!(!should_attach_gain_map(true, &equal));
    }

    #[test]
    #[ignore = "requires HDR_VIEWER_INTEGRATION release sample files"]
    fn filmstrip_needs_only_the_color_tagged_base_of_a_gain_pair() {
        let root = Path::new(&std::env::var_os("HDR_VIEWER_INTEGRATION").unwrap()).join("codecs");
        for kind in ["Rgb", "Monochrome"] {
            for extension in ["avif", "heic"] {
                let path = root.join(format!("gainmap-{kind}.{extension}"));
                let still = crate::decode::preview(&path).unwrap();
                let Pixels::Heif(plane) = &still.pixels else {
                    panic!("unexpected auxiliary decode for {path:?}")
                };
                let full = crate::decode::load(&path).unwrap();
                let Pixels::Gain(pair) = &full.pixels else {
                    panic!("missing gain map for {path:?}")
                };
                assert_eq!(
                    (still.width, still.height),
                    (pair.base.width, pair.base.height)
                );
                assert_eq!(plane.base_gamut(), Some(pair.meta.base_gamut));
                assert_eq!(plane.rec709, pair.meta.rec709);
                assert!(!plane.pq && !plane.hlg);
                assert_eq!(still.texture_bytes(), pair.base.texture_bytes());
                assert!(still.texture_bytes() < full.texture_bytes());
            }
        }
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
            let damaged = |limit| {
                read(
                    &path,
                    Some(bytes.clone()),
                    &mut Origin::default(),
                    Request::Full(limit),
                )
            };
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
            let image = read(
                &gain,
                Some(bytes),
                &mut Origin::default(),
                Request::Full(None),
            )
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
                read(
                    &path,
                    Some(data),
                    &mut Origin::default(),
                    Request::Full(None),
                )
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
