//! libjxl decodes into a single upload buffer. The decoder applies orientation
//! and returns straight alpha. Keep encoded PQ/HLG values until GPU sampling.
use crate::{
    color::{self, Color},
    decode::{Image, Load, Pixels, Scratch, check_cancelled, pixel_count, plane_size},
    gain::Pair,
};
use std::{
    ffi::c_void,
    fs::File,
    io::{BufReader, Read},
    path::Path,
    ptr,
};

mod encode;
pub use encode::encode;
mod runner;
pub(crate) use runner::batch_threads;

#[path = "jxl_gain.rs"]
mod gain;

type Handle = *mut c_void;
type Init = unsafe extern "C" fn(Handle, usize) -> i32;
type Run = unsafe extern "C" fn(Handle, u32, usize);
type Runner = unsafe extern "C" fn(Handle, Handle, Init, Run, u32, u32) -> i32;

// Prefix through uses_original_profile followed by the remaining fields and
// reserved bytes of JxlBasicInfo in jxl/codestream_header.h.
#[repr(C)]
#[derive(Default)]
struct Info {
    container: i32,
    width: u32,
    height: u32,
    bits: u32,
    exponent: u32,
    intensity: f32,
    min_nits: f32,
    relative: i32,
    linear_below: f32,
    original: i32,
    preview: i32,
    animation: i32,
    orientation: i32,
    channels: u32,
    extra: u32,
    alpha_bits: u32,
    alpha_exponent: u32,
    premul: i32,
    preview_size: [u32; 2],
    animation_info: [u32; 4],
    intrinsic: [u32; 2],
    padding: [u32; 25],
}

#[repr(C)]
#[derive(Default)]
struct Profile {
    space: i32,
    white: i32,
    xy: [f64; 2],
    primaries: i32,
    rgb: [f64; 6],
    transfer: i32,
    gamma: f64,
    intent: i32,
}

#[repr(C)]
struct Format {
    channels: u32,
    kind: i32,
    endianness: i32,
    align: usize,
}

// Exact layout of JxlCmsInterface in jxl/cms_interface.h (8 pointers = 64 bytes on x64).
#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
struct CmsInterface {
    set_fields_data: *mut c_void,
    set_fields_from_icc: *const c_void,
    init_data: *mut c_void,
    init: *const c_void,
    get_src_buf: *const c_void,
    get_dst_buf: *const c_void,
    run: *const c_void,
    destroy: *const c_void,
}

const BASIC: i32 = 0x40;
const COLOR: i32 = 0x100;
const NEED_MORE: i32 = 2;
const NEED_PREVIEW: i32 = 3;
const NEED_OUTPUT: i32 = 5;
const PREVIEW: i32 = 0x200;
const FULL: i32 = 0x1000;
const U8: i32 = 2;
const U16: i32 = 3;
const F16: i32 = 5; // JXL_TYPE_FLOAT16 in the pinned jxl/types.h

crate::native::native_api! {
    Api,"libjxl.dll";
    JxlDecoderCreate(Handle)->Handle;
    JxlDecoderDestroy(Handle);
    JxlDecoderSetUnpremultiplyAlpha(Handle,i32)->i32;
    JxlDecoderSetParallelRunner(Handle,Runner,Handle)->i32;
    JxlDecoderSetCms(Handle,CmsInterface)->i32;
    JxlDecoderSubscribeEvents(Handle,i32)->i32;
    JxlDecoderSetInput(Handle,*const u8,usize)->i32;
    JxlDecoderReleaseInput(Handle)->usize;
    JxlDecoderCloseInput(Handle);
    JxlDecoderProcessInput(Handle)->i32;
    JxlDecoderGetBasicInfo(Handle,*mut Info)->i32;
    JxlDecoderGetColorAsEncodedProfile(Handle,i32,*mut Profile)->i32;
    JxlDecoderGetICCProfileSize(Handle,i32,*mut usize)->i32;
    JxlDecoderGetColorAsICCProfile(Handle,i32,*mut u8,usize)->i32;
    JxlDecoderSetPreferredColorProfile(Handle,*const Profile)->i32;
    JxlDecoderPreviewOutBufferSize(Handle,*const Format,*mut usize)->i32;
    JxlDecoderSetPreviewOutBuffer(Handle,*const Format,Handle,usize)->i32;
    JxlDecoderImageOutBufferSize(Handle,*const Format,*mut usize)->i32;
    JxlDecoderSetImageOutBuffer(Handle,*const Format,Handle,usize)->i32;
}

crate::native::native_api! {
    Cms,"libjxl_cms.dll";
    JxlGetDefaultCms()->*const CmsInterface;
}

crate::native::native_api! {
    Threads,"libjxl_threads.dll";
    JxlThreadParallelRunnerCreate(Handle,usize)->Handle;
    JxlThreadParallelRunner(Handle,Handle,Init,Run,u32,u32)->i32;
    JxlThreadParallelRunnerDestroy(Handle);
}

struct Owned(Handle, unsafe extern "C" fn(Handle));
impl Drop for Owned {
    fn drop(&mut self) {
        // Each opaque object has exactly one matching destructor.
        unsafe { (self.1)(self.0) }
    }
}

fn check(status: i32) -> Result<(), String> {
    if status == 0 {
        Ok(())
    } else {
        Err(format!("JPEG XL · {} ({status})", tr!(DecodeFailed)))
    }
}

fn gamut(id: i32, xy: [f64; 6]) -> Option<f32> {
    match id {
        1 => Some(0.0),
        9 => Some(2.0),
        11 => Some(1.0),
        2 => [
            [0.640, 0.330, 0.300, 0.600, 0.150, 0.060],
            [0.680, 0.320, 0.265, 0.690, 0.150, 0.060],
            [0.708, 0.292, 0.170, 0.797, 0.131, 0.046],
            [0.7347, 0.2653, 0.1596, 0.8404, 0.0366, 0.0001],
            [0.64, 0.33, 0.21, 0.71, 0.15, 0.06],
        ]
        .iter()
        .position(|p| p.iter().zip(xy).all(|(a, b)| (a - b).abs() <= 0.006))
        .map(|i| i as f32),
        _ => None,
    }
}

const ICC_LIMIT: usize = 4 << 20;

fn icc_color(api: &Api, dec: &Owned, target: i32) -> Option<Color> {
    let mut size = 0;
    // SAFETY: the decoder is live and both calls use the same profile target.
    unsafe {
        if (api.JxlDecoderGetICCProfileSize)(dec.0, target, &mut size) != 0
            || !(132..=ICC_LIMIT).contains(&size)
        {
            return None;
        }
        let mut icc = Vec::<u8>::with_capacity(size);
        if (api.JxlDecoderGetColorAsICCProfile)(dec.0, target, icc.as_mut_ptr(), size) != 0 {
            return None;
        }
        // Success writes the entire profile returned by GetICCProfileSize.
        icc.set_len(size);
        color::icc(&icc)
    }
}

fn compressed_icc(profile: &[u8]) -> Option<Color> {
    if profile.is_empty() || profile.len() > ICC_LIMIT {
        return None;
    }
    // The shipped libjxl exports the image decoder but not JxlICCProfileDecode.
    // jhgm uses the same ICC bitstream as an image. The first 48 bits from
    // cjxl -d 0 -e 3 --container=0 on a 1x1 RGBA8 PNG with an embedded ICC
    // place that stream on a byte boundary. Stop at COLOR, before any frame.
    const HEADER: &[u8] = b"\xff\x0a\x00\x10\xb0\x84";
    let api = Api::get().ok()?;
    let input = [HEADER, profile].concat();
    // SAFETY: the input outlives the decoder on every path. No frame buffer
    // or parallel runner is installed for this metadata-only decode.
    unsafe {
        let raw = (api.JxlDecoderCreate)(ptr::null_mut());
        if raw.is_null() {
            return None;
        }
        let dec = Owned(raw, api.JxlDecoderDestroy);
        if (api.JxlDecoderSubscribeEvents)(raw, COLOR) != 0
            || (api.JxlDecoderSetInput)(raw, input.as_ptr(), input.len()) != 0
        {
            return None;
        }
        (api.JxlDecoderCloseInput)(raw);
        if (api.JxlDecoderProcessInput)(raw) != COLOR || (api.JxlDecoderReleaseInput)(raw) != 0 {
            return None;
        }
        icc_color(api, &dec, 0) // ORIGINAL, before output colour conversion
    }
}

const COLOR_SPACE_RGB: i32 = 0;
const COLOR_SPACE_GRAY: i32 = 1;
const WHITE_POINT_D65: i32 = 1;
const PRIMARIES_SRGB: i32 = 1;
const TRANSFER_709: i32 = 1;
const TRANSFER_LINEAR: i32 = 8;
const TRANSFER_SRGB: i32 = 13;
const TRANSFER_PQ: i32 = 16;
const TRANSFER_DCI: i32 = 17;
const TRANSFER_HLG: i32 = 18;
const TRANSFER_GAMMA: i32 = 65535;
const RENDERING_INTENT_RELATIVE: i32 = 1;

fn encoded_color(p: &Profile, info: &Info) -> Option<Color> {
    let gamut = if p.space == COLOR_SPACE_GRAY {
        0.0
    } else {
        gamut(p.primaries, p.rgb)?
    };
    let transfer = match p.transfer {
        TRANSFER_709 => 1.0,
        TRANSFER_LINEAR => 4.0,
        TRANSFER_SRGB => 0.0,
        TRANSFER_PQ => 3.0,
        TRANSFER_HLG => 2.0,
        TRANSFER_GAMMA => {
            if (gamut == 4.0 && (p.gamma - (256.0 / 563.0)).abs() <= 0.015)
                || (gamut == 3.0 && (p.gamma - (1.0 / 1.8)).abs() <= 0.015)
            {
                0.0
            } else if info.exponent > 0 && (p.gamma - 1.0).abs() <= 0.015 {
                4.0
            } else {
                return None;
            }
        }
        TRANSFER_DCI => return None,
        _ => {
            if info.exponent > 0 {
                4.0
            } else {
                return None;
            }
        }
    };
    Some(Color {
        gamut,
        transfer,
        narrow: false,
    })
}

fn finalize_icc_color(mut tags: Color, info: &Info) -> Color {
    if info.exponent > 0 && tags.transfer == 0.0 {
        tags.transfer = 4.0;
    }
    tags
}

fn output_data_type(info: &Info, color: Color, map: bool) -> i32 {
    if color.transfer == 4.0 {
        F16
    } else if !map && info.original == 0 && (color.transfer > 0.0 || color.gamut > 0.0) {
        U16
    } else if info.bits <= 8 {
        U8
    } else {
        U16
    }
}

fn plane_texture_bytes(
    info: &Info,
    format_kind: i32,
    color: Color,
    map: bool,
) -> Result<u64, String> {
    let bpp = if format_kind == U8 { 4 } else { 8 };
    pixel_count(info.width, info.height, bpp)?;
    let mips = format_kind == U8 && !map && color == Color::default();
    Ok(plane_size(info.width, info.height, bpp as u64, mips))
}

fn fallback_profile(info: &Info) -> Profile {
    Profile {
        space: COLOR_SPACE_RGB,
        white: WHITE_POINT_D65,
        primaries: PRIMARIES_SRGB,
        transfer: if info.exponent > 0 {
            TRANSFER_LINEAR
        } else {
            TRANSFER_SRGB
        },
        intent: RENDERING_INTENT_RELATIVE,
        ..Profile::default()
    }
}

fn should_color_manage_icc(tags: Option<Color>, info: &Info) -> bool {
    match tags {
        None => true,
        Some(color) => info.exponent == 0 && color == Color::default(),
    }
}

fn output_color(api: &Api, dec: &Owned, info: &Info, has_cms: bool) -> Color {
    let mut p = Profile::default();
    // A profile on the DATA target describes the actual output. For XYB
    // request the original space first when we can represent it natively;
    // otherwise (or for non-XYB with CMS when the profile has custom gamma,
    // DCI, or an unrecognized/custom-TRC ICC) request sRGB / linear sRGB so
    // libjxl + libjxl_cms converts it cleanly in-process.
    unsafe {
        if (api.JxlDecoderGetColorAsEncodedProfile)(dec.0, 0, &mut p) == 0 {
            if encoded_color(&p, info).is_some() {
                if info.original == 0 && matches!(p.space, COLOR_SPACE_RGB | COLOR_SPACE_GRAY) {
                    (api.JxlDecoderSetPreferredColorProfile)(dec.0, &p);
                }
            } else if has_cms
                || (info.original == 0 && matches!(p.space, COLOR_SPACE_RGB | COLOR_SPACE_GRAY))
            {
                let mut fallback = fallback_profile(info);
                if (api.JxlDecoderSetPreferredColorProfile)(dec.0, &fallback) != 0
                    && p.space == COLOR_SPACE_GRAY
                {
                    fallback.space = COLOR_SPACE_GRAY;
                    (api.JxlDecoderSetPreferredColorProfile)(dec.0, &fallback);
                }
            }
        } else if has_cms && should_color_manage_icc(icc_color(api, dec, 0), info) {
            let fallback = fallback_profile(info);
            (api.JxlDecoderSetPreferredColorProfile)(dec.0, &fallback);
        }
        if (api.JxlDecoderGetColorAsEncodedProfile)(dec.0, 1, &mut p) == 0 {
            if let Some(tags) = encoded_color(&p, info) {
                return tags;
            }
            if info.exponent > 0 {
                return Color {
                    gamut: gamut(p.primaries, p.rgb).unwrap_or_default(),
                    transfer: 4.0,
                    narrow: false,
                };
            }
        }
    }
    if let Some(tags) = icc_color(api, dec, 1) {
        return finalize_icc_color(tags, info);
    }
    if info.exponent > 0 {
        Color {
            transfer: 4.0,
            gamut: 0.0,
            narrow: false,
        }
    } else {
        Color::default()
    }
}

const CHUNK: usize = 64 * 1024;

// The decoder may return a partial box header or signature on NEED_MORE.
// Keep those bytes in front of the next chunk, even when BASIC/COLOR are
// behind metadata much larger than our header window.
fn refill(input: &mut impl Read, bytes: &mut Vec<u8>, keep: usize) -> Result<(), String> {
    if keep > bytes.len() || keep >= CHUNK {
        return Err(tr!(JxlLength).into());
    }
    let start = bytes.len() - keep;
    bytes.copy_within(start.., 0);
    bytes.truncate(keep);
    input
        .take((CHUNK - keep) as u64)
        .read_to_end(bytes)
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[derive(Clone, Copy)]
enum Request {
    Full,
    Preview(u32),
    Embedded,
    Map,
}

fn use_preview(info: &Info, request: Request) -> bool {
    let [w, h] = info.preview_size;
    info.preview != 0
        && w.min(h) != 0
        && w <= info.width
        && h <= info.height
        && match request {
            Request::Preview(side) => w.max(h) >= side,
            Request::Embedded => (240..=1024).contains(&w.max(h)),
            _ => false,
        }
        // Allow one pixel of rounding, but reject a differently cropped or
        // oriented preview. The strip derives its aspect from these dimensions.
        && (u64::from(w) * u64::from(info.height))
            .abs_diff(u64::from(h) * u64::from(info.width))
            <= u64::from(info.width.max(info.height))
}

fn decode_stream(
    mut input: impl Read,
    request: Request,
    scratch: &Scratch,
    limit: Option<u64>,
    cancelled: &dyn Fn() -> bool,
) -> Result<Load<(Image, Color, crate::decode::Origin)>, String> {
    check_cancelled(cancelled)?;
    let api = Api::get()?;
    let map = matches!(request, Request::Map);
    let preview = matches!(request, Request::Preview(_) | Request::Embedded);
    let embedded = matches!(request, Request::Embedded);
    let mut info = Info::default();
    let mut color = Color::default();
    let mut format = Format {
        channels: 4,
        kind: U16,
        endianness: 1,
        align: 0,
    };
    let mut bytes = Vec::with_capacity(CHUNK);
    let mut rgba8 = Vec::<u8>::new();
    let mut rgba16 = Vec::<u16>::new();
    let mut target = None;
    let pixels;
    // Output allocations and input outlive the decoder, including error exits.
    // The runner must be dropped after the decoder.
    unsafe {
        let threads = Threads::get().ok();
        let runner = threads.and_then(|t| runner::Lease::acquire(t, preview));
        let raw = (api.JxlDecoderCreate)(ptr::null_mut());
        if raw.is_null() {
            return Err(tr!(JxlDecoder).into());
        }
        let decoder = Owned(raw, api.JxlDecoderDestroy);
        if let (Some(t), Some(pool)) = (threads, &runner) {
            check((api.JxlDecoderSetParallelRunner)(
                raw,
                t.JxlThreadParallelRunner,
                pool.raw(),
            ))?;
        }
        check((api.JxlDecoderSetUnpremultiplyAlpha)(raw, 1))?;
        let has_cms = if !map {
            Cms::get()
                .ok()
                .and_then(|cms| {
                    let ptr = (cms.JxlGetDefaultCms)();
                    (!ptr.is_null()).then(|| *ptr)
                })
                .is_some_and(|cms| (api.JxlDecoderSetCms)(raw, cms) == 0)
        } else {
            false
        };
        let events = BASIC | COLOR | FULL | if preview { PREVIEW } else { 0 };
        check((api.JxlDecoderSubscribeEvents)(raw, events))?;
        let mut need_input = true;
        loop {
            check_cancelled(cancelled)?;
            if need_input {
                // ReleaseInput also returns zero before the first SetInput.
                let keep = (api.JxlDecoderReleaseInput)(raw);
                refill(&mut input, &mut bytes, keep)?;
                check((api.JxlDecoderSetInput)(raw, bytes.as_ptr(), bytes.len()))?;
                if bytes.len() < CHUNK {
                    (api.JxlDecoderCloseInput)(raw);
                }
                need_input = false;
            }
            match (api.JxlDecoderProcessInput)(raw) {
                NEED_MORE if bytes.len() == CHUNK => need_input = true,
                BASIC => {
                    check((api.JxlDecoderGetBasicInfo)(raw, &mut info))?;
                    pixel_count(info.width, info.height, 4)?;
                    if embedded && !use_preview(&info, request) {
                        return Err(tr!(MissingData).into());
                    }
                }
                COLOR => {
                    if !map {
                        color = output_color(api, &decoder, &info, has_cms);
                    }
                    format.kind = output_data_type(&info, color, map);
                    if let Some(available) = limit {
                        let required = plane_texture_bytes(&info, format.kind, color, map)?;
                        if required > available {
                            return Ok(Load::OverBudget(required));
                        }
                    }
                }
                status @ (NEED_OUTPUT | NEED_PREVIEW) if target.is_none() => {
                    check_cancelled(cancelled)?;
                    if embedded && status != NEED_PREVIEW {
                        return Err(tr!(MissingData).into());
                    }
                    let (event, [width, height], get_size, set_output) = if status == NEED_PREVIEW {
                        (
                            PREVIEW,
                            info.preview_size,
                            api.JxlDecoderPreviewOutBufferSize,
                            api.JxlDecoderSetPreviewOutBuffer,
                        )
                    } else {
                        (
                            FULL,
                            [info.width, info.height],
                            api.JxlDecoderImageOutBufferSize,
                            api.JxlDecoderSetImageOutBuffer,
                        )
                    };
                    let bpp = if format.kind == U8 { 4 } else { 8 };
                    let count = pixel_count(width, height, bpp)?;
                    let mut size = 0;
                    check(get_size(raw, &format, &mut size))?;
                    if size != count * bpp {
                        return Err(tr!(JxlLength).into());
                    }
                    let data = if format.kind == U8 {
                        rgba8.reserve_exact(size);
                        rgba8.spare_capacity_mut().as_mut_ptr().cast()
                    } else {
                        rgba16 = scratch.word_buffer(size / 2);
                        rgba16.spare_capacity_mut().as_mut_ptr().cast()
                    };
                    check(set_output(raw, &format, data, size))?;
                    target = Some((event, size));
                }
                event @ (PREVIEW | FULL) => {
                    let (_, size) = target
                        .take()
                        .filter(|(expected, _)| *expected == event)
                        .ok_or(tr!(JxlPixels))?;
                    if event == PREVIEW {
                        if !use_preview(&info, request) {
                            // Subscriptions are fixed before BASIC is available.
                            // An undersized preview must be consumed before FULL.
                            scratch.recycle(std::mem::take(&mut rgba16));
                            continue;
                        }
                        [info.width, info.height] = info.preview_size;
                    }
                    // SAFETY: the matching completion event guarantees all
                    // tightly packed RGBA channels were written. No length
                    // is exposed on rejected, truncated or cancelled frames.
                    pixels = if format.kind == U8 {
                        rgba8.set_len(size);
                        if !map && color == Color::default() {
                            Pixels::Rgba8(rgba8)
                        } else {
                            Pixels::Encoded8(rgba8, color)
                        }
                    } else {
                        rgba16.set_len(size / 2);
                        if format.kind == F16 {
                            Pixels::Half(rgba16, color.gamut)
                        } else {
                            Pixels::Encoded16(rgba16, color)
                        }
                    };
                    break;
                }
                status => {
                    return Err(format!(
                        "JPEG XL · {} · JXL_DEC_FULL_IMAGE ({status})",
                        tr!(MissingData)
                    ));
                }
            }
        }
    }
    Ok(Load::Ready((
        Image {
            width: info.width,
            height: info.height,
            has_alpha: info.alpha_bits > 0,
            pixels,
        },
        color,
        crate::decode::Origin::Jxl {
            bits: info.bits,
            alpha: info.alpha_bits,
            intensity: info.intensity,
            container: info.container != 0,
        },
    )))
}

/// Limit both input and output. The foreground decoder handles all streams
/// with an absent, mismatched, late or oversized embedded preview.
pub(crate) fn opening_thumbnail(path: &Path, cancelled: &dyn Fn() -> bool) -> Option<Image> {
    let input = File::open(path).ok()?.take(8 * 1024 * 1024);
    let (image, _, _) = decode_stream(
        input,
        Request::Embedded,
        &Scratch::default(),
        None,
        cancelled,
    )
    .ok()?
    .ready()?;
    Some(image)
}

#[cfg(test)]
pub fn decode(path: &Path, scratch: &Scratch) -> Result<Image, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    decode_for_view(
        BufReader::new(file),
        scratch,
        &mut crate::decode::Origin::default(),
        None,
        None,
        &|| false,
    )?
    .ready()
    .ok_or_else(|| tr!(LoadingCancelled).into())
}

fn should_attach_gain_map(transfer: f32, meta: &crate::gain::Metadata) -> bool {
    if transfer <= 1.0 {
        true
    } else if transfer == 2.0 || transfer == 3.0 {
        meta.headroom[0] > meta.headroom[1]
    } else {
        false
    }
}

pub fn decode_for_view(
    mut file: BufReader<File>,
    scratch: &Scratch,
    origin: &mut crate::decode::Origin,
    limit: Option<u64>,
    max_side: Option<u32>,
    cancelled: &dyn Fn() -> bool,
) -> Result<Load<Image>, String> {
    const LIMIT: u64 = 512 << 20;
    check_cancelled(cancelled)?;
    let len = file.get_ref().metadata().map_err(|e| e.to_string())?.len();
    if len > LIMIT {
        return Err(tr!(JxlLimit).into());
    }
    let request = max_side.map_or(Request::Full, Request::Preview);
    let (base, color, source) =
        match decode_stream(file.by_ref().take(len), request, scratch, limit, cancelled)? {
            Load::Ready(decoded) => decoded,
            Load::OverBudget(required) => return Ok(Load::OverBudget(required)),
            Load::Offline => return Ok(Load::Offline),
        };
    check_cancelled(cancelled)?;
    *origin = source;
    if max_side.is_none()
        && color.transfer <= 3.0
        && matches!(
            source,
            crate::decode::Origin::Jxl {
                container: true,
                ..
            }
        )
        && let Some(payload) = gain::read_payload(&mut file, len, cancelled)
        && let Some((mut meta, codes)) = gain::parse(&payload)
        && should_attach_gain_map(color.transfer, &meta)
    {
        let remaining = limit.map(|available| available.saturating_sub(base.texture_bytes()));
        let map = decode_stream(codes, Request::Map, scratch, remaining, cancelled);
        check_cancelled(cancelled)?;
        match map {
            Ok(Load::Ready((map, _, _))) => {
                meta.base_gamut = color.gamut;
                meta.rec709 = color.transfer == 1.0;
                return Ok(Load::Ready(Pair::combine(base, map, meta)));
            }
            Ok(Load::OverBudget(map_bytes)) => {
                return Ok(Load::OverBudget(base.texture_bytes() + map_bytes));
            }
            Ok(Load::Offline) | Err(_) => {}
        }
    }
    check_cancelled(cancelled)?;
    Ok(Load::Ready(base))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::windows::process::CommandExt, process::Command};

    // Little CMS RGB profiles (D65, gamma 2.2) round-tripped through
    // JxlICCProfileEncode/Decode 0.12.0, without a surrounding codestream.
    const PROFILES: [(&[u8], f32); 3] = [
        (include_bytes!("jxl/fixtures/bt2020.jcc"), 2.0),
        (include_bytes!("jxl/fixtures/display-p3.jcc"), 1.0),
        (include_bytes!("jxl/fixtures/srgb.jcc"), 0.0),
    ];

    #[test]
    fn custom_primaries_follow_the_release_tolerance() {
        let mut rgb = [0.7135, 0.292, 0.170, 0.797, 0.131, 0.046];
        assert_eq!(gamut(2, rgb), Some(2.0));
        rgb[0] = 0.7145;
        assert_eq!(gamut(2, rgb), None);
    }

    #[test]
    fn encoded_color_avoids_gamma_truncation_and_maps_known_transfers() {
        let sdr = Info {
            bits: 8,
            ..Info::default()
        };
        let float_info = Info {
            bits: 16,
            exponent: 5,
            ..Info::default()
        };
        let mut p = Profile {
            space: COLOR_SPACE_RGB,
            primaries: PRIMARIES_SRGB,
            transfer: TRANSFER_GAMMA,
            gamma: 1.0 / 2.2,
            ..Profile::default()
        };
        // Previously `65535 as u8 == 255` silently became sRGB (0.0).
        assert_eq!(encoded_color(&p, &sdr), None);
        // DCI (17) is not natively supported by GainMap.hlsl either.
        p.transfer = TRANSFER_DCI;
        assert_eq!(encoded_color(&p, &sdr), None);
        // Native Adobe RGB gamma (256/563) and ProPhoto gamma (1/1.8) match shader EOTFs.
        p.primaries = 2;
        p.rgb = [0.64, 0.33, 0.21, 0.71, 0.15, 0.06];
        p.transfer = TRANSFER_GAMMA;
        p.gamma = 256.0 / 563.0;
        assert_eq!(
            encoded_color(&p, &sdr),
            Some(Color {
                gamut: 4.0,
                transfer: 0.0,
                narrow: false,
            })
        );
        p.rgb = [0.7347, 0.2653, 0.1596, 0.8404, 0.0366, 0.0001];
        p.gamma = 1.0 / 1.8;
        assert_eq!(
            encoded_color(&p, &sdr),
            Some(Color {
                gamut: 3.0,
                transfer: 0.0,
                narrow: false,
            })
        );
        // Float JXL with gamma 1.0 is scene linear (transfer = 4.0).
        p.primaries = 9;
        p.gamma = 1.0;
        assert_eq!(
            encoded_color(&p, &float_info),
            Some(Color {
                gamut: 2.0,
                transfer: 4.0,
                narrow: false,
            })
        );
        // PQ / HLG / 709 / Linear map cleanly.
        for (tf, expected) in [
            (TRANSFER_SRGB, 0.0),
            (TRANSFER_709, 1.0),
            (TRANSFER_HLG, 2.0),
            (TRANSFER_PQ, 3.0),
            (TRANSFER_LINEAR, 4.0),
        ] {
            p.primaries = 9;
            p.transfer = tf;
            assert_eq!(encoded_color(&p, &sdr).unwrap().transfer, expected);
        }
    }

    #[test]
    fn float_icc_promotes_default_transfer_to_linear() {
        let float_info = Info {
            bits: 16,
            exponent: 5,
            ..Info::default()
        };
        let int_info = Info {
            bits: 16,
            exponent: 0,
            ..Info::default()
        };
        let p3_default = Color {
            gamut: 1.0,
            transfer: 0.0,
            narrow: false,
        };
        let bt2020_pq = Color {
            gamut: 2.0,
            transfer: 3.0,
            narrow: false,
        };
        assert_eq!(
            finalize_icc_color(p3_default, &float_info),
            Color {
                gamut: 1.0,
                transfer: 4.0,
                narrow: false,
            }
        );
        assert_eq!(finalize_icc_color(bt2020_pq, &float_info), bt2020_pq);
        assert_eq!(finalize_icc_color(p3_default, &int_info), p3_default);
    }

    #[test]
    fn xyb_eight_bit_hdr_and_wide_gamut_promote_to_u16() {
        let xyb_8 = Info {
            bits: 8,
            original: 0,
            ..Info::default()
        };
        let modular_8 = Info {
            bits: 8,
            original: 1,
            ..Info::default()
        };
        let srgb = Color::default();
        let p3 = Color {
            gamut: 1.0,
            transfer: 0.0,
            narrow: false,
        };
        let pq = Color {
            gamut: 2.0,
            transfer: 3.0,
            narrow: false,
        };
        let hlg = Color {
            gamut: 2.0,
            transfer: 2.0,
            narrow: false,
        };
        let linear = Color {
            gamut: 1.0,
            transfer: 4.0,
            narrow: false,
        };
        // XYB 8-bit sRGB stays U8; PQ/HLG/wide-gamut promote to U16.
        assert_eq!(output_data_type(&xyb_8, srgb, false), U8);
        assert_eq!(output_data_type(&xyb_8, p3, false), U16);
        assert_eq!(output_data_type(&xyb_8, pq, false), U16);
        assert_eq!(output_data_type(&xyb_8, hlg, false), U16);
        assert_eq!(output_data_type(&xyb_8, linear, false), F16);
        // Lossless / original-profile 8-bit keeps native U8, and gain maps stay U8.
        assert_eq!(output_data_type(&modular_8, p3, false), U8);
        assert_eq!(output_data_type(&xyb_8, p3, true), U8);
    }

    #[test]
    fn jxl_plane_budget_matches_mip_and_strip_texture_cost() {
        let info = Info {
            width: 100,
            height: 50,
            bits: 8,
            ..Info::default()
        };
        assert_eq!(
            plane_texture_bytes(&info, U8, Color::default(), false).unwrap(),
            plane_size(100, 50, 4, true)
        );
        assert_eq!(
            plane_texture_bytes(&info, U8, Color::default(), true).unwrap(),
            plane_size(100, 50, 4, false)
        );
        assert_eq!(
            plane_texture_bytes(&info, U16, Color::cicp(9, 16), false).unwrap(),
            plane_size(100, 50, 8, false)
        );
        assert_eq!(
            plane_texture_bytes(
                &info,
                F16,
                Color {
                    gamut: 0.0,
                    transfer: 4.0,
                    narrow: false,
                },
                false
            )
            .unwrap(),
            plane_size(100, 50, 8, false)
        );
    }

    #[test]
    fn preview_requires_the_flag_adequate_size_and_matching_aspect() {
        let mut info = Info {
            width: 2000,
            height: 4000,
            preview_size: [120, 240],
            ..Info::default()
        };
        assert!(!use_preview(&info, Request::Preview(240)));
        info.preview = 1;
        assert!(use_preview(&info, Request::Preview(240)));
        assert!(!use_preview(&info, Request::Preview(241)));
        assert!(!use_preview(&info, Request::Full));
        assert!(!use_preview(&info, Request::Map));
        info.preview_size = [121, 240];
        assert!(use_preview(&info, Request::Preview(240)));
        for size in [[122, 240], [240, 120], [240, 0], [2048, 4096]] {
            info.preview_size = size;
            assert!(!use_preview(&info, Request::Preview(240)));
        }
        info.width = info.height;
        info.preview_size = [1, 240];
        assert!(!use_preview(&info, Request::Preview(240)));
    }

    #[test]
    fn embedded_preview_uses_its_own_pixels_and_falls_back_to_the_full_frame() {
        // Two solid RGB frames encoded with cjxl -d 0 -e 9 --container=0.
        // The 10-byte header signals a 256² blue preview before 512² red.
        const STREAM: &[u8] = &[
            0xff, 0x0a, 0xf8, 0x1f, 0xe1, 0x02, 0x01, 0xc5, 0x25, 0x01, 0x08, 0x02, 0x01, 0x00,
            0x60, 0x00, 0x4b, 0x18, 0x8b, 0x15, 0x80, 0x5d, 0xfe, 0x7f, 0xec, 0xde, 0x5f, 0x00,
            0x36, 0x86, 0x0f, 0x09, 0xf1, 0x6e, 0x8b, 0x5b, 0xfc, 0x13, 0xcd, 0x00, 0x08, 0x02,
            0x01, 0x00, 0x38, 0x00, 0x00, 0x00, 0xc0, 0x03, 0x3c, 0xc0, 0x03, 0x3c, 0x00, 0x4b,
            0x18, 0x8b, 0x15, 0x6c, 0xe9, 0xde, 0xff, 0xff, 0x03, 0x00, 0x30, 0x01, 0x00, 0x03,
            0xfe, 0x80, 0x02, 0xe0, 0xf8, 0x3a, 0x7c, 0xd7, 0x9e, 0xf3, 0xf9, 0xe3, 0x15, 0x24,
            0x03, 0xfe, 0x80, 0x02, 0xe0, 0xf8, 0x3a, 0x7c, 0xd7, 0x9e, 0xf3, 0xf9, 0xe3, 0x15,
            0x24, 0x03, 0xfe, 0x80, 0x02, 0xe0, 0xf8, 0x3a, 0x7c, 0xd7, 0x9e, 0xf3, 0xf9, 0xe3,
            0x15, 0x24, 0x03, 0xfe, 0x80, 0x02, 0xe0, 0xf8, 0x3a, 0x7c, 0xd7, 0x9e, 0xf3, 0xf9,
            0xe3, 0x15, 0x24,
        ];
        for (request, side, expected) in [
            (Request::Embedded, 256, [0, 0, 255, 255]),
            (Request::Preview(240), 256, [0, 0, 255, 255]),
            (Request::Preview(257), 512, [255, 0, 0, 255]),
            (Request::Full, 512, [255, 0, 0, 255]),
        ] {
            let (image, _, _) =
                decode_stream(STREAM, request, &Scratch::default(), None, &|| false)
                    .unwrap()
                    .ready()
                    .unwrap();
            assert_eq!((image.width, image.height), (side, side));
            let Pixels::Rgba8(data) = image.pixels else {
                panic!()
            };
            assert_eq!(data.len(), (side * side * 4) as usize);
            assert!(data.as_chunks::<4>().0.iter().all(|p| *p == expected));
        }
    }

    #[test]
    fn header_budget_stops_after_one_chunk_and_split_box_headers_survive() {
        use std::io::Cursor;
        let scratch = Scratch::default();
        let srgb = fallback_profile(&Info::default());
        let stream = encode_lossless_rgb8(&[13, 27, 51], Some(&srgb), None);
        assert!(
            decode_stream(
                stream.as_slice(),
                Request::Embedded,
                &scratch,
                None,
                &|| false
            )
            .is_err()
        );
        let mut padded = stream.clone();
        padded.resize(CHUNK * 3, 0);
        let mut file = Cursor::new(padded);
        let result = decode_stream(&mut file, Request::Full, &scratch, Some(1), &|| false).unwrap();
        assert!(matches!(result, Load::OverBudget(n) if n == plane_size(2, 2, 4, true)));
        assert_eq!(file.position(), CHUNK as u64);

        let mut container = b"\0\0\0\x0cJXL \r\n\x87\n\0\0\0\x14ftypjxl \0\0\0\0jxl ".to_vec();
        let pad = CHUNK - container.len() - 3;
        container.extend((pad as u32).to_be_bytes());
        container.extend(b"free");
        container.resize(CHUNK - 3, 0);
        container.extend(((stream.len() + 8) as u32).to_be_bytes());
        container.extend(b"jxlc");
        container.extend(stream);
        let mut file = Cursor::new(&container);
        assert!(decode_stream(&mut file, Request::Full, &scratch, None, &|| true).is_err());
        assert_eq!(file.position(), 0);
        let (image, _, _) =
            decode_stream(&mut file, Request::Preview(240), &scratch, None, &|| false)
                .unwrap()
                .ready()
                .unwrap();
        let Pixels::Rgba8(px) = image.pixels else {
            panic!()
        };
        assert_eq!(px, [13, 27, 51, 255].repeat(4));
    }

    crate::native::native_api! {
        TestEncoder,"libjxl.dll";
        JxlEncoderCreate(Handle)->Handle;
        JxlEncoderDestroy(Handle);
        JxlEncoderInitBasicInfo(*mut Info);
        JxlEncoderSetBasicInfo(Handle,*const Info)->i32;
        JxlEncoderSetColorEncoding(Handle,*const Profile)->i32;
        JxlEncoderSetICCProfile(Handle,*const u8,usize)->i32;
        JxlEncoderFrameSettingsCreate(Handle,Handle)->Handle;
        JxlEncoderSetFrameLossless(Handle,i32)->i32;
        JxlEncoderAddImageFrame(Handle,*const Format,*const u8,usize)->i32;
        JxlEncoderCloseInput(Handle);
        JxlEncoderProcessOutput(Handle,*mut *mut u8,*mut usize)->i32;
    }

    fn encode_lossless_rgb8(
        rgb: &[u8; 3],
        profile: Option<&Profile>,
        icc: Option<&[u8]>,
    ) -> Vec<u8> {
        encode_rgb_square(2, &rgb.repeat(4), profile, icc)
    }

    fn encode_rgb_square(
        side: u32,
        pixels: &[u8],
        profile: Option<&Profile>,
        icc: Option<&[u8]>,
    ) -> Vec<u8> {
        let api = TestEncoder::get().unwrap();
        unsafe {
            let raw = (api.JxlEncoderCreate)(ptr::null_mut());
            assert!(!raw.is_null());
            let _enc = Owned(raw, api.JxlEncoderDestroy);
            let mut info = Info::default();
            (api.JxlEncoderInitBasicInfo)(&mut info);
            info.width = side;
            info.height = side;
            info.bits = 8;
            info.original = 1;
            assert_eq!((api.JxlEncoderSetBasicInfo)(raw, &info), 0);
            if let Some(p) = profile {
                assert_eq!((api.JxlEncoderSetColorEncoding)(raw, p), 0);
            }
            if let Some(icc) = icc {
                assert_eq!(
                    (api.JxlEncoderSetICCProfile)(raw, icc.as_ptr(), icc.len()),
                    0
                );
            }
            let frame = (api.JxlEncoderFrameSettingsCreate)(raw, ptr::null_mut());
            assert!(!frame.is_null());
            assert_eq!((api.JxlEncoderSetFrameLossless)(frame, 1), 0);
            let format = Format {
                channels: 3,
                kind: U8,
                endianness: 1,
                align: 0,
            };
            assert_eq!(
                (api.JxlEncoderAddImageFrame)(frame, &format, pixels.as_ptr(), pixels.len()),
                0
            );
            (api.JxlEncoderCloseInput)(raw);
            let mut out = Vec::new();
            let mut buf = vec![0u8; 65536];
            loop {
                let mut next = buf.as_mut_ptr();
                let mut left = buf.len();
                let status = (api.JxlEncoderProcessOutput)(raw, &mut next, &mut left);
                out.extend_from_slice(&buf[..buf.len() - left]);
                if status != 2 {
                    assert_eq!(status, 0);
                    return out;
                }
            }
        }
    }

    #[test]
    fn lossless_frame_spanning_multiple_chunks_preserves_every_pixel() {
        let mut state = 1_u32;
        let pixels: Vec<u8> = (0..256 * 256 * 3)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state as u8
            })
            .collect();
        let profile = fallback_profile(&Info::default());
        let stream = encode_rgb_square(256, &pixels, Some(&profile), None);
        assert!(stream.len() > CHUNK * 2);
        let (image, _, _) = decode_stream(
            stream.as_slice(),
            Request::Full,
            &Scratch::default(),
            None,
            &|| false,
        )
        .unwrap()
        .ready()
        .unwrap();
        let Pixels::Rgba8(data) = image.pixels else {
            panic!()
        };
        assert_eq!(data.len(), 256 * 256 * 4);
        for (px, &[r, g, b]) in data
            .as_chunks::<4>()
            .0
            .iter()
            .zip(pixels.as_chunks::<3>().0)
        {
            assert_eq!(*px, [r, g, b, 255]);
        }
    }

    fn build_linear_v2_icc(r_xyz: [f32; 3], g_xyz: [f32; 3], b_xyz: [f32; 3]) -> Vec<u8> {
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
        icc.extend_from_slice(b"CustomICC\0");
        icc.extend_from_slice(&[0u8; 78]);
        icc.extend_from_slice(b"text\0\0\0\0Public\0\0");
        icc.extend_from_slice(b"XYZ \0\0\0\0");
        for v in d50 {
            icc.extend_from_slice(&v.to_be_bytes());
        }
        for xyz in [r_xyz, g_xyz, b_xyz] {
            icc.extend_from_slice(b"XYZ \0\0\0\0");
            for v in xyz {
                icc.extend_from_slice(&((v * 65536.0).round() as i32).to_be_bytes());
            }
        }
        icc.extend_from_slice(b"curv\0\0\0\0\0\0\0\0");
        let total = icc.len() as u32;
        icc[0..4].copy_from_slice(&total.to_be_bytes());
        icc
    }

    #[test]
    fn cms_interface_abi_and_default_cms_load() {
        assert_eq!(
            std::mem::size_of::<CmsInterface>(),
            8 * std::mem::size_of::<*const c_void>()
        );
        assert_eq!(std::mem::size_of::<CmsInterface>(), 64);
        assert_eq!(
            std::mem::align_of::<CmsInterface>(),
            std::mem::align_of::<*const c_void>()
        );
        let cms = Cms::get().unwrap();
        let ptr = unsafe { (cms.JxlGetDefaultCms)() };
        assert!(!ptr.is_null());
        let iface = unsafe { *ptr };
        assert!(!iface.init.is_null());
        assert!(!iface.get_src_buf.is_null());
        assert!(!iface.get_dst_buf.is_null());
        assert!(!iface.run.is_null());
        assert!(!iface.destroy.is_null());
    }

    #[test]
    fn lossless_custom_icc_and_custom_gamma_decode_via_cms() {
        let srgb_r = [0.436066f32, 0.222488, 0.013916];
        let srgb_g = [0.385147, 0.716873, 0.097076];
        let srgb_b = [0.143066, 0.060608, 0.714096];

        // 1. Lossless JXL with R/G-swapped custom ICC: red [255, 0, 0] -> green [~0, ~255, ~0].
        let swapped = build_linear_v2_icc(srgb_g, srgb_r, srgb_b);
        assert_eq!(color::icc(&swapped), None);
        let swapped_jxl = encode_lossless_rgb8(&[255, 0, 0], None, Some(&swapped));
        let (img, color, _) = decode_stream(
            swapped_jxl.as_slice(),
            Request::Full,
            &Scratch::default(),
            None,
            &|| false,
        )
        .unwrap()
        .ready()
        .unwrap();
        assert!(!img.has_alpha);
        assert_eq!(color, Color::default());
        let Pixels::Rgba8(px) = img.pixels else {
            panic!("expected sRGB Rgba8 after CMS transform");
        };
        assert!(
            px[0] < 20 && px[1] > 235 && px[2] < 20 && px[3] == 255,
            "custom R/G-swapped ICC was not converted by libjxl_cms: {:?}",
            &px[..4]
        );

        // 2. Lossless JXL with custom gamma 1/1.8 on sRGB primaries: 128 -> ~146 sRGB.
        let custom_gamma = Profile {
            space: COLOR_SPACE_RGB,
            white: WHITE_POINT_D65,
            primaries: PRIMARIES_SRGB,
            transfer: TRANSFER_GAMMA,
            gamma: 1.0 / 1.8,
            intent: RENDERING_INTENT_RELATIVE,
            ..Profile::default()
        };
        let gamma_jxl = encode_lossless_rgb8(&[128, 128, 128], Some(&custom_gamma), None);
        let (img, color, _) = decode_stream(
            gamma_jxl.as_slice(),
            Request::Full,
            &Scratch::default(),
            None,
            &|| false,
        )
        .unwrap()
        .ready()
        .unwrap();
        assert_eq!(color, Color::default());
        let Pixels::Rgba8(px) = img.pixels else {
            panic!("expected sRGB Rgba8 for custom gamma JXL");
        };
        assert!(
            (139..=153).contains(&px[0]),
            "expected gamma 1.8 mid-gray 128 -> sRGB ~146 via CMS, got {:?}",
            &px[..4]
        );

        // 3. Lossless JXL with DCI (17) transfer on sRGB primaries: 128 -> ~113 sRGB.
        let dci = Profile {
            space: COLOR_SPACE_RGB,
            white: WHITE_POINT_D65,
            primaries: PRIMARIES_SRGB,
            transfer: TRANSFER_DCI,
            intent: RENDERING_INTENT_RELATIVE,
            ..Profile::default()
        };
        let dci_jxl = encode_lossless_rgb8(&[128, 128, 128], Some(&dci), None);
        let (img, color, _) = decode_stream(
            dci_jxl.as_slice(),
            Request::Full,
            &Scratch::default(),
            None,
            &|| false,
        )
        .unwrap()
        .ready()
        .unwrap();
        assert_eq!(color, Color::default());
        let Pixels::Rgba8(px) = img.pixels else {
            panic!("expected sRGB Rgba8 for DCI JXL");
        };
        assert!(
            (105..=122).contains(&px[0]),
            "expected DCI mid-gray 128 -> sRGB ~113 via CMS, got {:?}",
            &px[..4]
        );
    }

    #[test]
    fn pq_and_hlg_inverse_jhgm_gain_maps_gate_and_preserve_hdr_base() {
        let make_iso = |base_h: u32, alt_h: u32, min_n: i32, max_n: i32| {
            let mut bytes = vec![0, 0, 0, 0, 0x40];
            for n in [base_h, alt_h] {
                bytes.extend(n.to_be_bytes());
                bytes.extend(1u32.to_be_bytes());
            }
            for n in [min_n, max_n, 1, 0, 0] {
                bytes.extend(n.to_be_bytes());
                bytes.extend(1u32.to_be_bytes());
            }
            bytes
        };
        let forward_meta = crate::gain::Metadata::iso(&make_iso(0, 2, 0, 2)).unwrap();
        let inverse_meta = crate::gain::Metadata::iso(&make_iso(2, 0, -2, 0)).unwrap();

        // Gating matrix across SDR, Rec.709, HLG, PQ, and Linear transfers.
        for sdr in [0.0, 1.0] {
            assert!(should_attach_gain_map(sdr, &forward_meta));
            assert!(should_attach_gain_map(sdr, &inverse_meta));
        }
        for hdr in [2.0, 3.0] {
            assert!(!should_attach_gain_map(hdr, &forward_meta));
            assert!(should_attach_gain_map(hdr, &inverse_meta));
        }
        assert!(!should_attach_gain_map(4.0, &forward_meta));
        assert!(!should_attach_gain_map(4.0, &inverse_meta));

        let srgb_profile = Profile {
            space: COLOR_SPACE_RGB,
            white: WHITE_POINT_D65,
            primaries: PRIMARIES_SRGB,
            transfer: TRANSFER_SRGB,
            intent: RENDERING_INTENT_RELATIVE,
            ..Profile::default()
        };
        let map_stream = encode_lossless_rgb8(&[128, 128, 128], Some(&srgb_profile), None);
        let dir = std::env::temp_dir();
        let pid = std::process::id();

        for (cicp_tf, expected_tf, label) in [(16u8, 3.0f32, "pq"), (18u8, 2.0f32, "hlg")] {
            let mut base_stream = Vec::new();
            let px16: Vec<u8> = [32768u16, 32768, 32768, 65535]
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>()
                .repeat(4);
            let bitmap = crate::renderer::output::Bitmap {
                format: crate::renderer::output::ExportFormat::Pq(
                    crate::renderer::output::Codec::Jxl,
                ),
                width: 2,
                height: 2,
                pixels: px16,
            };
            encode(&mut base_stream, bitmap, cicp_tf).unwrap();

            for (inverse, iso) in [(true, make_iso(2, 0, -2, 0)), (false, make_iso(0, 2, 0, 2))] {
                let mut bundle = vec![0u8];
                bundle.extend_from_slice(&(iso.len() as u16).to_be_bytes());
                bundle.extend_from_slice(&iso);
                bundle.push(0); // no compact encoding
                bundle.extend_from_slice(&0u32.to_be_bytes()); // no ICC
                bundle.extend_from_slice(&map_stream);

                let mut container =
                    b"\0\0\0\x0cJXL \r\n\x87\n\0\0\0\x14ftypjxl \0\0\0\0jxl ".to_vec();
                for (key, payload) in [
                    (b"jhgm", bundle.as_slice()),
                    (b"jxlc", base_stream.as_slice()),
                ] {
                    container
                        .extend_from_slice(((payload.len() + 8) as u32).to_be_bytes().as_slice());
                    container.extend_from_slice(key);
                    container.extend_from_slice(payload);
                }

                let path = dir.join(format!("hdr-jxl-{label}-{inverse}-{pid}.jxl"));
                fs::write(&path, &container).unwrap();
                let decoded = decode(&path, &Scratch::default()).unwrap();
                let preview = crate::decode::preview(&path).unwrap();
                assert!(matches!(preview.pixels, Pixels::Encoded16(_, _)));
                if inverse {
                    let budget = preview.texture_bytes();
                    let loaded = decode_for_view(
                        BufReader::new(File::open(&path).unwrap()),
                        &Scratch::default(),
                        &mut crate::decode::Origin::default(),
                        Some(budget),
                        None,
                        &|| false,
                    )
                    .unwrap();
                    assert!(matches!(loaded, Load::OverBudget(n) if n == decoded.texture_bytes()));
                }
                let _ = fs::remove_file(&path);

                if inverse {
                    let Pixels::Gain(pair) = decoded.pixels else {
                        panic!("expected inverse gain pair for {label}");
                    };
                    assert_eq!(pair.meta.headroom, [2.0, 0.0]);
                    assert_eq!(pair.meta.base_gamut, 2.0);
                    assert!(!pair.meta.rec709);
                    assert!(!pair.meta.base_managed);
                    let Pixels::Encoded16(_, color) = pair.base.pixels else {
                        panic!("expected Encoded16 HDR base for {label}");
                    };
                    assert_eq!(
                        color,
                        Color {
                            gamut: 2.0,
                            transfer: expected_tf,
                            narrow: false,
                        }
                    );
                } else {
                    let Pixels::Encoded16(_, color) = decoded.pixels else {
                        panic!("forward jhgm on {label} base must stay standalone HDR");
                    };
                    assert_eq!(
                        color,
                        Color {
                            gamut: 2.0,
                            transfer: expected_tf,
                            narrow: false,
                        }
                    );
                }
            }
        }
    }

    #[test]
    #[ignore = "requires the pinned libjxl decoder"]
    fn standalone_icc_requires_a_complete_stream() {
        for (profile, gamut) in PROFILES {
            assert_eq!(compressed_icc(profile).unwrap().gamut, gamut);
            for n in 0..profile.len() {
                assert!(
                    compressed_icc(&profile[..n]).is_none(),
                    "accepted {n} bytes"
                );
            }
            assert!(compressed_icc(&[profile, &[0]].concat()).is_none());
        }
        assert!(compressed_icc(&vec![0; ICC_LIMIT + 1]).is_none());
    }

    crate::native::native_api! {
        BrotliEncoder,"libbrotlienc.dll";
        BrotliEncoderMaxCompressedSize(usize)->usize;
        BrotliEncoderCompress(i32,i32,i32,usize,*const u8,*mut usize,*mut u8)->i32;
    }

    fn brob(bundle: &[u8]) -> Vec<u8> {
        let api = BrotliEncoder::get().unwrap();
        // SAFETY: both slices live through the synchronous encoder call.
        // The four-byte inner box type is outside the compressed stream.
        unsafe {
            let mut len = (api.BrotliEncoderMaxCompressedSize)(bundle.len());
            assert_ne!(len, 0);
            let mut payload = vec![0; 4 + len];
            payload[..4].copy_from_slice(b"jhgm");
            let ok = (api.BrotliEncoderCompress)(
                4,
                22,
                0,
                bundle.len(),
                bundle.as_ptr(),
                &mut len,
                payload[4..].as_mut_ptr(),
            );
            assert_eq!(ok, 1);
            payload.truncate(4 + len);
            payload
        }
    }

    #[test]
    fn gain_boxes_are_bounded_and_brotli_can_span_input_and_output_chunks() {
        use std::io::Cursor;
        let data: Vec<u8> = (0..CHUNK * 3 + 17)
            .map(|n| (n.wrapping_mul(1234567) >> 11) as u8)
            .collect();
        for (kind, bytes) in [(b"jhgm", data.clone()), (b"brob", brob(&data))] {
            let mut container = b"\0\0\0\x0cjxlc1234\0\0\0\x01".to_vec();
            container.extend(kind);
            container.extend((bytes.len() as u64 + 16).to_be_bytes());
            container.extend(bytes);
            let mut reader = BufReader::with_capacity(17, Cursor::new(&container));
            let len = container.len() as u64;
            assert!(gain::read_payload(&mut reader, len, &|| true).is_none());
            assert!(gain::read_payload(&mut reader, len - 1, &|| false).is_none());
            let decoded = gain::read_payload(&mut reader, len, &|| false).unwrap();
            assert_eq!(decoded.len(), data.len());
            assert!(decoded == data);
        }
    }

    #[test]
    #[ignore = "requires the release integration samples and the pinned cjxl encoder"]
    fn lossless_alpha_linear_and_gain_maps() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let source = std::path::PathBuf::from(std::env::var_os("HDR_VIEWER_INTEGRATION").unwrap());
        let temp = std::env::temp_dir().join(format!("hdr-jxl-{}", std::process::id()));
        fs::create_dir(&temp).unwrap();
        let encode = |path: &Path, name: &str| {
            let result = temp.join(name);
            // The GUI test executable has no console. Keep the fixture encoder
            // headless so a console close cannot interrupt it (0xc000013a).
            let status = Command::new(repo.join("external/encoders/x64/cjxl.exe"))
                .creation_flags(windows::Win32::System::Threading::CREATE_NO_WINDOW.0)
                .arg(path)
                .arg(&result)
                .args(["-d", "0", "-e", "3"])
                .output()
                .unwrap();
            assert!(
                status.status.success(),
                "cjxl failed for {name} ({}): {}",
                status.status,
                String::from_utf8_lossy(&status.stderr)
            );
            result
        };
        let icon = repo.join("Assets/TitleBarIcon.png");
        let alpha = encode(&icon, "alpha.jxl");
        let Pixels::Rgba8(png) = crate::decode::load(&icon).unwrap().pixels else {
            panic!()
        };
        let decoded = decode(&alpha, &Scratch::default()).unwrap();
        assert!(decoded.has_alpha);
        let Pixels::Rgba8(jxl) = decoded.pixels else {
            panic!()
        };
        assert_eq!(png.len(), jxl.len());
        for (a, b) in png.as_chunks::<4>().0.iter().zip(jxl.as_chunks::<4>().0) {
            assert_eq!(a[3], b[3]);
            if a[3] > 0 {
                assert_eq!(a, b);
            }
        }
        let exr = source.join("synthetic-seed.exr");
        let linear = encode(&exr, "linear.jxl");
        let Pixels::Half(data, gamut) = decode(&linear, &Scratch::default()).unwrap().pixels else {
            panic!()
        };
        assert_eq!(gamut, 0.0);
        let Pixels::Exr(original) = crate::decode::load(&exr).unwrap().pixels else {
            panic!()
        };
        assert_eq!(
            data.len(),
            (original.size().0 * original.size().1 * 4) as usize
        );
        // Both pixel allocations are live and have the same verified size.
        let pixels =
            unsafe { std::slice::from_raw_parts(original.data().cast::<u16>(), data.len()) };
        assert!(pixels.iter().eq(&data));
        let stream = fs::read(&alpha).unwrap();
        let mut bundle = vec![0, 0, 61, 0, 0, 0, 0, 0x40];
        for v in [0u32, 2, 0, 2, 1, 0, 0] {
            bundle.extend(v.to_be_bytes());
            bundle.extend(1u32.to_be_bytes());
        }
        bundle.push(0); // No compact colour encoding.
        let icc_offset = bundle.len();
        bundle.extend(0u32.to_be_bytes());
        bundle.extend(&stream);
        let combined = temp.join("combined.jxl");
        let check_pair = |kind: &[u8; 4], data: &[u8], alternate: Option<f32>| {
            let mut container = b"\0\0\0\x0cJXL \r\n\x87\n\0\0\0\x14ftypjxl \0\0\0\0jxl ".to_vec();
            for (key, payload) in [(kind, data), (b"jxlc", stream.as_slice())] {
                container.extend(((payload.len() + 8) as u32).to_be_bytes());
                container.extend(key);
                container.extend(payload);
            }
            fs::write(&combined, container).unwrap();
            let Pixels::Gain(pair) = decode(&combined, &Scratch::default()).unwrap().pixels else {
                panic!("missing gain map for {kind:?}, alternate={alternate:?}")
            };
            assert_eq!(pair.meta.headroom, [0.0, 2.0]);
            assert_eq!(pair.meta.use_base, alternate.is_none());
            if let Some(gamut) = alternate {
                assert_eq!(pair.meta.alternate_gamut, gamut);
            }
            let Pixels::Encoded8(map, _) = pair.map.pixels else {
                panic!()
            };
            assert_eq!(map, jxl);
        };
        check_pair(b"jhgm", &bundle, None);
        // Alternate space requested, but both optional colour fields omitted.
        bundle[7] = 0;
        check_pair(b"jhgm", &bundle, Some(1.0));
        check_pair(b"brob", &brob(&bundle), Some(1.0));
        for (icc, gamut) in PROFILES {
            let mut with_icc = bundle[..icc_offset].to_vec();
            with_icc.extend((icc.len() as u32).to_be_bytes());
            with_icc.extend(icc);
            with_icc.extend(&stream);
            check_pair(b"jhgm", &with_icc, Some(gamut));
            check_pair(b"brob", &brob(&with_icc), Some(gamut));
        }

        // The release parser fixtures use random codestream bytes and zero
        // gamma, so only verify their brob envelope and compact primaries.
        for (name, expected) in [("Bt709", 0.0), ("Bt2100", 2.0), ("DisplayP3", 1.0)] {
            let file = fs::read(source.join(format!("bundle-{name}.jxl"))).unwrap();
            let mut payload = gain::payload(&file).unwrap();
            assert!(gain::parse(&payload).is_none());
            // Give the in-memory copy a unit gamma so the metadata validator
            // can proceed to the original compact color and codestream fields.
            let gamma = 3 + 5 + 4 * 8;
            payload[gamma..gamma + 4].copy_from_slice(&1u32.to_be_bytes());
            let (meta, map) = gain::parse(&payload).unwrap();
            assert_eq!(meta.alternate_gamut, expected);
            assert_eq!(map.len(), 65536);
            assert!(map.starts_with(b"\xff\x0a"));
        }
        for path in [alpha, linear, combined] {
            fs::remove_file(path).unwrap();
        }
        fs::remove_dir(temp).unwrap();
    }
}
