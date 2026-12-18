//! Use the same clean, display-mapped scRGB pass for the heatmap and
//! measurements. Ordinary viewing never allocates analysis render targets.
pub mod gamut;
use super::*;
use std::sync::Arc;
use windows::Win32::Foundation::E_OUTOFMEMORY;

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

pub(super) struct Heatmap {
    target: ID3D11RenderTargetView,
    source: ID3D11ShaderResourceView,
    shader: ID3D11PixelShader,
    constants: ID3D11Buffer,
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

    fn target_size(self) -> WinResult<(u32, u32)> {
        // Bound the temporary full-canvas GPU target at 256 MiB (8K UHD)
        // and each compact staging / CPU snapshot at 128 MiB.
        let (w, h) = self.size;
        if u64::from(self.canvas.0) * u64::from(self.canvas.1) > 32 * 1024 * 1024
            || u64::from(w) * u64::from(h) > 16 * 1024 * 1024
        {
            return Err(E_OUTOFMEMORY.into());
        }
        // A subpixel image may cover no pixel centres. D3D11 still needs
        // nonzero dimensions, while the snapshot keeps an empty sample set.
        if w == 0 || h == 0 {
            return Ok((1, 1));
        }
        Ok(self.size)
    }
}

pub struct Pending {
    staging: ID3D11Texture2D,
    region: Region,
    white: f32,
}

pub struct Frame {
    pixels: Vec<[u16; 4]>,
    region: Region,
    white: f32,
}

impl Renderer {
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
                let buffer = self.scene_buffer(self.size, false)?;
                let desc = D3D11_BUFFER_DESC {
                    ByteWidth: 9 * 16,
                    BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                    ..Default::default()
                };
                *cache = Some(Heatmap {
                    target: created(|out| {
                        self.device.CreateRenderTargetView(&buffer, None, Some(out))
                    })?,
                    source: created(|out| {
                        self.device
                            .CreateShaderResourceView(&buffer, None, Some(out))
                    })?,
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
            let heat = cache.as_ref().unwrap();
            self.draw_scene(zoom, &heat.target, true);
            let mut params = [[0f32; 4]; 9];
            params[0] = self.layout(self.texture.as_ref().unwrap(), zoom);
            for (row, (lower, rgb)) in params[1..].iter_mut().zip(BANDS) {
                row[..3].copy_from_slice(
                    &rgb.map(|v| samples::srgb(v as f32 / 255.) * self.controls.display.white),
                );
                row[3] = lower as f32;
            }
            let c = &self.context;
            c.UpdateSubresource(&heat.constants, 0, None, params.as_ptr().cast(), 0, 0);
            c.PSSetShader(&heat.shader, None);
            c.PSSetConstantBuffers(1, Some(&[Some(heat.constants.clone())]));
            c.OMSetRenderTargets(Some(&[Some(output)]), None);
            c.PSSetShaderResources(0, Some(&[Some(heat.source.clone())]));
            c.Draw(3, 0);
            c.PSSetShaderResources(0, Some(&[None]));
            c.PSSetConstantBuffers(1, Some(&[None]));
            c.OMSetRenderTargets(None, None);
        }
        Ok(())
    }

    pub fn capture(
        &self,
        zoom: f32,
        comparison: Option<crate::settings::Mode>,
    ) -> WinResult<Pending> {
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
        let size = region.target_size()?;
        // Moving the viewport can change GPU interpolation at FP16 precision.
        // Render in the original coordinate system and crop only the copy.
        let buffer = self.scene_buffer(self.size, false)?;
        let staging = self.scene_buffer(size, true)?;
        unsafe {
            let target =
                created(|out| self.device.CreateRenderTargetView(&buffer, None, Some(out)))?;
            self.context.ClearRenderTargetView(&target, &[0.; 4]);
            if let Some(mode) = comparison {
                // Isolate the pair from split, heatmap and preview gamut clipping.
                let mut controls = self.controls;
                controls.prefs.mode = mode;
                controls.prefs.clip = false;
                self.render_to(
                    &target,
                    texture,
                    Scene {
                        size: self.size,
                        layout,
                        controls,
                        split: None,
                        clean: true,
                        export: None,
                    },
                );
            } else {
                self.draw_scene(zoom, &target, true);
            }
            let (left, top) = region.origin;
            let (w, h) = region.size;
            if w > 0 && h > 0 {
                let rect = D3D11_BOX {
                    left,
                    top,
                    front: 0,
                    right: left + w,
                    bottom: top + h,
                    back: 1,
                };
                self.context
                    .CopySubresourceRegion(&staging, 0, 0, 0, 0, &buffer, 0, Some(&rect));
            }
            self.context.Flush();
        }
        Ok(Pending {
            staging,
            region,
            white: self.controls.display.white,
        })
    }

    pub fn poll_analysis(&self, request: &Pending) -> WinResult<Option<Frame>> {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            match self.context.Map(
                &request.staging,
                0,
                D3D11_MAP_READ,
                D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32,
                Some(&mut mapped),
            ) {
                Err(e) if e.code() == DXGI_ERROR_WAS_STILL_DRAWING => return Ok(None),
                result => result?,
            }
            let (w, h) = request.region.size;
            let mut pixels = Vec::new();
            if pixels.try_reserve_exact((w * h) as usize).is_err() {
                self.context.Unmap(&request.staging, 0);
                return Err(E_OUTOFMEMORY.into());
            }
            // RGBA16F staging rows may have padding. The copy owns its data
            // before the mapped resource is released back to the UI context.
            for y in 0..h as usize {
                let row = mapped.pData.cast::<u8>().add(y * mapped.RowPitch as usize);
                pixels.extend_from_slice(std::slice::from_raw_parts(
                    row.cast::<[u16; 4]>(),
                    w as usize,
                ));
            }
            self.context.Unmap(&request.staging, 0);
            Ok(Some(Frame {
                pixels,
                region: request.region,
                white: request.white,
            }))
        }
    }
}

pub struct Snapshot {
    pub peak: f32,
    pub mean: f64,
    pub count: u32,
    pub histogram: Arc<[u8]>,
    pub luminance: Arc<[u8]>,
    channels: Box<[[u32; 256]; 3]>,
    luma: [u32; 64],
    pub gamut: Arc<[u8]>,
    pub distribution: gamut::Distribution,
    layers: gamut::Layers,
    frame: Frame,
}

fn nits([r, g, b]: [f32; 3]) -> f32 {
    ((0.2126 * r + 0.7152 * g + 0.0722 * b) * 80.).max(0.)
}

impl Frame {
    fn rows(&self) -> impl Iterator<Item = &[[u16; 4]]> {
        self.pixels.chunks_exact(self.region.size.0.max(1) as usize)
    }

    pub fn distribution(self, cancelled: impl Fn() -> bool) -> Option<gamut::Distribution> {
        let mut d = gamut::Distribution::new();
        let lut = samples::half_table();
        for row in self.rows() {
            if cancelled() {
                return None;
            }
            for &[r, g, b, _] in row {
                let rgb = [r, g, b].map(|v| lut[v as usize]);
                d.add(rgb, nits(rgb));
            }
        }
        Some(d)
    }

    pub fn measure(self, layers: gamut::Layers, cancelled: impl Fn() -> bool) -> Option<Snapshot> {
        let mut mean = 0.;
        let mut peak = 0f32;
        let mut histogram = [0u32; 64];
        let mut channels = [[0u32; 256]; 3];
        let mut distribution = gamut::Distribution::new();
        let count = self.pixels.len() as u32;
        let lut = samples::half_table();
        let bins: Vec<_> = lut
            .iter()
            .map(|v| {
                let v = (v / self.white.max(0.01)).max(0.);
                let position = if v >= 1. {
                    0.5 + v.log2() / 12.
                } else if v <= 0.0031308 {
                    6.46 * v
                } else {
                    0.5 * (1.055 * v.powf(1. / 2.4) - 0.055)
                };
                (position * 256.) as u8
            })
            .collect();
        for row in self.rows() {
            if cancelled() {
                return None;
            }
            for &[r, g, b, _] in row {
                let rgb = [r, g, b].map(|v| lut[v as usize]);
                let value = nits(rgb);
                peak = peak.max(value);
                mean += value as f64;
                histogram[(((1. + value).log2() * (64. / 10001f32.log2())) as usize).min(63)] += 1;
                for (channel, v) in channels.iter_mut().zip([r, g, b]) {
                    channel[bins[v as usize] as usize] += 1;
                }
                distribution.add(rgb, value);
            }
        }
        Some(Snapshot {
            mean: mean / count.max(1) as f64,
            peak,
            count,
            histogram: histogram_plot(&channels, layers.light),
            luminance: luminance_plot(&histogram, layers.light),
            luma: histogram,
            channels: Box::new(channels),
            gamut: distribution.draw(layers),
            layers,
            distribution,
            frame: self,
        })
    }
}

impl Snapshot {
    pub fn white_nits(&self) -> f32 {
        self.frame.white * 80.
    }

    pub fn set_layers(&mut self, layers: gamut::Layers) {
        if layers.light != self.layers.light {
            self.histogram = histogram_plot(&self.channels, layers.light);
            self.luminance = luminance_plot(&self.luma, layers.light);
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

    pub fn sample_at(
        &self,
        point: (f64, f64),
        scale: (f32, f32),
    ) -> Option<([u32; 2], [f32; 3], f32)> {
        let Region { origin, size, .. } = self.frame.region;
        // The release receives pointer coordinates relative to the fitted
        // image panel. WinUI transforms points in float DIPs before the
        // app multiplies by composition scale and floors to a texel.
        let index = |p: f64, scale: f32, start: u32, len: u32| {
            let local = p as f32 - start as f32 / scale;
            let px = f64::from(local) * f64::from(scale);
            (0.0..f64::from(len)).contains(&px).then_some(px as u32)
        };
        let col = index(point.0, scale.0, origin.0, size.0)?;
        let row = index(point.1, scale.1, origin.1, size.1)?;
        let (x, y) = (col + origin.0, row + origin.1);
        let [r, g, b, _] = self.frame.pixels[(row * size.0 + col) as usize];
        let rgb = [r, g, b].map(samples::half);
        Some((self.frame.region.source_pixel(x, y), rgb, nits(rgb)))
    }
}

fn plot(w: usize, h: usize, pixels: impl IntoIterator<Item = [u8; 3]>) -> Arc<[u8]> {
    let mut bmp = thumbnail::header(w as u32, h as u32);
    for [r, g, b] in pixels {
        bmp.extend_from_slice(&[b, g, r, 255]);
    }
    bmp.into()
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
    let mut pixels = vec![[0; 3]; W * H];
    for (i, pixel) in pixels.iter_mut().enumerate() {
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
        *pixel = if grid {
            if light { [220, 223, 225] } else { [56, 59, 62] }
        } else {
            shade
        };
    }
    if maximum > 0. {
        for (values, color) in positions.iter().zip(CHANNELS) {
            for x in 1..W {
                let a = values[(x - 1) / 2];
                let b = values[(x / 2).min(255)];
                let c = values[x.div_ceil(2).min(255)];
                let (first, last) = if x % 2 == 0 {
                    ((a + b) * 0.5, b)
                } else {
                    (a, (a + c) * 0.5)
                };
                let lo = first.min(last);
                let hi = first.max(last);
                for y in (lo as usize).saturating_sub(1)..H {
                    let distance = (lo - y as f32).max(y as f32 - hi);
                    let alpha = (1.55 - distance).clamp(if y as f32 > hi { 0.08 } else { 0. }, 1.);
                    for (dest, src) in pixels[y * W + x].iter_mut().zip(color) {
                        *dest = (*dest as f32 * (1. - alpha) + src as f32 * alpha).round() as u8;
                    }
                }
            }
        }
    }
    let edge = if light { [85, 88, 90] } else { [182, 184, 187] };
    for row in pixels.as_chunks_mut::<W>().0 {
        row[W / 2 - 1..=W / 2].fill(edge);
    }
    pixels[(H - 2) * W..].fill(edge);
    plot(W, H, pixels)
}

fn luminance_plot(luma: &[u32; 64], light: bool) -> Arc<[u8]> {
    let norm = |v: u32| (1. + v as f32).ln();
    let peak = norm(*luma.iter().max().unwrap()).max(1.);
    plot(
        512,
        112,
        (0..512 * 112).map(|i| {
            let (x, y) = (i % 512, i / 512);
            match (
                (112 - y) as f32 <= norm(luma[x / 8]) * 110. / peak && x % 8 != 7,
                light,
            ) {
                (true, true) => [0, 105, 135],
                (true, false) => [99, 201, 247],
                (false, true) => [244, 246, 248],
                (false, false) => [33, 35, 38],
            }
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn analysis_limit_counts_only_the_visible_picture() {
        let canvas = (7680, 4320);
        let region = Region::visible(canvas, [1., 0.25, 0., 0.375], canvas, 1);
        assert_eq!(region.origin, (0, 1620));
        assert_eq!(region.target_size().unwrap(), (7680, 1080));
        assert!(
            Region::visible(canvas, [1., 1., 0., 0.], canvas, 1)
                .target_size()
                .is_err()
        );
        assert!(
            Region::visible((8192, 8192), [1., 0.1, 0., 0.45], (8192, 8192), 1)
                .target_size()
                .is_err()
        );
        let empty = Region::visible(canvas, [1., 0.00001, 0., 0.5], canvas, 1);
        assert_eq!(empty.target_size().unwrap(), (1, 1));
        assert_eq!(empty.size, (0, 0));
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
                last = name;
            }
            if mode == "G" {
                assert!(r.source_texture().unwrap().has_gain(), "{name}");
            }
            let frame = finish(&r, r.capture(1., None).unwrap());
            assert_eq!(frame.region.size, (width, height), "{line}");
            let out = fs::File::create_new(root.join(format!("{index}.rust.rgba16f"))).unwrap();
            let mut writer = std::io::BufWriter::new(out);
            for value in frame.pixels.as_flattened() {
                writer.write_all(&value.to_le_bytes()).unwrap();
            }
            writer.flush().unwrap();
        }
    }

    fn full_canvas(r: &Renderer, zoom: f32) -> Frame {
        let buffer = r.scene_buffer(r.size, false).unwrap();
        let staging = r.scene_buffer(r.size, true).unwrap();
        unsafe {
            let target =
                created(|out| r.device.CreateRenderTargetView(&buffer, None, Some(out))).unwrap();
            r.context.ClearRenderTargetView(&target, &[0.; 4]);
            r.draw_scene(zoom, &target, true);
            r.context.CopyResource(&staging, &buffer);
            r.context.Flush();
        }
        finish(
            r,
            Pending {
                staging,
                region: Region::visible(r.size, [1., 1., 0., 0.], r.size, 1),
                white: r.controls.display.white,
            },
        )
    }

    #[test]
    fn compact_capture_matches_full_canvas_and_preserves_coordinates() {
        let mut r = Renderer::new(1430, 1109).unwrap();
        r.split = Some(0.415);
        for (width, height, zoom) in [(20003, 1408, 1.), (127, 20003, 0.75), (137, 216, 1.25)] {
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
                pixels: Pixels::Half(pixels, 0.),
            })
            .unwrap();
            let reference = full_canvas(&r, zoom);
            let pending = r.capture(zoom, None).unwrap();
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
                assert!(source[0] < width && source[1] < height);
                let [red, green, blue, _] = reference.pixels[(cy * r.size.0 + cx) as usize];
                assert_eq!(rgb, [red, green, blue].map(samples::half));
                if width == 20003 {
                    assert_eq!(source[0], if cx == x { 6 } else { 19996 });
                }
            }
            assert!(snap.sample(0., 0.).is_none());
        }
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
        assert_eq!(&result.luminance[..2], b"BM");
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
}
