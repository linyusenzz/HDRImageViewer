//! Match HomePage.Export.cs for the SDR crop option. WIC crops the oriented
//! source, including a PQ PNG's stored codes or the base layer of a gain JPEG.
//! Converting the display texture back to sRGB would change those values.
use super::*;
use windows::{Graphics::Imaging::BitmapBounds, core::Error};

pub(super) fn write(
    output: &mut CheckedOutput<'_>,
    path: &Path,
    source: (u32, u32),
    [x, y, width, height]: [u32; 4],
    format: ExportFormat,
) -> WinResult<()> {
    if !format.supports_size(width, height)
        || x >= source.0
        || y >= source.1
        || width > source.0 - x
        || height > source.1 - y
    {
        return Err(Error::new(E_INVALIDARG, tr!(ErrorCropBoundsInvalid)));
    }

    let _apt = Apartment::enter()?;
    let (codec, pixel_format, alpha, stride) = match format {
        ExportFormat::Png => (
            BitmapEncoder::PngEncoderId()?,
            BitmapPixelFormat::Rgba8,
            BitmapAlphaMode::Premultiplied,
            4,
        ),
        ExportFormat::Tiff => (
            BitmapEncoder::TiffEncoderId()?,
            BitmapPixelFormat::Rgba16,
            BitmapAlphaMode::Premultiplied,
            8,
        ),
        ExportFormat::Jpeg => (
            BitmapEncoder::JpegEncoderId()?,
            BitmapPixelFormat::Bgra8,
            BitmapAlphaMode::Ignore,
            4,
        ),
        _ => return Err(E_INVALIDARG.into()),
    };
    let count = crate::decode::pixel_count(width, height, stride)
        .map_err(|e| Error::new(E_INVALIDARG, e))?;
    let path = std::path::absolute(path)?;
    let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(path.as_path()))?.join()?;
    let input = file.OpenReadAsync()?.join()?;
    let decoder = BitmapDecoder::CreateAsync(&input)?.join()?;
    if (
        decoder.OrientedPixelWidth()?,
        decoder.OrientedPixelHeight()?,
    ) != source
    {
        return Err(Error::new(E_INVALIDARG, tr!(FileChanged)));
    }
    let transform = BitmapTransform::new()?;
    transform.SetBounds(BitmapBounds {
        X: x,
        Y: y,
        Width: width,
        Height: height,
    })?;
    output.mode.check()?;
    let pixels = decoder
        .GetPixelDataTransformedAsync(
            pixel_format,
            alpha,
            &transform,
            ExifOrientationMode::RespectExifOrientation,
            ColorManagementMode::ColorManageToSRgb,
        )?
        .join()?
        .DetachPixelData()?;
    if pixels.len() != count * stride {
        return Err(Error::new(E_INVALIDARG, tr!(PixelMismatch)));
    }
    output.mode.check()?;
    let stream = encode_pixels(
        codec,
        pixel_format,
        alpha,
        (width, height),
        (decoder.DpiX()?, decoder.DpiY()?),
        &pixels,
    )?;
    drop(pixels);
    write_stream(output, &stream)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::{Pixels, load};

    fn fixture(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hdr-crop-{name}-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        dir
    }

    fn crop(
        path: &Path,
        source: (u32, u32),
        rect: [u32; 4],
        format: ExportFormat,
    ) -> Result<PathBuf, String> {
        let output = path.with_file_name(format!("result.{}", format.extension()));
        save(
            &Key::read(path.to_owned())?,
            Destination {
                path: output.clone(),
                format: Some(format),
            },
            SaveData::SdrCrop {
                format,
                rect,
                source,
            },
        )?;
        Ok(output)
    }

    #[test]
    fn sdr_crop_of_pq_png_uses_file_codes_in_both_output_depths() -> Result<(), String> {
        let dir = fixture("pq");
        let path = dir.join("pq.png");
        let words = [0x7c51u16, 0x8460, 0x7755, 0xffff];
        let mut pixels = vec![0; 8];
        pixels.extend(words.into_iter().flat_map(u16::to_le_bytes));
        write_hdr(
            &mut fs::File::create(&path).unwrap(),
            Bitmap {
                format: ExportFormat::Pq(Codec::Png),
                width: 2,
                height: 1,
                pixels,
            },
            16,
        )
        .unwrap();
        let png = crop(&path, (2, 1), [1, 0, 1, 1], ExportFormat::Png)?;
        let Pixels::Rgba8(bytes) = load(&png)?.pixels else {
            panic!("Expected an 8-bit PNG")
        };
        assert_eq!(bytes, [0x7c, 0x84, 0x77, 0xff]);
        let tif = crop(&path, (2, 1), [1, 0, 1, 1], ExportFormat::Tiff)?;
        let Pixels::Encoded16(data, _) = load(&tif)?.pixels else {
            panic!("Expected a 16-bit TIFF")
        };
        assert_eq!(data, words);
        fs::remove_dir_all(dir).unwrap();
        Ok(())
    }

    #[test]
    fn crop_keeps_alpha_dpi_and_does_not_replace_output_on_bad_bounds() -> WinResult<()> {
        let _apt = Apartment::enter()?;
        let dir = fixture("alpha");
        let path = dir.join("透明.png");
        let pixels = [255, 0, 0, 255, 0, 0, 0, 0, 0, 255, 0, 128, 0, 0, 255, 255];
        let stream = encode_pixels(
            BitmapEncoder::PngEncoderId()?,
            BitmapPixelFormat::Rgba8,
            BitmapAlphaMode::Straight,
            (4, 1),
            (180., 144.),
            &pixels,
        )?;
        write_stream(&mut fs::File::create(&path)?, &stream)?;
        let png = crop(&path, (4, 1), [1, 0, 3, 1], ExportFormat::Png).unwrap();
        let Pixels::Rgba8(bytes) = load(&png).unwrap().pixels else {
            panic!("Expected an 8-bit PNG")
        };
        assert_eq!(bytes, &pixels[4..]);
        {
            let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(png.as_path()))?.join()?;
            let decoder = BitmapDecoder::CreateAsync(&file.OpenReadAsync()?.join()?)?.join()?;
            assert!((decoder.DpiX()? - 180.).abs() < 0.1);
            assert!((decoder.DpiY()? - 144.).abs() < 0.1);
        }
        let before = fs::read(&png)?;
        for (source, rect) in [
            ((4, 2), [0, 0, 1, 1]),
            ((4, 1), [0, 0, 0, 1]),
            ((4, 1), [u32::MAX, 0, 2, 1]),
            ((4, 1), [3, 0, 2, 1]),
        ] {
            assert!(crop(&path, source, rect, ExportFormat::Png).is_err());
            assert_eq!(fs::read(&png)?, before);
            assert_eq!(fs::read_dir(&dir)?.count(), 2);
        }
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn stale_crop_cannot_overwrite_destination_when_bmp_size_and_mtime_match() -> WinResult<()> {
        let _apt = Apartment::enter()?;
        let dir = fixture("stale");
        let path = dir.join("preview.bmp");
        let replacement = dir.join("new.bmp");
        let output = dir.join("result.png");
        let write_bmp = |path: &Path, color: [u8; 4]| -> WinResult<()> {
            let stream = encode_pixels(
                BitmapEncoder::BmpEncoderId()?,
                BitmapPixelFormat::Bgra8,
                BitmapAlphaMode::Ignore,
                (2, 2),
                (96., 96.),
                &color.repeat(4),
            )?;
            write_stream(&mut fs::File::create(path)?, &stream)
        };
        write_bmp(&path, [0, 0, 255, 255])?;
        let mtime = path.metadata()?.modified()?;
        fs::write(&output, b"previous")?;
        for in_place in [false, true] {
            let current = Key::read(path.clone()).unwrap();
            if in_place {
                // Move beyond the filesystem clock tick for a same-ID rewrite.
                std::thread::sleep(Duration::from_millis(32));
            }
            let dest = if in_place { &path } else { &replacement };
            write_bmp(
                dest,
                if in_place {
                    [0, 0, 255, 255]
                } else {
                    [255, 0, 0, 255]
                },
            )?;
            fs::File::options()
                .write(true)
                .open(dest)?
                .set_modified(mtime)?;
            if !in_place {
                fs::rename(&replacement, &path)?;
            }
            assert_eq!(path.metadata()?.len(), current.length);
            assert_eq!(path.metadata()?.modified()?, mtime);
            let result = save(
                &current,
                Destination {
                    path: output.clone(),
                    format: Some(ExportFormat::Png),
                },
                SaveData::SdrCrop {
                    format: ExportFormat::Png,
                    rect: [0, 0, 1, 1],
                    source: (2, 2),
                },
            );
            assert_eq!(result.unwrap_err(), tr!(FileChanged));
            assert_eq!(fs::read(&output)?, b"previous");
            assert_eq!(fs::read_dir(&dir)?.count(), 2);
        }
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn crop_bounds_address_oriented_jpeg_pixels() -> WinResult<()> {
        let _apt = Apartment::enter()?;
        let dir = fixture("exif");
        let path = dir.join("旋转.jpg");
        let image = Bitmap {
            format: ExportFormat::Jpeg,
            width: 32,
            height: 16,
            pixels: (0..32 * 16)
                .flat_map(|i| {
                    if i % 32 < 16 {
                        [0, 0, 255, 255]
                    } else {
                        [255, 0, 0, 255]
                    }
                })
                .collect(),
        };
        let mut jpeg = Vec::new();
        write_stream(&mut jpeg, &encode(image)?)?;
        // Orientation 6 rotates the blue half to the bottom. Row 18 doesn't
        // exist in the unrotated image.
        let mut source =
            b"\xff\xd8\xff\xe1\0\x22Exif\0\0II\x2a\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0"
                .to_vec();
        source.extend([6, 0, 0, 0, 0, 0, 0, 0]);
        source.extend(&jpeg[2..]);
        fs::write(&path, &source)?;
        let jpg = crop(&path, (16, 32), [4, 18, 8, 12], ExportFormat::Jpeg).unwrap();
        let out = load(&jpg).unwrap();
        assert_eq!((out.width, out.height), (8, 12));
        let Pixels::Rgba8(pixels) = out.pixels else {
            panic!("Expected a JPEG")
        };
        assert!(
            pixels
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| p[0] < 12 && p[2] > 243 && p[3] == 255)
        );
        assert_eq!(fs::read(&path)?, source);
        fs::remove_dir_all(dir)?;
        Ok(())
    }
}
