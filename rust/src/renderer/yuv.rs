//! Native YCbCr stays planar in the navigation cache. Each draw, export or
//! analysis reads the same three R16 resources, with no full-size RGB copy.
use super::*;
use crate::heif::{Plane, Sampling, Yuv};

pub(super) struct Chroma {
    cb: ID3D11ShaderResourceView,
    cr: ID3D11ShaderResourceView,
    pub(super) sampling: Sampling,
    full: bool,
}

pub(super) fn encoding(plane: &Plane) -> Encoding {
    debug_assert!(plane.bits == 10 && plane.bt2020 && (plane.hlg || plane.pq));
    Encoding::Unorm {
        bits: 10,
        transfer: if plane.hlg { 2. } else { 3. },
        gamut: 2.,
        narrow: false,
    }
}

impl Texture {
    pub(super) fn storage_code(&self) -> f32 {
        self.chroma.as_ref().map_or_else(
            || self.encoding.narrow_scale(),
            // Storage.hlsl uses negative odd codes for full range and
            // negative even codes for limited range in each chroma layout.
            |c| -(2 * c.sampling as i32 - i32::from(c.full)) as f32,
        )
    }
    pub(super) fn bind_chroma(&self, ctx: &ID3D11DeviceContext, compute: bool) {
        let Some(c) = &self.chroma else { return };
        let planes = [Some(c.cb.clone()), Some(c.cr.clone())];
        // SAFETY: slots t2 and t3 are reserved for the source's chroma in
        // Storage.hlsl and are unbound by the caller after the draw.
        unsafe {
            if compute {
                ctx.CSSetShaderResources(2, Some(&planes))
            } else {
                ctx.PSSetShaderResources(2, Some(&planes))
            }
        }
    }
}

impl Uploader {
    pub(super) fn prepare_yuv(&self, p: &Plane, yuv: &Yuv) -> Result<Prepared, String> {
        let encoding = encoding(p);
        let create = |i: usize| -> WinResult<ID3D11ShaderResourceView> {
            let channel = &yuv.channels()[i];
            let desc = D3D11_TEXTURE2D_DESC {
                Width: channel.width,
                Height: channel.height,
                Format: DXGI_FORMAT_R16_UNORM,
                MipLevels: 1,
                ArraySize: 1,
                SampleDesc: SAMPLE,
                Usage: D3D11_USAGE_IMMUTABLE,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                ..Default::default()
            };
            let data = D3D11_SUBRESOURCE_DATA {
                pSysMem: channel.data,
                SysMemPitch: channel.stride,
                ..Default::default()
            };
            // SAFETY: decode checked every row and bit depth. CreateTexture2D
            // consumes the data synchronously while the plane is still owned.
            unsafe {
                let t = created(|o| self.device.CreateTexture2D(&desc, Some(&data), Some(o)))?;
                created(|o| self.device.CreateShaderResourceView(&t, None, Some(o)))
            }
        };
        let view = create(0).map_err(describe)?;
        let chroma = Some(Chroma {
            cb: create(1).map_err(describe)?,
            cr: create(2).map_err(describe)?,
            full: yuv.full,
            sampling: yuv.sampling,
        });
        let texture = Texture {
            kind: Default::default(),
            origin: Default::default(),
            view,
            chroma,
            fit: fit::State::Source,
            strips: None,
            width: p.width() as f32,
            height: p.height() as f32,
            encoding,
            gain: None,
            samples: Some(Box::new(Grid::capture_yuv(encoding, yuv))),
            thumbnail: self
                .controls
                .prefs
                .filmstrip
                .then(|| thumbnail::Preview::from_yuv(yuv, encoding)),
            bytes: yuv.texture_bytes(),
        };
        let _ = texture.constants(self.controls, [1., 1., 0., 0.]);
        Ok(Prepared {
            texture,
            commands: None,
            spare: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{readback, readback_at};
    use super::*;
    use output::ExportFormat;
    use std::path::PathBuf;

    #[test]
    #[ignore = "requires HDR_VIEWER_HEIF_SAMPLES with native 10-bit HLG and PQ 4:2:0"]
    fn gpu_yuv_matches_rgba() {
        let root = PathBuf::from(std::env::var_os("HDR_VIEWER_HEIF_SAMPLES").unwrap());
        let mut r = Renderer::new(801, 603).unwrap();
        r.controls.prefs.mode = crate::settings::Mode::Alternate;
        let extra = [("pq422.avif", 4), ("pq444.avif", 6)]
            .into_iter()
            .filter(|(name, _)| root.join(name).is_file());
        for (name, bpp) in [("hlg-test.heic", 3), ("pq.avif", 3)]
            .into_iter()
            .chain(extra)
        {
            let path = root.join(name);
            let reference = crate::heif::decode(&path).unwrap();
            let native = crate::decode::load(&path).unwrap();
            let count = u64::from(native.width) * u64::from(native.height);
            assert_eq!(native.texture_bytes(), count * bpp);
            assert_eq!(reference.texture_bytes(), count * 8);
            let preview = |i| thumbnail::Preview::from_image(i).unwrap().bmp;
            let expected = preview(&reference);
            assert!(expected == preview(&native), "{name}: filmstrip");
            let cold = crate::decode::preview(&path).unwrap();
            assert!(matches!(&cold.pixels, Pixels::Heif(p) if p.yuv().is_some()));
            assert!(expected == preview(&cold), "{name}: uncached filmstrip");
            drop(cold);
            let mut render = |image: &Image| {
                r.load(image).unwrap();
                assert_eq!(r.texture.as_ref().unwrap().bytes, image.texture_bytes());
                let output = r.output_region(None, ExportFormat::Exr).unwrap();
                let fit = readback(&r).unwrap();
                let zoom = readback_at(&r, 9.).unwrap();
                (output.pixels, fit, zoom)
            };
            let (rgb, fit, zoom) = render(&reference);
            let (out, fit2, zoom2) = render(&native);
            let mismatches = |a: &[u8], b: &[u8]| {
                assert_eq!(a.len(), b.len());
                a.as_chunks::<8>()
                    .0
                    .iter()
                    .zip(b.as_chunks::<8>().0)
                    .filter(|(x, y)| x != y)
                    .count()
            };
            let errors = [
                mismatches(&rgb, &out),
                fit.iter().zip(&fit2).filter(|(x, y)| x != y).count(),
                zoom.iter().zip(&zoom2).filter(|(x, y)| x != y).count(),
            ];
            println!(
                "{name}: {count} px, {} -> {} bytes, FP16 export/fit/zoom mismatches {errors:?}",
                reference.texture_bytes(),
                native.texture_bytes()
            );
            assert_eq!(errors, [0; 3], "{name}");
        }
    }
}
