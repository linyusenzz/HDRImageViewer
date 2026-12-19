use crate::color::{self, Color};
use std::{
    fs::File,
    io::{BufReader, Read, Seek, SeekFrom},
    path::Path,
    ptr,
};
use windows::{
    Win32::{
        Foundation::GENERIC_READ,
        Graphics::Imaging::*,
        System::Com::{StructuredStorage::*, *},
    },
    core::{GUID, HSTRING, Interface, Result as WinResult, w},
};

mod container;
pub use container::Container;

#[path = "radiance.rs"]
mod radiance;

/// Small, owned facts from the actual decoder. Keep them with the uploaded
/// surface so a cache hit never reopens the file or reads a different version.
#[derive(Default, Clone, Copy, Debug)]
pub enum Origin {
    #[default]
    Native,
    Wic {
        orientation: Option<u16>,
        icc: bool,
        cicp: Option<[u8; 4]>,
        jpeg: Option<crate::gain::Jpeg>,
    },
    Heif {
        primary: u32,
        nclx: Option<[i32; 4]>,
        icc: bool,
        map: Option<u32>,
        tmap: Option<u32>,
    },
    Jxl {
        bits: u32,
        alpha: u32,
        intensity: f32,
        container: bool,
    },
}

pub struct Image {
    pub width: u32,
    pub height: u32,
    pub pixels: Pixels,
}

pub enum Pixels {
    Rgba8(Vec<u8>),
    Encoded8(Vec<u8>, Color),
    Encoded16(Vec<u16>, Color),
    ScRgb(Vec<[f32; 4]>),
    Heif(crate::heif::Plane),
    Exr(crate::exr::Plane),
    Half(Vec<u16>, f32),
    Gain(Box<crate::gain::Pair>),
}

pub fn texture_size(mut w: u32, mut h: u32, bpp: u64, mips: bool) -> u64 {
    let mut bytes = 0;
    loop {
        bytes += u64::from(w) * u64::from(h) * bpp;
        if !mips || (w == 1 && h == 1) {
            return bytes;
        }
        w = (w / 2).max(1);
        h = (h / 2).max(1);
    }
}

pub const TEXTURE_SIDE: u32 = 16384;
pub(crate) const MAX_SOURCE_SIDE: u32 = 131072;

// The allocation limit below guarantees that at most one dimension can
// exceed TEXTURE_SIDE for a decoded RGBA plane. Adjacent strips overlap
// for filtering. Only the non-overlapping core of each strip is drawn.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Strip {
    pub start: u32,
    pub end: u32,
    pub origin: u32,
    pub extent: u32,
}

pub(crate) fn strips(length: u32) -> impl Iterator<Item = Strip> {
    const BORDER: u32 = 256;
    let count = length.div_ceil(8192).max(1);
    let step = length.div_ceil(count).next_multiple_of(BORDER);
    (0..length).step_by(step.max(1) as usize).map(move |start| {
        let end = (start + step).min(length);
        let origin = start.saturating_sub(BORDER);
        let extent = (end + BORDER).min(length) - origin;
        Strip {
            start,
            end,
            origin,
            extent,
        }
    })
}

impl Image {
    pub fn texture_bytes(&self) -> u64 {
        let (bpp, mips) = match &self.pixels {
            Pixels::Gain(pair) => return pair.base.texture_bytes() + pair.map.texture_bytes(),
            Pixels::Rgba8(_) => (4, true),
            Pixels::ScRgb(_) => (16, true),
            Pixels::Encoded8(..) => (4, false),
            Pixels::Encoded16(..) | Pixels::Exr(_) | Pixels::Half(..) => (8, false),
            Pixels::Heif(p) => (if p.bits == 8 { 4 } else { 8 }, false),
        };
        plane_size(self.width, self.height, bpp, mips)
    }
}

pub(crate) fn plane_size(width: u32, height: u32, bpp: u64, mips: bool) -> u64 {
    let side = width.max(height);
    if side > TEXTURE_SIDE {
        return strips(side)
            .map(|part| texture_size(part.extent, width.min(height), bpp, mips))
            .sum();
    }
    texture_size(width, height, bpp, mips)
}

// Bound the decoded source independently of the D3D11 per-texture limit.
// Keep the one-GiB ceiling, including for tall and panoramic inputs.
pub(crate) fn pixel_count(width: u32, height: u32, stride: usize) -> Result<usize, String> {
    if !matches!(stride, 4 | 8 | 16)
        || !(1..=MAX_SOURCE_SIDE).contains(&width)
        || !(1..=MAX_SOURCE_SIDE).contains(&height)
        || u64::from(width) * u64::from(height) * stride as u64 > 1 << 30
    {
        return Err(format!(
            "Image dimensions exceed preview limits ({width} × {height})"
        ));
    }
    Ok((width * height) as usize)
}

// A single reusable 16-bit buffer per window, released after a short idle
// period. No lock is held while a codec or D3D11 owns the pixels.
#[derive(Default, Clone)]
pub struct Scratch(std::sync::Arc<std::sync::Mutex<Vec<u16>>>);
impl Scratch {
    pub fn words(&self, len: usize) -> Vec<u16> {
        let mut data = std::mem::take(&mut *self.0.lock().unwrap());
        if data.capacity() < len {
            return vec![0; len];
        }
        data.resize(len, 0);
        data
    }

    pub fn recycle(&self, data: Vec<u16>) {
        let mut slot = self.0.lock().unwrap();
        if data.capacity() > slot.capacity() {
            let previous = std::mem::replace(&mut *slot, data);
            drop(slot);
            drop(previous);
        }
    }

    pub fn release(&self) {
        let old = std::mem::take(&mut *self.0.lock().unwrap());
        drop(old);
    }
}

#[cfg(test)]
pub fn load(path: &Path) -> Result<Image, String> {
    load_with_scratch(path, &Scratch::default())
}

// A speculative read can be skipped without treating a valid file as corrupt.
// Preserve the known texture cost for later planning. A native primary
// alone may exceed the budget before optional auxiliary planes are read.
pub enum Load<T> {
    Ready(T),
    OverBudget(u64),
    Offline,
}

impl<T> Load<T> {
    pub fn ready(self) -> Option<T> {
        match self {
            Self::Ready(value) => Some(value),
            _ => None,
        }
    }
}

/// Decode on a background MTA thread. No COM objects cross into the UI.
#[cfg(test)]
pub fn load_with_scratch(path: &Path, scratch: &Scratch) -> Result<Image, String> {
    load_for_view(path, scratch, &mut Origin::default(), None)?
        .0
        .ready()
        .ok_or_else(|| tr!(LoadingCancelled).into())
}

pub fn load_for_view(
    path: &Path,
    scratch: &Scratch,
    origin: &mut Origin,
    limit: Option<u64>,
) -> Result<(Load<Image>, Container), String> {
    read_image(path, scratch, origin, limit, None)
}

pub fn preview(path: &Path) -> Result<Image, String> {
    read_image(
        path,
        &Scratch::default(),
        &mut Origin::default(),
        None,
        Some(240),
    )?
    .0
    .ready()
    .ok_or_else(|| tr!(LoadingCancelled).into())
}

fn decode_heif_with_fallback<H, W>(
    origin: &mut Origin,
    heif: H,
    fallback: W,
) -> Result<Load<Image>, String>
where
    H: FnOnce(&mut Origin) -> Result<Load<Image>, String>,
    W: FnOnce(&mut Origin) -> Option<Load<Image>>,
{
    match heif(origin) {
        Ok(loaded) => Ok(loaded),
        Err(heif_err) => {
            *origin = Origin::default();
            match fallback(origin) {
                Some(loaded) => Ok(loaded),
                None => Err(heif_err),
            }
        }
    }
}

// Only probe an admitted decode, after the caller has checked whether
// background reads are allowed. Reuse the buffered prefix for metadata,
// native codestreams and scanlines. A cache hit does no header I/O.
fn read_image(
    path: &Path,
    scratch: &Scratch,
    origin: &mut Origin,
    limit: Option<u64>,
    max_side: Option<u32>,
) -> Result<(Load<Image>, Container), String> {
    use std::io::BufRead;
    *origin = Origin::default();
    let file = File::open(path).map_err(|e| e.to_string())?;
    // libheif and the system image codecs open by path. Avoid reading a full
    // metadata buffer there. The hint only affects buffering, never dispatch.
    let hint = Container::from_extension(path);
    let mut input = match hint {
        Container::Radiance | Container::Png | Container::Exr | Container::Jxl => {
            BufReader::new(file)
        }
        Container::Jpeg if max_side.is_none() => BufReader::new(file),
        _ => BufReader::with_capacity(512, file),
    };
    let mut kind = Container::detect(input.fill_buf().map_err(|e| e.to_string())?);
    if kind == Container::Unknown {
        kind = hint;
    }
    let loaded = match kind {
        Container::Jxl => crate::jxl::decode_for_view(input, scratch, origin, limit)?,
        Container::Exr => crate::exr::read(path, input, max_side, limit)?,
        Container::Avif | Container::Heif => {
            let request = if max_side.is_some() {
                crate::heif::Request::Filmstrip
            } else {
                crate::heif::Request::Full(limit)
            };
            decode_heif_with_fallback(
                origin,
                |origin| crate::heif::decode_for_view(path, input, origin, request),
                |origin| {
                    File::open(path).ok().and_then(|file| {
                        wic(
                            path,
                            BufReader::with_capacity(512, file),
                            scratch,
                            max_side,
                            origin,
                            limit,
                        )
                        .ok()
                    })
                },
            )?
        }
        Container::Radiance => {
            radiance::decode(input, max_side, limit).map_err(|e| e.to_string())?
        }
        _ => wic(path, input, scratch, max_side, origin, limit).map_err(|e| e.to_string())?,
    };
    Ok((loaded, kind))
}

fn wic(
    path: &Path,
    mut input: BufReader<File>,
    scratch: &Scratch,
    max_side: Option<u32>,
    origin: &mut Origin,
    limit: Option<u64>,
) -> WinResult<Load<Image>> {
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            // SAFETY: created only after successful initialization on this thread.
            unsafe { CoUninitialize() };
        }
    }
    // SAFETY: interfaces live inside this apartment and all output buffers
    // have room for the entire oriented frame in the requested pixel format.
    unsafe {
        let enter = || -> WinResult<_> {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            let apartment = Apartment;
            let factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory2, None, CLSCTX_INPROC_SERVER)?;
            Ok((apartment, factory))
        };
        let (_apartment, factory) = enter()?;
        let decoder = factory.CreateDecoderFromFilename(
            &HSTRING::from(path),
            None,
            GENERIC_READ,
            WICDecodeMetadataCacheOnDemand,
        )?;
        let frame = decoder.GetFrame(0)?;
        let mut markers = None;
        let container = decoder.GetContainerFormat()?;
        let pair = if max_side.is_none() && container == GUID_ContainerFormatJpeg {
            crate::gain::jpeg_pair(&mut input, markers.insert(crate::gain::Jpeg::default()))
        } else {
            None
        };
        let tag = if markers.is_some_and(|m| m.no_exif) {
            None
        } else {
            exif_orientation(&frame)
        };
        let orientation = transform(tag.unwrap_or(1));
        if let Some((mut meta, bytes)) = pair {
            // Gain codes are data, not sRGB, and share the primary orientation.
            // The WIC stream borrows bytes only until the second frame is copied.
            let read_gain = |factory: &IWICImagingFactory| -> WinResult<Image> {
                let stream = factory.CreateStream()?;
                stream.InitializeFromMemory(&bytes)?;
                let second = factory.CreateDecoderFromStream(
                    &stream,
                    ptr::null(),
                    WICDecodeMetadataCacheOnDemand,
                )?;
                if second.GetContainerFormat()? != GUID_ContainerFormatJpeg {
                    return Err(windows::Win32::Foundation::E_INVALIDARG.into());
                }
                copy_frame(
                    factory,
                    &second.GetFrame(0)?,
                    Output::Raw,
                    orientation,
                    scratch,
                    None,
                )
                .map(|(image, _)| image)
            };
            let has_icc = markers.is_some_and(|j| j.icc);
            let primary_output = || {
                if meta.base_gamut >= 3.0 || meta.rec709 {
                    Output::Encoded8(Color {
                        gamut: meta.base_gamut,
                        transfer: if meta.rec709 { 1.0 } else { 0.0 },
                        narrow: false,
                    })
                } else if should_color_manage_gain_primary(&meta, has_icc) {
                    Output::Managed(embedded_profile(&factory, &frame))
                } else {
                    Output::Raw
                }
            };
            // Decode independent JPEGs concurrently on a foreground load.
            // Keep the original admission check before allocating a speculative
            // primary. Only bytes and owned pixels cross the apartment boundary.
            let copy_base =
                |output| copy_frame(&factory, &frame, output, orientation, scratch, None);
            // For tiny auxiliary JPEGs the cost of starting a worker exceeds
            // the copy. Fall back locally if the thread or its WIC setup fails.
            let mut base = None;
            let parallel_map = if limit.is_none() && bytes.len() >= 4096 {
                std::thread::scope(|scope| {
                    let job = std::thread::Builder::new()
                        .spawn_scoped(scope, || {
                            let (_apartment, other) = enter().ok()?;
                            Some(read_gain(&other))
                        })
                        .ok()?;
                    base = Some(copy_base(primary_output()));
                    job.join().unwrap_or_else(|e| std::panic::resume_unwind(e))
                })
            } else {
                None
            };
            if let Ok(map) = parallel_map.unwrap_or_else(|| read_gain(&factory)) {
                // Charge the pair only after validating the auxiliary image.
                // An unreadable map falls back to the standalone primary.
                let (base, managed) = if let Some(decoded) = base {
                    decoded?
                } else {
                    let output = primary_output();
                    if let Some(available) = limit {
                        let bytes = output.texture_bytes(&frame)? + map.texture_bytes();
                        if bytes > available {
                            return Ok(Load::OverBudget(bytes));
                        }
                    }
                    copy_base(output)?
                };
                meta.base_managed = managed;
                *origin = Origin::Wic {
                    orientation: tag,
                    icc: has_icc,
                    cicp: None,
                    jpeg: markers,
                };
                return Ok(Load::Ready(crate::gain::Pair::combine(base, map, meta)));
            }
        }
        let fmt = frame.GetPixelFormat()?;
        let wmp = container == GUID_ContainerFormatWmp;
        let linear = wmp || is_linear_format(&fmt);
        let high = is_high_bit_depth_format(&fmt);
        let try_output = |output: Output| -> WinResult<Load<Image>> {
            if let Some(available) = limit {
                let bytes = output.texture_bytes(&frame)?;
                if bytes > available {
                    return Ok(Load::OverBudget(bytes));
                }
            }
            copy_frame(&factory, &frame, output, orientation, scratch, max_side)
                .map(|(image, _)| Load::Ready(image))
        };
        if linear {
            let mut icc = if !wmp {
                embedded_profile(&factory, &frame)
            } else {
                None
            };
            let mut embedded = icc.is_some();
            let profile = icc.as_ref().and_then(profile_tags).or_else(|| {
                if !wmp && icc.is_none() && container == GUID_ContainerFormatTiff {
                    let raw = tiff_icc(&mut input)?;
                    embedded = true;
                    color::icc(&raw)
                } else {
                    None
                }
            });
            let gamut = profile.map_or(0.0, |c| c.gamut);
            *origin = Origin::Wic {
                orientation: tag,
                icc: embedded || markers.is_some_and(|j| j.icc),
                cicp: None,
                jpeg: markers,
            };
            match try_output(Output::Linear(gamut)) {
                Ok(loaded) => return Ok(loaded),
                Err(err) if wmp => {
                    if let Ok(loaded) = try_output(Output::Encoded16(Color::default(), None)) {
                        return Ok(loaded);
                    }
                    let wmp_icc = embedded_profile(&factory, &frame);
                    if wmp_icc.is_some() {
                        *origin = Origin::Wic {
                            orientation: tag,
                            icc: true,
                            cicp: None,
                            jpeg: markers,
                        };
                    }
                    return try_output(Output::Managed(wmp_icc)).or(Err(err));
                }
                Err(err) => {
                    let fallback = if should_color_manage_high(false, icc.is_some(), profile) {
                        Output::Encoded16(Color::default(), icc.take())
                    } else {
                        Output::Encoded16(profile.unwrap_or_default(), None)
                    };
                    return try_output(fallback).or(Err(err));
                }
            }
        }
        let tags = if container == GUID_ContainerFormatPng {
            color::png_tags(input)
        } else {
            None
        };
        let cicp = tags.map(Color::png);
        let icc = if cicp.is_none() {
            embedded_profile(&factory, &frame)
        } else {
            None
        };
        let embedded = icc.is_some();
        let profile = cicp.or_else(|| icc.as_ref().and_then(profile_tags));
        let output = if high {
            if should_color_manage_high(cicp.is_some(), embedded, profile) {
                Output::Encoded16(Color::default(), icc)
            } else {
                Output::Encoded16(profile.unwrap_or_default(), None)
            }
        } else if let Some(color) = profile
            && (cicp.is_some() || color != Color::default())
        {
            // Keep cICP codes in UNORM even for SDR. The shader then
            // applies the same curve as it does to native 16-bit codes.
            Output::Encoded8(color)
        } else {
            Output::Managed(icc)
        };
        *origin = Origin::Wic {
            orientation: tag,
            icc: embedded || markers.is_some_and(|j| j.icc),
            cicp: tags,
            jpeg: markers,
        };
        try_output(output)
    }
}

fn is_linear_format(fmt: &GUID) -> bool {
    [
        GUID_WICPixelFormat128bppRGBAFloat,
        GUID_WICPixelFormat128bppPRGBAFloat,
        GUID_WICPixelFormat128bppRGBFloat,
        GUID_WICPixelFormat96bppRGBFloat,
        GUID_WICPixelFormat64bppRGBAHalf,
        GUID_WICPixelFormat64bppPRGBAHalf,
        GUID_WICPixelFormat64bppRGBHalf,
        GUID_WICPixelFormat48bppRGBHalf,
        GUID_WICPixelFormat16bppGrayHalf,
        GUID_WICPixelFormat32bppGrayFloat,
        GUID_WICPixelFormat128bppRGBAFixedPoint,
        GUID_WICPixelFormat128bppRGBFixedPoint,
        GUID_WICPixelFormat96bppRGBFixedPoint,
        GUID_WICPixelFormat64bppRGBAFixedPoint,
        GUID_WICPixelFormat64bppRGBFixedPoint,
        GUID_WICPixelFormat64bppBGRAFixedPoint,
        GUID_WICPixelFormat48bppRGBFixedPoint,
        GUID_WICPixelFormat48bppBGRFixedPoint,
        GUID_WICPixelFormat32bppGrayFixedPoint,
        GUID_WICPixelFormat16bppGrayFixedPoint,
        GUID_WICPixelFormat32bppRGBA1010102XR,
        GUID_WICPixelFormat32bppRGBE,
    ]
    .contains(fmt)
}

fn is_high_bit_depth_format(fmt: &GUID) -> bool {
    [
        GUID_WICPixelFormat16bppGray,
        GUID_WICPixelFormat48bppRGB,
        GUID_WICPixelFormat48bppBGR,
        GUID_WICPixelFormat64bppRGB,
        GUID_WICPixelFormat64bppRGBA,
        GUID_WICPixelFormat64bppPRGBA,
        GUID_WICPixelFormat64bppBGRA,
        GUID_WICPixelFormat64bppPBGRA,
        GUID_WICPixelFormat32bppBGR101010,
        GUID_WICPixelFormat32bppRGBA1010102,
        GUID_WICPixelFormat32bppR10G10B10A2,
        GUID_WICPixelFormat32bppR10G10B10A2HDR10,
    ]
    .contains(fmt)
}

fn should_color_manage_high(has_cicp: bool, has_icc: bool, profile: Option<Color>) -> bool {
    !has_cicp && has_icc && profile.is_none_or(|color| color == Color::default())
}

fn should_color_manage_gain_primary(meta: &crate::gain::Metadata, has_icc: bool) -> bool {
    !meta.rec709 && meta.base_gamut < 0.5 && has_icc
}

fn finalize_scrgb(pixels: &mut [[f32; 4]], gamut: f32) {
    #[inline]
    fn clean(v: f32) -> f32 {
        if v.is_nan() {
            0.0
        } else {
            v.clamp(-65504.0, 65504.0)
        }
    }
    #[inline]
    fn clean_alpha(v: f32) -> f32 {
        if v.is_nan() { 1.0 } else { v.clamp(0.0, 1.0) }
    }
    if gamut <= 0.5 {
        for pixel in pixels {
            pixel[0] = clean(pixel[0]);
            pixel[1] = clean(pixel[1]);
            pixel[2] = clean(pixel[2]);
            pixel[3] = clean_alpha(pixel[3]);
        }
        return;
    }
    // Matrices match ConvertGamutToBt709Unclamped in Rendering/Shaders/GainMap.hlsl.
    let matrix: [[f32; 3]; 3] = if gamut > 3.5 {
        [
            [1.398356, -0.398356, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, -0.042929, 1.042929],
        ]
    } else if gamut > 2.5 {
        [
            [2.034368, -0.727634, -0.306733],
            [-0.228827, 1.231753, -0.002927],
            [-0.008558, -0.153268, 1.161827],
        ]
    } else if gamut > 1.5 {
        [
            [1.660491, -0.587641, -0.072850],
            [-0.12455, 1.132_9, -0.008349],
            [-0.018151, -0.100579, 1.118_73],
        ]
    } else {
        [
            [1.224_94, -0.224_94, 0.0],
            [-0.042057, 1.042057, 0.0],
            [-0.019638, -0.078636, 1.098274],
        ]
    };
    for pixel in pixels {
        let r = clean(pixel[0]);
        let g = clean(pixel[1]);
        let b = clean(pixel[2]);
        let a = clean_alpha(pixel[3]);
        pixel[0] = clean(matrix[0][0] * r + matrix[0][1] * g + matrix[0][2] * b);
        pixel[1] = clean(matrix[1][0] * r + matrix[1][1] * g + matrix[1][2] * b);
        pixel[2] = clean(matrix[2][0] * r + matrix[2][1] * g + matrix[2][2] * b);
        pixel[3] = a;
    }
}

fn tiff_icc(mut input: impl Read + Seek) -> Option<Vec<u8>> {
    input.seek(SeekFrom::Start(0)).ok()?;
    let mut header = [0u8; 8];
    input.read_exact(&mut header).ok()?;
    let le = match &header[..2] {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let u16_at = |b: &[u8]| {
        let arr = [b[0], b[1]];
        if le {
            u16::from_le_bytes(arr)
        } else {
            u16::from_be_bytes(arr)
        }
    };
    let u32_at = |b: &[u8]| {
        let arr = [b[0], b[1], b[2], b[3]];
        if le {
            u32::from_le_bytes(arr)
        } else {
            u32::from_be_bytes(arr)
        }
    };
    if u16_at(&header[2..4]) != 42 {
        return None;
    }
    let ifd_offset = u32_at(&header[4..8]);
    if ifd_offset < 8 {
        return None;
    }
    input.seek(SeekFrom::Start(u64::from(ifd_offset))).ok()?;
    let mut count_bytes = [0u8; 2];
    input.read_exact(&mut count_bytes).ok()?;
    let entries = u16_at(&count_bytes);
    if entries > 4096 {
        return None;
    }
    let mut entry = [0u8; 12];
    for _ in 0..entries {
        input.read_exact(&mut entry).ok()?;
        if u16_at(&entry[0..2]) != 34675 {
            continue;
        }
        let kind = u16_at(&entry[2..4]);
        let count = u32_at(&entry[4..8]);
        let offset = u32_at(&entry[8..12]);
        if !matches!(kind, 1 | 7) || !(132..=4 * 1024 * 1024).contains(&count) {
            return None;
        }
        input.seek(SeekFrom::Start(u64::from(offset))).ok()?;
        let mut data = vec![0u8; count as usize];
        input.read_exact(&mut data).ok()?;
        return Some(data);
    }
    None
}

enum Output {
    Raw,
    Managed(Option<IWICColorContext>),
    Linear(f32),
    Encoded8(Color),
    Encoded16(Color, Option<IWICColorContext>),
}

impl Output {
    // Query before conversion or CopyPixels. An EXIF rotation swaps the
    // axes but leaves the mip and strip cost unchanged.
    fn texture_bytes(&self, frame: &IWICBitmapFrameDecode) -> WinResult<u64> {
        let (mut width, mut height) = (0, 0);
        unsafe { frame.GetSize(&mut width, &mut height)? };
        let bpp = self.bytes_per_pixel();
        pixel_count(width, height, bpp).map_err(|_| windows::Win32::Foundation::E_INVALIDARG)?;
        let mips = matches!(self, Self::Managed(_) | Self::Raw | Self::Linear(_));
        Ok(plane_size(width, height, bpp as u64, mips))
    }

    fn bytes_per_pixel(&self) -> usize {
        match self {
            Self::Linear(_) => 16,
            Self::Encoded16(..) => 8,
            _ => 4,
        }
    }
}

fn embedded_profile(
    factory: &IWICImagingFactory,
    frame: &IWICBitmapFrameDecode,
) -> Option<IWICColorContext> {
    // Some WIC codecs require a null array for size queries. The windows-rs
    // wrapper passes a non-null dangling pointer for an empty Rust slice.
    unsafe {
        let mut n = 0;
        (frame.vtable().GetColorContexts)(frame.as_raw(), 0, ptr::null_mut(), &mut n)
            .ok()
            .ok()?;
        if !(1..=8).contains(&n) {
            return None;
        }
        let mut contexts = (0..n)
            .map(|_| factory.CreateColorContext().map(Some))
            .collect::<WinResult<Vec<_>>>()
            .ok()?;
        frame.GetColorContexts(&mut contexts, &mut n).ok()?;
        contexts
            .into_iter()
            .flatten()
            .find(|p| p.GetType().ok() == Some(WICColorContextProfile))
    }
}

fn profile_tags(profile: &IWICColorContext) -> Option<Color> {
    // As above, query the size with a null buffer before copying profile bytes.
    unsafe {
        let mut size = 0;
        (profile.vtable().GetProfileBytes)(profile.as_raw(), 0, ptr::null_mut(), &mut size)
            .ok()
            .ok()?;
        if !(132..=4 * 1024 * 1024).contains(&size) {
            return None;
        }
        let mut data = vec![0; size as usize];
        profile.GetProfileBytes(&mut data, &mut size).ok()?;
        color::icc(&data)
    }
}

fn copy_frame(
    factory: &IWICImagingFactory,
    frame: &IWICBitmapFrameDecode,
    output: Output,
    orientation: WICBitmapTransformOptions,
    scratch: &Scratch,
    max_side: Option<u32>,
) -> WinResult<(Image, bool)> {
    // SAFETY: the decoder, stream and COM apartment live through CopyPixels.
    unsafe {
        let (mut width, mut height) = (0, 0);
        frame.GetSize(&mut width, &mut height)?;
        let bpp = output.bytes_per_pixel();
        pixel_count(width, height, bpp)
            .map_err(|e| windows::core::Error::new(windows::Win32::Foundation::E_INVALIDARG, e))?;
        let (mut source, managed) = match output {
            Output::Linear(_) => (
                WICConvertBitmapSource(&GUID_WICPixelFormat128bppRGBAFloat, frame)?,
                false,
            ),
            Output::Encoded16(_, ref icc) => (srgb16(factory, frame, icc.as_ref())?, false),
            Output::Raw | Output::Encoded8(_) => (
                WICConvertBitmapSource(&GUID_WICPixelFormat32bppRGBA, frame)?,
                false,
            ),
            Output::Managed(ref icc) => srgb(factory, frame, icc.as_ref())?,
        };
        if let Some(limit) = max_side
            && width.max(height) > limit
        {
            let max = width.max(height);
            let size = |v: u32| {
                ((u64::from(v) * u64::from(limit) + u64::from(max) / 2) / u64::from(max)).max(1)
                    as u32
            };
            width = size(width);
            height = size(height);
            let scaler = factory.CreateBitmapScaler()?;
            scaler.Initialize(&source, width, height, WICBitmapInterpolationModeFant)?;
            // WIC can negotiate a different format (notably PRGBA float
            // for high-depth PNG). Restore the promised channel layout
            // before CopyPixels uses the precomputed row pitch.
            let format = source.GetPixelFormat()?;
            source = WICConvertBitmapSource(&format, &scaler)?;
        }
        if orientation != WICBitmapTransformRotate0 {
            let rotator = factory.CreateBitmapFlipRotator()?;
            rotator.Initialize(&source, orientation)?;
            source = rotator.cast()?;
            source.GetSize(&mut width, &mut height)?;
        }
        let count = pixel_count(width, height, bpp)
            .map_err(|_| windows::Win32::Foundation::E_INVALIDARG)?;
        let pixels = if let Output::Encoded16(color, _) = output {
            let mut data = scratch.words(count * 4);
            let bytes = std::slice::from_raw_parts_mut(data.as_mut_ptr().cast::<u8>(), count * 8);
            source.CopyPixels(ptr::null(), width * 8, bytes)?;
            Pixels::Encoded16(data, color)
        } else if let Output::Linear(gamut) = output {
            let mut data = vec![[0f32; 4]; count];
            // WIC writes native IEEE-754 RGBA directly into the aligned output.
            let bytes = std::slice::from_raw_parts_mut(data.as_mut_ptr().cast::<u8>(), count * 16);
            source.CopyPixels(ptr::null(), width * 16, bytes)?;
            finalize_scrgb(&mut data, gamut);
            Pixels::ScRgb(data)
        } else {
            let mut data = vec![0; count * 4];
            source.CopyPixels(ptr::null(), width * 4, &mut data)?;
            if let Output::Encoded8(color) = output {
                Pixels::Encoded8(data, color)
            } else {
                Pixels::Rgba8(data)
            }
        };
        Ok((
            Image {
                width,
                height,
                pixels,
            },
            managed,
        ))
    }
}

fn srgb(
    factory: &IWICImagingFactory,
    frame: &IWICBitmapFrameDecode,
    profile: Option<&IWICColorContext>,
) -> WinResult<(IWICBitmapSource, bool)> {
    // SAFETY: both interfaces belong to this worker's COM apartment.
    unsafe {
        if let Some(profile) = profile {
            let dest = factory.CreateColorContext()?;
            dest.InitializeFromExifColorSpace(1)?;
            let transform = factory.CreateColorTransformer()?;
            if transform
                .Initialize(frame, profile, &dest, &GUID_WICPixelFormat32bppBGRA)
                .is_ok()
            {
                return Ok((
                    WICConvertBitmapSource(&GUID_WICPixelFormat32bppRGBA, &transform)?,
                    true,
                ));
            }
            if let Ok(converted) = WICConvertBitmapSource(&GUID_WICPixelFormat32bppBGRA, frame) {
                let transform = factory.CreateColorTransformer()?;
                if transform
                    .Initialize(&converted, profile, &dest, &GUID_WICPixelFormat32bppBGRA)
                    .is_ok()
                {
                    return Ok((
                        WICConvertBitmapSource(&GUID_WICPixelFormat32bppRGBA, &transform)?,
                        true,
                    ));
                }
                return Ok((
                    WICConvertBitmapSource(&GUID_WICPixelFormat32bppRGBA, &converted)?,
                    false,
                ));
            }
        }
        Ok((
            WICConvertBitmapSource(&GUID_WICPixelFormat32bppRGBA, frame)?,
            false,
        ))
    }
}

fn srgb16(
    factory: &IWICImagingFactory,
    frame: &IWICBitmapFrameDecode,
    profile: Option<&IWICColorContext>,
) -> WinResult<IWICBitmapSource> {
    // SAFETY: both interfaces belong to this worker's COM apartment.
    unsafe {
        if let Some(profile) = profile {
            let dest = factory.CreateColorContext()?;
            dest.InitializeFromExifColorSpace(1)?;
            for dst in [GUID_WICPixelFormat64bppRGBA, GUID_WICPixelFormat64bppBGRA] {
                let transform = factory.CreateColorTransformer()?;
                if transform.Initialize(frame, profile, &dest, &dst).is_ok() {
                    return if dst == GUID_WICPixelFormat64bppRGBA {
                        transform.cast()
                    } else {
                        WICConvertBitmapSource(&GUID_WICPixelFormat64bppRGBA, &transform)
                    };
                }
            }
            if let Ok(converted) = WICConvertBitmapSource(&GUID_WICPixelFormat64bppRGBA, frame) {
                for dst in [GUID_WICPixelFormat64bppRGBA, GUID_WICPixelFormat64bppBGRA] {
                    let transform = factory.CreateColorTransformer()?;
                    if transform
                        .Initialize(&converted, profile, &dest, &dst)
                        .is_ok()
                    {
                        return if dst == GUID_WICPixelFormat64bppRGBA {
                            transform.cast()
                        } else {
                            WICConvertBitmapSource(&GUID_WICPixelFormat64bppRGBA, &transform)
                        };
                    }
                }
                return Ok(converted);
            }
        }
        WICConvertBitmapSource(&GUID_WICPixelFormat64bppRGBA, frame)
    }
}

fn exif_orientation(frame: &IWICBitmapFrameDecode) -> Option<u16> {
    // SAFETY: each successful metadata query owns a PROPVARIANT, cleared here.
    unsafe {
        if let Ok(reader) = frame.GetMetadataQueryReader() {
            for key in [
                w!("/app1/ifd/{ushort=274}"),
                w!("/ifd/{ushort=274}"),
                w!("/eXIf/ifd/{ushort=274}"),
            ] {
                let mut value = PROPVARIANT::default();
                if reader.GetMetadataByName(key, &mut value).is_ok() {
                    let orientation = PropVariantToUInt16WithDefault(&value, 0);
                    let _ = PropVariantClear(&mut value);
                    if (1..=8).contains(&orientation) {
                        return Some(orientation);
                    }
                }
            }
        }
    }
    None
}

fn transform(orientation: u16) -> WICBitmapTransformOptions {
    match orientation {
        2 => WICBitmapTransformFlipHorizontal,
        3 => WICBitmapTransformRotate180,
        4 => WICBitmapTransformFlipVertical,
        // WIC applies reflections before rotation.
        5 => WICBitmapTransformOptions(
            WICBitmapTransformRotate90.0 | WICBitmapTransformFlipVertical.0,
        ),
        6 => WICBitmapTransformRotate90,
        7 => WICBitmapTransformOptions(
            WICBitmapTransformRotate90.0 | WICBitmapTransformFlipHorizontal.0,
        ),
        8 => WICBitmapTransformRotate270,
        _ => WICBitmapTransformRotate0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scratch_buffer_is_reused_only_after_return_and_released_on_idle() {
        let scratch = Scratch::default();
        let data = scratch.words(16);
        let ptr = data.as_ptr();
        let other = scratch.words(16);
        assert_ne!(ptr, other.as_ptr());
        scratch.recycle(data);
        let next = scratch.words(16);
        assert_eq!(ptr, next.as_ptr());
        scratch.recycle(next);
        scratch.release();
        assert_eq!(scratch.0.lock().unwrap().capacity(), 0);
    }

    #[test]
    fn wic_checks_strip_bytes_before_requesting_a_decode_buffer() {
        let (width, height) = (TEXTURE_SIDE + 1, 3);
        let path = std::env::temp_dir().join(format!("hdr-budget-{}.png", std::process::id()));
        {
            let mut writer = png::Encoder::new(File::create(&path).unwrap(), width, height);
            writer.set_color(png::ColorType::Rgb);
            writer.set_depth(png::BitDepth::Sixteen);
            writer
                .write_header()
                .unwrap()
                .write_image_data(&vec![0; (width * height * 6) as usize])
                .unwrap();
        }
        let scratch = Scratch::default();
        let data = vec![123u16; (width * height * 4) as usize];
        let original = data.as_ptr();
        scratch.recycle(data);
        let decode = |limit| {
            load_for_view(&path, &scratch, &mut Origin::default(), Some(limit))
                .unwrap()
                .0
        };
        let unpadded = u64::from(width) * u64::from(height) * 8;
        let Load::OverBudget(required) = decode(unpadded) else {
            panic!("strip overlap was not charged");
        };
        assert!(required > unpadded);
        assert_eq!(required, plane_size(height, width, 8, false));
        assert!(matches!(decode(required - 1), Load::OverBudget(n) if n == required));
        assert_eq!(scratch.0.lock().unwrap().as_ptr(), original);
        let image = decode(required).ready().unwrap();
        assert_eq!(image.texture_bytes(), required);
        let Pixels::Encoded16(pixels, _) = image.pixels else {
            panic!("expected native RGB16")
        };
        assert_eq!(pixels.as_ptr(), original);
        assert_eq!(&pixels[..4], &[0, 0, 0, u16::MAX]);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn wic_sdr_prefetch_budget_includes_the_mip_chain() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../Assets/TitleBarIcon.png");
        let image = load(&path).unwrap();
        let level = u64::from(image.width) * u64::from(image.height) * 4;
        let origin = &mut Origin::default();
        let (result, _) = load_for_view(&path, &Scratch::default(), origin, Some(level)).unwrap();
        assert!(matches!(result, Load::OverBudget(bytes) if bytes == image.texture_bytes()));
    }

    #[test]
    #[ignore = "requires HDR_VIEWER_INTEGRATION release sample files"]
    fn unreadable_parallel_jpeg_map_keeps_the_primary() {
        let dir = Path::new(&std::env::var_os("HDR_VIEWER_INTEGRATION").unwrap()).join("codecs");
        let mut bytes = std::fs::read(dir.join("ultrahdr-Rgb.jpg")).unwrap();
        let mut markers = crate::gain::Jpeg::default();
        let mut read = |bytes: &[u8]| {
            crate::gain::jpeg_pair(std::io::Cursor::new(bytes), &mut markers).unwrap();
            markers.span.unwrap()
        };
        let (start, len) = read(&bytes);
        assert!(len >= 4096);
        // Hide the auxiliary SOF in a COM segment. Its metadata and scan
        // boundaries still parse, but WIC cannot decode the second image.
        let map = &mut bytes[start as usize..][..len as usize];
        let sof = map
            .windows(2)
            .position(|v| matches!(v, [0xff, 0xc0 | 0xc2]))
            .unwrap();
        map[sof + 1] = 0xfe;
        assert_eq!(read(&bytes), (start, len));
        let path = std::env::temp_dir().join(format!("hdr-bad-map-{}.jpg", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        let image = load(&path);
        std::fs::remove_file(path).unwrap();
        let image = image.unwrap();
        assert_eq!((image.width, image.height), (640, 320));
        assert!(!matches!(image.pixels, Pixels::Gain(_)));
    }

    #[test]
    #[ignore = "requires HDR_VIEWER_INTEGRATION release sample files"]
    fn gain_jpeg_prefetch_counts_both_oriented_planes() {
        let dir = Path::new(&std::env::var_os("HDR_VIEWER_INTEGRATION").unwrap()).join("codecs");
        let path = std::env::temp_dir().join(format!("hdr-budget-{}.jpg", std::process::id()));
        let scratch = Scratch::default();
        let original = std::fs::read(dir.join("ultrahdr-Rgb.jpg")).unwrap();
        for orientation in 1..=8 {
            // Inject EXIF into the original pair. The release exports have
            // already baked the rotation into the pixels.
            let mut data =
                b"\xff\xd8\xff\xe1\0\x22Exif\0\0II\x2a\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0"
                    .to_vec();
            data.extend([orientation, 0, 0, 0, 0, 0, 0, 0]);
            data.extend(&original[2..]);
            std::fs::write(&path, data).unwrap();
            let decode = |limit| {
                load_for_view(&path, &scratch, &mut Origin::default(), limit)
                    .unwrap()
                    .0
            };
            let image = decode(None).ready().unwrap();
            let Pixels::Gain(pair) = &image.pixels else {
                panic!("missing map for EXIF {orientation}");
            };
            let expected = if orientation < 5 {
                (640, 320)
            } else {
                (320, 640)
            };
            assert_eq!((image.width, image.height), expected);
            let required = texture_size(image.width, image.height, 4, true)
                + texture_size(pair.map.width, pair.map.height, 4, true);
            assert!(
                matches!(
                    decode(Some(required - 1)), Load::OverBudget(n) if n == required
                ),
                "EXIF {orientation}"
            );
            let admitted = decode(Some(required)).ready().unwrap();
            assert_eq!(admitted.texture_bytes(), required);
            let Pixels::Gain(serial) = admitted.pixels else {
                panic!("missing prefetched map for EXIF {orientation}");
            };
            for (a, b) in [(&pair.base, &serial.base), (&pair.map, &serial.map)] {
                assert_eq!((a.width, a.height), (b.width, b.height));
                let (Pixels::Rgba8(a), Pixels::Rgba8(b)) = (&a.pixels, &b.pixels) else {
                    panic!("expected 8-bit gain JPEG for EXIF {orientation}");
                };
                assert!(a == b, "parallel decode differs for EXIF {orientation}");
            }
        }
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    #[ignore = "requires HDR_VIEWER_HEIF_SAMPLES with pq.avif and hlg-test.heic"]
    fn heif_prefetch_stops_before_decoding_a_rejected_primary() {
        use std::time::Instant;
        let dir = std::env::var_os("HDR_VIEWER_HEIF_SAMPLES").unwrap();
        let scratch = Scratch::default();
        for name in ["pq.avif", "hlg-test.heic"] {
            let path = Path::new(&dir).join(name);
            let decode = |limit| {
                load_for_view(&path, &scratch, &mut Origin::default(), limit)
                    .unwrap()
                    .0
            };
            let reference = decode(None).ready().unwrap();
            let required = reference.texture_bytes();
            assert_eq!(
                required,
                plane_size(reference.width, reference.height, 8, false)
            );
            drop(reference);
            assert_eq!(
                decode(Some(required)).ready().unwrap().texture_bytes(),
                required
            );

            // Compare the old decode-then-discard path with early admission.
            // Alternate order and include release of the decoded pixels.
            let mut times = [Vec::with_capacity(9), Vec::with_capacity(9)];
            for round in 0..9 {
                for mode in [round % 2, 1 - round % 2] {
                    let start = Instant::now();
                    let loaded = decode((mode == 1).then_some(required - 1));
                    match loaded {
                        Load::Ready(image) if mode == 0 => {
                            assert_eq!(image.texture_bytes(), required)
                        }
                        Load::OverBudget(bytes) if mode == 1 => assert_eq!(bytes, required),
                        _ => panic!("unexpected admission for {name}"),
                    }
                    times[mode].push(start.elapsed());
                }
            }
            let [full, skipped] = times.map(|mut t| {
                t.sort_unstable();
                t[4].as_secs_f64() * 1000.
            });
            println!(
                "{name} {required} bytes, median of 9: decode and discard {full:.3} ms, skip {skipped:.3} ms"
            );
        }
    }

    #[test]
    fn wic_png_resolves_sdr_and_keeps_cicp_gamut_range_and_hdr_over_fallbacks() {
        use png::{BitDepth, ColorType, Encoder, chunk};

        let path = std::env::temp_dir().join(format!("hdr-cicp-{}.png", std::process::id()));
        let rgba8 = [200, 100, 50, 128];
        let rgba16 = [51_201u16, 25_602, 12_803, 32_768];
        let bytes16: Vec<_> = rgba16.into_iter().flat_map(u16::to_be_bytes).collect();
        // Keep the fallback chunks and straight RGBA samples fixed.
        for (tags, gamut, transfer) in [
            ([1, 1, 0, 1], 0., 0.), // WIC SDR
            ([1, 13, 0, 1], 0., 0.),
            ([9, 14, 0, 1], 2., 0.),
            ([12, 1, 0, 1], 1., 0.),
            ([1, 8, 0, 1], 0., 0.),   // release SDR preview of linear codes
            ([12, 13, 0, 1], 1., 0.), // Display P3
            ([9, 16, 0, 1], 2., 3.),  // PQ
            ([9, 18, 0, 1], 2., 2.),  // HLG
            ([1, 1, 0, 0], 0., 0.),   // narrow RGB, straight alpha
            ([1, 13, 0, 0], 0., 0.),  // narrow sRGB still needs a shader
            ([9, 16, 0, 0], 2., 3.),
            ([9, 18, 0, 0], 2., 2.),
        ] {
            for (depth, bytes) in [
                (BitDepth::Eight, rgba8.as_slice()),
                (BitDepth::Sixteen, bytes16.as_slice()),
            ] {
                let mut encoder = Encoder::new(File::create_new(&path).unwrap(), 1, 1);
                encoder.set_color(ColorType::Rgba);
                encoder.set_depth(depth);
                let mut writer = encoder.write_header().unwrap();
                writer.write_chunk(chunk::sRGB, &[0]).unwrap();
                writer
                    .write_chunk(chunk::gAMA, &45_455u32.to_be_bytes())
                    .unwrap();
                writer.write_chunk(chunk::cICP, &tags).unwrap();
                writer.write_image_data(bytes).unwrap();
                writer.finish().unwrap();

                let mut origin = Origin::default();
                let decoded = load_for_view(&path, &Scratch::default(), &mut origin, None);
                std::fs::remove_file(&path).unwrap();
                assert!(matches!(origin, Origin::Wic { cicp: Some(t), .. } if t == tags));
                let color = match (depth, decoded.unwrap().0.ready().unwrap().pixels) {
                    (BitDepth::Eight, Pixels::Encoded8(data, color)) => {
                        assert_eq!(data, rgba8);
                        color
                    }
                    (BitDepth::Sixteen, Pixels::Encoded16(data, color)) => {
                        assert_eq!(data, rgba16);
                        color
                    }
                    _ => panic!("lost native PNG codes for {tags:?} at {depth:?}"),
                };
                assert_eq!(
                    color,
                    Color {
                        gamut,
                        transfer,
                        narrow: tags[3] == 0
                    },
                    "{tags:?} at {depth:?}"
                );
            }
        }
    }

    #[test]
    #[ignore = "requires the release integration P3 JPEG"]
    fn wide_gamut_wic_keeps_p3_codes() {
        let dir = std::path::PathBuf::from(std::env::var_os("HDR_VIEWER_INTEGRATION").unwrap());
        let image = load(&dir.join("codecs/alternate-auxiliary.jpg")).unwrap();
        assert!(matches!(
            image.pixels,
            Pixels::Encoded8(_, Color { gamut: 1.0, .. })
        ));
    }

    #[test]
    fn decodes_packaged_logo_as_straight_rgba() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../Assets/TitleBarIcon.png");
        let image = load(&path).unwrap();
        let Pixels::Rgba8(data) = image.pixels else {
            panic!("expected SDR")
        };
        assert_eq!(data.len(), (image.width * image.height * 4) as usize);
        let (rgba, _) = data.as_chunks::<4>();
        assert!(rgba.iter().any(|p| p[3] == 255));
        assert!(rgba.iter().any(|p| p[3] == 0));
    }

    #[test]
    fn wic_pixel_format_classification_covers_fixed_point_and_ten_bit() {
        for linear_fmt in [
            GUID_WICPixelFormat128bppRGBAFloat,
            GUID_WICPixelFormat64bppRGBAHalf,
            GUID_WICPixelFormat128bppRGBAFixedPoint,
            GUID_WICPixelFormat64bppRGBAFixedPoint,
            GUID_WICPixelFormat48bppRGBFixedPoint,
            GUID_WICPixelFormat32bppGrayFixedPoint,
            GUID_WICPixelFormat16bppGrayFixedPoint,
            GUID_WICPixelFormat32bppRGBA1010102XR,
            GUID_WICPixelFormat32bppRGBE,
        ] {
            assert!(is_linear_format(&linear_fmt));
            assert!(!is_high_bit_depth_format(&linear_fmt));
        }
        for high_fmt in [
            GUID_WICPixelFormat16bppGray,
            GUID_WICPixelFormat48bppRGB,
            GUID_WICPixelFormat64bppRGBA,
            GUID_WICPixelFormat32bppBGR101010,
            GUID_WICPixelFormat32bppRGBA1010102,
            GUID_WICPixelFormat32bppR10G10B10A2,
            GUID_WICPixelFormat32bppR10G10B10A2HDR10,
        ] {
            assert!(is_high_bit_depth_format(&high_fmt));
            assert!(!is_linear_format(&high_fmt));
        }
        assert!(!is_linear_format(&GUID_WICPixelFormat32bppRGBA));
        assert!(!is_high_bit_depth_format(&GUID_WICPixelFormat32bppRGBA));
    }

    #[test]
    fn wic_high_and_gain_primary_color_management_policy() {
        assert!(!should_color_manage_high(true, true, None));
        assert!(!should_color_manage_high(
            true,
            true,
            Some(Color::default())
        ));
        assert!(!should_color_manage_high(false, false, None));
        assert!(should_color_manage_high(false, true, None));
        assert!(should_color_manage_high(
            false,
            true,
            Some(Color::default())
        ));
        assert!(!should_color_manage_high(
            false,
            true,
            Some(Color {
                gamut: 1.0,
                transfer: 0.0,
                narrow: false,
            })
        ));
        assert!(!should_color_manage_high(
            false,
            true,
            Some(Color {
                gamut: 0.0,
                transfer: 3.0,
                narrow: false,
            })
        ));

        let mut meta = crate::gain::Metadata {
            params: [[0.0; 4]; 5],
            headroom: [0.0, 2.0],
            use_base: true,
            apple: false,
            base_gamut: 0.0,
            alternate_gamut: 1.0,
            rec709: false,
            base_managed: false,
        };
        assert!(should_color_manage_gain_primary(&meta, true));
        assert!(!should_color_manage_gain_primary(&meta, false));
        meta.rec709 = true;
        assert!(!should_color_manage_gain_primary(&meta, true));
        meta.rec709 = false;
        for wide in [1.0, 2.0, 3.0, 4.0] {
            meta.base_gamut = wide;
            assert!(!should_color_manage_gain_primary(&meta, true));
        }
    }

    #[test]
    fn scrgb_finalizer_sanitizes_non_finite_and_converts_gamuts() {
        let mut pixels = vec![
            [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::NAN],
            [1e9, -1e9, 0.5, f32::INFINITY],
            [0.25, 0.5, 0.75, f32::NEG_INFINITY],
        ];
        finalize_scrgb(&mut pixels, 0.0);
        assert_eq!(pixels[0], [0.0, 65504.0, -65504.0, 1.0]);
        assert_eq!(pixels[1], [65504.0, -65504.0, 0.5, 1.0]);
        assert_eq!(pixels[2], [0.25, 0.5, 0.75, 0.0]);

        let mut bt2020 = vec![[1.0, 0.0, 0.0, 1.0], [f32::NAN, 1.0, 0.0, f32::NAN]];
        finalize_scrgb(&mut bt2020, 2.0);
        assert!((bt2020[0][0] - 1.660491).abs() < 1e-5);
        assert!((bt2020[0][1] + 0.124550).abs() < 1e-5);
        assert!((bt2020[0][2] + 0.018151).abs() < 1e-5);
        assert_eq!(bt2020[0][3], 1.0);
        assert!(bt2020[1].iter().all(|v| v.is_finite()));
        assert_eq!(bt2020[1][3], 1.0);

        for gamut in [1.0, 2.0, 3.0, 4.0] {
            let mut white = vec![[1.0, 1.0, 1.0, 0.5]];
            finalize_scrgb(&mut white, gamut);
            for (c, &val) in white[0][..3].iter().enumerate() {
                assert!((val - 1.0).abs() < 1e-4, "gamut {gamut} ch {c}");
            }
            assert_eq!(white[0][3], 0.5);
        }
    }

    #[test]
    fn tiff_icc_reader_parses_le_be_and_rejects_malformed() {
        let payload: Vec<u8> = (0u8..160).collect();
        for le in [true, false] {
            let mut bytes = Vec::new();
            bytes.extend_from_slice(if le { b"II" } else { b"MM" });
            let push16 = |buf: &mut Vec<u8>, v: u16| {
                buf.extend_from_slice(&if le { v.to_le_bytes() } else { v.to_be_bytes() });
            };
            let push32 = |buf: &mut Vec<u8>, v: u32| {
                buf.extend_from_slice(&if le { v.to_le_bytes() } else { v.to_be_bytes() });
            };
            push16(&mut bytes, 42);
            push32(&mut bytes, 8);
            push16(&mut bytes, 1); // 1 IFD entry
            push16(&mut bytes, 34675);
            push16(&mut bytes, 7); // UNDEFINED
            push32(&mut bytes, payload.len() as u32);
            push32(&mut bytes, 26); // 8 + 2 + 12 + 4
            push32(&mut bytes, 0);
            bytes.extend_from_slice(&payload);
            assert_eq!(
                tiff_icc(std::io::Cursor::new(&bytes)),
                Some(payload.clone())
            );
            assert!(tiff_icc(std::io::Cursor::new(&bytes[..bytes.len() - 1])).is_none());
        }
        assert!(
            tiff_icc(std::io::Cursor::new(
                b"II*\0\x08\0\0\0\x01\0\x73\x87\x07\0\x10\0\0\0\x1a\0\0\0\0\0\0\0"
            ))
            .is_none()
        );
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
        // Tag table: 9 tags at offset 128 -> payload starts at 240.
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
        // desc (100 bytes)
        icc.extend_from_slice(b"desc\0\0\0\0");
        icc.extend_from_slice(&10u32.to_be_bytes());
        icc.extend_from_slice(b"LinearRGB\0");
        icc.extend_from_slice(&[0u8; 78]);
        // cprt (16 bytes)
        icc.extend_from_slice(b"text\0\0\0\0Public\0\0");
        // wtpt (20 bytes)
        icc.extend_from_slice(b"XYZ \0\0\0\0");
        for v in d50 {
            icc.extend_from_slice(&v.to_be_bytes());
        }
        // rXYZ, gXYZ, bXYZ (20 bytes each)
        for xyz in [r_xyz, g_xyz, b_xyz] {
            icc.extend_from_slice(b"XYZ \0\0\0\0");
            for v in xyz {
                icc.extend_from_slice(&((v * 65536.0).round() as i32).to_be_bytes());
            }
        }
        // curv count=0 => identity gamma 1.0 (12 bytes)
        icc.extend_from_slice(b"curv\0\0\0\0\0\0\0\0");
        let total = icc.len() as u32;
        icc[0..4].copy_from_slice(&total.to_be_bytes());
        icc
    }

    fn zlib_stored(data: &[u8]) -> Vec<u8> {
        let len = u16::try_from(data.len()).unwrap();
        let mut out = Vec::with_capacity(data.len() + 11);
        out.extend_from_slice(&[0x78, 0x01, 0x01]);
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(data);
        let (mut s1, mut s2) = (1u32, 0u32);
        for &b in data {
            s1 = (s1 + u32::from(b)) % 65521;
            s2 = (s2 + s1) % 65521;
        }
        out.extend_from_slice(&((s2 << 16) | s1).to_be_bytes());
        out
    }

    #[test]
    fn high_bit_depth_png_color_manages_default_and_custom_icc() {
        use png::{BitDepth, ColorType, Encoder, chunk};

        let srgb_r = [0.436066, 0.222488, 0.013916];
        let srgb_g = [0.385147, 0.716873, 0.097076];
        let srgb_b = [0.143066, 0.060608, 0.714096];

        // Case 1: sRGB primaries with linear TRC (profile == Some(Color::default())).
        // Linear 0.5 (32768) must be color-managed to sRGB ~0.7354 (~48192).
        let linear_srgb = build_linear_v2_icc(srgb_r, srgb_g, srgb_b);
        assert_eq!(color::icc(&linear_srgb), Some(Color::default()));
        // Case 2: Swapped R/G primaries (unrecognized ICC, profile == None).
        // Pure source red [65535, 0, 0] must transform to green [~0, ~65535, ~0].
        let swapped = build_linear_v2_icc(srgb_g, srgb_r, srgb_b);
        assert_eq!(color::icc(&swapped), None);

        let path = std::env::temp_dir().join(format!("hdr-icc16-{}.png", std::process::id()));
        for (idx, (icc, rgba16)) in [
            (&linear_srgb, [32768u16, 32768, 32768, 65535]),
            (&swapped, [65535u16, 0, 0, 65535]),
        ]
        .into_iter()
        .enumerate()
        {
            let mut iccp = b"TestICC\0\0".to_vec();
            iccp.extend_from_slice(&zlib_stored(icc));
            let bytes16: Vec<u8> = rgba16.into_iter().flat_map(u16::to_be_bytes).collect();
            let mut encoder = Encoder::new(File::create(&path).unwrap(), 1, 1);
            encoder.set_color(ColorType::Rgba);
            encoder.set_depth(BitDepth::Sixteen);
            let mut writer = encoder.write_header().unwrap();
            writer.write_chunk(chunk::iCCP, &iccp).unwrap();
            writer.write_image_data(&bytes16).unwrap();
            writer.finish().unwrap();

            let mut origin = Origin::default();
            let loaded = load_for_view(&path, &Scratch::default(), &mut origin, None);
            let _ = std::fs::remove_file(&path);
            assert!(matches!(origin, Origin::Wic { icc: true, .. }));
            let Pixels::Encoded16(pixels, color) = loaded.unwrap().0.ready().unwrap().pixels else {
                panic!("expected 16-bit output for case {idx}");
            };
            assert_eq!(color, Color::default());
            assert_eq!(pixels[3], 65535);
            if idx == 0 {
                assert!(
                    (45_000..=51_000).contains(&pixels[0]),
                    "linear 0.5 was not transformed to sRGB: {:?}",
                    &pixels[..4]
                );
            } else {
                assert!(
                    pixels[0] < 5_000 && pixels[1] > 60_000 && pixels[2] < 5_000,
                    "custom R/G-swapped ICC was not transformed: {:?}",
                    &pixels[..4]
                );
            }
        }
    }

    #[test]
    fn float_tiff_reads_bt2020_icc_and_sanitizes_non_finite_pixels() {
        fn write_float_tiff(path: &Path, pixels: &[[f32; 3]], icc: Option<&[u8]>) {
            let entries: u16 = if icc.is_some() { 15 } else { 14 };
            let bits = 8 + 2 + u32::from(entries) * 12 + 4;
            let sample = bits + 6;
            let x_res = sample + 6;
            let y_res = x_res + 8;
            let icc_off = y_res + 8;
            let image_off = icc_off + icc.map_or(0, |b| b.len() as u32);
            let mut tags: Vec<(u16, u16, u32, u32)> = vec![
                (256, 4, 1, pixels.len() as u32),
                (257, 4, 1, 1),
                (258, 3, 3, bits),
                (259, 3, 1, 1),
                (262, 3, 1, 2),
                (273, 4, 1, image_off),
                (277, 3, 1, 3),
                (278, 4, 1, 1),
                (279, 4, 1, (pixels.len() * 12) as u32),
                (282, 5, 1, x_res),
                (283, 5, 1, y_res),
                (284, 3, 1, 1),
                (296, 3, 1, 2),
                (339, 3, 3, sample),
            ];
            if let Some(icc) = icc {
                tags.push((34675, 7, icc.len() as u32, icc_off));
            }
            let mut out = b"II*\0\x08\0\0\0".to_vec();
            out.extend_from_slice(&entries.to_le_bytes());
            for (tag, kind, count, val) in tags {
                out.extend_from_slice(&tag.to_le_bytes());
                out.extend_from_slice(&kind.to_le_bytes());
                out.extend_from_slice(&count.to_le_bytes());
                out.extend_from_slice(&val.to_le_bytes());
            }
            out.extend_from_slice(&0u32.to_le_bytes());
            for w in [32u16, 32, 32, 3, 3, 3] {
                out.extend_from_slice(&w.to_le_bytes());
            }
            for w in [96u32, 1, 96, 1] {
                out.extend_from_slice(&w.to_le_bytes());
            }
            if let Some(icc) = icc {
                out.extend_from_slice(icc);
            }
            for p in pixels {
                for v in p {
                    out.extend_from_slice(&v.to_le_bytes());
                }
            }
            std::fs::write(path, out).unwrap();
        }

        // Valid 156-byte ICC v4.4 carrying BT.2020 linear CICP [9, 8, 0, 1].
        let mut bt2020_icc = vec![0u8; 128];
        bt2020_icc[0..4].copy_from_slice(&156u32.to_be_bytes());
        bt2020_icc[8..12].copy_from_slice(&0x0440_0000u32.to_be_bytes());
        bt2020_icc[12..16].copy_from_slice(b"mntr");
        bt2020_icc[16..20].copy_from_slice(b"RGB ");
        bt2020_icc[20..24].copy_from_slice(b"XYZ ");
        bt2020_icc[36..40].copy_from_slice(b"acsp");
        bt2020_icc.extend_from_slice(&1u32.to_be_bytes());
        bt2020_icc.extend_from_slice(b"cicp");
        bt2020_icc.extend_from_slice(&144u32.to_be_bytes());
        bt2020_icc.extend_from_slice(&12u32.to_be_bytes());
        bt2020_icc.extend_from_slice(b"cicp\0\0\0\0\x09\x08\x00\x01");

        let path = std::env::temp_dir().join(format!("hdr-ftiff-{}.tif", std::process::id()));
        write_float_tiff(
            &path,
            &[
                [1.0, 0.0, 0.0],
                [f32::NAN, f32::INFINITY, f32::NEG_INFINITY],
            ],
            Some(&bt2020_icc),
        );
        let mut origin = Origin::default();
        let loaded = load_for_view(&path, &Scratch::default(), &mut origin, None);
        let _ = std::fs::remove_file(&path);
        assert!(matches!(origin, Origin::Wic { icc: true, .. }));
        let Pixels::ScRgb(pixels) = loaded.unwrap().0.ready().unwrap().pixels else {
            panic!("expected ScRgb float TIFF");
        };
        assert!((pixels[0][0] - 1.660491).abs() < 1e-4);
        assert!((pixels[0][1] + 0.124550).abs() < 1e-4);
        assert!((pixels[0][2] + 0.018151).abs() < 1e-4);
        assert_eq!(pixels[0][3], 1.0);
        assert!(pixels[1].iter().all(|v| v.is_finite()));
        assert_eq!(pixels[1][3], 1.0);
    }

    #[test]
    fn heif_fallback_runs_only_on_error_and_preserves_original_error() {
        let dummy = || Image {
            width: 1,
            height: 1,
            pixels: Pixels::Rgba8(vec![10, 20, 30, 255]),
        };

        // 1. OverBudget from libheif must NOT invoke WIC fallback.
        let mut fallback_called = false;
        let mut origin = Origin::default();
        let over = decode_heif_with_fallback(
            &mut origin,
            |_| Ok(Load::OverBudget(4096)),
            |_| {
                fallback_called = true;
                Some(Load::Ready(dummy()))
            },
        );
        assert!(!fallback_called);
        assert!(matches!(over, Ok(Load::OverBudget(4096))));

        // 2. Error from libheif falls back to WIC and resets stale origin.
        let mut origin = Origin::Heif {
            primary: 7,
            nclx: None,
            icc: false,
            map: None,
            tmap: None,
        };
        let recovered = decode_heif_with_fallback(
            &mut origin,
            |_| Err("libheif (1.1) failed".into()),
            |origin| {
                assert!(matches!(origin, Origin::Native));
                *origin = Origin::Wic {
                    orientation: None,
                    icc: false,
                    cicp: None,
                    jpeg: None,
                };
                Some(Load::Ready(dummy()))
            },
        );
        assert!(matches!(recovered, Ok(Load::Ready(_))));
        assert!(matches!(origin, Origin::Wic { .. }));

        // 3. If WIC fallback also fails, return the original libheif error.
        let mut origin = Origin::default();
        let err = decode_heif_with_fallback(
            &mut origin,
            |_| Err("libheif (3.0) unsupported".into()),
            |_| None,
        );
        assert_eq!(err.err().as_deref(), Some("libheif (3.0) unsupported"));

        // 4. End-to-end: 1x1 32-bit ICO saved with .heic extension triggers
        //    libheif failure -> WIC fallback decode.
        let mut ico = Vec::with_capacity(70);
        ico.extend_from_slice(&[0, 0, 1, 0, 1, 0]); // ICONDIR
        ico.extend_from_slice(&[
            1, 1, 0, 0, 1, 0, 32, 0, 48, 0, 0, 0, 22, 0, 0, 0, // ICONDIRENTRY
        ]);
        ico.extend_from_slice(&40u32.to_le_bytes()); // biSize
        ico.extend_from_slice(&1i32.to_le_bytes()); // biWidth
        ico.extend_from_slice(&2i32.to_le_bytes()); // biHeight (XOR + AND)
        ico.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
        ico.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
        ico.extend_from_slice(&0u32.to_le_bytes()); // biCompression
        ico.extend_from_slice(&8u32.to_le_bytes()); // biSizeImage
        ico.extend_from_slice(&[0u8; 16]);
        ico.extend_from_slice(&[10, 20, 30, 255]); // BGRA pixel -> RGBA [30, 20, 10, 255]
        ico.extend_from_slice(&[0, 0, 0, 0]); // AND mask

        let dir = std::env::temp_dir();
        let pid = std::process::id();
        let ico_heic = dir.join(format!("hdr-heif-wic-fallback-{pid}.heic"));
        std::fs::write(&ico_heic, &ico).unwrap();
        let mut origin = Origin::default();
        let loaded = load_for_view(&ico_heic, &Scratch::default(), &mut origin, None);
        let _ = std::fs::remove_file(&ico_heic);
        let (load, kind) = loaded.unwrap();
        assert_eq!(kind, Container::Heif);
        assert!(matches!(origin, Origin::Wic { .. }));
        let image = load.ready().unwrap();
        assert_eq!((image.width, image.height), (1, 1));
        let Pixels::Rgba8(px) = image.pixels else {
            panic!("expected Rgba8 from WIC fallback");
        };
        assert_eq!(&px[..4], &[30, 20, 10, 255]);

        // 5. End-to-end: corrupt .heic failing both libheif and WIC returns libheif's error.
        let bad_heic = dir.join(format!("hdr-heif-wic-both-fail-{pid}.heic"));
        std::fs::write(&bad_heic, b"not-a-valid-heif-or-wic-image").unwrap();
        let bad_err = load_for_view(&bad_heic, &Scratch::default(), &mut Origin::default(), None)
            .err()
            .unwrap();
        let _ = std::fs::remove_file(&bad_heic);
        assert!(
            bad_err.contains("libheif"),
            "expected original libheif error, got: {bad_err}"
        );
    }
}
