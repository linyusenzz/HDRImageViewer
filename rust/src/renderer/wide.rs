//! Fit a single-layer panorama in scene light. A group integrates the entire
//! source footprint of one output pixel, including both sides of a strip seam.
use super::*;
use std::{
    cell::{OnceCell, RefCell},
    sync::Arc,
};

const FORMAT: DXGI_FORMAT = DXGI_FORMAT_R32G32B32A32_FLOAT;
const LIMIT: u64 = PREVIEW_BUDGET;

#[derive(Default)]
pub(super) struct Wide {
    shaders: OnceCell<Option<Shaders>>,
    cached: RefCell<Option<Entry>>,
}

struct Shaders {
    compute: ID3D11ComputeShader,
    display: ID3D11PixelShader,
}

struct Entry {
    source: Arc<()>,
    size: [u32; 2],
    view: ID3D11ShaderResourceView,
    gather: [f32; 4],
    bytes: u64,
}

pub(super) struct Preview<'a> {
    pub(super) shader: &'a ID3D11PixelShader,
    pub(super) view: ID3D11ShaderResourceView,
    bounds: [f32; 4],
    gather: [f32; 4],
}

impl Preview<'_> {
    pub(super) fn configure(&self, constants: &mut Constants) {
        constants.orientation[1] = 1.; // WideCS already decoded the transfer function.
        constants.viewer_tools[3] = 1.;
        constants.gain_map[0] = self.bounds;
        constants.gain_map[1] = self.gather;
    }
}

fn allocation(mut size: [u32; 2], axis: usize, count: u32) -> Option<([u32; 2], u64)> {
    size[axis] = size[axis].checked_mul(count)?;
    if !size
        .iter()
        .all(|n| (1..=crate::decode::TEXTURE_SIDE).contains(n))
    {
        return None;
    }
    let bytes = u64::from(size[0]) * u64::from(size[1]) * 16;
    (bytes <= LIMIT).then_some((size, bytes))
}

// First output pixel whose centre belongs to the next strip. The doubled
// numerator also handles ties when a centre is exactly on the boundary.
fn edge(position: u32, src: u32, dst: u32) -> u32 {
    let length = u64::from(src);
    ((2 * u64::from(position) * u64::from(dst) + length - 1) / (2 * length)) as u32
}

impl Wide {
    pub(super) fn clear(&self) {
        self.cached.borrow_mut().take();
    }

    pub(super) fn prepare(
        &self,
        r: &Renderer,
        texture: &Texture,
        scene: &Scene,
    ) -> Option<Preview<'_>> {
        let strips = texture.strips.as_deref()?;
        debug_assert!(scene.export.is_none() && !texture.has_gain());
        if scene.layout != fit_rect(scene.size, r.panel_pixels, texture.dimensions()) {
            return None;
        }
        let (transfer, gamut) = match texture.encoding {
            Encoding::Half { gamut, .. } => (5., gamut),
            Encoding::Unorm {
                transfer, gamut, ..
            } => (transfer, gamut),
            _ => return None,
        };
        let [sx, sy, tx, ty] = scene.layout;
        let (w, h) = (scene.size.0 as f32, scene.size.1 as f32);
        let dst = [(w * sx).round() as u32, (h * sy).round() as u32];
        let bounds = [
            (tx * w).round(),
            (ty * h).round(),
            dst[0] as f32,
            dst[1] as f32,
        ];
        let src = strips.size;
        let axis = strips.axis;
        // The shader multiplies global source and destination coordinates
        // in uint32. A tap's weight is bounded by the destination area.
        if (0..2).any(|i| dst[i] == 0 || dst[i] > src[i] || src[i].checked_mul(dst[i]).is_none())
            || src[axis] as f32 <= dst[axis] as f32 * 1.001
        {
            return None;
        }
        let shaders = self
            .shaders
            .get_or_init(|| Shaders::new(&r.device))
            .as_ref()?;
        let mut cache = self.cached.borrow_mut();
        if let Some(entry) = cache.as_ref()
            && Arc::ptr_eq(&entry.source, &strips.identity)
            && entry.size == dst
        {
            return Some(Preview {
                shader: &shaders.display,
                view: entry.view.clone(),
                bounds,
                gather: entry.gather,
            });
        }

        // If the overlap cannot cover an entire footprint, store independent
        // contributions from each core and sum them before unpremultiplying.
        let (s, d) = (src[axis], dst[axis]);
        let separate = strips.parts.iter().any(|(part, _)| {
            let lo = edge(part.start, s, d);
            let hi = edge(part.end, s, d);
            lo < hi && (lo * s < part.origin * d || hi * s > (part.origin + part.extent) * d)
        });
        let count = if separate {
            strips.parts.len() as u32
        } else {
            1
        };
        let (extent, bytes) = allocation(dst, axis, count)?;
        let mut gather = [0., 0., count as f32, 0.];
        gather[axis] = d as f32;
        // Compaction can draw previous or preloaded images on this device.
        // Count their temporary surface against the same budget.
        let active = r.texture.as_ref().is_some_and(|t| std::ptr::eq(t, texture));
        if active || cache.as_ref().is_some_and(|old| old.bytes + bytes > LIMIT) {
            cache.take();
        }
        let mut c = Constants {
            source_encoding: [transfer, gamut, texture.encoding.narrow_scale(), 0.],
            orientation: [1., 0., 1., 0.], // Premultiply before reducing coverage.
            viewer_tools: [0., 1., 0., texture.encoding.multiplier()],
            ..Default::default()
        };
        c.gain_map[1] = [src[0] as f32, src[1] as f32, dst[0] as f32, dst[1] as f32];
        c.gain_map[2] = [0., 0., src[0] as f32, src[1] as f32];
        let view = shaders
            .reduce(r, strips, extent, &mut c, d, separate)
            .ok()?;
        if active {
            *cache = Some(Entry {
                source: strips.identity.clone(),
                size: dst,
                view: view.clone(),
                gather,
                bytes,
            });
        }
        Some(Preview {
            shader: &shaders.display,
            view,
            bounds,
            gather,
        })
    }
}

impl Shaders {
    fn new(device: &ID3D11Device) -> Option<Self> {
        unsafe {
            let required = (D3D11_FORMAT_SUPPORT_TEXTURE2D.0
                | D3D11_FORMAT_SUPPORT_SHADER_LOAD.0
                | D3D11_FORMAT_SUPPORT_TYPED_UNORDERED_ACCESS_VIEW.0)
                as u32;
            if device.CheckFormatSupport(FORMAT).ok()? & required != required {
                return None;
            }
            Some(Self {
                compute: created(|out| {
                    device.CreateComputeShader(
                        include_bytes!("../../shaders/Wide.CS.cso"),
                        None,
                        Some(out),
                    )
                })
                .ok()?,
                display: created(|out| {
                    device.CreatePixelShader(
                        include_bytes!("../../shaders/Wide.PS.cso"),
                        None,
                        Some(out),
                    )
                })
                .ok()?,
            })
        }
    }

    fn reduce(
        &self,
        r: &Renderer,
        strips: &strips::Strips,
        extent: [u32; 2],
        c: &mut Constants,
        dst: u32,
        separate: bool,
    ) -> WinResult<ID3D11ShaderResourceView> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: extent[0],
            Height: extent[1],
            ArraySize: 1,
            MipLevels: 1,
            Format: FORMAT,
            SampleDesc: SAMPLE,
            BindFlags: (D3D11_BIND_UNORDERED_ACCESS.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            ..Default::default()
        };
        let ctx = &r.context;
        let axis = strips.axis;
        let src = strips.size[axis];
        // Finish all fallible setup before changing the immediate context.
        unsafe {
            let tex = created(|out| r.device.CreateTexture2D(&desc, None, Some(out)))?;
            let view = created(|out| r.device.CreateShaderResourceView(&tex, None, Some(out)))?;
            let uav = created(|out| r.device.CreateUnorderedAccessView(&tex, None, Some(out)))?;
            if separate {
                ctx.ClearUnorderedAccessViewFloat(&uav, &[0.; 4]);
            }
            ctx.CSSetShader(&self.compute, None);
            ctx.CSSetConstantBuffers(0, Some(&[Some(r.constants.clone())]));
            ctx.CSSetUnorderedAccessViews(0, 1, Some(&Some(uav)), None);
            for (index, (strip, part)) in strips.parts.iter().enumerate() {
                let (lo, hi) = if separate {
                    c.gain_map[2][axis] = strip.start as f32;
                    c.gain_map[2][axis + 2] = strip.end as f32;
                    c.gain_map[3][axis] = (index as u32 * dst) as f32;
                    (strip.start * dst / src, (strip.end * dst).div_ceil(src))
                } else {
                    (edge(strip.start, src, dst), edge(strip.end, src, dst))
                };
                if lo == hi {
                    continue;
                }
                let mut groups = extent;
                groups[axis] = hi - lo;
                c.gain_map[0][axis] = lo as f32;
                c.gain_map[0][axis + 2] = strip.origin as f32;
                ctx.UpdateSubresource(&r.constants, 0, None, std::ptr::from_ref(c).cast(), 0, 0);
                ctx.CSSetShaderResources(0, Some(&[Some(part.clone())]));
                ctx.Dispatch(groups[0], groups[1], 1);
            }
            ctx.CSSetShaderResources(0, Some(&[None]));
            ctx.CSSetUnorderedAccessViews(0, 1, Some(&None), None);
            ctx.CSSetConstantBuffers(0, Some(&[None]));
            ctx.CSSetShader(None, None);
            Ok(view)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{color::Color, renderer::tests::readback, settings::Mode};

    const LONG: u32 = 20_003;

    #[test]
    fn surface_budget_counts_all_strip_planes() {
        assert_eq!(allocation([1024, 2048], 0, 2), Some(([2048, 2048], LIMIT)));
        assert!(allocation([1024, 2048], 1, 3).is_none());
        assert!(allocation([8193, 1], 0, 2).is_none());
        assert!(allocation([1, u32::MAX], 1, 2).is_none());
    }

    #[test]
    fn narrow_pq_uses_the_same_light_across_strip_boundaries() {
        for (width, height, w, h) in [(LONG, 1, 625, 1), (1, LONG, 1, 625)] {
            let mut r = Renderer::new(w, h).unwrap();
            r.controls.prefs.mode = Mode::Alternate;
            let mut render = |red, black, range| {
                r.load(&Image {
                    width,
                    height,
                    pixels: Pixels::Encoded16(
                        [red, black, black, u16::MAX].repeat(LONG as usize),
                        Color::png([1, 16, 0, range]),
                    ),
                })
                .unwrap();
                let frame = readback(&r).unwrap();
                assert!(r.wide.cached.borrow().is_some());
                frame
            };
            let full = render(u16::MAX / 3, 0, 1);
            let narrow = render(89 * 256, 16 * 256, 0);
            for (a, b) in full.into_iter().zip(narrow) {
                let [r, g, b, _] = b.map(samples::half);
                assert!((samples::half(a[0]) - r).abs() < 0.001);
                assert!((r - samples::pq_table()[1365]).abs() < 0.002);
                assert!(g.abs() < 0.001 && b.abs() < 0.001);
            }
        }
    }

    #[test]
    fn pq_stripes_average_in_linear_light_and_reuse_the_same_surface() {
        for (width, height, w, h) in [(LONG, 1, 625, 1), (1, LONG, 1, 625)] {
            let mut r = Renderer::new(w, h).unwrap();
            r.controls.prefs.mode = Mode::Alternate;
            let pixels = (0..LONG)
                .flat_map(|i| [(i % 2) as u16 * 32768, 0, 0, 65535])
                .collect();
            r.load(&Image {
                width,
                height,
                pixels: Pixels::Encoded16(pixels, Color::cicp(1, 16)),
            })
            .unwrap();
            // Each footprint covers 32 complete texels plus 0.0048 of a texel.
            let expected = samples::pq_table()[2048] / 2.;
            let frame = readback(&r).unwrap();
            for pixel in frame {
                assert!((samples::half(pixel[0]) - expected).abs() < 0.002);
            }
            let surface = r.wide.cached.borrow().as_ref().unwrap().view.clone();
            r.split = Some(0.31);
            readback(&r).unwrap();
            assert_eq!(r.wide.cached.borrow().as_ref().unwrap().view, surface);
            r.clear();
            assert!(r.wide.cached.borrow().is_none());
        }
    }

    #[test]
    fn tiny_alpha_preserves_one_bright_texel_on_the_seam() {
        let mut r = Renderer::new(1, 1).unwrap();
        r.controls.prefs.mode = Mode::Alternate;
        let seam = crate::decode::strips(LONG).nth(1).unwrap().start;
        for (width, height, x, y) in [(LONG, 13, seam, 6), (13, LONG, 6, seam)] {
            let mut pixels = [0, 0x7bff, 0, 0].repeat((width * height) as usize);
            let at = ((y * width + x) * 4) as usize;
            pixels[at..at + 4].copy_from_slice(&[0x7bff, 0, 0, 0x3c00]);
            r.load(&Image {
                width,
                height,
                pixels: Pixels::Half(pixels, 0.),
            })
            .unwrap();
            assert!(r.wide.cached.borrow().is_none());
            let [red, green, blue, _] = readback(&r).unwrap()[0].map(samples::half);
            // The checkerboard and dither contribute equally to all channels.
            let expected = 65504. / (width * height) as f32;
            assert!((red - blue - expected).abs() < 0.0004, "{red} {blue}");
            assert_eq!(green, blue);
        }
    }

    #[test]
    fn missing_compute_support_keeps_the_strip_renderer() {
        let mut r = Renderer::new(41, 1).unwrap();
        assert!(r.wide.shaders.set(None).is_ok());
        r.controls.prefs.mode = Mode::Alternate;
        r.load(&Image {
            width: LONG,
            height: 1,
            pixels: Pixels::Half([0x4000, 0, 0, 0x3c00].repeat(LONG as usize), 0.),
        })
        .unwrap();
        let frame = readback(&r).unwrap();
        assert!(
            frame
                .iter()
                .all(|p| (samples::half(p[0]) - 2.).abs() < 0.01)
        );
        assert!(r.wide.cached.borrow().is_none());
    }
}
