//! Use the same clean, display-mapped scRGB pass for the heatmap and
//! measurements. Ordinary viewing never allocates analysis render targets.
pub mod gamut;
use super::*;
use std::sync::{Arc, Mutex, OnceLock};
use windows::Win32::Foundation::{E_INVALIDARG, E_OUTOFMEMORY};

// Shared with the legend. Lower bounds are inclusive (LuminanceHeatmap.cs).
pub const BANDS: [(u16, [u8; 3]); 8] = [
    (0, [37, 21, 76]),
    (1, [44, 63, 165]),
    (10, [25, 157, 224]),
    (50, [60, 200, 113]),
    (203, [236, 219, 75]),
    (400, [251, 143, 48]),
    (1000, [236, 63, 70]),
    (2000, [252, 160, 253]),
];

struct HeatmapSurface {
    buffer: ID3D11Texture2D,
    target: ID3D11RenderTargetView,
    source: ID3D11ShaderResourceView,
    clean_frame: Option<([f32; 4], Controls)>,
}

pub(super) struct Heatmap {
    surface: Option<HeatmapSurface>,
    shader: ID3D11PixelShader,
    constants: ID3D11Buffer,
}

impl Heatmap {
    pub(super) fn release_surface(&mut self) {
        self.surface = None;
    }
}

// Only pixel centres inside the projected image contribute to either
// histogram. Keep the layout from the same draw for source-pixel labels.
#[derive(Clone, Copy)]
struct Region {
    canvas: (u32, u32),
    layout: [f32; 4],
    image: (u32, u32),
    orientation: u16,
    origin: (u32, u32),
    size: (u32, u32),
}

impl Region {
    fn visible(canvas: (u32, u32), layout: [f32; 4], image: (u32, u32), orientation: u16) -> Self {
        let [w, h, x, y] = layout;
        let edge = |v: f32, n: u32| (v * n as f32 - 0.5).ceil().clamp(0., n as f32) as u32;
        let origin = (edge(x, canvas.0), edge(y, canvas.1));
        let size = (
            edge(x + w, canvas.0).saturating_sub(origin.0),
            edge(y + h, canvas.1).saturating_sub(origin.1),
        );
        Self {
            canvas,
            layout,
            image,
            orientation,
            origin,
            size: if size.0 == 0 || size.1 == 0 {
                (0, 0)
            } else {
                size
            },
        }
    }

    fn source_pixel(self, x: u32, y: u32) -> [u32; 2] {
        let [w, h, left, top] = self.layout;
        let u = ((x as f32 + 0.5) / self.canvas.0 as f32 - left) / w;
        let v = ((y as f32 + 0.5) / self.canvas.1 as f32 - top) / h;
        // WIC rotates the gain JPEG before upload. The release does this
        // in the shader, and reports positions in the encoded primary.
        let (u, v) = match self.orientation {
            2 => (1. - u, v),
            3 => (1. - u, 1. - v),
            4 => (u, 1. - v),
            5 => (v, u),
            6 => (v, 1. - u),
            7 => (1. - v, 1. - u),
            8 => (1. - v, u),
            _ => (u, v),
        };
        let (mut width, mut height) = self.image;
        if (5..=8).contains(&self.orientation) {
            std::mem::swap(&mut width, &mut height);
        }
        let pixel = |t: f32, n: u32| ((t * n as f32) as u32).min(n - 1);
        [pixel(u, width), pixel(v, height)]
    }

    fn point(self, point: (f64, f64), scale: (f32, f32)) -> Option<(u32, u32)> {
        // Match WinUI's panel-relative float DIPs before flooring physical pixels.
        let index = |p: f64, scale: f32, start: u32, len: u32| {
            let local = p as f32 - start as f32 / scale;
            let px = f64::from(local) * f64::from(scale);
            (0.0..f64::from(len))
                .contains(&px)
                .then_some(start + px as u32)
        };
        Some((
            index(point.0, scale.0, self.origin.0, self.size.0)?,
            index(point.1, scale.1, self.origin.1, self.size.1)?,
        ))
    }

    fn bounds(self) -> RECT {
        RECT {
            left: self.origin.0 as i32,
            top: self.origin.1 as i32,
            right: (self.origin.0 + self.size.0) as i32,
            bottom: (self.origin.1 + self.size.1) as i32,
        }
    }

    fn whole(self) -> Self {
        Self::visible(self.canvas, self.layout, self.image, self.orientation)
    }

    fn rows(self, first: u32, limit: u32) -> WinResult<Self> {
        if first == 0 && self.size.1 == 0 {
            return Ok(self);
        }
        if first >= self.size.1 || limit < self.size.0 {
            return Err(E_INVALIDARG.into());
        }
        let height = (self.size.1 - first).min(limit / self.size.0);
        Ok(Self {
            origin: (self.origin.0, self.origin.1 + first),
            size: (self.size.0, height),
            ..self
        })
    }
}

// At most 32 MiB of FP16 readback per submission. Larger visible areas
// are measured in order without keeping a CPU copy of the full image.
const BAND_PIXELS: u32 = 4 * 1024 * 1024;
pub type Sample = ([u32; 2], [f32; 3], f32);

pub(super) struct ProbeTarget {
    buffer: ID3D11Texture2D,
    view: ID3D11RenderTargetView,
    staging: Arc<ID3D11Texture2D>,
}

pub(super) struct CaptureTarget {
    size: (u32, u32),
    render: Option<CaptureSurface>,
    staging: Arc<ID3D11Texture2D>,
}

struct CaptureSurface {
    size: (u32, u32),
    buffer: ID3D11Texture2D,
    view: ID3D11RenderTargetView,
}

impl CaptureTarget {
    fn surface(&mut self, renderer: &Renderer, (w, h): (u32, u32)) -> WinResult<&CaptureSurface> {
        if self
            .render
            .as_ref()
            .is_none_or(|s| s.size.0 < w || s.size.1 < h)
        {
            self.render = None;
            let buffer = renderer.scene_buffer((w, h), false)?;
            let view = unsafe {
                created(|out| {
                    renderer
                        .device
                        .CreateRenderTargetView(&buffer, None, Some(out))
                })?
            };
            self.render = Some(CaptureSurface {
                size: (w, h),
                buffer,
                view,
            });
        }
        Ok(self.render.as_ref().unwrap())
    }
}

pub struct Pending {
    staging: Arc<ID3D11Texture2D>,
    region: Region,
    white: f32,
}

pub struct Frame {
    pixels: Vec<[u16; 4]>,
    region: Region,
    white: f32,
}

impl Renderer {
    pub(crate) fn release_analysis(&self) {
        self.analysis_target.borrow_mut().take();
        // The same layout and controls may be used for the next document.
        if let Some(heat) = self.heat.borrow_mut().as_mut()
            && let Some(surface) = heat.surface.as_mut()
        {
            surface.clean_frame = None;
        }
    }

    pub(super) fn scene_buffer(
        &self,
        size: (u32, u32),
        staging: bool,
    ) -> WinResult<ID3D11Texture2D> {
        let mut desc = D3D11_TEXTURE2D_DESC {
            Width: size.0,
            Height: size.1,
            Format: SURFACE,
            ArraySize: 1,
            MipLevels: 1,
            SampleDesc: SAMPLE,
            ..Default::default()
        };
        if staging {
            desc.Usage = D3D11_USAGE_STAGING;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        } else {
            desc.BindFlags = (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32;
        }
        unsafe { created(|out| self.device.CreateTexture2D(&desc, None, Some(out))) }
    }
    pub(super) fn render_heatmap(
        &self,
        zoom: f32,
        output: ID3D11RenderTargetView,
    ) -> WinResult<()> {
        let mut cache = self.heat.borrow_mut();
        unsafe {
            if cache.is_none() {
                let desc = D3D11_BUFFER_DESC {
                    ByteWidth: 9 * 16,
                    BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                    ..Default::default()
                };
                *cache = Some(Heatmap {
                    surface: None,
                    shader: created(|out| {
                        self.device.CreatePixelShader(
                            include_bytes!("../../../Rendering/Shaders/Heatmap.PS.cso"),
                            None,
                            Some(out),
                        )
                    })?,
                    constants: created(|out| self.device.CreateBuffer(&desc, None, Some(out)))?,
                });
            }
            let heat = cache.as_mut().unwrap();
            if heat.surface.is_none() {
                let buffer = self.scene_buffer(self.size, false)?;
                heat.surface = Some(HeatmapSurface {
                    target: created(|out| {
                        self.device.CreateRenderTargetView(&buffer, None, Some(out))
                    })?,
                    source: created(|out| {
                        self.device
                            .CreateShaderResourceView(&buffer, None, Some(out))
                    })?,
                    buffer,
                    clean_frame: None,
                });
            }
            let surface = heat.surface.as_mut().unwrap();
            surface.clean_frame = None;
            self.draw_scene(zoom, &surface.target, true)?;
            let mut params = [[0f32; 4]; 9];
            params[0] = self.layout(self.texture.as_ref().unwrap(), zoom);
            surface.clean_frame = Some((params[0], self.controls));
            static LINEAR: OnceLock<[[f32; 4]; BANDS.len()]> = OnceLock::new();
            let bands = LINEAR.get_or_init(|| {
                BANDS.map(|(lower, rgb)| {
                    let [r, g, b] = rgb.map(|v| samples::srgb(v as f32 / 255.));
                    [r, g, b, lower as f32]
                })
            });
            let white = self.controls.display.white;
            for (row, &[r, g, b, lower]) in params[1..].iter_mut().zip(bands) {
                *row = [r * white, g * white, b * white, lower];
            }
            let c = &self.context;
            c.UpdateSubresource(&heat.constants, 0, None, params.as_ptr().cast(), 0, 0);
            c.PSSetShader(&heat.shader, None);
            c.PSSetConstantBuffers(1, Some(&[Some(heat.constants.clone())]));
            c.OMSetRenderTargets(Some(&[Some(output)]), None);
            c.PSSetShaderResources(0, Some(&[Some(surface.source.clone())]));
            c.Draw(3, 0);
            c.PSSetShaderResources(0, Some(&[None]));
            c.PSSetConstantBuffers(1, Some(&[None]));
            c.OMSetRenderTargets(None, None);
        }
        Ok(())
    }

    fn analysis_scene(
        &self,
        zoom: f32,
        comparison: Option<crate::settings::Mode>,
        include_split: bool,
    ) -> WinResult<(&Texture, Region, Scene)> {
        let texture = self.source_texture()?;
        let layout = self.layout(texture, zoom);
        let orientation = match texture.origin {
            crate::decode::Origin::Wic {
                orientation: Some(tag),
                ..
            } if texture.has_gain() => tag,
            _ => 1,
        };
        let region = Region::visible(self.size, layout, texture.dimensions(), orientation);
        let mut controls = self.controls;
        let split = if let Some(mode) = comparison {
            controls.prefs.mode = mode;
            controls.prefs.clip = false;
            None
        } else if include_split {
            self.split
        } else {
            // Match C# CapturePreviewAnalysisFramesOffscreen ("Split-screen line is excluded"):
            // full-frame histogram/stats/gamut always analyze unsplit Adaptive HDR while split
            // comparison is active.
            if self.split.is_some() {
                controls.prefs.mode = crate::settings::Mode::Adaptive;
            }
            None
        };
        Ok((
            texture,
            region,
            Scene {
                size: self.size,
                layout,
                controls,
                split,
                clean: true,
                export: None,
            },
        ))
    }

    pub fn capture_pixel(
        &self,
        zoom: f32,
        point: (f64, f64),
        scale: (f32, f32),
    ) -> WinResult<Option<Pending>> {
        let (texture, region, scene) = self.analysis_scene(zoom, None, true)?;
        let Some(origin) = region.point(point, scale) else {
            return Ok(None);
        };
        let pixel = Region {
            origin,
            size: (1, 1),
            ..region
        };
        let mut cache = self.probe.borrow_mut();
        if cache.is_none() {
            let buffer = self.scene_buffer((1, 1), false)?;
            let view = unsafe {
                created(|out| self.device.CreateRenderTargetView(&buffer, None, Some(out)))?
            };
            *cache = Some(ProbeTarget {
                buffer,
                view,
                staging: Arc::new(self.scene_buffer((1, 1), true)?),
            });
        }
        let target = cache.as_mut().unwrap();
        // A prior caller may still own an in-flight copy. Never overwrite it.
        if Arc::strong_count(&target.staging) != 1 {
            target.staging = Arc::new(self.scene_buffer((1, 1), true)?);
        }
        unsafe {
            self.context.ClearRenderTargetView(&target.view, &[0.; 4]);
            self.render_window(&target.view, texture, scene, pixel.bounds())?;
            self.context
                .CopyResource(target.staging.as_ref(), &target.buffer);
            self.context.Flush();
        }
        Ok(Some(Pending {
            staging: target.staging.clone(),
            region: pixel,
            white: self.controls.display.white,
        }))
    }

    pub fn capture(
        &self,
        zoom: f32,
        comparison: Option<crate::settings::Mode>,
    ) -> WinResult<Pending> {
        self.capture_rows(zoom, comparison, false, 0, BAND_PIXELS)
    }

    pub fn capture_next(
        &self,
        zoom: f32,
        comparison: Option<crate::settings::Mode>,
        partial: &Accumulator,
    ) -> WinResult<Pending> {
        self.capture_rows(zoom, comparison, false, partial.rows, BAND_PIXELS)
    }

    fn capture_rows(
        &self,
        zoom: f32,
        comparison: Option<crate::settings::Mode>,
        include_split: bool,
        first: u32,
        limit: u32,
    ) -> WinResult<Pending> {
        let (texture, visible, scene) = self.analysis_scene(zoom, comparison, include_split)?;
        let region = visible.rows(first, limit)?;
        let (w, h) = region.size;
        let size = (w.max(1), h.max(1));
        let mut pool = self.analysis_target.borrow_mut();
        if pool.as_ref().is_none_or(|p| p.size.0 < w || p.size.1 < h) {
            *pool = Some(CaptureTarget {
                size,
                render: None,
                staging: Arc::new(self.scene_buffer(size, true)?),
            });
        }
        let target = pool.as_mut().unwrap();
        if Arc::strong_count(&target.staging) != 1 {
            // D3D orders reuse of the RTV, but another Pending may still
            // need to map the previous staging texture after this copy.
            target.staging = Arc::new(self.scene_buffer(target.size, true)?);
        }
        let heat = self.heat.borrow();
        let cached = heat.as_ref().and_then(|h| h.surface.as_ref()).filter(|s| {
            self.heatmap
                && self.split.is_none()
                && comparison.is_none()
                && s.clean_frame == Some((scene.layout, scene.controls))
        });
        let staging = target.staging.clone();
        unsafe {
            if w > 0 && h > 0 {
                let (buffer, (left, top)) = if let Some(surface) = cached {
                    (&surface.buffer, region.origin)
                } else {
                    // Translating the viewport changes the last FP16 bit of
                    // interpolated UVs. Keep the original top/left margins on
                    // single-pass captures, scissoring to the exact region.
                    // Multi-band and very large canvases remain bounded.
                    let compact = region.size != visible.size
                        || u64::from(self.size.0) * u64::from(self.size.1) > 32 * 1024 * 1024;
                    let bounds = region.bounds();
                    let (x, y) = if compact { (0, 0) } else { region.origin };
                    let origin = (bounds.left - x as i32, bounds.top - y as i32);
                    let surface = target.surface(self, (w + x, h + y))?;
                    self.context.ClearRenderTargetView(&surface.view, &[0.; 4]);
                    self.render_clipped(&surface.view, texture, scene, bounds, Some(origin))?;
                    (&surface.buffer, (x, y))
                };
                let rect = D3D11_BOX {
                    left,
                    top,
                    front: 0,
                    right: left + w,
                    bottom: top + h,
                    back: 1,
                };
                self.context.CopySubresourceRegion(
                    staging.as_ref(),
                    0,
                    0,
                    0,
                    0,
                    buffer,
                    0,
                    Some(&rect),
                );
                self.context.Flush();
            }
        }
        Ok(Pending {
            staging,
            region,
            white: self.controls.display.white,
        })
    }

    pub fn poll_analysis(&self, request: &Pending) -> WinResult<Option<Frame>> {
        let mapped = match MappedSubresource::read(
            &self.context,
            &request.staging,
            D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32,
        ) {
            Err(e) if e.code() == DXGI_ERROR_WAS_STILL_DRAWING => return Ok(None),
            result => result?,
        };
        let (w, h) = request.region.size;
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact((w * h) as usize)
            .map_err(|_| Error::from_hresult(E_OUTOFMEMORY))?;
        // SAFETY: the staging texture holds the requested RGBA16F region.
        unsafe {
            for y in 0..h as usize {
                pixels.extend_from_slice(mapped.row(y, w as usize));
            }
        }
        Ok(Some(Frame {
            pixels,
            region: request.region,
            white: request.white,
        }))
    }
}

#[derive(Clone)]
pub struct Snapshot {
    pub peak: f32,
    pub mean: f64,
    pub count: u32,
    pub histogram: Arc<[u8]>,
    channels: Arc<[[u32; 256]; 3]>,
    pub gamut: Arc<[u8]>,
    pub distribution: Arc<gamut::Distribution>,
    layers: gamut::Layers,
    frame: Arc<Frame>,
}

fn nits([r, g, b]: [f32; 3]) -> f32 {
    ((0.2126 * r + 0.7152 * g + 0.0722 * b) * 80.).max(0.)
}

pub struct Accumulator {
    rows: u32,
    distribution: gamut::Distribution,
    stats: Option<Box<Statistics>>,
}

struct Statistics {
    count: u32,
    peak: f32,
    sum: f64,
    channels: [[u32; 256]; 3],
    bins: Arc<[u8]>,
}

impl Statistics {
    fn new(white: f32) -> Self {
        Self {
            count: 0,
            peak: 0.,
            sum: 0.,
            channels: [[0; 256]; 3],
            bins: Self::bins(white),
        }
    }

    fn bins(white: f32) -> Arc<[u8]> {
        // Keep one display-white table between background jobs. The second
        // half of FP16 space is negative and maps directly to bin zero.
        type Table = (u32, Arc<[u8]>);
        static LAST: Mutex<Option<Table>> = Mutex::new(None);
        let mut slot = LAST.lock().unwrap();
        let key = white.to_bits();
        if let Some((cached, bins)) = &*slot
            && *cached == key
        {
            return bins.clone();
        }
        let mut bins = vec![0; 65536];
        for (bin, &v) in bins[..32768].iter_mut().zip(samples::half_table()) {
            let v = v / white.max(0.01);
            let position = if v >= 1. {
                0.5 + v.log2() / 12.
            } else if v <= 0.0031308 {
                6.46 * v
            } else {
                0.5 * (1.055 * v.powf(1. / 2.4) - 0.055)
            };
            *bin = (position * 256.) as u8;
        }
        let bins: Arc<[u8]> = bins.into();
        *slot = Some((key, bins.clone()));
        bins
    }
}

pub enum Measurement {
    More(Box<Accumulator>),
    Density(Box<gamut::Distribution>),
    Complete(Box<Snapshot>),
}

impl Accumulator {
    fn new(white: f32, density_only: bool) -> Self {
        Self {
            rows: 0,
            distribution: gamut::Distribution::new(),
            stats: (!density_only).then(|| Box::new(Statistics::new(white))),
        }
    }

    fn merge(&mut self, other: Self) {
        self.distribution.merge(other.distribution);
        if let (Some(a), Some(b)) = (&mut self.stats, other.stats) {
            a.count += b.count;
            a.peak = a.peak.max(b.peak);
            a.sum += b.sum;
            for (dst, src) in a
                .channels
                .as_flattened_mut()
                .iter_mut()
                .zip(b.channels.as_flattened())
            {
                *dst += src;
            }
        }
    }

    fn scan(&mut self, pixels: &[[u16; 4]], cancelled: &impl Fn() -> bool) -> Option<()> {
        let lut = samples::half_table();
        for chunk in pixels.chunks(4096) {
            if cancelled() {
                return None;
            }
            for &[r, g, b, _] in chunk {
                // Skip non-finite pixels before updating any statistic.
                if (r & 0x7c00) == 0x7c00 || (g & 0x7c00) == 0x7c00 || (b & 0x7c00) == 0x7c00 {
                    continue;
                }
                let rgb = [r, g, b].map(|v| lut[v as usize]);
                let value = nits(rgb);
                if let Some(ref mut stats) = self.stats {
                    stats.count += 1;
                    stats.peak = stats.peak.max(value);
                    stats.sum += value as f64;
                    for (channel, v) in stats.channels.iter_mut().zip([r, g, b]) {
                        channel[stats.bins[v as usize] as usize] += 1;
                    }
                }
                self.distribution.add(rgb, value);
            }
        }
        Some(())
    }
}

impl Frame {
    #[cfg(test)]
    fn rows(&self) -> impl Iterator<Item = &[[u16; 4]]> {
        self.pixels.chunks_exact(self.region.size.0.max(1) as usize)
    }

    fn sample(&self, (x, y): (u32, u32)) -> Option<Sample> {
        let col = x.checked_sub(self.region.origin.0)?;
        let row = y.checked_sub(self.region.origin.1)?;
        let [r, g, b, _] = *self.pixels.get((row * self.region.size.0 + col) as usize)?;
        let rgb = [r, g, b].map(samples::half);
        rgb.iter()
            .all(|v| v.is_finite())
            .then(|| (self.region.source_pixel(x, y), rgb, nits(rgb)))
    }

    pub fn pixel(&self) -> Option<Sample> {
        debug_assert_eq!(self.region.size, (1, 1));
        self.sample(self.region.origin)
    }

    #[cfg(test)]
    pub fn measure(
        self,
        layers: gamut::Layers,
        cancelled: impl Fn() -> bool + Sync,
    ) -> Option<Snapshot> {
        match self.advance(None, layers, false, cancelled)? {
            Measurement::Complete(snapshot) => Some(*snapshot),
            _ => unreachable!("Expected a single analysis band"),
        }
    }

    // The worker owns these totals while processing one band. Only the last
    // band can publish an image, so cancellation never exposes partial counts.
    pub fn advance(
        mut self,
        previous: Option<Box<Accumulator>>,
        layers: gamut::Layers,
        density_only: bool,
        cancelled: impl Fn() -> bool + Sync,
    ) -> Option<Measurement> {
        if cancelled() {
            return None;
        }
        let mut totals =
            previous.unwrap_or_else(|| Box::new(Accumulator::new(self.white, density_only)));
        let region = self.region.whole();
        debug_assert_eq!(self.region.origin.1, region.origin.1 + totals.rows);
        // Each independent distribution is ~2 MiB. Bound memory and merge
        // work even on machines with many logical processors.
        const PARALLEL: usize = 256 * 1024;
        let workers = if self.pixels.len() < PARALLEL {
            1
        } else {
            std::thread::available_parallelism()
                .map_or(1, usize::from)
                .min(self.pixels.len() / PARALLEL + 1)
                .min(4)
        };
        if workers == 1 {
            totals.scan(&self.pixels, &cancelled)?;
        } else {
            std::thread::scope(|scope| {
                let cancelled = &cancelled;
                let mut chunks = self.pixels.chunks(self.pixels.len().div_ceil(workers));
                let first = chunks.next().unwrap();
                let mut jobs = Vec::with_capacity(workers - 1);
                for chunk in chunks {
                    let scan = move || {
                        let mut part = Accumulator::new(self.white, density_only);
                        part.scan(chunk, cancelled)?;
                        Some(part)
                    };
                    match std::thread::Builder::new().spawn_scoped(scope, scan) {
                        Ok(job) => jobs.push(job),
                        Err(_) => totals.scan(chunk, cancelled)?,
                    }
                }
                totals.scan(first, cancelled)?;
                for job in jobs {
                    totals.merge(job.join().unwrap()?);
                }
                Some(())
            })?;
        }
        totals.rows += self.region.size.1;
        if totals.rows < region.size.1 {
            return Some(Measurement::More(totals));
        }
        let Accumulator {
            distribution,
            stats,
            ..
        } = *totals;
        let Some(stats) = stats else {
            return Some(Measurement::Density(Box::new(distribution)));
        };
        let count = stats.count;
        if self.region.size != region.size {
            // One band is never a valid lookup table for the whole preview.
            // Large previews use the independent one-pixel pass on demand.
            self.pixels = Vec::new();
            self.region = region;
        }
        Some(Measurement::Complete(Box::new(Snapshot {
            mean: if count > 0 {
                stats.sum / count as f64
            } else {
                0.
            },
            peak: stats.peak,
            count,
            histogram: histogram_plot(&stats.channels, layers.light),
            channels: Arc::new(stats.channels),
            gamut: distribution.draw(layers),
            layers,
            distribution: Arc::new(distribution),
            frame: Arc::new(self),
        })))
    }
}

impl Snapshot {
    pub fn layers(&self) -> gamut::Layers {
        self.layers
    }

    pub fn white_nits(&self) -> f32 {
        self.frame.white * 80.
    }

    pub fn set_layers(&mut self, layers: gamut::Layers) {
        if layers.light != self.layers.light {
            self.histogram = histogram_plot(&self.channels, layers.light);
        }
        if layers != self.layers {
            self.gamut = self.distribution.draw(layers);
            self.layers = layers;
        }
    }

    #[cfg(test)]
    pub fn sample(&self, u: f64, v: f64) -> Option<([u32; 2], [f32; 3], f32)> {
        let (w, h) = self.frame.region.canvas;
        self.sample_at((u * w as f64, v * h as f64), (1., 1.))
    }

    pub fn has_samples(&self) -> bool {
        !self.frame.pixels.is_empty()
    }

    pub fn sample_at(&self, point: (f64, f64), scale: (f32, f32)) -> Option<Sample> {
        self.frame.sample(self.frame.region.point(point, scale)?)
    }
}

fn bgra([r, g, b]: [u8; 3]) -> [u8; 4] {
    [b, g, r, 255]
}

fn plot(w: usize, h: usize, pixels: impl IntoIterator<Item = [u8; 3]>) -> Arc<[u8]> {
    let mut bmp = thumbnail::header(w as u32, h as u32);
    for rgb in pixels {
        bmp.extend_from_slice(&bgra(rgb));
    }
    bmp.into()
}

fn bitmap_pixels(bmp: &mut Arc<[u8]>) -> &mut [[u8; 4]] {
    Arc::make_mut(bmp)[thumbnail::HEADER..]
        .as_chunks_mut::<4>()
        .0
}

pub const CHANNELS: [[u8; 3]; 3] = [[241, 107, 112], [84, 186, 131], [99, 164, 237]];

// Two bitmap pixels per bin. The release uses a shared square-root scale
// and an 8% fill below each channel. Connect adjacent samples even at spikes.
pub fn empty_histogram(light: bool) -> Arc<[u8]> {
    histogram_plot(&[[0; 256]; 3], light)
}

fn histogram_plot(channels: &[[u32; 256]; 3], light: bool) -> Arc<[u8]> {
    const W: usize = 512;
    const H: usize = 240;
    let maximum = *channels.iter().flatten().max().unwrap() as f32;
    let positions = channels.map(|bins| {
        bins.map(|v| (H - 2) as f32 - (v as f32 / maximum.max(1.)).sqrt() * (H - 15) as f32)
    });
    static BACKGROUNDS: [OnceLock<Arc<[u8]>>; 2] = [const { OnceLock::new() }; 2];
    let mut bitmap = BACKGROUNDS[usize::from(light)]
        .get_or_init(|| {
            plot(
                W,
                H,
                (0..W * H).map(|i| {
                    let (x, y) = (i % W, i / W);
                    let shade = match (light, x >= W / 2) {
                        (true, false) => [244, 246, 248],
                        (true, true) => [235, 237, 239],
                        (false, false) => [33, 35, 38],
                        (false, true) => [43, 45, 48],
                    };
                    let grid = x > W / 2
                        && y >= 8
                        && y % 16 < 8
                        && (1..6).any(|stop| (x - W / 2).abs_diff(stop * W / 12) < 2);
                    if grid {
                        if light { [220, 223, 225] } else { [56, 59, 62] }
                    } else {
                        shade
                    }
                }),
            )
        })
        .clone();
    let pixels = bitmap_pixels(&mut bitmap);
    if maximum > 0. {
        for (values, color) in positions.iter().zip(CHANNELS) {
            let [r, g, b] = color;
            let bgr = [b, g, r];
            for x in 0..W {
                let a = values[x.saturating_sub(1) / 2];
                let b = values[(x / 2).min(255)];
                let c = values[x.div_ceil(2).min(255)];
                let (first, last) = if x == 0 {
                    (b, b)
                } else if x % 2 == 0 {
                    ((a + b) * 0.5, b)
                } else {
                    (a, (a + c) * 0.5)
                };
                let lo = first.min(last);
                let hi = first.max(last);
                for y in (lo as usize).saturating_sub(1)..H {
                    let distance = (lo - y as f32).max(y as f32 - hi);
                    let alpha = (1.55 - distance).clamp(if y as f32 > hi { 0.08 } else { 0. }, 1.);
                    for (dest, src) in pixels[y * W + x].iter_mut().zip(bgr) {
                        *dest = (*dest as f32 * (1. - alpha) + src as f32 * alpha).round() as u8;
                    }
                }
            }
        }
    }
    let edge = bgra(if light { [85, 88, 90] } else { [182, 184, 187] });
    for row in pixels.as_chunks_mut::<W>().0 {
        row[W / 2 - 1..=W / 2].fill(edge);
    }
    pixels[(H - 2) * W..].fill(edge);
    bitmap
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gain_export_matches_clean_preview_for_full_and_subsampled_maps() {
        use crate::{
            gain::{Metadata, Pair},
            settings::Mode,
        };
        let mut r = Renderer::new(32, 32).unwrap();
        r.controls.prefs.mode = Mode::Alternate;
        r.controls.prefs.clip = false;
        for side in [32, 16, 8] {
            let base = Image {
                width: 32,
                height: 32,
                has_alpha: false,
                pixels: Pixels::Rgba8(vec![255; 32 * 32 * 4]),
            };
            let map = Image {
                width: side,
                height: side,
                has_alpha: false,
                pixels: Pixels::Rgba8(
                    (0..side * side)
                        .flat_map(|i| [(33 * i) as u8, (11 * i) as u8, (77 * i) as u8, 255])
                        .collect(),
                ),
            };
            let meta = Metadata {
                params: [[0.; 4], [2.; 4], [1.; 4], [0.; 4], [0.; 4]],
                headroom: [0., 2.],
                apple: false,
                use_base: true,
                base_gamut: 0.,
                alternate_gamut: 0.,
                rec709: false,
                base_managed: false,
            };
            r.load(&Pair::combine(base, map, meta)).unwrap();
            let reference = full_canvas(&r, 1.);
            let exported = r.output_region(None, output::ExportFormat::Exr).unwrap();
            assert_eq!(exported.pixels.len(), 8 * reference.pixels.len());
            for (&channel, &bytes) in reference
                .pixels
                .as_flattened()
                .iter()
                .zip(exported.pixels.as_chunks::<2>().0)
            {
                assert_eq!(channel, u16::from_le_bytes(bytes), "gain side {side}");
            }
        }
    }

    #[test]
    fn resize_rebuilds_only_the_heatmap_surface() {
        use crate::renderer::tests::readback;
        let mut r = Renderer::new(16, 16).unwrap();
        r.load(&Image {
            width: 1,
            height: 1,
            has_alpha: false,
            pixels: Pixels::Rgba8(vec![255; 4]),
        })
        .unwrap();
        r.set_heatmap(true);
        let pixel = readback(&r).unwrap()[0];
        let (constant, view) = {
            let heat = r.heat.borrow();
            let heat = heat.as_ref().unwrap();
            (
                heat.constants.clone(),
                heat.surface.as_ref().unwrap().source.clone(),
            )
        };
        r.resize(32, 32).unwrap();
        assert!(r.heat.borrow().as_ref().unwrap().surface.is_none());
        assert_eq!(pixel, readback(&r).unwrap()[0]);
        let heat = r.heat.borrow();
        let heat = heat.as_ref().unwrap();
        assert_eq!(constant, heat.constants);
        assert_ne!(view, heat.surface.as_ref().unwrap().source);
    }

    #[test]
    fn source_labels_follow_fit_zoom_pan_and_all_gain_orientations() {
        let fit = Region::visible((800, 800), [1., 0.5, 0., 0.25], (400, 200), 1);
        assert_eq!(fit.source_pixel(0, 200), [0, 0]);
        assert_eq!(fit.source_pixel(799, 599), [399, 199]);
        let pan = Region::visible((800, 800), [4., 2., -2., -0.25], (400, 200), 1);
        assert_eq!(pan.source_pixel(0, 0), [200, 25]);
        assert_eq!(pan.source_pixel(799, 799), [299, 124]);
        let expected = [
            [1, 2],
            [6, 2],
            [6, 1],
            [1, 1],
            [2, 1],
            [2, 6],
            [1, 6],
            [1, 1],
        ];
        for (i, at) in expected.into_iter().enumerate() {
            let region = Region::visible((8, 4), [1., 1., 0., 0.], (8, 4), i as u16 + 1);
            assert_eq!(region.source_pixel(1, 2), at, "orientation {}", i + 1);
        }
    }

    #[test]
    fn probe_matches_release_at_fractional_display_scale() {
        // test-inspector.ps1, 1030 x 912 DIP window at 150%. The points
        // are relative to the canvas, before rounding to the fitted panel.
        let canvas = (995, 1098);
        let panel = (f64::from(995f32 / 1.5) * 1.5, 1098.);
        let points = [(453., 502.), (592., 720.), (471., 608.)];
        for (image, orientation, expected) in [
            ((640, 320), 1, [[291, 129], [380, 270], [303, 198]]),
            ((320, 640), 6, [[292, 186], [419, 105], [354, 175]]),
        ] {
            let layout = super::super::fit_rect(canvas, panel, image);
            let region = Region::visible(canvas, layout, image, orientation);
            let frame = Frame {
                pixels: vec![[0; 4]; (region.size.0 * region.size.1) as usize],
                region,
                white: 1.,
            };
            let snapshot = frame.measure(Default::default(), || false).unwrap();
            let sample = |(x, y): (f64, f64)| {
                snapshot
                    .sample_at((x / 1.5, y / 1.5), (1.5, 1.5))
                    .map(|(xy, _, _)| xy)
            };
            for (point, xy) in points.into_iter().zip(expected) {
                assert_eq!(sample(point), Some(xy), "orientation {orientation}");
            }
            assert_eq!(sample((66., 77.)), None);
        }
    }

    #[test]
    fn bands_cover_only_visible_rows_without_skipping_the_last_one() {
        let canvas = (7680, 4320);
        let region = Region::visible(canvas, [1., 0.25, 0., 0.375], canvas, 1);
        assert_eq!(region.origin, (0, 1620));
        for picture in [region, Region::visible(canvas, [1., 1., 0., 0.], canvas, 1)] {
            let mut rows = 0;
            while rows < picture.size.1 {
                let band = picture.rows(rows, BAND_PIXELS).unwrap();
                assert_eq!(band.origin.1, picture.origin.1 + rows);
                assert!(band.size.0 * band.size.1 <= BAND_PIXELS);
                rows += band.size.1;
            }
            assert_eq!(rows, picture.size.1);
            assert!(picture.rows(rows, BAND_PIXELS).is_err());
        }
        let empty = Region::visible(canvas, [1., 0.00001, 0., 0.5], canvas, 1);
        assert_eq!(empty.rows(0, BAND_PIXELS).unwrap().size, (0, 0));
    }

    fn finish(r: &Renderer, pending: Pending) -> Frame {
        let start = std::time::Instant::now();
        loop {
            if let Some(frame) = r.poll_analysis(&pending).unwrap() {
                return frame;
            }
            assert!(start.elapsed().as_secs() < 5);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    // Render the same image area as PreviewReference.cs.txt. Keep both FP16
    // captures for independent analysis, including rows crossing a C# strip.
    #[cfg(feature = "reference-tests")]
    #[test]
    #[ignore = "run compare.ps1 -Integration to generate the reference cases"]
    fn capture_reference_cases() {
        use crate::settings::Mode;
        use std::{env, fs, io::Write, path::PathBuf};
        let root = PathBuf::from(env::var_os("HDR_VIEWER_REFERENCE_DIR").unwrap());
        let input = PathBuf::from(env::var_os("HDR_VIEWER_INTEGRATION").unwrap());
        let cases = fs::read_to_string(root.join("frames.tsv")).unwrap();
        let mut r = Renderer::new(1, 1).unwrap();
        r.controls.display = crate::display::Display {
            hdr: true,
            edid_peak: false,
            white: 1.,
            peak: 50.,
            sustained: 12.5,
        };
        assert!(!cases.is_empty());
        let mut probes =
            std::io::BufWriter::new(fs::File::create_new(root.join("probes.csv")).unwrap());
        writeln!(
            probes,
            "Frame,X,Y,ImageX,ImageY,FullNits,ProbeNits,MaxChannelError"
        )
        .unwrap();
        let mut last = "";
        for (index, line) in cases.lines().enumerate() {
            let fields: Vec<_> = line.split('\t').collect();
            let [name, width, height, canvas, mode] = fields[..] else {
                panic!("Bad reference case {line}");
            };
            let width: u32 = width.parse().unwrap();
            let height: u32 = height.parse().unwrap();
            r.resize(canvas.parse().unwrap(), height).unwrap();
            r.controls.prefs.mode = match mode {
                "S" => Mode::Sdr,
                "H" => Mode::Alternate,
                "A" | "C" => Mode::Adaptive,
                "G" => Mode::Gain,
                _ => panic!("Unknown mode {mode}"),
            };
            r.split = (mode == "C").then_some(0.31);
            if name != last {
                let base = if name.starts_with("generated/") {
                    &root
                } else {
                    &input
                };
                r.load(&crate::decode::load(&base.join(name)).unwrap())
                    .unwrap();
                if name.starts_with("generated/photo.") {
                    let details = r.source_texture().unwrap().gain_parameters();
                    fs::write(root.join("rust-gain.txt"), details).unwrap();
                }
                last = name;
            }
            if mode == "G" {
                assert!(r.source_texture().unwrap().has_gain(), "{name}");
            }
            let out = fs::File::create_new(root.join(format!("{index}.rust.rgba16f"))).unwrap();
            let mut writer = std::io::BufWriter::new(out);
            // A full-resolution camera frame can span several GPU readbacks.
            // Keep probe coordinates relative to the entire visible region.
            let mut first = 0;
            let mut checked = 0;
            while first < height {
                let frame = finish(
                    &r,
                    r.capture_rows(1., None, mode == "C", first, BAND_PIXELS)
                        .unwrap(),
                );
                let whole = frame.region.whole();
                assert_eq!(whole.size, (width, height), "{line}");
                assert_eq!(
                    frame.region.origin,
                    (whole.origin.0, whole.origin.1 + first)
                );
                let end = first + frame.region.size.1;
                assert!(first < end && end <= height, "{line}");
                for (col, row) in [
                    (0, 0),
                    (width / 3, height / 4),
                    (width / 2, height / 2),
                    (width - 1, height - 1),
                ] {
                    if !(first..end).contains(&row) {
                        continue;
                    }
                    checked += 1;
                    let x = col + whole.origin.0;
                    let y = row + whole.origin.1;
                    let (expected, rgb, nits) = frame.sample((x, y)).unwrap();
                    let (source, actual, value) = probe(&r, 1., x, y).unwrap();
                    assert_eq!(expected, source, "{line}");
                    // A translated viewport can change the last interpolated
                    // FP16 bit. Bound that difference in linear scRGB.
                    for (a, b) in rgb.into_iter().zip(actual) {
                        assert!(
                            (a - b).abs() <= a.abs().max(1.) / 1024.,
                            "{line} at ({x},{y}): {a} vs {b}"
                        );
                    }
                    let error = (0..3)
                        .map(|i| (rgb[i] - actual[i]).abs())
                        .fold(0f32, f32::max);
                    writeln!(
                        probes,
                        "{index},{x},{y},{},{},{nits},{value},{error}",
                        source[0], source[1]
                    )
                    .unwrap();
                }
                for value in frame.pixels.as_flattened() {
                    writer.write_all(&value.to_le_bytes()).unwrap();
                }
                first = end;
            }
            assert_eq!(checked, 4, "{line}");
            writer.flush().unwrap();
        }
        probes.flush().unwrap();
    }

    fn full_canvas(r: &Renderer, zoom: f32) -> Frame {
        let buffer = r.scene_buffer(r.size, false).unwrap();
        let staging = r.scene_buffer(r.size, true).unwrap();
        unsafe {
            let target =
                created(|out| r.device.CreateRenderTargetView(&buffer, None, Some(out))).unwrap();
            r.context.ClearRenderTargetView(&target, &[0.; 4]);
            r.draw_scene(zoom, &target, true).unwrap();
            r.context.CopyResource(&staging, &buffer);
            r.context.Flush();
        }
        finish(
            r,
            Pending {
                staging: Arc::new(staging),
                region: Region::visible(r.size, [1., 1., 0., 0.], r.size, 1),
                white: r.controls.display.white,
            },
        )
    }

    fn probe(r: &Renderer, zoom: f32, x: u32, y: u32) -> Option<Sample> {
        let point = ((x as f64 + 0.5) / 1.5, (y as f64 + 0.5) / 1.5);
        let request = r.capture_pixel(zoom, point, (1.5, 1.5)).unwrap()?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { request.staging.GetDesc(&mut desc) };
        assert_eq!((desc.Width, desc.Height), (1, 1));
        finish(r, request).pixel()
    }

    #[test]
    fn manual_zoom_keeps_the_panned_source_at_the_center_across_panel_resizes() {
        let mut r = Renderer::new(960, 600).unwrap();
        r.controls.prefs.mode = crate::settings::Mode::Alternate;
        r.controls.display = crate::display::Display {
            hdr: true,
            edid_peak: false,
            white: 1.,
            peak: 50.,
            sustained: 50.,
        };
        let mut pixels = vec![[1.; 4]; 2000 * 1000];
        pixels[560 * 2000 + 900] = [40., 40., 40., 1.];
        r.load(&Image {
            width: 2000,
            height: 1000,
            has_alpha: true,
            pixels: Pixels::ScRgb(pixels),
        })
        .unwrap();
        r.pan_by(100. / 960., -60. / 600.);
        // A docked inspector occupies 352 DIPs. Then change both viewport
        // dimensions and the scale factor before returning to the first size.
        for (w, h, dpi) in [
            (640., 400., 1.5),
            (992., 400., 1.5),
            (800., 544., 1.25),
            (640., 400., 1.5),
        ] {
            r.set_panel((w, h), dpi, dpi).unwrap();
            let zoom = 1. / r.scales().unwrap().0;
            let (x, y) = (r.size.0 / 2, r.size.1 / 2);
            let (coords, _, nits) = probe(&r, zoom, x, y).unwrap();
            assert_eq!(coords, [900, 560], "{w} x {h} at {dpi}");
            assert!((nits - 3200.).abs() < 2., "{nits}");
        }
    }

    #[test]
    fn single_texel_at_3200_nits_survives_pan_heatmap_and_delayed_readback() {
        use crate::settings::Mode;
        let mut r = Renderer::new(1600, 1200).unwrap();
        r.controls.prefs.mode = Mode::Alternate;
        r.controls.display = crate::display::Display {
            hdr: true,
            edid_peak: false,
            white: 1.,
            peak: 50.,
            sustained: 50.,
        };
        let mut values = vec![0x3c00; 1600 * 1200 * 4];
        let offset = (823 * 1600 + 1117) * 4;
        values[offset..offset + 3].fill(0x5100); // 40.0 scRGB
        r.load(&Image {
            width: 1600,
            height: 1200,
            has_alpha: true,
            pixels: Pixels::Half(values, 0.),
        })
        .unwrap();
        assert!(r.capture_pixel(1., (-1., 1.), (1., 1.)).unwrap().is_none());
        assert!(r.probe.borrow().is_none());
        let bright = r
            .capture_pixel(1., (1117.5, 823.5), (1., 1.))
            .unwrap()
            .unwrap();
        let adjacent = r
            .capture_pixel(1., (1118.5, 823.5), (1., 1.))
            .unwrap()
            .unwrap();
        assert!(!Arc::ptr_eq(&bright.staging, &adjacent.staging));
        let expected = ([1117, 823], [40.; 3], 3200.);
        assert_eq!(
            finish(&r, adjacent).pixel().unwrap(),
            ([1118, 823], [1.; 3], 80.)
        );
        assert_eq!(finish(&r, bright).pixel().unwrap(), expected);
        let staging = r.probe.borrow().as_ref().unwrap().staging.as_raw();
        r.resize(1200, 900).unwrap();
        r.set_pan((48. / 1200., 75. / 900.));
        r.set_heatmap(true);
        let zoom = 1. / r.scales().unwrap().0;
        assert_eq!(probe(&r, zoom, 965, 748), Some(expected));
        assert_eq!(r.probe.borrow().as_ref().unwrap().staging.as_raw(), staging);
        let snapshot = finish(&r, r.capture(zoom, None).unwrap())
            .measure(Default::default(), || false)
            .unwrap();
        assert_eq!(snapshot.peak, 3200.);
        assert_eq!(snapshot.sample_at((965.5, 748.5), (1., 1.)), Some(expected));
    }

    #[test]
    fn band_measurements_preserve_histogram_gamut_and_the_final_row() {
        let mut r = Renderer::new(512, 257).unwrap();
        r.controls.prefs.mode = crate::settings::Mode::Alternate;
        let mut values = vec![0x3c00; 512 * 257 * 4];
        values[512 * 256 * 4..512 * 256 * 4 + 3].fill(0x5100);
        r.load(&Image {
            width: 512,
            height: 257,
            has_alpha: true,
            pixels: Pixels::Half(values, 0.),
        })
        .unwrap();
        let layers = gamut::Layers::default();
        let full = finish(&r, r.capture(1., None).unwrap())
            .measure(layers, || false)
            .unwrap();
        assert_eq!(full.peak, 3200.);
        for density in [false, true] {
            let mut partial = None;
            for offset in (0..257).step_by(64) {
                let frame = finish(
                    &r,
                    r.capture_rows(1., None, false, offset, 512 * 64).unwrap(),
                );
                assert_eq!(frame.region.origin, (0, offset));
                let result = frame
                    .advance(partial.take(), layers, density, || false)
                    .unwrap();
                match result {
                    Measurement::More(totals) => {
                        assert!(offset < 256);
                        assert_eq!(totals.rows, offset + 64);
                        partial = Some(totals);
                    }
                    Measurement::Complete(s) => {
                        assert!(!density && offset == 256);
                        assert_eq!(
                            (s.count, s.mean, s.peak),
                            (full.count, full.mean, full.peak)
                        );
                        assert_eq!(s.channels, full.channels);
                        assert!(s.histogram == full.histogram);
                        assert!(s.gamut == full.gamut);
                        assert!(!s.has_samples());
                        assert!(s.sample_at((0.5, 256.5), (1., 1.)).is_none());
                    }
                    Measurement::Density(d) => {
                        assert!(density && offset == 256);
                        assert!(d.draw(layers) == full.gamut);
                    }
                }
            }
        }
        let f = finish(&r, r.capture_rows(1., None, false, 0, 512 * 64).unwrap());
        assert!(f.advance(None, layers, false, || true).is_none());
    }

    #[test]
    #[ignore = "allocates an 8K offscreen swap chain"]
    fn full_8k_analysis_uses_bounded_copies_and_supports_independent_sampling() {
        let mut r = Renderer::new(7680, 4320).unwrap();
        r.controls.prefs.mode = crate::settings::Mode::Alternate;
        r.load(&Image {
            width: 16,
            height: 9,
            has_alpha: true,
            pixels: Pixels::Half(vec![0x3c00; 16 * 9 * 4], 0.),
        })
        .unwrap();
        let mut next = r.capture(1., None).unwrap();
        let mut partial = None;
        let mut bands = 0;
        loop {
            let f = finish(&r, next);
            assert!(f.pixels.len() <= BAND_PIXELS as usize);
            bands += 1;
            match f
                .advance(partial.take(), Default::default(), false, || false)
                .unwrap()
            {
                Measurement::More(t) => {
                    next = r.capture_next(1., None, &t).unwrap();
                    partial = Some(t);
                }
                Measurement::Complete(s) => {
                    assert_eq!(s.count, 7680 * 4320);
                    assert!(!s.has_samples());
                    assert!((s.mean - 80.).abs() < 0.1 && (s.peak - 80.).abs() < 0.1);
                    eprintln!(
                        "8K analysis: {bands} bands, {} pixels, {:.3} nits, peak {:.3}",
                        s.count, s.mean, s.peak
                    );
                    break;
                }
                _ => unreachable!(),
            }
        }
        assert_eq!(bands, 8);
        let (source, _, nits) = probe(&r, 1., 7679, 4319).unwrap();
        assert_eq!(source, [15, 8]);
        assert!((nits - 80.).abs() < 0.1);
    }

    #[test]
    fn compact_capture_matches_full_canvas_and_preserves_coordinates() {
        let mut r = Renderer::new(1430, 1109).unwrap();
        r.split = Some(0.415);
        for (width, height, zoom) in [
            (20003, 1408, 1.),
            (127, 20003, 0.75),
            (137, 216, 1.25),
            (312, 149, 2.0),
        ] {
            let mut pixels = Vec::with_capacity((width * height * 4) as usize);
            for y in 0..height {
                for x in 0..width {
                    let v = 0x3c00 + (((x / 17 + y / 19) % 5) as u16 * 0x400);
                    pixels.extend_from_slice(&[v, 0x3800, 0x4000, 0x3c00]);
                }
            }
            r.load(&Image {
                width,
                height,
                has_alpha: true,
                pixels: Pixels::Half(pixels, 0.),
            })
            .unwrap();
            let reference = full_canvas(&r, zoom);
            let pending = r.capture_rows(zoom, None, true, 0, BAND_PIXELS).unwrap();
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            unsafe { pending.staging.GetDesc(&mut desc) };
            let compact = finish(&r, pending);
            let (x, y) = compact.region.origin;
            let (w, h) = compact.region.size;
            assert_eq!((desc.Width, desc.Height), (w, h));
            assert_eq!(compact.pixels.len(), (w * h) as usize);
            if width == 20003 {
                assert_eq!((w, h), (1430, 101));
            }
            eprintln!(
                "analysis {width}x{height} at {zoom}: {} -> {} bytes",
                reference.pixels.len() * 8,
                compact.pixels.len() * 8
            );
            for (i, row) in compact.rows().enumerate() {
                let offset = (i + y as usize) * r.size.0 as usize + x as usize;
                for (col, &pixel) in row.iter().enumerate() {
                    assert_eq!(
                        pixel,
                        reference.pixels[offset + col],
                        "source {width} pixel {col},{i}"
                    );
                }
            }
            let snap = compact.measure(Default::default(), || false).unwrap();
            assert_eq!(snap.count, w * h);
            for (cx, cy) in [(x, y), (x + w - 1, y + h - 1)] {
                let u = (f64::from(cx) + 0.5) / f64::from(r.size.0);
                let v = (f64::from(cy) + 0.5) / f64::from(r.size.1);
                let (source, rgb, _) = snap.sample(u, v).unwrap();
                let live = probe(&r, zoom, cx, cy).unwrap();
                assert_eq!(live.0, source);
                assert_eq!(live.1, rgb, "Probe {width} at {cx},{cy}");
                assert!(source[0] < width && source[1] < height);
                let [red, green, blue, _] = reference.pixels[(cy * r.size.0 + cx) as usize];
                assert_eq!(rgb, [red, green, blue].map(samples::half));
                if width == 20003 {
                    assert_eq!(source[0], if cx == x { 6 } else { 19996 });
                }
            }
            let corner = snap.sample(0., 0.);
            assert_eq!(corner.is_some(), (x, y) == (0, 0));
            assert_eq!(probe(&r, zoom, 0, 0), corner);
            assert!(probe(&r, zoom, r.size.0, r.size.1).is_none());
        }
    }

    #[test]
    fn analysis_pool_reuses_capacity_and_preserves_in_flight_rows() {
        let mut r = Renderer::new(40, 24).unwrap();
        let image = Image {
            width: 40,
            height: 24,
            has_alpha: false,
            pixels: Pixels::Rgba8(
                (0..24)
                    .flat_map(|y| [y * 9, 0, 0, 255].repeat(40))
                    .collect(),
            ),
        };
        r.load(&image).unwrap();
        let reference = full_canvas(&r, 1.);
        let capture = |first| r.capture_rows(1., None, false, first, 40 * 14).unwrap();
        let upper = capture(0);
        let lower = capture(14);
        assert!(!Arc::ptr_eq(&upper.staging, &lower.staging));
        let staging = lower.staging.as_ref().clone();
        assert_eq!(finish(&r, lower).pixels, reference.pixels[40 * 14..]);
        assert_eq!(finish(&r, upper).pixels, reference.pixels[..40 * 14]);
        let last = capture(23);
        assert_eq!(&staging, last.staging.as_ref());
        r.release_analysis();
        assert!(r.analysis_target.borrow().is_none());
        assert_eq!(finish(&r, last).pixels, reference.pixels[40 * 23..]);
    }

    #[test]
    fn heatmap_capture_requires_matching_clean_frame() {
        let mut r = Renderer::new(56, 32).unwrap();
        r.load(&Image {
            width: 4,
            height: 4,
            has_alpha: false,
            pixels: Pixels::Rgba8([127, 255, 64, 255].repeat(16)),
        })
        .unwrap();
        r.set_heatmap(true);
        r.render_frame(1.).unwrap();
        let captured = finish(&r, r.capture(1., None).unwrap());
        assert!(
            r.analysis_target
                .borrow()
                .as_ref()
                .unwrap()
                .render
                .is_none()
        );
        assert_eq!(captured.region.origin, (12, 0));
        let clean = full_canvas(&r, 1.);
        for (i, row) in captured.rows().enumerate() {
            assert_eq!(row, &clean.pixels[i * 56 + 12..i * 56 + 44]);
        }
        r.controls.display.white = 2.;
        let refreshed = finish(&r, r.capture(1., None).unwrap());
        assert!(
            r.analysis_target
                .borrow()
                .as_ref()
                .unwrap()
                .render
                .is_some()
        );
        assert_ne!(captured.pixels[0], refreshed.pixels[0]);
    }

    #[test]
    fn parallel_measurement_matches_serial_scan_and_retains_probe_data() {
        let size = (513, 512);
        let palette = [
            [0x3c00, 0x3c00, 0x3c00, 0x3c00],
            [0, 0, 0, 0x3c00],
            [0x7e00, 0x3c00, 0, 0x3c00],
            [0x3c00, 0, 0xad00, 0x3c00],
            [0xbc00, 0x3c00, 0, 0x3c00],
            [0x0800, 0x0800, 0x0800, 0x3c00],
        ];
        let frame = Frame {
            pixels: palette
                .into_iter()
                .cycle()
                .take((size.0 * size.1) as usize)
                .collect(),
            region: Region::visible(size, [1., 1., 0., 0.], size, 1),
            white: 2.,
        };
        let mut serial = Accumulator::new(2., false);
        serial.scan(&frame.pixels, &|| false).unwrap();
        let stats = serial.stats.unwrap();
        let measured = frame.measure(Default::default(), || false).unwrap();
        assert_eq!(measured.count, stats.count);
        assert_eq!(measured.peak, stats.peak);
        assert!((measured.mean - stats.sum / f64::from(stats.count)).abs() < 1e-9);
        assert_eq!(*measured.channels, stats.channels);
        assert!(stats.bins[32768..].iter().all(|&bin| bin == 0));
        assert_eq!(stats.bins[0x4000], 128);
        assert_eq!(Statistics::bins(1.)[0x3c00], 128);
        let mut redraw = measured.clone();
        for filter in 0..4 {
            let layers = gamut::Layers {
                filter,
                light: true,
                ..Default::default()
            };
            redraw.set_layers(layers);
            assert_eq!(
                redraw.distribution.counts(filter),
                serial.distribution.counts(filter)
            );
            assert!(redraw.gamut == serial.distribution.draw(layers));
        }
        assert!(Arc::ptr_eq(&measured.frame, &redraw.frame));
        assert!(Arc::ptr_eq(&measured.distribution, &redraw.distribution));
        assert_ne!(measured.layers(), redraw.layers());
    }

    #[test]
    fn rgb_histogram_keeps_separate_channels_and_weighted_nits() {
        // scRGB primaries at the SDR white point, +1 EV and +2 EV.
        let frame = Frame {
            pixels: vec![
                [0x4000, 0, 0, 0x3c00],
                [0, 0x4400, 0, 0x3c00],
                [0, 0, 0x4800, 0x3c00],
            ],
            region: Region::visible((3, 1), [1., 1., 0., 0.], (3, 1), 1),
            white: 2.,
        };
        let result = frame.measure(Default::default(), || false).unwrap();
        for (channel, bin) in result.channels.iter().zip([128, 149, 170]) {
            assert_eq!(channel.iter().sum::<u32>(), 3);
            assert_eq!((channel[0], channel[bin]), (2, 1));
        }
        let green = 320. * 0.7152;
        let mean = (160. * 0.2126 + green + 640. * 0.0722) / 3.;
        assert!((f64::from(result.peak) - green).abs() < 0.0001);
        assert!((result.mean - mean).abs() < 0.0001);
    }

    #[test]
    fn probe_and_histograms_only_include_image_pixels() {
        let frame = Frame {
            pixels: vec![[0x4000; 4], [0; 4]],
            region: Region::visible((4, 1), [0.5, 1., 0.25, 0.], (2, 1), 1),
            white: 2.,
        };
        let mut result = frame.measure(Default::default(), || false).unwrap();
        assert_eq!(result.count, 2);
        assert_eq!(result.white_nits(), 160.);
        for channel in result.channels.iter() {
            assert_eq!((channel[0], channel[128]), (1, 1));
        }
        let before = result.histogram.clone();
        result.set_layers(gamut::Layers {
            light: true,
            ..Default::default()
        });
        assert_ne!(before, result.histogram);
        assert!(result.histogram != empty_histogram(true));
        assert_eq!(result.distribution.counts(0).physical, 1);
        assert_eq!(result.mean, 80.);
        assert_eq!(result.peak, 160.);
        assert!(result.sample(0.0, 0.5).is_none());
        assert!(result.sample(1.0, 0.5).is_none());
        assert_eq!(result.sample(0.3, 0.5).unwrap().2, 160.);
        assert_eq!(result.sample(0.6, 0.5).unwrap().2, 0.);
        assert_eq!(&result.histogram[..2], b"BM");
        assert_eq!(&result.gamut[..2], b"BM");
    }

    #[test]
    fn split_analysis_matches_unsplit_adaptive_while_probe_reflects_split() {
        let mut r = Renderer::new(16, 8).unwrap();
        r.controls.display = crate::display::Display {
            hdr: true,
            edid_peak: false,
            white: 2.,
            peak: 8.,
            sustained: 3.,
        };
        r.controls.prefs.mode = crate::settings::Mode::Sdr;
        r.load(&Image {
            width: 2,
            height: 1,
            has_alpha: true,
            pixels: Pixels::Half([0x4c00, 0x4c00, 0x4c00, 0x3c00].repeat(2), 0.),
        })
        .unwrap();
        r.controls.prefs.mode = crate::settings::Mode::Adaptive;
        let baseline = finish(&r, r.capture(1., None).unwrap())
            .measure(Default::default(), || false)
            .unwrap();
        r.controls.prefs.mode = crate::settings::Mode::Sdr;
        r.split = Some(0.5);
        let with_split = finish(&r, r.capture(1., None).unwrap())
            .measure(Default::default(), || false)
            .unwrap();
        assert_eq!(with_split.count, baseline.count);
        assert_eq!(with_split.mean, baseline.mean);
        assert_eq!(with_split.peak, baseline.peak);
        assert_eq!(with_split.channels, baseline.channels);
        assert_eq!(
            with_split.distribution.counts(0),
            baseline.distribution.counts(0)
        );
        // Live pixel probe still samples SDR left of split and Adaptive HDR right of split.
        let left = probe(&r, 1., 2, 4).unwrap();
        let right = probe(&r, 1., 13, 4).unwrap();
        assert!((left.2 - 160.).abs() < 1., "left={left:?}");
        assert!((right.2 - 640.).abs() < 1., "right={right:?}");
    }

    #[test]
    fn non_finite_fp16_pixels_are_skipped_from_stats_histogram_and_gamut() {
        let frame = Frame {
            pixels: vec![
                [0x3c00, 0x3c00, 0x3c00, 0x3c00], // 80 nits
                [0x7e00, 0x3c00, 0x3c00, 0x3c00], // NaN R
                [0x3c00, 0x7c00, 0x3c00, 0x3c00], // +Inf G
                [0x3c00, 0x3c00, 0xfc00, 0x3c00], // -Inf B
            ],
            region: Region::visible((4, 1), [1., 1., 0., 0.], (4, 1), 1),
            white: 1.,
        };
        let snap = frame.measure(Default::default(), || false).unwrap();
        assert_eq!(snap.count, 1);
        assert!((snap.mean - 80.).abs() < 0.001);
        assert!((snap.peak - 80.).abs() < 0.001);
        for channel in snap.channels.iter() {
            assert_eq!(channel[0], 0);
            assert_eq!(channel.iter().sum::<u32>(), 1);
        }
        assert_eq!(snap.distribution.counts(0).physical, 1);
        assert_eq!(snap.distribution.counts(0).invalid, 0);
    }

    #[test]
    fn histogram_draws_first_column_for_bin_zero() {
        let mut channels = [[0u32; 256]; 3];
        channels[0][0] = 10;
        let bmp = histogram_plot(&channels, false);
        let empty = empty_histogram(false);
        // Column 0 near the top of the bin-0 spike must differ from empty background.
        let col0_differs = (0..240).any(|y| {
            let off = thumbnail::HEADER + y * 512 * 4;
            bmp[off..off + 3] != empty[off..off + 3]
        });
        assert!(col0_differs, "histogram column 0 was skipped");
    }
}
