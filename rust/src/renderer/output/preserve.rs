//! Crop each original JPEG plane, bypassing transfer curves and compositing.
//! WIC applied the primary EXIF orientation to both planes before upload.
use super::*;
use windows::Win32::Foundation::E_INVALIDARG;

pub struct JpegCrop {
    pub base: Bitmap,
    pub gain: Bitmap,
}

// Round outward so every recovery sample covering the requested area is kept.
fn map_axis(origin: u32, len: u32, src: u32, dst: u32) -> (u32, u32) {
    let project = |x| u64::from(x) * u64::from(dst);
    let left = (project(origin) / u64::from(src)) as u32;
    let right = project(origin + len).div_ceil(u64::from(src)) as u32;
    (left, right - left)
}
impl Renderer {
    pub fn can_keep_gain(&self) -> bool {
        self.texture
            .as_ref()
            .and_then(|t| t.gain.as_ref())
            .is_some_and(|g| !g.meta.apple && g.meta.headroom[0] <= g.meta.headroom[1])
    }
    pub fn jpeg_crop(&self, area: [u32; 4]) -> WinResult<JpegCrop> {
        let source = self.texture.as_ref().ok_or(E_POINTER)?;
        let gain = source.gain.as_ref().ok_or(E_INVALIDARG)?;
        let (w, h) = source.dimensions();
        let [x, y, width, height] = area;
        if gain.meta.apple
            || gain.meta.headroom[0] > gain.meta.headroom[1]
            || x >= w
            || y >= h
            || width == 0
            || height == 0
            || width > w - x
            || height > h - y
        {
            return Err(E_INVALIDARG.into());
        }
        let base = self.plane_crop(&source.view, (w, h), area)?;
        let gain = self.plane_crop(&gain.view, (w, h), area)?;
        Ok(JpegCrop { base, gain })
    }
    fn plane_crop(
        &self,
        view: &ID3D11ShaderResourceView,
        base: (u32, u32),
        area: [u32; 4],
    ) -> WinResult<Bitmap> {
        // SAFETY: these views refer to mip 0 of validated 2D JPEG textures.
        // CopySubresourceRegion copies stored codes even on the sRGB view.
        unsafe {
            let input: ID3D11Texture2D = view.GetResource()?.cast()?;
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            input.GetDesc(&mut desc);
            if !matches!(
                desc.Format,
                DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB
            ) {
                return Err(E_INVALIDARG.into());
            }
            let (x, width) = map_axis(area[0], area[2], base.0, desc.Width);
            let (y, height) = map_axis(area[1], area[3], base.1, desc.Height);
            let rect = D3D11_BOX {
                left: x,
                top: y,
                right: x + width,
                bottom: y + height,
                front: 0,
                back: 1,
            };
            let target = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                ArraySize: 1,
                MipLevels: 1,
                SampleDesc: SAMPLE,
                Format: desc.Format,
                Usage: D3D11_USAGE_STAGING,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                ..Default::default()
            };
            let staging = created(|p| self.device.CreateTexture2D(&target, None, Some(p)))?;
            let stride = width as usize * 4;
            let mut pixels = Vec::new();
            pixels
                .try_reserve_exact(stride * height as usize)
                .map_err(|_| Error::from_hresult(E_OUTOFMEMORY))?;
            self.context
                .CopySubresourceRegion(&staging, 0, 0, 0, 0, &input, 0, Some(&rect));
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            for row in 0..height as usize {
                let ptr = mapped
                    .pData
                    .cast::<u8>()
                    .add(row * mapped.RowPitch as usize);
                pixels.extend_from_slice(std::slice::from_raw_parts(ptr, stride));
            }
            self.context.Unmap(&staging, 0);
            Ok(Bitmap {
                format: ExportFormat::Jpeg,
                width,
                height,
                pixels,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn independent_recovery_rectangle_rounds_outward() {
        assert_eq!(map_axis(1, 1, 640, 160), (0, 1));
        assert_eq!(map_axis(3, 2, 640, 160), (0, 2));
        assert_eq!(map_axis(233, 87, 320, 81), (58, 23));
        assert_eq!(map_axis(0, 16384, 16384, 16384), (0, 16384));
    }
}
