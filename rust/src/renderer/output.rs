//! Full-resolution output. Do not capture the window or inherit the
//! current zoom, comparison split, heatmap, desktop white point or overlays.
use super::*;
mod preserve;
use crate::settings::{Headroom, Mode};
pub use preserve::JpegCrop;
use windows::Win32::Foundation::E_OUTOFMEMORY;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    Png,
    Jxl,
    Avif,
    Heic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GainCodec {
    Jpeg,
    Heic,
    Avif,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    #[default]
    Png,
    Jpeg,
    Tiff,
    Pq(Codec),
    Hlg(Codec, u16),
    FloatTiff,
    Exr,
    Jxr,
    Gain(GainCodec, bool),
    Preserve,
}
impl ExportFormat {
    pub fn supports_size(self, width: u32, height: u32) -> bool {
        let (limit, bpp): (u32, u64) = match self {
            // WIC JPEG caps dimensions at 65,500 and encodes 4-byte BGRA8 pixels.
            Self::Jpeg => (65_500, 4),
            // Bundled libuhdr.dll enforces UHDR_MAX_DIMENSION = 8192 for all gain
            // codecs (JPEG, HEIC, AVIF) and compressed JPEG repacking.
            Self::Gain(..) | Self::Preserve => (8_192, 8),
            Self::Pq(Codec::Avif | Codec::Heic) | Self::Hlg(Codec::Avif | Codec::Heic, _) => {
                (65_535, 8)
            }
            // WIC JPEG XR (WMP) encodes up to 65,536 pixels per side.
            Self::Jxr => (65_536, 8),
            Self::Png => (crate::decode::MAX_SOURCE_SIDE, 4),
            Self::FloatTiff => (crate::decode::MAX_SOURCE_SIDE, 16),
            Self::Tiff
            | Self::Exr
            | Self::Pq(Codec::Png | Codec::Jxl)
            | Self::Hlg(Codec::Png | Codec::Jxl, _) => (crate::decode::MAX_SOURCE_SIDE, 8),
        };
        (1..=limit).contains(&width)
            && (1..=limit).contains(&height)
            && u64::from(width) * u64::from(height) * bpp <= 1 << 30
    }

    #[cfg(test)]
    pub fn choices(hdr: bool) -> &'static [Self] {
        Self::available(hdr, false)
    }
    #[cfg(test)]
    pub fn available(hdr: bool, preserve: bool) -> &'static [Self] {
        use ExportFormat::*;
        const ALL: &[ExportFormat] = &[
            Png,
            Jpeg,
            Tiff,
            Pq(Codec::Png),
            Hlg(Codec::Png, 1000),
            FloatTiff,
            Exr,
            Jxr,
            Pq(Codec::Jxl),
            Hlg(Codec::Jxl, 1000),
            Pq(Codec::Avif),
            Hlg(Codec::Avif, 1000),
            Pq(Codec::Heic),
            Hlg(Codec::Heic, 1000),
            Gain(GainCodec::Jpeg, false),
            Gain(GainCodec::Heic, false),
            Gain(GainCodec::Avif, false),
            Preserve,
        ];
        if !hdr {
            &ALL[..3]
        } else if preserve {
            ALL
        } else {
            &ALL[..ALL.len() - 1]
        }
    }
    #[cfg(test)]
    pub fn index(self) -> usize {
        let key = match self {
            Self::Hlg(codec, _) => Self::Hlg(codec, 1000),
            Self::Gain(codec, _) => Self::Gain(codec, false),
            other => other,
        };
        Self::available(true, true)
            .iter()
            .position(|&t| t == key)
            .expect("missing export choice")
    }
    pub fn hdr(self) -> bool {
        !matches!(self, Self::Png | Self::Jpeg | Self::Tiff)
    }
    // Non-PQ/HLG integer PNGs have an SDR preview. When the file
    // explicitly identifies linear RGB, floating-point output can
    // still carry the source's negative values and superwhites.
    fn use_linear_png(self, source: &Texture) -> bool {
        matches!(self, Self::FloatTiff | Self::Exr | Self::Jxr)
            && matches!(
                source.origin,
                crate::decode::Origin::Wic {
                    cicp: Some([_, 8, 0, _]),
                    ..
                }
            )
    }
    pub fn accepts_source(self, source: &Texture) -> bool {
        !self.hdr() || source.is_hdr() || self.use_linear_png(source)
    }
    pub fn single_hdr(self) -> bool {
        self.hdr() && !matches!(self, Self::Gain(..) | Self::Preserve)
    }
    pub fn coded(self) -> Option<(Codec, u8)> {
        match self {
            Self::Pq(codec) => Some((codec, 16)),
            Self::Hlg(codec, _) => Some((codec, 18)),
            _ => None,
        }
    }
    pub fn suffix(self) -> &'static str {
        match self {
            Self::Png | Self::Jpeg | Self::Tiff => "SDR",
            Self::Preserve => "GainMap-Crop",
            Self::Gain(..) => "GainMap",
            Self::Pq(_) => "PQ",
            Self::Hlg(..) => "HLG",
            Self::FloatTiff | Self::Exr | Self::Jxr => "HDR",
        }
    }
    pub fn extension(self) -> &'static str {
        match self {
            Self::Preserve | Self::Jpeg | Self::Gain(GainCodec::Jpeg, _) => "jpg",
            Self::Gain(GainCodec::Heic, _) => "heic",
            Self::Gain(GainCodec::Avif, _) => "avif",
            Self::Tiff | Self::FloatTiff => "tif",
            Self::Exr => "exr",
            Self::Jxr => "jxr",
            Self::Png => "png",
            Self::Pq(c) | Self::Hlg(c, _) => match c {
                Codec::Png => "png",
                Codec::Jxl => "jxl",
                Codec::Avif => "avif",
                Codec::Heic => "heic",
            },
        }
    }
    // Matches ViewerTools.z in Export.hlsl. The fraction requests YUV packing.
    pub(super) fn flag(self) -> f32 {
        match self {
            Self::Preserve => unreachable!("separate JPEG planes bypass the export shader"),
            Self::Gain(..) => 7.,
            Self::Png => 1.,
            Self::Pq(Codec::Avif | Codec::Heic) => 2.25,
            Self::Hlg(Codec::Avif | Codec::Heic, _) => 3.25,
            Self::Pq(_) => 2.,
            Self::Hlg(..) => 3.,
            Self::Tiff => 4.,
            Self::Jpeg => 5.,
            Self::FloatTiff | Self::Exr | Self::Jxr => 6.,
        }
    }
}

/// A save dialog can match display headroom or use an explicit fraction.
/// Crop, batch and gain-map re-encoding retain full source headroom.
#[derive(Debug, Clone, Copy)]
pub struct Reconstruction {
    pub weight: f32,
    white: f32,
    ceiling: f32,
}

pub(super) struct Pass {
    pub shader: ID3D11PixelShader,
    pub format: ExportFormat,
    gain: Option<Reconstruction>,
}

impl Pass {
    pub(super) fn configure(&self, c: &mut Constants, source: &Texture) {
        if source.apple() {
            // The export pass supplies its own Apple white via DisplayMapping.x.
            // Never bake the preview's desktop-white compensation into a crop,
            // batch conversion or explicit reconstruction weight.
            c.view_mode[2] = 1.;
        }
        if self.format.use_linear_png(source) {
            // Bypass the SDR preview exposure and roll-off as well as its EOTF.
            c.source_encoding[0] = 4.;
            c.view_mode = [Mode::Alternate as u8 as f32, 0., 1., 0.];
            c.display_mapping = [1., 0., 0., 0.];
        }
        if let ExportFormat::Hlg(_, nits) = self.format {
            let peak = f32::from(nits) / 80.;
            c.hdr_capacity[2..].copy_from_slice(&[peak, samples::hlg_gamma(peak)]);
        }
        if let Some(g) = self.gain {
            // The shader interprets DisplayMapping.z relative to capacity.
            // Normalize forward maps after computing the actual fraction.
            // Preserve the separate inverse-map path for HDR base images.
            if c.hdr_capacity[0] <= c.hdr_capacity[1] {
                c.hdr_capacity[..2].copy_from_slice(&[0., 1.]);
                c.display_mapping[2] = g.weight;
            }
            c.display_mapping[0] = g.white;
            c.gain_map[5][3] = g.ceiling;
        }
    }
}

// Only batch workers keep this pair across calls. The renderer owns its
// device, so targets cannot accidentally migrate to a different context.
pub(super) struct Targets {
    size: (u32, u32, DXGI_FORMAT),
    shader: ID3D11PixelShader,
    buffer: ID3D11Texture2D,
    target: ID3D11RenderTargetView,
    staging: ID3D11Texture2D,
}

impl Targets {
    fn new(device: &ID3D11Device, width: u32, height: u32, dxgi: DXGI_FORMAT) -> WinResult<Self> {
        let mut desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            Format: dxgi,
            ArraySize: 1,
            MipLevels: 1,
            SampleDesc: SAMPLE,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            ..Default::default()
        };
        // SAFETY: all resources use the same device and matching descriptors.
        unsafe {
            let shader = created(|out| {
                device.CreatePixelShader(
                    include_bytes!("../../shaders/Export.PS.cso"),
                    None,
                    Some(out),
                )
            })?;
            let buffer = created(|out| device.CreateTexture2D(&desc, None, Some(out)))?;
            let target = created(|out| device.CreateRenderTargetView(&buffer, None, Some(out)))?;
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            let staging = created(|out| device.CreateTexture2D(&desc, None, Some(out)))?;
            Ok(Self {
                size: (width, height, dxgi),
                shader,
                buffer,
                target,
                staging,
            })
        }
    }
}

pub struct Bitmap {
    pub format: ExportFormat,
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl Renderer {
    pub fn clear(&mut self) {
        self.clear_previews();
        self.texture = None;
        self.center();
    }

    pub fn sdr_bitmap(&self) -> WinResult<Bitmap> {
        self.output_region(None, ExportFormat::Png)
    }
    pub fn image_size(&self) -> Option<(u32, u32)> {
        self.texture.as_ref().map(Texture::dimensions)
    }
    pub fn save_reconstruction(
        &self,
        format: ExportFormat,
        controls: Controls,
        jpeg: bool,
        percent: Option<f32>,
    ) -> Option<Reconstruction> {
        if !format.single_hdr() {
            return None;
        }
        let meta = self.texture.as_ref()?.gain.as_ref()?.meta;
        // An inverse map has an HDR base. Export uses the base directly,
        // so do not offer a strength that cannot change the result.
        if meta.headroom[0] > meta.headroom[1] {
            return None;
        }
        let full = Reconstruction {
            weight: 1.,
            white: 1.,
            ceiling: 0.,
        };
        if jpeg && let Some(value) = percent.filter(|v| v.is_finite()) {
            return Some(Reconstruction {
                weight: (value / 100.).clamp(0., 1.),
                ..full
            });
        }
        let [lo, hi] = meta.headroom;
        let fraction = |stops: f32, fallback: f32| {
            if (hi - lo).abs() <= 0.0001 {
                fallback
            } else {
                ((stops - lo) / (hi - lo)).clamp(0., 1.)
            }
        };
        if !jpeg {
            // HEIF and JXL use the output peak, independent of the desktop.
            let peak = match format {
                ExportFormat::Hlg(_, n) => f32::from(n),
                _ => 1000.,
            };
            let stops = (peak / if meta.apple { 80. } else { 203. }).log2();
            let max = if meta.apple {
                meta.params[1][0].max(1.).log2()
            } else {
                meta.params[1][..3].iter().copied().fold(0., f32::max)
            };
            let fallback = if max > 0.0001 {
                (stops / max).clamp(0., 1.)
            } else {
                1.
            };
            return Some(Reconstruction {
                weight: fraction(stops, fallback),
                ..full
            });
        }
        let display = controls.display;
        let white = display.white.max(1.);
        let manual = controls.headroom == Headroom::Manual;
        let stops = match controls.prefs.mode {
            Mode::Sdr => 0.,
            Mode::Alternate => 16.,
            _ if manual => (controls.target() / (80. * white)).max(1.).log2(),
            _ => display.stops(),
        };
        let ceiling = match controls.prefs.mode {
            Mode::Sdr => white,
            _ if manual => 0.,
            _ => display.peak,
        };
        Some(Reconstruction {
            weight: fraction(stops, 1.),
            white: if meta.apple && controls.prefs.mode.uses_white() {
                controls.reference_nits() / 80.
            } else {
                white
            },
            ceiling,
        })
    }

    pub fn output_region(&self, area: Option<[u32; 4]>, format: ExportFormat) -> WinResult<Bitmap> {
        self.output_with_gain(area, format, None)
    }

    pub fn output_with_gain(
        &self,
        area: Option<[u32; 4]>,
        format: ExportFormat,
        gain: Option<Reconstruction>,
    ) -> WinResult<Bitmap> {
        self.render_output(area, format, gain, &mut None)
    }

    pub fn batch_output(&mut self, format: ExportFormat) -> WinResult<Bitmap> {
        let mut targets = self.batch_targets.take();
        let result = self.render_output(None, format, None, &mut targets);
        // PNG is our fast batch path. Do not keep both GPU allocations
        // resident during memory-heavy AV1/HEVC or gain-map encoding.
        if matches!(
            format,
            ExportFormat::Png | ExportFormat::Pq(Codec::Png) | ExportFormat::Hlg(Codec::Png, _)
        ) && let Ok(image) = &result
            && image.pixels.len() <= 128 * 1024 * 1024
        {
            self.batch_targets = targets;
        }
        result
    }

    fn render_output(
        &self,
        area: Option<[u32; 4]>,
        format: ExportFormat,
        gain: Option<Reconstruction>,
        targets: &mut Option<Targets>,
    ) -> WinResult<Bitmap> {
        let texture = self.source_texture()?;
        let (w, h) = texture.dimensions();
        let hdr = format.hdr();
        let (dxgi, bytes) = match format {
            ExportFormat::Preserve => return Err(windows::Win32::Foundation::E_INVALIDARG.into()),
            ExportFormat::Png | ExportFormat::Jpeg => (DXGI_FORMAT_B8G8R8A8_UNORM_SRGB, 4),
            ExportFormat::Pq(_) | ExportFormat::Hlg(..) | ExportFormat::Tiff => {
                (DXGI_FORMAT_R16G16B16A16_UNORM, 8)
            }
            ExportFormat::Exr | ExportFormat::Jxr | ExportFormat::Gain(..) => {
                (DXGI_FORMAT_R16G16B16A16_FLOAT, 8)
            }
            ExportFormat::FloatTiff => (DXGI_FORMAT_R32G32B32A32_FLOAT, 16),
        };
        let [left, top, width, height] = area.unwrap_or([0, 0, w, h]);
        if matches!(format,ExportFormat::Hlg(_, n) if !(400..=1000).contains(&n))
            || !format.accepts_source(texture)
            || left >= w
            || top >= h
            || width == 0
            || height == 0
            || width > w - left
            || height > h - top
        {
            return Err(windows::Win32::Foundation::E_INVALIDARG.into());
        }
        if !format.supports_size(width, height) {
            return Err(Error::new(
                windows::Win32::Foundation::E_INVALIDARG,
                tr!(InvalidSize),
            ));
        }
        if width.max(height) > crate::decode::TEXTURE_SIDE {
            // Render disjoint output rectangles in source coordinates. The
            // texture strip boundaries and output block boundaries can differ.
            // Keep each GPU target and staging allocation at or below 64 MiB.
            const BLOCK: u32 = 2048;
            let stride = width as usize * bytes;
            let length = stride * height as usize;
            if length > 1 << 30 {
                return Err(Error::from_hresult(E_OUTOFMEMORY));
            }
            let mut pixels = Vec::new();
            pixels
                .try_reserve_exact(length)
                .map_err(|_| Error::from_hresult(E_OUTOFMEMORY))?;
            pixels.resize(length, 0);
            for y in (0..height).step_by(BLOCK as usize) {
                let rows = (height - y).min(BLOCK);
                for x in (0..width).step_by(BLOCK as usize) {
                    let cols = (width - x).min(BLOCK);
                    let block = self.render_output(
                        Some([left + x, top + y, cols, rows]),
                        format,
                        gain,
                        targets,
                    )?;
                    let row_bytes = cols as usize * bytes;
                    let start = y as usize * stride + x as usize * bytes;
                    for (row, source) in block.pixels.chunks_exact(row_bytes).enumerate() {
                        let offset = start + row * stride;
                        pixels[offset..offset + row_bytes].copy_from_slice(source);
                    }
                }
            }
            return Ok(Bitmap {
                width,
                height,
                format,
                pixels,
            });
        }

        // Rebase viewport UV to the source pixel rectangle. Only the crop
        // needs a render target and staging allocation, independent of zoom.
        let layout = [
            w as f32 / width as f32,
            h as f32 / height as f32,
            -(left as f32) / width as f32,
            -(top as f32) / height as f32,
        ];
        let stride = width as usize * bytes;
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(stride * height as usize)
            .map_err(|_| Error::from_hresult(E_OUTOFMEMORY))?;
        if targets
            .as_ref()
            .is_none_or(|t| t.size != (width, height, dxgi))
        {
            *targets = None;
            *targets = Some(Targets::new(&self.device, width, height, dxgi)?);
        }
        let targets = targets.as_ref().unwrap();
        let mut controls = Controls::default();
        controls.prefs.mode = if hdr { Mode::Alternate } else { Mode::Sdr };
        controls.prefs.clip = !hdr && self.controls.prefs.clip;
        unsafe {
            let export = Some(Pass {
                shader: targets.shader.clone(),
                format,
                gain,
            });
            self.render_to(
                &targets.target,
                texture,
                Scene {
                    size: (width, height),
                    layout,
                    controls,
                    split: None,
                    clean: true,
                    export,
                },
            );
            let staging = &targets.staging;
            self.context.CopyResource(staging, &targets.buffer);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            for y in 0..height as usize {
                let row = mapped.pData.cast::<u8>().add(y * mapped.RowPitch as usize);
                pixels.extend_from_slice(std::slice::from_raw_parts(row, stride));
            }
            self.context.Unmap(staging, 0);
        }
        Ok(Bitmap {
            width,
            height,
            format,
            pixels,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn batch_reuses_only_compatible_targets_and_overwrites_all_pixels() {
        let image = |width, value| Image {
            width,
            height: 3,
            pixels: Pixels::ScRgb(vec![[value, 0., 0., 1.]; width as usize * 3]),
        };
        let mut r = Renderer::new(1, 1).unwrap();
        let t = ExportFormat::Hlg(Codec::Png, 1000);
        r.load(&image(27, 1.)).unwrap();
        let a = r.batch_output(t).unwrap();
        let first = r.batch_targets.as_ref().unwrap().staging.clone();
        r.clear();
        r.load(&image(27, 6.)).unwrap();
        let b = r.batch_output(t).unwrap();
        assert_ne!(a.pixels, b.pixels);
        assert_eq!(b.pixels, r.output_region(None, t).unwrap().pixels);
        assert_eq!(first, r.batch_targets.as_ref().unwrap().staging);
        r.load(&image(33, 4.)).unwrap();
        let c = r.batch_output(t).unwrap();
        assert_eq!(c.pixels, r.output_region(None, t).unwrap().pixels);
        let second = r.batch_targets.as_ref().unwrap().staging.clone();
        assert_ne!(first, second);
        r.batch_output(ExportFormat::Png).unwrap();
        assert_ne!(second, r.batch_targets.as_ref().unwrap().staging);
        r.batch_output(ExportFormat::Pq(Codec::Avif)).unwrap();
        assert!(r.batch_targets.is_none());
        r.batch_output(t).unwrap();
        r.clear();
        assert!(r.batch_output(t).is_err());
        assert!(r.batch_targets.is_none());
    }

    #[test]
    fn jpeg_reconstruction_uses_preview_or_explicit_percent() {
        use crate::gain::{Metadata, Pair};
        let pixel = || Image {
            width: 1,
            height: 1,
            pixels: Pixels::Rgba8(vec![255; 4]),
        };
        let mut renderer = Renderer::new(1, 1).unwrap();
        let meta = Metadata {
            params: [[0.; 4], [4.; 4], [1.; 4], [0.; 4], [0.; 4]],
            headroom: [0., 4.],
            apple: false,
            use_base: true,
            base_gamut: 0.,
            alternate_gamut: 0.,
            rec709: false,
            base_managed: false,
        };
        renderer
            .load(&Pair::combine(pixel(), pixel(), meta))
            .unwrap();
        let mut controls = Controls::default();
        controls.display.white = 2.;
        controls.display.peak = 8.;
        let t = ExportFormat::FloatTiff;
        let read = |r: &Renderer, controls, percent| {
            let gain = r.save_reconstruction(t, controls, true, percent).unwrap();
            let b = r.output_with_gain(None, t, Some(gain)).unwrap();
            (
                gain.weight,
                f32::from_le_bytes(b.pixels[..4].try_into().unwrap()),
            )
        };
        for percent in [0., 25., 37.5, 50., 100.] {
            let (strength, value) = read(&renderer, controls, Some(percent));
            let expected = (203. / 80.) * 2f32.powf(percent / 25.);
            assert_eq!(strength, percent / 100.);
            assert!(
                (value - expected).abs() < 0.001,
                "{percent}%: {value} vs {expected}"
            );
        }
        // 640 nit display and 160 nit paper white give two stops. The
        // automatic result is limited to the peak, the manual one is not.
        assert_eq!(read(&renderer, controls, None), (0.5, 8.));
        controls.prefs.mode = Mode::Sdr;
        assert_eq!(read(&renderer, controls, None), (0., 2.));
        controls.prefs.mode = Mode::Alternate;
        assert_eq!(read(&renderer, controls, None), (1., 8.));
        controls.prefs.mode = Mode::Adaptive;
        controls.headroom = Headroom::Manual;
        controls.peak_nits = Some(1280.);
        let (weight, value) = read(&renderer, controls, None);
        assert_eq!(weight, 0.75);
        assert!((value - 20.3).abs() < 0.001);
        let hlg = ExportFormat::Hlg(Codec::Png, 406);
        assert_eq!(
            renderer
                .save_reconstruction(hlg, controls, false, None)
                .unwrap()
                .weight,
            0.25
        );
        for format in [
            ExportFormat::Jpeg,
            ExportFormat::Gain(GainCodec::Jpeg, false),
        ] {
            assert!(
                renderer
                    .save_reconstruction(format, controls, true, None)
                    .is_none()
            );
        }
        let inverse = Metadata {
            headroom: [4., 0.],
            ..meta
        };
        renderer
            .load(&Pair::combine(pixel(), pixel(), inverse))
            .unwrap();
        assert!(
            renderer
                .save_reconstruction(t, controls, true, Some(25.))
                .is_none()
        );
        assert!(!renderer.can_keep_gain());
        assert!(renderer.jpeg_crop([0, 0, 1, 1]).is_err());

        // Equal headroom endpoints are rejected by libultrahdr and must not pass the UI guard.
        let flat = Metadata {
            headroom: [1., 1.],
            ..meta
        };
        renderer
            .load(&Pair::combine(pixel(), pixel(), flat))
            .unwrap();
        assert!(!renderer.can_keep_gain());
        assert!(renderer.jpeg_crop([0, 0, 1, 1]).is_err());

        // Preview matching uses the same reference white as the viewer.
        // The monitor still sets the weight and explicit exports stay independent.
        renderer
            .load(&Pair::combine(pixel(), pixel(), crate::apple::metadata(4.)))
            .unwrap();
        controls.peak_nits = Some(320.);
        let (_, value) = read(&renderer, controls, None);
        assert!((value - 2. * 203. / 80.).abs() < 0.001, "Apple: {value}");
        controls.white_nits = Some(160.);
        assert!((read(&renderer, controls, None).1 - 4.).abs() < 0.001);
        assert!((read(&renderer, controls, Some(50.)).1 - 2.).abs() < 0.001);
        let full = renderer.output_region(None, t).unwrap();
        assert!((f32::from_le_bytes(full.pixels[..4].try_into().unwrap()) - 4.).abs() < 0.001);
    }

    #[test]
    fn bt2020_primary_exports_preserve_black_channels() {
        let mut r = Renderer::new(3, 1).unwrap();
        for transfer in [16, 18] {
            let pixels = vec![42000, 0, 0, 65535, 0, 42000, 0, 65535, 0, 0, 42000, 65535];
            r.load(&Image {
                width: 3,
                height: 1,
                pixels: Pixels::Encoded16(pixels, crate::color::Color::cicp(9, transfer)),
            })
            .unwrap();
            for target in [
                ExportFormat::Pq(Codec::Png),
                ExportFormat::Hlg(Codec::Png, 600),
                ExportFormat::Hlg(Codec::Png, 1000),
            ] {
                let out = r.output_region(None, target).unwrap();
                let crop = r.output_region(Some([1, 0, 2, 1]), target).unwrap();
                assert_eq!(&out.pixels[8..], &crop.pixels);
                for (index, pixel) in out.pixels.as_chunks::<8>().0.iter().enumerate() {
                    for (channel, pair) in pixel[..6].as_chunks::<2>().0.iter().enumerate() {
                        let code = u16::from_le_bytes(*pair);
                        if channel != index {
                            assert_eq!(
                                code, 0,
                                "{transfer} -> {target:?}, pixel {index}, channel {channel}"
                            );
                        } else if matches!(
                            (transfer, target),
                            (16, ExportFormat::Pq(Codec::Png))
                                | (18, ExportFormat::Hlg(Codec::Png, 1000))
                        ) {
                            assert!(code.abs_diff(42000) <= 1, "roundtrip: {code}");
                        } else {
                            assert!(code > 10000);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn hlg_peak_matches_reference_gamma_and_clips_at_selected_luminance() {
        let mut r = Renderer::new(8, 1).unwrap();
        let nits = [0., 1., 80., 203., 400., 600., 1000., 2000.];
        r.load(&Image {
            width: 8,
            height: 1,
            pixels: Pixels::ScRgb(nits.map(|n| [n / 80., n / 80., n / 80., 1.]).to_vec()),
        })
        .unwrap();
        for peak in [400, 600, 725, 1000] {
            let mode = ExportFormat::Hlg(Codec::Png, peak);
            let full = r.output_region(None, mode).unwrap();
            let cropped = r.output_region(Some([2, 0, 3, 1]), mode).unwrap();
            assert_eq!(&full.pixels[16..40], cropped.pixels.as_slice());
            let target = f64::from(peak);
            let gamma = 1.2 + 0.42 * (target / 1000.).log10();
            for (values, n) in full.pixels.as_chunks::<8>().0.iter().zip(nits) {
                let scene = (f64::from(n) / target).min(1.).powf(1. / gamma);
                let code = if scene <= 1. / 12. {
                    (3. * scene).sqrt()
                } else {
                    0.17883277 * (12. * scene - 0.28466892).ln() + 0.55991073
                };
                let expected = (code * 65535.).round() as u16;
                for pair in values[..6].as_chunks::<2>().0 {
                    let actual = u16::from_le_bytes([pair[0], pair[1]]);
                    assert!(
                        actual.abs_diff(expected) <= 2,
                        "peak={peak} nits={n} expected={expected} actual={actual}"
                    );
                }
            }
        }
        for peak in [0, 399, 1001, u16::MAX] {
            assert!(
                r.output_region(None, ExportFormat::Hlg(Codec::Png, peak))
                    .is_err()
            );
        }
    }

    #[test]
    #[ignore = "requires HDR_VIEWER_INTEGRATION with original C# EXR + PNG exports"]
    fn hdr_codes_match_release_exports() {
        let base = std::path::PathBuf::from(std::env::var_os("HDR_VIEWER_INTEGRATION").unwrap());
        let mut r = Renderer::new(1, 1).unwrap();
        for (source, target, format) in [
            (
                "synthetic-seed.exr",
                "synthetic-hdr-pq-640x320.png",
                ExportFormat::Pq(Codec::Png),
            ),
            (
                "thumbnails/appearance-scene.exr",
                "thumbnails/appearance-Pq.png",
                ExportFormat::Pq(Codec::Png),
            ),
            (
                "thumbnails/appearance-scene.exr",
                "thumbnails/appearance-Hlg.png",
                ExportFormat::Hlg(Codec::Png, 1000),
            ),
        ] {
            let input = crate::decode::load(&base.join(source)).unwrap();
            let reference = crate::decode::load(&base.join(target)).unwrap();
            assert_eq!(
                (input.width, input.height),
                (reference.width, reference.height)
            );
            r.load(&input).unwrap();
            let out = r.output_region(None, format).unwrap();
            let Pixels::Encoded16(codes, _) = reference.pixels else {
                panic!("missing reference codes")
            };
            assert_eq!(out.pixels.len(), codes.len() * 2);
            let mut max = 0;
            let mut squared = 0.0;
            for (a, b) in out
                .pixels
                .as_chunks::<8>()
                .0
                .iter()
                .zip(codes.as_chunks::<4>().0)
            {
                for i in 0..3 {
                    let raw = u16::from_le_bytes([a[2 * i], a[2 * i + 1]]);
                    let diff = raw.abs_diff(b[i]);
                    squared += f64::from(diff).powi(2);
                    max = max.max(diff);
                }
            }
            let rms = (squared / (input.width * input.height * 3) as f64).sqrt();
            println!(
                "{target} {}x{}: code RMS {rms:.3}, max {max}",
                input.width, input.height
            );
            assert!(rms < 4. && max <= 16, "{target}: RMS {rms}, max {max}");
        }
    }
    #[test]
    fn sdr_exports_reopen_with_correct_depth_color_and_coverage() -> Result<(), String> {
        use crate::{
            cache::Key,
            files::actions::{Destination, save},
        };
        let dir = std::env::temp_dir().join(format!("hdr-sdr-formats-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let source = dir.join("source.bin");
        std::fs::write(&source, b"source").unwrap();
        let key = Key::read(source.clone())?;
        let mut r = Renderer::new(16, 16)?;
        let row = [
            [111, 0, 0, 255],
            [203, 66, 121, 128],
            [0, 0, 0, 0],
            [0, 122, 0, 255],
        ];
        r.load(&Image {
            width: 4,
            height: 1,
            pixels: Pixels::Rgba8(row.concat()),
        })?;
        for &format in ExportFormat::choices(false) {
            let image = r
                .output_region(Some([1, 0, 2, 1]), format)
                .map_err(|e| e.to_string())?;
            match format {
                ExportFormat::Png => assert_eq!(image.pixels, [121, 66, 203, 128, 0, 0, 0, 0]),
                ExportFormat::Jpeg => assert_eq!(&image.pixels[4..], &[0, 0, 0, 255]),
                ExportFormat::Tiff => assert_eq!(image.pixels.len(), 16),
                _ => unreachable!(),
            }
            let path = dir.join(format!("test.{}", format.extension()));
            let original = image.pixels.clone();
            save(
                &key,
                Destination {
                    path: path.clone(),
                    format: Some(format),
                },
                Some(image),
            )?;
            let decoded = crate::decode::load(&path)?;
            assert_eq!((decoded.width, decoded.height), (2, 1));
            match (format, decoded.pixels) {
                (ExportFormat::Png, Pixels::Rgba8(data)) => assert_eq!(data, row[1..=2].concat()),
                (ExportFormat::Tiff, Pixels::Encoded16(data, _)) => {
                    let words = original
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|&b| u16::from_le_bytes(b))
                        .collect::<Vec<_>>();
                    assert_eq!(data, words);
                    assert_eq!(data[3], 128 * 257);
                    assert_eq!(data[7], 0);
                }
                (ExportFormat::Jpeg, Pixels::Rgba8(data)) => {
                    assert_eq!(&std::fs::read(&path).unwrap()[..3], &[0xff, 0xd8, 0xff]);
                    assert_eq!(data[3], 255);
                    assert_eq!(data[7], 255);
                }
                _ => panic!("Unexpected depth or pixel type for {format:?}"),
            }
            std::fs::remove_file(path).unwrap();
        }
        std::fs::remove_file(source).unwrap();
        std::fs::remove_dir(dir).unwrap();
        Ok(())
    }

    #[test]
    fn output_is_native_size_and_ignores_view_transforms() {
        let mut r = Renderer::new(40, 10).unwrap();
        r.load(&Image {
            width: 2,
            height: 1,
            pixels: Pixels::Rgba8(vec![255, 0, 0, 255, 0, 255, 0, 255]),
        })
        .unwrap();
        r.set_heatmap(true);
        r.split = Some(0.25);
        r.pan_by(0.2, 0.2);
        r.controls.display.white = 4.;
        let image = r.sdr_bitmap().unwrap();
        assert_eq!((image.width, image.height), (2, 1));
        assert_eq!(image.pixels, [0, 0, 255, 255, 0, 255, 0, 255]);
        let green = r
            .output_region(Some([1, 0, 1, 1]), ExportFormat::Png)
            .unwrap();
        assert_eq!(green.pixels, [0, 255, 0, 255]);
        assert!(
            r.output_region(Some([1, 0, u32::MAX, 1]), ExportFormat::Png)
                .is_err()
        );
        assert!(r.output_region(None, ExportFormat::Pq(Codec::Png)).is_err());
        assert!(r.heatmap);
        assert_eq!(r.split, Some(0.25));
    }

    #[test]
    fn export_size_limits_match_real_encoder_capabilities() {
        // Plain SDR JPEG uses 4 bpp (BGRA8), so 16384x16384 = 1 GiB fits,
        // and WIC JPEG supports up to 65,500 px per side.
        assert!(ExportFormat::Jpeg.supports_size(16_384, 16_384));
        assert!(ExportFormat::Jpeg.supports_size(65_500, 64));
        assert!(!ExportFormat::Jpeg.supports_size(65_501, 64));

        // Bundled libuhdr.dll caps all gain-map codecs and preserved crops at 8192x8192.
        for format in [
            ExportFormat::Gain(GainCodec::Jpeg, false),
            ExportFormat::Gain(GainCodec::Avif, true),
            ExportFormat::Gain(GainCodec::Heic, false),
            ExportFormat::Preserve,
        ] {
            assert!(format.supports_size(8_192, 64), "{format:?} 8192x64");
            assert!(format.supports_size(64, 8_192), "{format:?} 64x8192");
            assert!(!format.supports_size(8_193, 64), "{format:?} 8193x64");
            assert!(!format.supports_size(17_000, 64), "{format:?} 17000x64");
        }

        // WIC JXR caps at 65,536 px per side.
        assert!(ExportFormat::Jxr.supports_size(65_536, 64));
        assert!(!ExportFormat::Jxr.supports_size(65_537, 64));

        // Real end-to-end 17,000x64 GPU render + encode for JXR, AVIF, HEIC;
        // and verify Gain rejects 17,000x64 at output_region.
        let mut r = Renderer::new(32, 32).unwrap();
        r.load(&Image {
            width: 17_000,
            height: 64,
            pixels: Pixels::Half([0x4000, 0x3c00, 0x3800, 0x3c00].repeat(17_000 * 64), 0.),
        })
        .unwrap();
        for format in [
            ExportFormat::Jxr,
            ExportFormat::Pq(Codec::Avif),
            ExportFormat::Hlg(Codec::Heic, 1000),
        ] {
            assert!(
                format.supports_size(17_000, 64),
                "{format:?} should support 17000x64"
            );
            assert!(
                !format.supports_size(65_535, 65_535),
                "{format:?} must respect 1 GiB pixel budget"
            );
            let bitmap = r.output_region(None, format).unwrap();
            assert_eq!((bitmap.width, bitmap.height), (17_000, 64));
            assert_eq!(bitmap.pixels.len(), 17_000 * 64 * 8);
            match format {
                ExportFormat::Pq(Codec::Avif) => {
                    let mut encoded = Vec::new();
                    crate::heif::avif(&mut encoded, bitmap, 16).unwrap();
                    assert!(!encoded.is_empty());
                }
                ExportFormat::Hlg(Codec::Heic, _) => {
                    let mut encoded = Vec::new();
                    crate::heif::heic(&mut encoded, bitmap, 18).unwrap();
                    assert!(!encoded.is_empty());
                }
                _ => {}
            }
        }
        for format in [
            ExportFormat::Gain(GainCodec::Jpeg, false),
            ExportFormat::Gain(GainCodec::Avif, true),
            ExportFormat::Gain(GainCodec::Heic, false),
        ] {
            assert!(
                r.output_region(None, format).is_err(),
                "{format:?} must reject 17000x64 before calling libuhdr"
            );
        }
    }
}
