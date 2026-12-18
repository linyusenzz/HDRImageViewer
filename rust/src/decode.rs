use crate::color::{self, Color};
use std::{fs::File, io::BufReader, path::Path, ptr};
use windows::{
    Win32::{
        Foundation::GENERIC_READ,
        Graphics::Imaging::*,
        System::Com::{StructuredStorage::*, *},
    },
    core::{HSTRING, Interface, Result as WinResult, w},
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
    let image = match kind {
        Container::Jxl => crate::jxl::decode_for_view(input, scratch, origin)?,
        Container::Exr => crate::exr::read(path, input, max_side)?,
        Container::Avif | Container::Heif => {
            return Ok((
                crate::heif::decode_for_view(path, input, origin, limit)?,
                kind,
            ));
        }
        Container::Radiance => radiance::decode(input).map_err(|e| e.to_string())?,
        _ => {
            let loaded =
                wic(path, input, scratch, max_side, origin, limit).map_err(|e| e.to_string())?;
            return Ok((loaded, kind));
        }
    };
    Ok((Load::Ready(image), kind))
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
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let _apartment = Apartment;
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory2, None, CLSCTX_INPROC_SERVER)?;
        let decoder = factory.CreateDecoderFromFilename(
            &HSTRING::from(path),
            None,
            GENERIC_READ,
            WICDecodeMetadataCacheOnDemand,
        )?;
        let frame = decoder.GetFrame(0)?;
        let tag = exif_orientation(&frame);
        let orientation = transform(tag.unwrap_or(1));
        let mut markers = None;
        let container = decoder.GetContainerFormat()?;
        if max_side.is_none()
            && container == GUID_ContainerFormatJpeg
            && let Some((meta, bytes)) =
                crate::gain::jpeg_pair(&mut input, markers.insert(crate::gain::Jpeg::default()))
        {
            // Gain codes are data, not sRGB, and share the primary orientation.
            // The WIC stream borrows bytes only until the second frame is copied.
            let read_gain = || -> WinResult<Image> {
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
                    &factory,
                    &second.GetFrame(0)?,
                    Output::Raw,
                    orientation,
                    scratch,
                    None,
                )
            };
            if let Ok(map) = read_gain() {
                let output = if meta.base_gamut >= 3.0 || meta.rec709 {
                    Output::Encoded8(Color {
                        gamut: meta.base_gamut,
                        transfer: if meta.rec709 { 1.0 } else { 0.0 },
                        narrow: false,
                    })
                } else {
                    Output::Raw
                };
                // Charge the pair only after validating the auxiliary image.
                // An unreadable map falls back to the standalone primary.
                if let Some(available) = limit {
                    let bytes = output.texture_bytes(&frame)? + map.texture_bytes();
                    if bytes > available {
                        return Ok(Load::OverBudget(bytes));
                    }
                }
                let base = copy_frame(&factory, &frame, output, orientation, scratch, None)?;
                *origin = Origin::Wic {
                    orientation: tag,
                    icc: markers.is_some_and(|j| j.icc),
                    cicp: None,
                    jpeg: markers,
                };
                return Ok(Load::Ready(crate::gain::Pair::combine(base, map, meta)));
            }
        }
        let fmt = frame.GetPixelFormat()?;
        let linear = container == GUID_ContainerFormatWmp
            || [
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
            ]
            .contains(&fmt);
        let high = [
            GUID_WICPixelFormat16bppGray,
            GUID_WICPixelFormat48bppRGB,
            GUID_WICPixelFormat48bppBGR,
            GUID_WICPixelFormat64bppRGB,
            GUID_WICPixelFormat64bppRGBA,
            GUID_WICPixelFormat64bppPRGBA,
            GUID_WICPixelFormat64bppBGRA,
            GUID_WICPixelFormat64bppPBGRA,
        ]
        .contains(&fmt);
        let mut tags = None;
        let mut embedded = false;
        let output = if linear {
            Output::Linear
        } else {
            tags = if container == GUID_ContainerFormatPng {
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
            embedded = icc.is_some();
            let profile = cicp.or_else(|| icc.as_ref().and_then(profile_tags));
            if high {
                Output::Encoded16(profile.unwrap_or_default())
            } else if let Some(color) = profile
                && (cicp.is_some() || color != Color::default())
            {
                // Keep cICP codes in UNORM even for SDR. The shader then
                // applies the same curve as it does to native 16-bit codes.
                Output::Encoded8(color)
            } else {
                Output::Managed(icc)
            }
        };
        *origin = Origin::Wic {
            orientation: tag,
            icc: embedded || markers.is_some_and(|j| j.icc),
            cicp: tags,
            jpeg: markers,
        };
        if let Some(available) = limit {
            let bytes = output.texture_bytes(&frame)?;
            if bytes > available {
                return Ok(Load::OverBudget(bytes));
            }
        }
        copy_frame(&factory, &frame, output, orientation, scratch, max_side).map(Load::Ready)
    }
}

enum Output {
    Raw,
    Managed(Option<IWICColorContext>),
    Linear,
    Encoded8(Color),
    Encoded16(Color),
}

impl Output {
    // Query before conversion or CopyPixels. An EXIF rotation swaps the
    // axes but leaves the mip and strip cost unchanged.
    fn texture_bytes(&self, frame: &IWICBitmapFrameDecode) -> WinResult<u64> {
        let (mut width, mut height) = (0, 0);
        unsafe { frame.GetSize(&mut width, &mut height)? };
        let bpp = self.bytes_per_pixel();
        pixel_count(width, height, bpp).map_err(|_| windows::Win32::Foundation::E_INVALIDARG)?;
        let mips = matches!(self, Self::Managed(_) | Self::Raw | Self::Linear);
        Ok(plane_size(width, height, bpp as u64, mips))
    }

    fn bytes_per_pixel(&self) -> usize {
        match self {
            Self::Linear => 16,
            Self::Encoded16(_) => 8,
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
) -> WinResult<Image> {
    // SAFETY: the decoder, stream and COM apartment live through CopyPixels.
    unsafe {
        let (mut width, mut height) = (0, 0);
        frame.GetSize(&mut width, &mut height)?;
        let bpp = output.bytes_per_pixel();
        pixel_count(width, height, bpp)
            .map_err(|e| windows::core::Error::new(windows::Win32::Foundation::E_INVALIDARG, e))?;
        let mut source = match output {
            Output::Linear => WICConvertBitmapSource(&GUID_WICPixelFormat128bppRGBAFloat, frame)?,
            Output::Encoded16(_) => WICConvertBitmapSource(&GUID_WICPixelFormat64bppRGBA, frame)?,
            Output::Raw | Output::Encoded8(_) => {
                WICConvertBitmapSource(&GUID_WICPixelFormat32bppRGBA, frame)?
            }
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
        let pixels = if let Output::Encoded16(color) = output {
            let mut data = scratch.words(count * 4);
            let bytes = std::slice::from_raw_parts_mut(data.as_mut_ptr().cast::<u8>(), count * 8);
            source.CopyPixels(ptr::null(), width * 8, bytes)?;
            Pixels::Encoded16(data, color)
        } else if matches!(output, Output::Linear) {
            let mut data = vec![[0f32; 4]; count];
            // WIC writes native IEEE-754 RGBA directly into the aligned output.
            let bytes = std::slice::from_raw_parts_mut(data.as_mut_ptr().cast::<u8>(), count * 16);
            source.CopyPixels(ptr::null(), width * 16, bytes)?;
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
        Ok(Image {
            width,
            height,
            pixels,
        })
    }
}

fn srgb(
    factory: &IWICImagingFactory,
    frame: &IWICBitmapFrameDecode,
    profile: Option<&IWICColorContext>,
) -> WinResult<IWICBitmapSource> {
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
                return WICConvertBitmapSource(&GUID_WICPixelFormat32bppRGBA, &transform);
            }
        }
        WICConvertBitmapSource(&GUID_WICPixelFormat32bppRGBA, frame)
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
            assert!(matches!(admitted.pixels, Pixels::Gain(_)));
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
}
