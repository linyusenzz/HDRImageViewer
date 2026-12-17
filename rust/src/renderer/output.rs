//! Full-resolution SDR output. Do not capture the window or inherit the
//! current zoom, comparison split, heatmap, desktop white point or overlays.
use super::*;
use crate::settings::Mode;
use windows::Win32::Foundation::E_OUTOFMEMORY;

pub struct Bitmap {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl Renderer {
    pub fn clear(&mut self) {
        self.texture = None;
        self.center();
    }

    pub fn sdr_bitmap(&self) -> WinResult<Bitmap> {
        self.sdr_region(None)
    }
    pub fn image_size(&self) -> Option<(u32, u32)> {
        self.texture.as_ref().map(Texture::dimensions)
    }
    pub fn sdr_region(&self, area: Option<[u32; 4]>) -> WinResult<Bitmap> {
        let texture = self.texture.as_ref().ok_or(E_POINTER)?;
        let (w, h) = texture.dimensions();
        let [left, top, width, height] = area.unwrap_or([0, 0, w, h]);
        if left >= w
            || top >= h
            || width == 0
            || height == 0
            || width > w - left
            || height > h - top
        {
            return Err(windows::Win32::Foundation::E_INVALIDARG.into());
        }
        // Rebase viewport UV to the source pixel rectangle. Only the crop
        // needs a render target and staging allocation, independent of zoom.
        let layout = [
            w as f32 / width as f32,
            h as f32 / height as f32,
            -(left as f32) / width as f32,
            -(top as f32) / height as f32,
        ];
        let stride = width as usize * 4;
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(stride * height as usize)
            .map_err(|_| Error::from_hresult(E_OUTOFMEMORY))?;
        let mut desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM_SRGB,
            ArraySize: 1,
            MipLevels: 1,
            SampleDesc: SAMPLE,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            ..Default::default()
        };
        let mut controls = Controls::default();
        controls.prefs.mode = Mode::Sdr;
        controls.prefs.clip = self.controls.prefs.clip;
        unsafe {
            let buffer = created(|out| self.device.CreateTexture2D(&desc, None, Some(out)))?;
            let target =
                created(|out| self.device.CreateRenderTargetView(&buffer, None, Some(out)))?;
            self.render_to(
                &target,
                texture,
                Scene {
                    size: (width, height),
                    layout,
                    controls,
                    split: None,
                    clean: true,
                },
            );
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            let staging = created(|out| self.device.CreateTexture2D(&desc, None, Some(out)))?;
            self.context.CopyResource(&staging, &buffer);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            for y in 0..height as usize {
                let row = mapped.pData.cast::<u8>().add(y * mapped.RowPitch as usize);
                pixels.extend_from_slice(std::slice::from_raw_parts(row, stride));
            }
            self.context.Unmap(&staging, 0);
        }
        Ok(Bitmap {
            width,
            height,
            pixels,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
        let green = r.sdr_region(Some([1, 0, 1, 1])).unwrap();
        assert_eq!(green.pixels, [0, 255, 0, 255]);
        assert!(r.sdr_region(Some([1, 0, u32::MAX, 1])).is_err());
        assert!(r.heatmap);
        assert_eq!(r.split, Some(0.25));
    }
}
