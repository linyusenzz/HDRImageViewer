//! Filter single-layer stills in linear light with premultiplied alpha.
//! Native source textures remain available for inspection, export and 1:1 views.
use super::*;
use std::cell::{OnceCell, RefCell};

#[derive(Default)]
pub(super) struct Linear {
    shaders: OnceCell<Option<Shaders>>,
    cached: RefCell<Option<Entry>>,
}

struct Shaders {
    full: ID3D11PixelShader,
    half: ID3D11PixelShader,
    tile: ID3D11PixelShader,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Region {
    rect: [u32; 4],
    step: u32,
    mips: bool,
}

struct Entry {
    region: Region,
    view: ID3D11ShaderResourceView,
}

// The direct HDR fallback in Heif.hlsl samples at most 16 texels per
// direction. Above a 15-pixel footprint even the two partial edges may
// exceed that bound. Keep the normal mip path whenever it is affordable.
pub(super) fn needs_area(texture: &Texture, size: (u32, u32), layout: [f32; 4]) -> bool {
    let needs_linear_area = matches!(
        texture.encoding,
        Encoding::Half { .. } | Encoding::Unorm { .. }
    ) || texture.has_transparency();
    needs_linear_area
        && (texture.width > 15. * layout[0] * size.0 as f32
            || texture.height > 15. * layout[1] * size.1 as f32)
        && (texture.strips.is_some() || Region::new(texture.dimensions(), size, layout).is_none())
}

pub(super) struct Preview<'a> {
    pub(super) shader: &'a ID3D11PixelShader,
    pub(super) view: ID3D11ShaderResourceView,
    tile: Option<[f32; 4]>,
}

impl Preview<'_> {
    pub(super) fn configure(&self, c: &mut Constants) {
        c.orientation[1] = 1.; // The transfer function was applied before filtering.
        c.orientation[2] = 1.; // Unpremultiply after filtering.
        c.viewer_tools[3] = 1.;
        if let Some(tile) = self.tile {
            c.gain_map[0] = tile;
        }
    }
}

impl Region {
    fn new((width, height): (u32, u32), size: (u32, u32), layout: [f32; 4]) -> Option<Self> {
        let [sx, sy, tx, ty] = layout;
        let dx = sx * size.0 as f32;
        let dy = sy * size.1 as f32;
        let (w, h) = (width as f32, height as f32);
        if (w - dx).abs() < 0.001 && (h - dy).abs() < 0.001 {
            return None;
        }
        // Eliminate the full-resolution transient for common 2:1 or larger
        // reductions. An odd final row or column must not be dropped.
        let half = width.is_multiple_of(2)
            && height.is_multiple_of(2)
            && dx * 2. <= w + 0.001
            && dy * 2. <= h + 0.001;
        let magnified = dx > w + 0.001 || dy > h + 0.001;
        let axis = |n: u32, scale: f32, pos: f32| {
            if !magnified {
                return (0, n);
            }
            // Retain a filter halo and align the working set to avoid a new
            // allocation for every fractional pan of a large image.
            let extent = n as f64 / scale as f64;
            let start = ((-f64::from(pos) * extent - 3.).floor() as u32 / 128) * 128;
            let end = (((1. - f64::from(pos)) * extent + 3.).ceil() as u32)
                .div_ceil(128)
                .saturating_mul(128)
                .min(n);
            (start, end.saturating_sub(start))
        };
        let (x, nx) = axis(width, sx, tx);
        let (y, ny) = axis(height, sy, ty);
        let region = Self {
            rect: [x, y, nx, ny],
            step: if half { 2 } else { 1 },
            mips: !magnified,
        };
        (nx > 0 && ny > 0 && region.bytes() <= PREVIEW_BUDGET).then_some(region)
    }

    fn bytes(self) -> u64 {
        crate::decode::texture_size(
            self.rect[2] / self.step,
            self.rect[3] / self.step,
            8,
            self.mips,
        )
    }
}

impl Linear {
    pub(super) fn cached_bytes(&self) -> u64 {
        self.cached
            .borrow()
            .as_ref()
            .map_or(0, |e| e.region.bytes())
    }

    pub(super) fn clear(&self) {
        self.cached.borrow_mut().take();
    }

    pub(super) fn prepare<'a>(
        &'a self,
        r: &'a Renderer,
        texture: &Texture,
        scene: &Scene,
        current: bool,
    ) -> Option<Preview<'a>> {
        debug_assert!(scene.export.is_none() && !texture.has_gain() && texture.strips.is_none());
        let (w, h) = texture.dimensions();
        let region = Region::new((w, h), scene.size, scene.layout)?;
        let shaders = self
            .shaders
            .get_or_init(|| Shaders::new(&r.device).ok())
            .as_ref()?;
        let mut cache = self.cached.borrow_mut();
        // Only the current immutable source can populate this cache. Selecting
        // or replacing it clears the entry. Compaction of neighbours is transient.
        let view = if current
            && let Some(entry) = cache.as_ref()
            && entry.region == region
        {
            entry.view.clone()
        } else {
            if current
                || cache
                    .as_ref()
                    .is_some_and(|e| e.region.bytes() + region.bytes() > PREVIEW_BUDGET)
            {
                cache.take();
            }
            if !current && r.wide.cached_bytes() + region.bytes() > PREVIEW_BUDGET {
                r.wide.clear();
            }
            if current {
                r.reserve_pair_preview(std::ptr::eq(self, &r.linear), region.bytes());
            }
            let view = shaders.convert(r, texture, region).ok()?;
            if current {
                *cache = Some(Entry {
                    region,
                    view: view.clone(),
                });
            }
            view
        };
        let [x, y, nx, ny] = region.rect;
        let tile =
            (nx != w || ny != h).then_some([texture.width, texture.height, x as f32, y as f32]);
        Some(Preview {
            shader: if tile.is_some() {
                &shaders.tile
            } else {
                &r.base_shader
            },
            view,
            tile,
        })
    }
}

impl Shaders {
    fn new(device: &ID3D11Device) -> WinResult<Self> {
        unsafe {
            let shader =
                |code: &[u8]| created(|out| device.CreatePixelShader(code, None, Some(out)));
            Ok(Self {
                full: shader(include_bytes!("../../shaders/Linear1.PS.cso"))?,
                half: shader(include_bytes!("../../shaders/Linear2.PS.cso"))?,
                tile: shader(include_bytes!("../../shaders/Tile.PS.cso"))?,
            })
        }
    }

    fn convert(
        &self,
        r: &Renderer,
        texture: &Texture,
        region: Region,
    ) -> WinResult<ID3D11ShaderResourceView> {
        let [x, y, nx, ny] = region.rect;
        let (width, height) = (nx / region.step, ny / region.step);
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            Format: SURFACE,
            ArraySize: 1,
            SampleDesc: SAMPLE,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            MipLevels: u32::from(!region.mips),
            MiscFlags: if region.mips {
                D3D11_RESOURCE_MISC_GENERATE_MIPS.0 as u32
            } else {
                0
            },
            ..Default::default()
        };
        let mut c = texture.constants(r.controls, [1., 1., x as f32, y as f32]);
        c.orientation[2] = 1.;
        if matches!(texture.encoding, Encoding::Srgb) {
            // Load through the sRGB resource view already returns linear RGB.
            c.source_encoding[0] = 4.;
        }
        let shader = if region.step == 1 {
            &self.full
        } else {
            &self.half
        };
        // Allocate all fallible resources before changing immediate-context state.
        unsafe {
            let tex = created(|out| r.device.CreateTexture2D(&desc, None, Some(out)))?;
            let view = created(|out| r.device.CreateShaderResourceView(&tex, None, Some(out)))?;
            let target = created(|out| r.device.CreateRenderTargetView(&tex, None, Some(out)))?;
            r.write_constants(&c)?;
            let ctx = &r.context;
            ctx.OMSetRenderTargets(Some(&[Some(target)]), None);
            ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                Width: width as f32,
                Height: height as f32,
                MaxDepth: 1.,
                ..Default::default()
            }]));
            ctx.PSSetShader(shader, None);
            texture.bind_chroma(ctx, false);
            ctx.PSSetShaderResources(0, Some(&[Some(texture.view.clone()), None]));
            ctx.Draw(3, 0);
            ctx.PSSetShaderResources(0, Some(&[None, None, None, None]));
            ctx.OMSetRenderTargets(None, None);
            if region.mips {
                ctx.GenerateMips(&view);
            }
            Ok(view)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        color::Color,
        renderer::tests::{readback, readback_at},
        settings::Mode,
    };

    #[test]
    fn preview_budget_includes_mips_and_pan_halo() {
        let fit = [1., 1., 0., 0.];
        let reduced = Region::new((4000, 3000), (1024, 768), fit).unwrap();
        assert_eq!(reduced.step, 2);
        assert!(reduced.bytes() < 32 * 1024 * 1024);
        assert!(Region::new((4000, 3000), (3000, 2250), fit).is_none());
        // Any magnification (even 110% on >8 MP HDR) uses a tiled linear view.
        let mild = Region::new((4000, 3000), (1000, 750), [4.4, 4.4, -1.7, -1.7]).unwrap();
        assert!(!mild.mips);
        assert!(mild.rect[2] < 4000 && mild.rect[3] < 3000);
        // An even source can exceed the same cap even after the 2:1 pass.
        assert!(Region::new((6144, 4128), (96, 64), fit).is_none());
        assert!(Region::new((100, 100), (100, 100), fit).is_none());
        let odd = Region::new((401, 301), (100, 75), fit).unwrap();
        assert_eq!(odd.step, 1);
        let tile = Region::new((4000, 3000), (1000, 750), [8., 8., -3.5, -3.5]).unwrap();
        assert!(!tile.mips);
        let [x, y, w, h] = tile.rect;
        assert!(x <= 1747 && y <= 1309 && x + w >= 2253 && y + h >= 1691);
    }

    #[test]
    fn direct_filter_applies_hlg_gamma_after_averaging_strips() {
        // At 10% the fit pass integrates with WideCS. The left half of the
        // same view at manual 10% has a 10x10 direct footprint. Keep canvas
        // coordinates identical for the transparent checkerboard and dither.
        let mut r = Renderer::new(2000, 1).unwrap();
        r.controls.prefs.mode = Mode::Alternate;
        r.controls.display.white = 1.;
        r.controls.display.peak = 12.5;
        for (full_range, black, white, alpha) in
            [(1, 0, u16::MAX, u16::MAX), (0, 16 * 256, 235 * 256, 32768)]
        {
            r.resize(2000, 1).unwrap();
            r.load(&Image {
                width: 20_000,
                height: 10,
                has_alpha: true,
                pixels: Pixels::Encoded16(
                    [black, black, black, alpha, white, white, white, u16::MAX].repeat(100_000),
                    Color::png([9, 18, 0, full_range]),
                ),
            })
            .unwrap();
            let fit = readback(&r).unwrap();
            r.resize(1000, 1).unwrap();
            r.set_pan((0.5, 0.));
            let direct = readback_at(&r, 2.).unwrap();
            for (x, (a, b)) in direct.iter().zip(&fit).enumerate() {
                let (actual, expected) = (samples::half(a[0]), samples::half(b[0]));
                assert!(
                    (actual - expected).abs() < 0.012,
                    "range {full_range} x={x}: {actual} vs {expected}"
                );
            }
        }
    }

    #[test]
    fn direct_filter_tone_maps_the_filtered_light_for_sdr() {
        // Odd width precludes half-resolution conversion and the full mip
        // chain exceeds the budget. Alternating 1280-nit and black rows
        // should yield the same scene light at both 4:1 and 32:1.
        let mut r = Renderer::new(96, 65).unwrap();
        r.controls.prefs.mode = Mode::Sdr;
        r.controls.display.white = 2.;
        r.controls.display.peak = 8.;
        let mut pair = [0x4c00, 0x4c00, 0x4c00, 0x3c00].repeat(3073);
        pair.extend([0, 0, 0, 0x3c00].repeat(3073));
        r.load(&Image {
            width: 3073,
            height: 2080,
            has_alpha: true,
            pixels: Pixels::Half(pair.repeat(1040), 0.),
        })
        .unwrap();
        let expected = samples::half(readback(&r).unwrap()[0][0]);
        r.resize(768, 520).unwrap();
        let frame = readback(&r).unwrap();
        assert!(r.linear.cached.borrow().is_none());
        for p in frame {
            let actual = samples::half(p[0]);
            assert!((actual - expected).abs() < 0.005, "{actual} vs {expected}");
        }
    }

    #[test]
    fn pq_reduction_filters_light_before_mapping_and_invalidates_on_select() {
        let mut r = Renderer::new(16, 16).unwrap();
        r.controls.prefs.mode = Mode::Alternate;
        let pixels = (0..512 * 512)
            .flat_map(|i| {
                let white = (i % 512 + i / 512) % 2 == 1;
                [if white { 32768 } else { 0 }, 0, 0, 65535]
            })
            .collect();
        r.load(&Image {
            width: 512,
            height: 512,
            has_alpha: true,
            pixels: Pixels::Encoded16(pixels, Color::cicp(1, 16)),
        })
        .unwrap();
        let expected = samples::pq_table()[2048] / 2.;
        for pixel in readback(&r).unwrap() {
            assert!((samples::half(pixel[0]) - expected).abs() < 0.002);
        }
        let view = r.linear.cached.borrow().as_ref().unwrap().view.clone();
        r.resize(24, 24).unwrap();
        readback(&r).unwrap();
        assert_eq!(view, r.linear.cached.borrow().as_ref().unwrap().view);
        r.cache_active_fit();
        assert_eq!(view, r.linear.cached.borrow().as_ref().unwrap().view);
        r.controls.prefs.mode = Mode::Sdr;
        readback(&r).unwrap();
        assert_eq!(view, r.linear.cached.borrow().as_ref().unwrap().view);
        r.load(&Image {
            width: 512,
            height: 512,
            has_alpha: true,
            pixels: Pixels::Rgba8([0, 255, 0, 255].repeat(512 * 512)),
        })
        .unwrap();
        assert!(r.linear.cached.borrow().is_none());
        let pixel = readback(&r).unwrap()[0].map(samples::half);
        assert!(pixel[1] > 0.9 && pixel[0] < 0.002);
        let reduced = r.linear.cached.borrow().as_ref().unwrap().view.clone();
        r.resize(1024, 1024).unwrap();
        assert_eq!(reduced, r.linear.cached.borrow().as_ref().unwrap().view);
        readback(&r).unwrap();
        assert_ne!(reduced, r.linear.cached.borrow().as_ref().unwrap().view);
    }

    #[test]
    fn subpixel_highlight_is_not_discarded_on_transparent_background() {
        let mut r = Renderer::new(1, 1).unwrap();
        r.controls.prefs.mode = Mode::Alternate;
        let mut pixels = [0, 0x7bff, 0, 0].repeat(1024 * 1024);
        pixels[..4].copy_from_slice(&[0x7bff, 0, 0, 0x3c00]);
        r.load(&Image {
            width: 1024,
            height: 1024,
            has_alpha: true,
            pixels: Pixels::Half(pixels, 0.),
        })
        .unwrap();
        let [red, green, blue, _] = readback(&r).unwrap()[0].map(samples::half);
        assert!(
            (red - blue - 65504. / (1024. * 1024.)).abs() < 0.0004,
            "{red} {blue}"
        );
        assert!((green - blue).abs() < 0.0004);
    }

    #[test]
    fn transparent_green_never_bleeds_into_opaque_red_or_magnified_tiles() {
        let mut r = Renderer::new(32, 32).unwrap();
        r.load(&Image {
            width: 512,
            height: 512,
            has_alpha: true,
            pixels: Pixels::Rgba8([255, 0, 0, 255, 0, 255, 0, 0].repeat(512 * 256)),
        })
        .unwrap();
        for pixel in readback(&r).unwrap() {
            let [red, green, blue, _] = pixel.map(samples::half);
            assert!((red - blue - 0.5).abs() < 0.003 && (green - blue).abs() < 0.002);
        }
        for offset in [-0.49, 0., 0.49] {
            r.pan_by(offset, 0.);
            for pixel in readback_at(&r, 64.).unwrap() {
                let [_, green, blue, _] = pixel.map(samples::half);
                assert!((green - blue).abs() < 0.002);
            }
            assert!(r.linear.cached.borrow().as_ref().unwrap().region.rect[2] < 512);
        }
    }

    #[test]
    fn mild_magnification_on_large_pq_checkerboard_filters_in_linear_light() {
        // 4000x3000 (>8 MP) at ~110% zoom exceeds the full-frame 64 MiB preview budget
        // and must engage tiled Linear conversion rather than raw PQ code-space filtering.
        let mut r = Renderer::new(800, 600).unwrap();
        r.controls.prefs.mode = Mode::Alternate;
        let mut pixels = Vec::with_capacity(4000 * 3000 * 4);
        for y in 0..3000u32 {
            for x in 0..4000u32 {
                let code = if (x + y) % 2 == 0 { 32768 } else { 0 };
                pixels.extend_from_slice(&[code, 0, 0, 65535]);
            }
        }
        r.load(&Image {
            width: 4000,
            height: 3000,
            has_alpha: true,
            pixels: Pixels::Encoded16(pixels, Color::cicp(1, 16)),
        })
        .unwrap();
        // 110% of native 4000x3000 on an 800x600 canvas => zoom = 5.5
        let frame = readback_at(&r, 5.5).unwrap();
        assert!(
            r.linear.cached.borrow().is_some(),
            "110% magnification should cache a tiled linear preview"
        );
        let max_red = frame
            .iter()
            .map(|p| samples::half(p[0]))
            .fold(0f32, f32::max);
        let pq_mid = samples::pq_table()[2048];
        assert!(
            (max_red - pq_mid).abs() < pq_mid * 0.15,
            "unexpected PQ energy at 110%: max_red={max_red} pq_mid={pq_mid}"
        );
    }
}
