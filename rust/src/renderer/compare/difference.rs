//! Signed luminance difference between registered, undithered previews.
//! Process bands so even very large desktops need at most 32 MiB of scratch
//! surfaces. No image-sized CPU readback or additional copy of either source.
use super::*;

const BAND_PIXELS: u32 = 2 * 1024 * 1024;

struct Surface {
    target: ID3D11RenderTargetView,
    source: ID3D11ShaderResourceView,
}

pub(super) struct Difference {
    size: (u32, u32),
    bands: [Surface; 2],
    shader: ID3D11PixelShader,
    params: ID3D11Buffer,
}

impl Difference {
    fn new(r: &Renderer, size: (u32, u32)) -> WinResult<Self> {
        let desc = D3D11_BUFFER_DESC {
            ByteWidth: 16,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            ..Default::default()
        };
        // SAFETY: each view retains its FP16 texture. The constant buffer
        // matches DifferenceParams in Compare.hlsl and has no initial data.
        unsafe {
            let surface = || -> WinResult<Surface> {
                let buffer = r.scene_buffer(size, false)?;
                Ok(Surface {
                    target: created(|out| {
                        r.device.CreateRenderTargetView(&buffer, None, Some(out))
                    })?,
                    source: created(|out| {
                        r.device.CreateShaderResourceView(&buffer, None, Some(out))
                    })?,
                })
            };
            Ok(Self {
                size,
                bands: [surface()?, surface()?],
                shader: created(|out| {
                    r.device.CreatePixelShader(
                        include_bytes!("../../../shaders/Compare.PS.cso"),
                        None,
                        Some(out),
                    )
                })?,
                params: created(|out| r.device.CreateBuffer(&desc, None, Some(out)))?,
            })
        }
    }
}

impl Renderer {
    pub(super) fn draw_difference(
        &self,
        pair: &Pair,
        panes: [Pane<'_>; 2],
        target: &ID3D11RenderTargetView,
    ) -> WinResult<()> {
        let (w, h) = self.size;
        let rows = (BAND_PIXELS / w).clamp(1, h);
        let mut cache = pair.difference.borrow_mut();
        if cache.as_ref().is_none_or(|pass| pass.size != (w, rows)) {
            cache.take();
            *cache = Some(Difference::new(self, (w, rows))?);
        }
        let pass = cache.as_ref().unwrap();
        let context = &self.context;
        for start in (0..h).step_by(rows as usize) {
            let end = (start + rows).min(h);
            let bounds = RECT {
                left: 0,
                right: w as i32,
                top: start as i32,
                bottom: end as i32,
            };
            for (pane, surface) in panes.iter().zip(&pass.bands) {
                // SAFETY: the render target is unbound after the preceding draw.
                unsafe { context.ClearRenderTargetView(&surface.target, &[0.; 4]) };
                self.render_clipped(
                    &surface.target,
                    pane.texture,
                    self.pane_scene(*pane, true),
                    bounds,
                    Some((0, start as i32)),
                )?;
            }
            let params = [start as f32, self.controls.display.white, 0., 0.];
            // SAFETY: only written rows are addressed. The source views are
            // unbound before reuse as targets and the output is never sampled.
            unsafe {
                context.UpdateSubresource(&pass.params, 0, None, params.as_ptr().cast(), 0, 0);
                context.RSSetViewports(Some(&[D3D11_VIEWPORT {
                    TopLeftY: start as f32,
                    Width: w as f32,
                    Height: (end - start) as f32,
                    MaxDepth: 1.,
                    ..Default::default()
                }]));
                context.PSSetShader(&pass.shader, None);
                context.PSSetConstantBuffers(1, Some(&[Some(pass.params.clone())]));
                context.OMSetRenderTargets(Some(&[Some(target.clone())]), None);
                context.PSSetShaderResources(
                    0,
                    Some(&pass.bands.each_ref().map(|b| Some(b.source.clone()))),
                );
                context.Draw(3, 0);
                context.PSSetShaderResources(0, Some(&[None, None]));
                context.PSSetConstantBuffers(1, Some(&[None]));
                context.OMSetRenderTargets(None, None);
            }
        }
        Ok(())
    }
}
