//! Full-resolution output. Do not capture the window or inherit the
//! current zoom, comparison split, heatmap, desktop white point or overlays.
use super::*;
use crate::settings::Mode;
use windows::Win32::Foundation::E_OUTOFMEMORY;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    Png,
    Jxl,
    Avif,
    Heic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GainCodec {
    Jpeg,
    Heic,
    Avif,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    #[default]
    Png,
    Jpeg,
    Tiff,
    Pq(Codec),
    Hlg(Codec, u16),
    FloatTiff,
    Exr,
    Jxr,
    Gain(GainCodec, bool),
}
impl ExportFormat {
    pub fn choices(hdr: bool) -> &'static [Self] {
        use ExportFormat::*;
        const ALL: &[ExportFormat] = &[
            Png,
            Jpeg,
            Tiff,
            Pq(Codec::Png),
            Hlg(Codec::Png, 1000),
            FloatTiff,
            Exr,
            Jxr,
            Pq(Codec::Jxl),
            Hlg(Codec::Jxl, 1000),
            Pq(Codec::Avif),
            Hlg(Codec::Avif, 1000),
            Pq(Codec::Heic),
            Hlg(Codec::Heic, 1000),
            Gain(GainCodec::Jpeg, false),
            Gain(GainCodec::Heic, false),
            Gain(GainCodec::Avif, false),
        ];
        if hdr { ALL } else { &ALL[..3] }
    }
    pub fn index(self) -> usize {
        let key = match self {
            Self::Hlg(codec, _) => Self::Hlg(codec, 1000),
            Self::Gain(codec, _) => Self::Gain(codec, false),
            other => other,
        };
        Self::choices(true)
            .iter()
            .position(|&t| t == key)
            .expect("missing export choice")
    }
    pub fn hdr(self) -> bool {
        !matches!(self, Self::Png | Self::Jpeg | Self::Tiff)
    }
    pub fn coded(self) -> Option<(Codec, u8)> {
        match self {
            Self::Pq(codec) => Some((codec, 16)),
            Self::Hlg(codec, _) => Some((codec, 18)),
            _ => None,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Png => "SDR PNG",
            Self::Jpeg => "SDR JPEG",
            Self::Tiff => "SDR TIFF (16 位)",
            Self::Pq(Codec::Png) => "HDR PNG (PQ)",
            Self::Hlg(Codec::Png, _) => "HDR PNG (HLG)",
            Self::Pq(Codec::Jxl) => "JPEG XL (PQ)",
            Self::Hlg(Codec::Jxl, _) => "JPEG XL (HLG)",
            Self::Pq(Codec::Avif) => "HDR AVIF (PQ)",
            Self::Hlg(Codec::Avif, _) => "HDR AVIF (HLG)",
            Self::Pq(Codec::Heic) => "HDR HEIC (PQ)",
            Self::Hlg(Codec::Heic, _) => "HDR HEIC (HLG)",
            Self::FloatTiff => "HDR TIFF (32 位浮点)",
            Self::Exr => "OpenEXR (16 位浮点)",
            Self::Jxr => "JPEG XR (16 位浮点)",
            Self::Gain(GainCodec::Jpeg, _) => "JPEG · Ultra HDR 增益图",
            Self::Gain(GainCodec::Heic, _) => "HEIC · Gain Map",
            Self::Gain(GainCodec::Avif, _) => "AVIF · Gain Map",
        }
    }
    pub fn suffix(self) -> &'static str {
        match self {
            Self::Png | Self::Jpeg | Self::Tiff => "SDR",
            Self::Gain(..) => "GainMap",
            Self::Pq(_) => "PQ",
            Self::Hlg(..) => "HLG",
            Self::FloatTiff | Self::Exr | Self::Jxr => "HDR",
        }
    }
    pub fn extension(self) -> &'static str {
        match self {
            Self::Jpeg | Self::Gain(GainCodec::Jpeg, _) => "jpg",
            Self::Gain(GainCodec::Heic, _) => "heic",
            Self::Gain(GainCodec::Avif, _) => "avif",
            Self::Tiff | Self::FloatTiff => "tif",
            Self::Exr => "exr",
            Self::Jxr => "jxr",
            Self::Png => "png",
            Self::Pq(c) | Self::Hlg(c, _) => match c {
                Codec::Png => "png",
                Codec::Jxl => "jxl",
                Codec::Avif => "avif",
                Codec::Heic => "heic",
            },
        }
    }
    // Matches ViewerTools.z in Export.hlsl. The fraction requests YUV packing.
    pub(super) fn flag(self) -> f32 {
        match self {
            Self::Gain(..) => 7.,
            Self::Png => 1.,
            Self::Pq(Codec::Avif | Codec::Heic) => 2.25,
            Self::Hlg(Codec::Avif | Codec::Heic, _) => 3.25,
            Self::Pq(_) => 2.,
            Self::Hlg(..) => 3.,
            Self::Tiff => 4.,
            Self::Jpeg => 5.,
            Self::FloatTiff | Self::Exr | Self::Jxr => 6.,
        }
    }
}

pub struct Bitmap {
    pub format: ExportFormat,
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
        self.output_region(None, ExportFormat::Png)
    }
    pub fn image_size(&self) -> Option<(u32, u32)> {
        self.texture.as_ref().map(Texture::dimensions)
    }
    pub fn output_region(&self, area: Option<[u32; 4]>, format: ExportFormat) -> WinResult<Bitmap> {
        let texture = self.texture.as_ref().ok_or(E_POINTER)?;
        let (w, h) = texture.dimensions();
        let hdr = format.hdr();
        let (dxgi, bytes) = match format {
            ExportFormat::Png | ExportFormat::Jpeg => (DXGI_FORMAT_B8G8R8A8_UNORM_SRGB, 4),
            ExportFormat::Pq(_) | ExportFormat::Hlg(..) | ExportFormat::Tiff => {
                (DXGI_FORMAT_R16G16B16A16_UNORM, 8)
            }
            ExportFormat::Exr | ExportFormat::Jxr | ExportFormat::Gain(..) => {
                (DXGI_FORMAT_R16G16B16A16_FLOAT, 8)
            }
            ExportFormat::FloatTiff => (DXGI_FORMAT_R32G32B32A32_FLOAT, 16),
        };
        let [left, top, width, height] = area.unwrap_or([0, 0, w, h]);
        if matches!(format,ExportFormat::Hlg(_, n) if !(400..=1000).contains(&n))
            || (hdr && !texture.is_hdr())
            || left >= w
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
        let stride = width as usize * bytes;
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(stride * height as usize)
            .map_err(|_| Error::from_hresult(E_OUTOFMEMORY))?;
        let mut desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            Format: dxgi,
            ArraySize: 1,
            MipLevels: 1,
            SampleDesc: SAMPLE,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            ..Default::default()
        };
        let mut controls = Controls::default();
        controls.prefs.mode = if hdr { Mode::Alternate } else { Mode::Sdr };
        controls.prefs.clip = !hdr && self.controls.prefs.clip;
        unsafe {
            let export = {
                let shader = created(|out| {
                    self.device.CreatePixelShader(
                        include_bytes!("../../shaders/Export.PS.cso"),
                        None,
                        Some(out),
                    )
                })?;
                Some((shader, format))
            };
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
                    export,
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
            format,
            pixels,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bt2020_primary_exports_preserve_black_channels() {
        let mut r = Renderer::new(3, 1).unwrap();
        for transfer in [16, 18] {
            let pixels = vec![42000, 0, 0, 65535, 0, 42000, 0, 65535, 0, 0, 42000, 65535];
            r.load(&Image {
                width: 3,
                height: 1,
                pixels: Pixels::Encoded16(pixels, crate::color::Color::cicp(9, transfer)),
            })
            .unwrap();
            for target in [
                ExportFormat::Pq(Codec::Png),
                ExportFormat::Hlg(Codec::Png, 600),
                ExportFormat::Hlg(Codec::Png, 1000),
            ] {
                let out = r.output_region(None, target).unwrap();
                let crop = r.output_region(Some([1, 0, 2, 1]), target).unwrap();
                assert_eq!(&out.pixels[8..], &crop.pixels);
                for (index, pixel) in out.pixels.as_chunks::<8>().0.iter().enumerate() {
                    for (channel, pair) in pixel[..6].as_chunks::<2>().0.iter().enumerate() {
                        let code = u16::from_le_bytes(*pair);
                        if channel != index {
                            assert_eq!(
                                code, 0,
                                "{transfer} -> {target:?}, pixel {index}, channel {channel}"
                            );
                        } else if matches!(
                            (transfer, target),
                            (16, ExportFormat::Pq(Codec::Png))
                                | (18, ExportFormat::Hlg(Codec::Png, 1000))
                        ) {
                            assert!(code.abs_diff(42000) <= 1, "roundtrip: {code}");
                        } else {
                            assert!(code > 10000);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn hlg_peak_matches_reference_gamma_and_clips_at_selected_luminance() {
        let mut r = Renderer::new(8, 1).unwrap();
        let nits = [0., 1., 80., 203., 400., 600., 1000., 2000.];
        r.load(&Image {
            width: 8,
            height: 1,
            pixels: Pixels::ScRgb(nits.map(|n| [n / 80., n / 80., n / 80., 1.]).to_vec()),
        })
        .unwrap();
        for peak in [400, 600, 725, 1000] {
            let mode = ExportFormat::Hlg(Codec::Png, peak);
            let full = r.output_region(None, mode).unwrap();
            let cropped = r.output_region(Some([2, 0, 3, 1]), mode).unwrap();
            assert_eq!(&full.pixels[16..40], cropped.pixels.as_slice());
            let target = f64::from(peak);
            let gamma = 1.2 + 0.42 * (target / 1000.).log10();
            for (values, n) in full.pixels.as_chunks::<8>().0.iter().zip(nits) {
                let scene = (f64::from(n) / target).min(1.).powf(1. / gamma);
                let code = if scene <= 1. / 12. {
                    (3. * scene).sqrt()
                } else {
                    0.17883277 * (12. * scene - 0.28466892).ln() + 0.55991073
                };
                let expected = (code * 65535.).round() as u16;
                for pair in values[..6].as_chunks::<2>().0 {
                    let actual = u16::from_le_bytes([pair[0], pair[1]]);
                    assert!(
                        actual.abs_diff(expected) <= 2,
                        "peak={peak} nits={n} expected={expected} actual={actual}"
                    );
                }
            }
        }
        for peak in [0, 399, 1001, u16::MAX] {
            assert!(
                r.output_region(None, ExportFormat::Hlg(Codec::Png, peak))
                    .is_err()
            );
        }
    }

    #[test]
    #[ignore = "requires HDR_VIEWER_INTEGRATION with original C# EXR + PNG exports"]
    fn hdr_codes_match_release_exports() {
        let base = std::path::PathBuf::from(std::env::var_os("HDR_VIEWER_INTEGRATION").unwrap());
        let mut r = Renderer::new(1, 1).unwrap();
        for (source, target, format) in [
            (
                "synthetic-seed.exr",
                "synthetic-hdr-pq-640x320.png",
                ExportFormat::Pq(Codec::Png),
            ),
            (
                "thumbnails/appearance-scene.exr",
                "thumbnails/appearance-Pq.png",
                ExportFormat::Pq(Codec::Png),
            ),
            (
                "thumbnails/appearance-scene.exr",
                "thumbnails/appearance-Hlg.png",
                ExportFormat::Hlg(Codec::Png, 1000),
            ),
        ] {
            let input = crate::decode::load(&base.join(source)).unwrap();
            let reference = crate::decode::load(&base.join(target)).unwrap();
            assert_eq!(
                (input.width, input.height),
                (reference.width, reference.height)
            );
            r.load(&input).unwrap();
            let out = r.output_region(None, format).unwrap();
            let Pixels::Encoded16(codes, _) = reference.pixels else {
                panic!("missing reference codes")
            };
            assert_eq!(out.pixels.len(), codes.len() * 2);
            let mut max = 0;
            let mut squared = 0.0;
            for (a, b) in out
                .pixels
                .as_chunks::<8>()
                .0
                .iter()
                .zip(codes.as_chunks::<4>().0)
            {
                for i in 0..3 {
                    let raw = u16::from_le_bytes([a[2 * i], a[2 * i + 1]]);
                    let diff = raw.abs_diff(b[i]);
                    squared += f64::from(diff).powi(2);
                    max = max.max(diff);
                }
            }
            let rms = (squared / (input.width * input.height * 3) as f64).sqrt();
            println!(
                "{target} {}x{}: code RMS {rms:.3}, max {max}",
                input.width, input.height
            );
            assert!(rms < 4. && max <= 16, "{target}: RMS {rms}, max {max}");
        }
    }
    #[test]
    fn sdr_exports_reopen_with_correct_depth_color_and_coverage() -> Result<(), String> {
        use crate::{
            cache::Key,
            files::actions::{Destination, save},
        };
        let dir = std::env::temp_dir().join(format!("hdr-sdr-formats-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let source = dir.join("source.bin");
        std::fs::write(&source, b"source").unwrap();
        let key = Key::read(source.clone())?;
        let mut r = Renderer::new(16, 16)?;
        let row = [
            [111, 0, 0, 255],
            [203, 66, 121, 128],
            [0, 0, 0, 0],
            [0, 122, 0, 255],
        ];
        r.load(&Image {
            width: 4,
            height: 1,
            pixels: Pixels::Rgba8(row.concat()),
        })?;
        for &format in ExportFormat::choices(false) {
            let image = r
                .output_region(Some([1, 0, 2, 1]), format)
                .map_err(|e| e.to_string())?;
            match format {
                ExportFormat::Png => assert_eq!(image.pixels, [121, 66, 203, 128, 0, 0, 0, 0]),
                ExportFormat::Jpeg => assert_eq!(&image.pixels[4..], &[0, 0, 0, 255]),
                ExportFormat::Tiff => assert_eq!(image.pixels.len(), 16),
                _ => unreachable!(),
            }
            let path = dir.join(format!("test.{}", format.extension()));
            let original = image.pixels.clone();
            save(
                &key,
                Destination {
                    path: path.clone(),
                    format: Some(format),
                },
                Some(image),
            )?;
            let decoded = crate::decode::load(&path)?;
            assert_eq!((decoded.width, decoded.height), (2, 1));
            match (format, decoded.pixels) {
                (ExportFormat::Png, Pixels::Rgba8(data)) => assert_eq!(data, row[1..=2].concat()),
                (ExportFormat::Tiff, Pixels::Encoded16(data, _)) => {
                    let words = original
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|&b| u16::from_le_bytes(b))
                        .collect::<Vec<_>>();
                    assert_eq!(data, words);
                    assert_eq!(data[3], 128 * 257);
                    assert_eq!(data[7], 0);
                }
                (ExportFormat::Jpeg, Pixels::Rgba8(data)) => {
                    assert_eq!(&std::fs::read(&path).unwrap()[..3], &[0xff, 0xd8, 0xff]);
                    assert_eq!(data[3], 255);
                    assert_eq!(data[7], 255);
                }
                _ => panic!("Unexpected depth or pixel type for {format:?}"),
            }
            std::fs::remove_file(path).unwrap();
        }
        std::fs::remove_file(source).unwrap();
        std::fs::remove_dir(dir).unwrap();
        Ok(())
    }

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
        let green = r
            .output_region(Some([1, 0, 1, 1]), ExportFormat::Png)
            .unwrap();
        assert_eq!(green.pixels, [0, 255, 0, 255]);
        assert!(
            r.output_region(Some([1, 0, u32::MAX, 1]), ExportFormat::Png)
                .is_err()
        );
        assert!(r.output_region(None, ExportFormat::Pq(Codec::Png)).is_err());
        assert!(r.heatmap);
        assert_eq!(r.split, Some(0.25));
    }
}
