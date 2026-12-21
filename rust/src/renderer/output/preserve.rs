//! Crop each original JPEG plane, bypassing transfer curves and compositing.
//! WIC applied the primary EXIF orientation to both planes before upload.
use super::*;
use windows::Win32::Foundation::E_INVALIDARG;

pub struct JpegCrop {
    pub base: Bitmap,
    pub gain: Bitmap,
    pub base_managed: bool,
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
            .is_some_and(|g| !g.meta.apple && g.meta.headroom[0] < g.meta.headroom[1])
    }
    #[cfg(test)]
    pub fn jpeg_crop(&self, area: [u32; 4]) -> WinResult<JpegCrop> {
        let mut request = self.preserve_output(area)?;
        request.submit(self, false)?;
        while !request.advance(self, false)? {}
        match request.finish() {
            Output::Crop(crop) => Ok(crop),
            _ => unreachable!(),
        }
    }

    pub(super) fn preserve_output(&self, area: [u32; 4]) -> WinResult<Readback> {
        let source = self.source_texture()?;
        let gain = source.gain.as_ref().ok_or(E_INVALIDARG)?;
        let (w, h) = source.dimensions();
        let [x, y, width, height] = area;
        if !self.can_keep_gain()
            || x >= w
            || y >= h
            || width == 0
            || height == 0
            || width > w - x
            || height > h - y
        {
            return Err(E_INVALIDARG.into());
        }
        let (gx, gain_width) = map_axis(x, width, w, gain.size.0);
        let (gy, gain_height) = map_axis(y, height, h, gain.size.1);
        if !ExportFormat::Preserve.supports_size(width, height)
            || !ExportFormat::Preserve.supports_size(gain_width, gain_height)
        {
            return Err(Error::new(E_INVALIDARG, tr!(InvalidSize)));
        }
        self.raw_plane(
            area,
            Transfer::Base {
                gain_area: [gx, gy, gain_width, gain_height],
                base_managed: gain.meta.base_managed,
            },
            None,
        )
    }

    pub(super) fn raw_plane(
        &self,
        area: [u32; 4],
        transfer: Transfer,
        targets: Option<Targets>,
    ) -> WinResult<Readback> {
        Readback::new(
            self,
            area,
            ExportFormat::Jpeg,
            (DXGI_FORMAT_R8G8B8A8_UNORM, 4),
            transfer,
            targets,
        )
    }

    pub(super) fn copy_plane(
        &self,
        staging: &ID3D11Texture2D,
        view: &ID3D11ShaderResourceView,
        strips: Option<&strips::Strips>,
        area: [u32; 4],
    ) -> WinResult<()> {
        // Copy each strip's non-overlapping core into its final position
        // in the staging block. Copying between UNORM and SRGB views of
        // the same RGBA8 family preserves the original JPEG codes.
        let copy = |view: &ID3D11ShaderResourceView,
                    [x, y, w, h]: [u32; 4],
                    [dx, dy]: [u32; 2]|
         -> WinResult<()> {
            // SAFETY: both resources use this renderer's device. The caller
            // has projected area into the bounds of this specific plane.
            unsafe {
                let input: ID3D11Texture2D = view.GetResource()?.cast()?;
                let mut desc = D3D11_TEXTURE2D_DESC::default();
                input.GetDesc(&mut desc);
                if !matches!(
                    desc.Format,
                    DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB
                ) || x + w > desc.Width
                    || y + h > desc.Height
                {
                    return Err(E_INVALIDARG.into());
                }
                let rect = D3D11_BOX {
                    left: x,
                    top: y,
                    right: x + w,
                    bottom: y + h,
                    front: 0,
                    back: 1,
                };
                self.context
                    .CopySubresourceRegion(staging, 0, dx, dy, 0, &input, 0, Some(&rect));
            }
            Ok(())
        };
        let Some(strips) = strips else {
            return copy(view, area, [0, 0]);
        };
        let axis = strips.axis;
        let start = area[axis];
        let end = start + area[axis + 2];
        let mut copied = start;
        for (strip, plane) in &strips.parts {
            let lo = strip.start.max(start);
            let hi = strip.end.min(end);
            if hi <= lo {
                continue;
            }
            if lo != copied {
                return Err(E_INVALIDARG.into());
            }
            let mut rect = area;
            rect[axis] = lo - strip.origin;
            rect[axis + 2] = hi - lo;
            let mut offset = [0, 0];
            offset[axis] = lo - start;
            copy(plane, rect, offset)?;
            copied = hi;
        }
        if copied != end {
            return Err(E_INVALIDARG.into());
        }
        Ok(())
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

    #[test]
    fn jpeg_crop_rejects_oversized_base_or_gain_before_readback() {
        use crate::gain::{Metadata, Pair};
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
        let solid = |width: u32, height: u32, value: u8| Image {
            width,
            height,
            has_alpha: true,
            pixels: Pixels::Rgba8(vec![value; width as usize * height as usize * 4]),
        };
        let mut r = Renderer::new(32, 32).unwrap();

        // Wide 16384x128 gain-map JPEG: 8192x128 crop succeeds, 8194x128 fails
        // immediately at the Preserve size pre-check before GPU staging readback.
        r.load(&Pair::combine(
            solid(16_384, 128, 200),
            solid(4_096, 32, 128),
            meta,
        ))
        .unwrap();
        assert!(r.can_keep_gain());
        let ok = r.jpeg_crop([0, 0, 8_192, 128]).unwrap();
        assert_eq!((ok.base.width, ok.base.height), (8_192, 128));
        assert_eq!(ok.base.pixels.len(), 8_192 * 128 * 4);
        assert_eq!((ok.gain.width, ok.gain.height), (2_048, 32));
        assert_eq!(ok.gain.pixels.len(), 2_048 * 32 * 4);

        let err = r
            .jpeg_crop([0, 0, 8_194, 128])
            .err()
            .expect("8194x128 preserve crop must be rejected");
        assert_eq!(err.code(), E_INVALIDARG);
        assert!(err.to_string().contains(tr!(InvalidSize)));

        // Projected gain-map plane exceeding 8192 must also fail pre-check even
        // when the base crop itself is within the 8192 limit.
        r.load(&Pair::combine(
            solid(4_096, 64, 200),
            solid(16_384, 64, 128),
            meta,
        ))
        .unwrap();
        assert!(r.can_keep_gain());
        let ok = r.jpeg_crop([0, 0, 2_048, 64]).unwrap();
        assert_eq!((ok.base.width, ok.base.height), (2_048, 64));
        assert_eq!((ok.gain.width, ok.gain.height), (8_192, 64));

        let err = r
            .jpeg_crop([0, 0, 2_049, 64])
            .err()
            .expect("projected 8196x64 gain-map crop must be rejected");
        assert_eq!(err.code(), E_INVALIDARG);
        assert!(err.to_string().contains(tr!(InvalidSize)));
    }
}
