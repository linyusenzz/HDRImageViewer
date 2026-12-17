//! Use the same clean, display-mapped scRGB pass for the heatmap and
//! measurements. Ordinary viewing never allocates analysis render targets.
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

pub struct Pending {
    staging: ID3D11Texture2D,
    size: (u32, u32),
    layout: [f32; 4],
    white: f32,
}

pub struct Frame {
    pixels: Vec<[u16; 4]>,
    size: (u32, u32),
    layout: [f32; 4],
    white: f32,
}

impl Renderer {
    fn scene_buffer(&self, staging: bool) -> WinResult<ID3D11Texture2D> {
        let mut desc = D3D11_TEXTURE2D_DESC {
            Width: self.size.0,
            Height: self.size.1,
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
                let buffer = self.scene_buffer(false)?;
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

    pub fn capture(&self, zoom: f32) -> WinResult<Pending> {
        let texture = self.texture.as_ref().ok_or(E_POINTER)?;
        // Bound each allocation at 128 MiB. Larger desktops can still render.
        if self.size.0 as u64 * self.size.1 as u64 > 16 * 1024 * 1024 {
            return Err(E_OUTOFMEMORY.into());
        }
        let buffer = self.scene_buffer(false)?;
        let staging = self.scene_buffer(true)?;
        unsafe {
            let target =
                created(|out| self.device.CreateRenderTargetView(&buffer, None, Some(out)))?;
            self.context.ClearRenderTargetView(&target, &[0.; 4]);
            self.draw_scene(zoom, &target, true);
            self.context.CopyResource(&staging, &buffer);
            self.context.Flush();
        }
        Ok(Pending {
            staging,
            size: self.size,
            layout: self.layout(texture, zoom),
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
            let (w, h) = request.size;
            let mut pixels = Vec::with_capacity((w * h) as usize);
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
                size: request.size,
                layout: request.layout,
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
    pub gamut: Arc<[u8]>,
    pub physical: u32,
    frame: Frame,
}

fn nits([r, g, b]: [f32; 3]) -> f32 {
    ((0.2126 * r + 0.7152 * g + 0.0722 * b) * 80.).max(0.)
}

impl Frame {
    fn bounds(&self) -> [usize; 4] {
        let [w, h, x, y] = self.layout;
        let (width, height) = self.size;
        let edge = |v: f32, n: u32| (v * n as f32 - 0.5).ceil().clamp(0., n as f32) as usize;
        [
            edge(x, width),
            edge(y, height),
            edge(x + w, width),
            edge(y + h, height),
        ]
    }

    pub fn measure(self, cancelled: impl Fn() -> bool) -> Option<Snapshot> {
        let mut mean = 0.;
        let mut peak = 0f32;
        let mut histogram = [0u32; 64];
        let mut channels = [[0u32; 256]; 3];
        let mut density = vec![0u32; SIDE * SIDE];
        let mut physical = 0;
        let [left, top, right, bottom] = self.bounds();
        let count = ((right - left) * (bottom - top)) as u32;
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
        for y in top..bottom {
            if cancelled() {
                return None;
            }
            let start = y * self.size.0 as usize;
            for &[r, g, b, _] in &self.pixels[start + left..start + right] {
                let rgb = [r, g, b].map(|v| lut[v as usize]);
                let value = nits(rgb);
                peak = peak.max(value);
                mean += value as f64;
                histogram[(((1. + value).log2() * (64. / 10001f32.log2())) as usize).min(63)] += 1;
                for (channel, v) in channels.iter_mut().zip([r, g, b]) {
                    channel[bins[v as usize] as usize] += 1;
                }
                let [r, g, b] = rgb;
                let x = 0.4124564 * r + 0.3575761 * g + 0.1804375 * b;
                let z = 0.0193339 * r + 0.119192 * g + 0.9503041 * b;
                let total = x + value / 80. + z;
                if x >= 0. && z >= 0. && value > 0. && total > 0. {
                    let (ix, iy) = xy(x / total, value / 80. / total);
                    density[iy * SIDE + ix] += 1;
                    physical += 1;
                }
            }
        }
        Some(Snapshot {
            mean: mean / count.max(1) as f64,
            peak,
            count,
            physical,
            histogram: histogram_plot(histogram, channels),
            gamut: gamut_plot(&density),
            frame: self,
        })
    }
}

impl Snapshot {
    pub fn sample(&self, u: f64, v: f64) -> Option<([usize; 2], [f32; 3], f32)> {
        let [l, t, r, b] = self.frame.bounds();
        let (w, h) = self.frame.size;
        let x = (u * w as f64).floor() as usize;
        let y = (v * h as f64).floor() as usize;
        if u < 0. || v < 0. || !(l..r).contains(&x) || !(t..b).contains(&y) {
            return None;
        }
        let [r, g, b, _] = self.frame.pixels[y * w as usize + x];
        let rgb = [r, g, b].map(samples::half);
        Some(([x, y], rgb, nits(rgb)))
    }
}

fn plot(w: usize, h: usize, pixels: impl IntoIterator<Item = [u8; 3]>) -> Arc<[u8]> {
    let mut bmp = thumbnail::header(w as u32, h as u32);
    for [r, g, b] in pixels {
        bmp.extend_from_slice(&[b, g, r, 255]);
    }
    bmp.into()
}

fn histogram_plot(luma: [u32; 64], channels: [[u32; 256]; 3]) -> Arc<[u8]> {
    let norm = |v: u32| (1. + v as f32).ln();
    let peak = norm(*luma.iter().max().unwrap()).max(1.);
    let max = norm(*channels.iter().flatten().max().unwrap()).max(1.);
    plot(
        512,
        224,
        (0..512 * 224).map(|i| {
            let x = i % 512;
            let y = i / 512;
            let grid = if x % 64 == 0 || y % 56 == 0 { 64 } else { 34 };
            if y < 112 {
                if (112 - y) as f32 <= norm(luma[x / 8]) * 110. / peak && x % 8 != 7 {
                    [99, 201, 247]
                } else {
                    [grid; 3]
                }
            } else {
                let mut color = [grid; 3];
                for j in 0..3 {
                    if (224 - y) as f32 <= norm(channels[j][x / 2]) * 106. / max {
                        color[j] = 233;
                    }
                }
                color
            }
        }),
    )
}

const SIDE: usize = 384;
fn xy(x: f32, y: f32) -> (usize, usize) {
    let coord = |v: f32| (v.clamp(0., 1.) * (SIDE - 1) as f32).round() as usize;
    (coord(x / 0.9), coord(1. - y / 0.9))
}
fn gamut_plot(density: &[u32]) -> Arc<[u8]> {
    let peak = (1. + *density.iter().max().unwrap() as f32).ln().max(1.);
    let mut pixels: Vec<_> = density
        .iter()
        .enumerate()
        .map(|(i, &n)| {
            let grid = if (i % SIDE).is_multiple_of(43) || (i / SIDE).is_multiple_of(43) {
                56
            } else {
                29
            };
            if n == 0 {
                [grid; 3]
            } else {
                let t = (1. + n as f32).ln() / peak;
                [255, (151. + 104. * t) as u8, (60. + 195. * t) as u8]
            }
        })
        .collect();
    for (r, g, b, color) in [
        ((0.64, 0.33), (0.30, 0.60), (0.15, 0.06), [218, 221, 227]),
        ((0.68, 0.32), (0.265, 0.69), (0.15, 0.06), [55, 207, 240]),
        (
            (0.708, 0.292),
            (0.17, 0.797),
            (0.131, 0.046),
            [90, 225, 130],
        ),
    ] {
        for (a, b) in [(r, g), (g, b), (b, r)] {
            for step in 0..=SIDE * 2 {
                let t = step as f32 / (SIDE * 2) as f32;
                let (x, y) = xy(a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
                pixels[y * SIDE + x] = color;
            }
        }
    }
    plot(SIDE, SIDE, pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_and_histograms_only_include_image_pixels() {
        let frame = Frame {
            pixels: vec![[0x3c00; 4], [0x4000; 4], [0; 4], [0x4400; 4]],
            size: (4, 1),
            layout: [0.5, 1., 0.25, 0.],
            white: 2.,
        };
        let result = frame.measure(|| false).unwrap();
        assert_eq!(result.count, 2);
        assert_eq!(result.physical, 1);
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
