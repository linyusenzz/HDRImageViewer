use std::{fs::File, io::BufReader, path::Path, ptr};
use windows::{
    Win32::{
        Foundation::GENERIC_READ,
        Graphics::Imaging::*,
        System::Com::{StructuredStorage::*, *},
    },
    core::{HSTRING, Interface, Result as WinResult, w},
};

#[path = "radiance.rs"]
mod radiance;

pub struct Image {
    pub width: u32,
    pub height: u32,
    pub pixels: Pixels,
}

pub enum Pixels {
    Rgba8(Vec<u8>),
    ScRgb(Vec<[f32; 4]>),
    Heif(crate::heif::Plane),
}

// Check the D3D11 texture limit and cap a single allocation before asking a
// codec to decompress potentially untrusted dimensions.
fn pixel_count(width: u32, height: u32, stride: usize) -> Result<usize, String> {
    if !(1..=16384).contains(&width)
        || !(1..=16384).contains(&height)
        || u64::from(width) * u64::from(height) * stride as u64 > 1 << 30
    {
        return Err(format!(
            "Image dimensions exceed preview limits ({width} × {height})"
        ));
    }
    Ok((width * height) as usize)
}

/// Decode on a background MTA thread. No COM objects cross into the UI.
pub fn load(path: &Path) -> Result<Image, String> {
    if path.extension().is_some_and(|ext| {
        ["heic", "heif", "avif"]
            .iter()
            .any(|kind| ext.eq_ignore_ascii_case(kind))
    }) {
        return crate::heif::decode(path);
    }
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("hdr") || ext.eq_ignore_ascii_case("rgbe"))
    {
        let file = File::open(path).map_err(|e| e.to_string())?;
        return radiance::decode(BufReader::new(file)).map_err(|e| e.to_string());
    }
    wic(path).map_err(|e| e.to_string())
}

fn wic(path: &Path) -> WinResult<Image> {
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            // SAFETY: created only after successful initialization on this thread.
            unsafe { CoUninitialize() };
        }
    }
    // SAFETY: interfaces live inside this apartment and all output buffers
    // have room for the entire oriented frame in the requested pixel format.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let _apartment = Apartment;
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory2, None, CLSCTX_INPROC_SERVER)?;
        let decoder = factory.CreateDecoderFromFilename(
            &HSTRING::from(path),
            None,
            GENERIC_READ,
            WICDecodeMetadataCacheOnDemand,
        )?;
        let frame = decoder.GetFrame(0)?;
        let linear = decoder.GetContainerFormat()? == GUID_ContainerFormatWmp;
        let (mut width, mut height) = (0, 0);
        frame.GetSize(&mut width, &mut height)?;
        let count = pixel_count(width, height, if linear { 16 } else { 4 })
            .map_err(|e| windows::core::Error::new(windows::Win32::Foundation::E_INVALIDARG, e))?;
        let mut source = if linear {
            WICConvertBitmapSource(&GUID_WICPixelFormat128bppRGBAFloat, &frame)?
        } else {
            srgb(&factory, &frame)?
        };
        let orientation = exif_orientation(&frame);
        if orientation != WICBitmapTransformRotate0 {
            let rotator = factory.CreateBitmapFlipRotator()?;
            rotator.Initialize(&source, orientation)?;
            source = rotator.cast()?;
            source.GetSize(&mut width, &mut height)?;
        }
        let pixels = if linear {
            let mut data = vec![[0f32; 4]; count];
            // WIC writes native IEEE-754 RGBA directly into the aligned output.
            let bytes = std::slice::from_raw_parts_mut(data.as_mut_ptr().cast::<u8>(), count * 16);
            source.CopyPixels(ptr::null(), width * 16, bytes)?;
            Pixels::ScRgb(data)
        } else {
            let mut data = vec![0; count * 4];
            source.CopyPixels(ptr::null(), width * 4, &mut data)?;
            Pixels::Rgba8(data)
        };
        Ok(Image {
            width,
            height,
            pixels,
        })
    }
}

fn srgb(
    factory: &IWICImagingFactory,
    frame: &IWICBitmapFrameDecode,
) -> WinResult<IWICBitmapSource> {
    // SAFETY: both interfaces belong to this worker's COM apartment.
    unsafe {
        let mut count = 0;
        if frame.GetColorContexts(&mut [], &mut count).is_ok() && (1..=8).contains(&count) {
            let mut contexts = (0..count)
                .map(|_| factory.CreateColorContext().map(Some))
                .collect::<WinResult<Vec<_>>>()?;
            if frame.GetColorContexts(&mut contexts, &mut count).is_ok() {
                for profile in contexts.iter().flatten() {
                    if profile.GetType()? != WICColorContextProfile {
                        continue;
                    }
                    let dest = factory.CreateColorContext()?;
                    dest.InitializeFromExifColorSpace(1)?;
                    let transform = factory.CreateColorTransformer()?;
                    if transform
                        .Initialize(frame, profile, &dest, &GUID_WICPixelFormat32bppBGRA)
                        .is_ok()
                    {
                        return WICConvertBitmapSource(&GUID_WICPixelFormat32bppRGBA, &transform);
                    }
                }
            }
        }
        WICConvertBitmapSource(&GUID_WICPixelFormat32bppRGBA, frame)
    }
}

fn exif_orientation(frame: &IWICBitmapFrameDecode) -> WICBitmapTransformOptions {
    // SAFETY: each successful metadata query owns a PROPVARIANT, cleared here.
    unsafe {
        if let Ok(reader) = frame.GetMetadataQueryReader() {
            for key in [
                w!("/app1/ifd/{ushort=274}"),
                w!("/ifd/{ushort=274}"),
                w!("/eXIf/ifd/{ushort=274}"),
            ] {
                let mut value = PROPVARIANT::default();
                if reader.GetMetadataByName(key, &mut value).is_ok() {
                    let orientation = PropVariantToUInt16WithDefault(&value, 1);
                    let _ = PropVariantClear(&mut value);
                    return match orientation {
                        2 => WICBitmapTransformFlipHorizontal,
                        3 => WICBitmapTransformRotate180,
                        4 => WICBitmapTransformFlipVertical,
                        // WIC applies reflections before rotation.
                        5 => WICBitmapTransformOptions(
                            WICBitmapTransformRotate90.0 | WICBitmapTransformFlipVertical.0,
                        ),
                        6 => WICBitmapTransformRotate90,
                        7 => WICBitmapTransformOptions(
                            WICBitmapTransformRotate90.0 | WICBitmapTransformFlipHorizontal.0,
                        ),
                        8 => WICBitmapTransformRotate270,
                        _ => WICBitmapTransformRotate0,
                    };
                }
            }
        }
    }
    WICBitmapTransformRotate0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_packaged_logo_as_straight_rgba() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../Assets/TitleBarIcon.png");
        let image = load(&path).unwrap();
        let Pixels::Rgba8(data) = image.pixels else {
            panic!("expected SDR")
        };
        assert_eq!(data.len(), (image.width * image.height * 4) as usize);
        let (rgba, _) = data.as_chunks::<4>();
        assert!(rgba.iter().any(|p| p[3] == 255));
        assert!(rgba.iter().any(|p| p[3] == 0));
    }
}
