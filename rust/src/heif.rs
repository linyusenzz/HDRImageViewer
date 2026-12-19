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
mod profile;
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
    heif_image_handle_has_alpha_channel(Handle) -> i32;
    heif_image_handle_get_luma_bits_per_pixel(Handle) -> i32;
    heif_image_handle_get_nclx_color_profile(Handle, *mut *mut Nclx) -> Error;
    heif_image_handle_get_raw_color_profile_size(Handle) -> usize;
    heif_image_handle_get_raw_color_profile(Handle, *mut c_void) -> Error;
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
    Full(Option<u64>),
    Filmstrip,
}

pub fn decode_for_view(
    path: &Path,
    input: std::io::BufReader<std::fs::File>,
    origin: &mut Origin,
    request: Request,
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
        return read(path, Some(bytes), origin, request);
    }
    drop(input);
    read(path, None, origin, request)
}

fn read(
    path: &Path,
    bytes: Option<Vec<u8>>,
    origin: &mut Origin,
    request: Request,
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
        let limit = match request {
            Request::Full(limit) => limit,
            Request::Filmstrip => None,
        };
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
            icc: base.icc,
            map: None,
            tmap: None,
        };
        // The filmstrip uses only the base plane and its transfer. An unknown
        // SDR gamut still needs auxiliary detection for Apple's Display P3 fallback.
        let gamut = base.profile_gamut();
        let hdr_base = base.pq || base.hlg;
        if matches!(request, Request::Filmstrip) && (hdr_base || gamut.is_some()) {
            return Ok(Load::Ready(primary));
        }
        let map_pair = if hdr_base {
            decode_tmap(api, &context, base, path, true)
        } else {
            decode_map(api, &context, base, path)
        };
        if let Some((map, mut meta, map_id, tmap)) = map_pair {
            *origin = Origin::Heif {
                primary: id,
                nclx: base.nclx,
                icc: base.icc,
                map: Some(map_id),
                tmap,
            };
            meta.base_gamut = gamut.unwrap_or(if meta.apple { 1. } else { 0. });
            meta.rec709 = base.rec709;
            return Ok(Load::Ready(crate::gain::Pair::combine(primary, map, meta)));
        }
        Ok(Load::Ready(primary))
    }
}

fn should_attach_gain_map(hdr_base: bool, meta: &crate::gain::Metadata) -> bool {
    !hdr_base || meta.headroom[0] > meta.headroom[1]
}

fn decode_tmap(
    api: &Api,
    context: &Owned,
    base: &Plane,
    path: &Path,
    hdr_base: bool,
) -> Option<(Image, crate::gain::Metadata, u32, Option<u32>)> {
    // SAFETY: the primary handle remains live for all tmap/auxiliary lookups.
    // The auxiliary plane retains its own handle and shared input.
    unsafe {
        let (item, id, mut meta) = tmap(api, context, &base.handle)?;
        if !should_attach_gain_map(hdr_base, &meta) {
            return None;
        }
        let mut raw = ptr::null_mut();
        if (api.heif_context_get_image_handle)(context.0, id, &mut raw).code == 0
            && let Ok(aux) = Owned::new(raw, api.heif_image_handle_release)
            && let Ok(Load::Ready(map)) = decode_plane(api, aux, &base.input, None)
        {
            if !meta.use_base
                && let Some(gamut) =
                    properties::alternate(path, base.input.as_deref().map(Vec::as_slice), item)
            {
                meta.alternate_gamut = gamut;
            }
            return Some((map, meta, id, Some(item)));
        }
    }
    None
}

fn decode_map(
    api: &Api,
    context: &Owned,
    base: &Plane,
    path: &Path,
) -> Option<(Image, crate::gain::Metadata, u32, Option<u32>)> {
    if let Some(found) = decode_tmap(api, context, base, path, false) {
        return Some(found);
    }
    let primary = &base.handle;
    // SAFETY: the primary handle remains live for all auxiliary lookups.
    // Either type of auxiliary plane retains its own handle and shared input.
    unsafe {
        let mut ids = [0; 32];
        let n = (api.heif_image_handle_get_list_of_auxiliary_image_IDs)(
            primary.0,
            0,
            ids.as_mut_ptr(),
            ids.len() as i32,
        );
        let count = usize::try_from(n).unwrap_or(0).min(ids.len());
        let mut primary_mime = None;
        for &id in &ids[..count] {
            let mut raw = ptr::null_mut();
            if (api.heif_image_handle_get_auxiliary_image_handle)(primary.0, id, &mut raw).code != 0
            {
                continue;
            }
            let Ok(aux) = Owned::new(raw, api.heif_image_handle_release) else {
                continue;
            };
            let mut kind = ptr::null();
            if (api.heif_image_handle_get_auxiliary_type)(aux.0, &mut kind).code != 0
                || kind.is_null()
            {
                continue;
            }
            let aux_kind = classify_aux_type(CStr::from_ptr(kind).to_bytes());
            (api.heif_image_handle_release_auxiliary_type)(aux.0, &mut kind);
            let Some(is_apple_aux) = aux_kind else {
                continue;
            };
            let primary_xmp =
                primary_mime.get_or_insert_with(|| read_metadata_blocks(api, primary, c"mime"));
            let aux_xmp = read_metadata_blocks(api, &aux, c"mime");
            let Some(mut meta) = resolve_aux_metadata(
                is_apple_aux,
                primary_xmp.iter().map(Vec::as_slice),
                aux_xmp.iter().map(Vec::as_slice),
                || find_metadata(api, primary, c"Exif", crate::apple::maker),
                || find_metadata(api, &aux, c"Exif", crate::apple::maker),
            ) else {
                continue;
            };
            if let Ok(Load::Ready(map)) = decode_plane(api, aux, &base.input, None) {
                if !meta.use_base
                    && let Pixels::Heif(p) = &map.pixels
                    && let Some(gamut) = p.profile_gamut()
                {
                    meta.alternate_gamut = gamut;
                }
                return Some((map, meta, id, None));
            }
        }
    }
    None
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
    const ISO_NS: &str = "http://ns.iso.org/iso21496-1/1.0/";
    const ADOBE_NS: &str = "http://ns.adobe.com/hdr-gain-map/1.0/";
    let slice = crate::apple::xmp_slice(bytes)?;
    let text = String::from_utf8_lossy(slice);
    let doc = roxmltree::Document::parse(text.trim_end_matches('\0')).ok()?;
    for ns in [ISO_NS, ADOBE_NS] {
        if let Some(meta) = parse_xmp_namespace(&doc, ns) {
            return Some(meta);
        }
    }
    None
}

fn parse_xmp_namespace(doc: &roxmltree::Document<'_>, ns: &str) -> Option<crate::gain::Metadata> {
    let field = |keys: &[&str]| {
        keys.iter().find_map(|&key| {
            doc.descendants().find_map(|n| {
                if let Some(v) = n.attribute((ns, key)) {
                    return Some(v.to_owned());
                }
                n.has_tag_name((ns, key)).then(|| {
                    n.descendants()
                        .filter(|n| n.is_text())
                        .filter_map(|n| n.text())
                        .collect::<Vec<_>>()
                        .join(" ")
                })
            })
        })
    };
    // A primary XMP packet with only Version is not reconstruction metadata.
    field(&["GainMapMax"])?;
    let number = |keys: &[&str], default: f32| {
        field(keys).map_or(Some(default), |s| s.trim().parse::<f32>().ok())
    };
    let flag = |keys: &[&str], default: bool| {
        field(keys).map_or(default, |s| {
            s.trim().eq_ignore_ascii_case("true") || s.trim() == "1"
        })
    };
    let specs: [(&[&str], f32); 5] = [
        (&["GainMapMin"], 0.0),
        (&["GainMapMax"], 1.0),
        (&["Gamma"], 1.0),
        (&["OffsetSDR", "OffsetSdr"], 1.0 / 64.0),
        (&["OffsetHDR", "OffsetHdr"], 1.0 / 64.0),
    ];
    let mut params = [[0.0; 4]; 5];
    for (row, (keys, default)) in params.iter_mut().zip(specs) {
        let Some(values) = field(keys) else {
            row[..3].fill(default);
            continue;
        };
        let channels = values
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|s| !s.is_empty())
            .map(|s| s.parse::<f32>())
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        match channels.as_slice() {
            [v] => row[..3].fill(*v),
            [_, _, _] => row[..3].copy_from_slice(&channels),
            _ => return None,
        }
    }
    let headroom = [
        number(&["HDRCapacityMin", "HdrCapacityMin"], 0.0)?,
        number(&["HDRCapacityMax", "HdrCapacityMax"], params[1][0])?,
    ];
    let [a, b] = headroom;
    let valid = params
        .iter()
        .flatten()
        .all(|v| v.is_finite() && v.abs() <= 64.0)
        && (0..3).all(|i| params[2][i] > 0.0 && params[0][i] <= params[1][i])
        && (0.0..=64.0).contains(&a)
        && (0.0..=64.0).contains(&b);
    if !valid {
        return None;
    }
    let mut result = crate::gain::Metadata {
        params,
        headroom,
        apple: false,
        use_base: flag(&["UseBaseColorSpace"], true),
        base_gamut: 0.0,
        alternate_gamut: 1.0,
        rec709: false,
        base_managed: false,
    };
    if flag(&["BaseRenditionIsHDR", "BaseRenditionIsHdr"], false) {
        result.headroom.reverse();
        result.params.swap(3, 4);
        // The same map now describes the inverse transform.
        for row in &mut result.params[..2] {
            for v in row {
                *v = -*v;
            }
        }
    }
    Some(result)
}

fn read_metadata_blocks(api: &Api, handle: &Owned, kind: &CStr) -> Vec<Vec<u8>> {
    const MAX_TOTAL: usize = 16 * 1024 * 1024;
    let mut blocks = Vec::new();
    let mut total = 0usize;
    // SAFETY: handle is live; libheif writes exactly the advertised metadata
    // size into each output buffer.
    unsafe {
        let mut ids = [0; 16];
        let n = (api.heif_image_handle_get_list_of_metadata_block_IDs)(
            handle.0,
            kind.as_ptr(),
            ids.as_mut_ptr(),
            ids.len() as i32,
        );
        let count = usize::try_from(n).unwrap_or(0).min(ids.len());
        for &id in &ids[..count] {
            let size = (api.heif_image_handle_get_metadata_size)(handle.0, id);
            if !(1..=4 * 1024 * 1024).contains(&size) || total + size > MAX_TOTAL {
                continue;
            }
            let mut data = vec![0u8; size];
            if (api.heif_image_handle_get_metadata)(handle.0, id, data.as_mut_ptr().cast()).code
                != 0
            {
                continue;
            }
            total += size;
            blocks.push(data);
        }
    }
    blocks
}

fn find_metadata<T>(
    api: &Api,
    handle: &Owned,
    kind: &CStr,
    mut parse: impl FnMut(&[u8]) -> Option<T>,
) -> Option<T> {
    // SAFETY: handle is live; libheif writes exactly the advertised metadata
    // size into the output buffer.
    unsafe {
        let mut ids = [0; 16];
        let n = (api.heif_image_handle_get_list_of_metadata_block_IDs)(
            handle.0,
            kind.as_ptr(),
            ids.as_mut_ptr(),
            ids.len() as i32,
        );
        let count = usize::try_from(n).unwrap_or(0).min(ids.len());
        for &id in &ids[..count] {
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
            if let Some(found) = parse(&data) {
                return Some(found);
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
        let from_handle = status.code == 0 && !profile.is_null();
        if !from_handle {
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
        let resolved = profile::resolve(api, &handle, nclx, from_handle);
        let plane = Plane {
            _image: image,
            // Requesting interleaved RGBA also produces an alpha byte for
            // opaque photos. Ask about the source before moving its handle.
            has_alpha: (api.heif_image_handle_has_alpha_channel)(handle.0) != 0,
            handle,
            input: input.clone(),
            // Never label libheif's inferred stream defaults as a box
            // supplied by the container in the diagnostic panel.
            nclx: if from_handle { nclx } else { None },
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
