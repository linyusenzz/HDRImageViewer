//! Exercise the actual WinRT representations without replacing the clipboard.
use super::*;
use windows::Graphics::Imaging::BitmapDecoder;

fn bytes(stream: &IRandomAccessStream) -> WinResult<Vec<u8>> {
    let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
    let len = u32::try_from(stream.Size()?).unwrap();
    assert_eq!(reader.LoadAsync(len)?.join()?, len);
    let mut result = vec![0; len as usize];
    reader.ReadBytes(&mut result)?;
    Ok(result)
}

fn package_bitmap(path: &Path) -> WinResult<IRandomAccessStream> {
    let data = image_package(&Key::read(path.to_owned()).unwrap(), None).unwrap();
    let view = data.package.GetView()?;
    assert_eq!(view.RequestedOperation()?, DataPackageOperation::Copy);
    assert_eq!(
        view.Properties()?.Title()?,
        HSTRING::from(path.file_name().unwrap())
    );
    let files = view.GetStorageItemsAsync()?.join()?;
    assert_eq!(files.Size()?, 1);
    assert_eq!(files.GetAt(0)?.Path()?, HSTRING::from(path));
    let stream = view
        .GetBitmapAsync()?
        .join()?
        .OpenReadAsync()?
        .join()?
        .cast()?;
    assert_eq!(&bytes(&stream)?[..8], b"\x89PNG\r\n\x1a\n");
    Ok(stream)
}

#[test]
fn jpeg_clipboard_rotates_pixels_and_keeps_the_original_storage_item() -> WinResult<()> {
    let _apt = Apartment::enter()?;
    let path = std::env::temp_dir().join(format!("复制旋转-{}.jpg", std::process::id()));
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
    let jpeg = bytes(&encode(image)?.cast()?)?;
    let mut source =
        b"\xff\xd8\xff\xe1\0\x22Exif\0\0II\x2a\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0".to_vec();
    source.extend([6, 0, 0, 0, 0, 0, 0, 0]);
    source.extend(&jpeg[2..]);
    fs::write(&path, &source).unwrap();
    let stream = package_bitmap(&path)?;
    let decoder = BitmapDecoder::CreateAsync(&stream)?.join()?;
    assert_eq!((decoder.PixelWidth()?, decoder.PixelHeight()?), (16, 32));
    let pixels = decoder
        .GetPixelDataTransformedAsync(
            BitmapPixelFormat::Bgra8,
            BitmapAlphaMode::Straight,
            &windows::Graphics::Imaging::BitmapTransform::new()?,
            windows::Graphics::Imaging::ExifOrientationMode::IgnoreExifOrientation,
            windows::Graphics::Imaging::ColorManagementMode::DoNotColorManage,
        )?
        .join()?
        .DetachPixelData()?;
    let top = (8 * 16 + 8) * 4;
    let bottom = (24 * 16 + 8) * 4;
    assert!(pixels[top + 2] > 245 && pixels[top] < 10);
    assert!(pixels[bottom] > 245 && pixels[bottom + 2] < 10);
    assert_eq!(fs::read(&path).unwrap(), source);
    fs::remove_file(path).unwrap();
    Ok(())
}

#[test]
fn clipboard_png_keeps_transparency_resolution_and_rejects_a_changed_file() -> WinResult<()> {
    let _apt = Apartment::enter()?;
    let path = std::env::temp_dir().join(format!("复制透明-{}.png", std::process::id()));
    let image = encode_pixels(
        BitmapEncoder::PngEncoderId()?,
        BitmapPixelFormat::Bgra8,
        BitmapAlphaMode::Straight,
        (3, 1),
        (180., 144.),
        &[0, 0, 0, 0, 0, 255, 0, 128, 255, 0, 0, 255],
    )?;
    let original = bytes(&image.cast()?)?;
    fs::write(&path, &original).unwrap();
    let key = Key::read(path.clone()).unwrap();
    let stream = package_bitmap(&path)?;
    let decoder = BitmapDecoder::CreateAsync(&stream)?.join()?;
    assert!((decoder.DpiX()? - 180.).abs() < 0.1);
    assert!((decoder.DpiY()? - 144.).abs() < 0.1);
    let pixels = decoder
        .GetPixelDataTransformedAsync(
            BitmapPixelFormat::Bgra8,
            BitmapAlphaMode::Straight,
            &BitmapTransform::new()?,
            ExifOrientationMode::IgnoreExifOrientation,
            ColorManagementMode::DoNotColorManage,
        )?
        .join()?
        .DetachPixelData()?;
    assert_eq!(&pixels[..], &[0, 0, 0, 0, 0, 255, 0, 128, 255, 0, 0, 255]);
    fs::write(&path, b"replaced").unwrap();
    assert!(image_package(&key, None).is_err());
    fs::remove_file(path).unwrap();
    Ok(())
}

#[cfg(feature = "reference-tests")]
#[test]
#[ignore = "requires paired original files and PNGs from the release's clipboard encoder"]
fn compare_clipboard_png() -> WinResult<()> {
    let _apt = Apartment::enter()?;
    let dir = PathBuf::from(std::env::var_os("HDR_VIEWER_CLIPBOARD_CASES").unwrap());
    let mut count = 0;
    for file in fs::read_dir(dir.join("input")).unwrap() {
        let path = file.unwrap().path();
        let name = path.file_name().unwrap();
        let reference = dir.join("expected").join(name).with_extension("png");
        let stream = package_bitmap(&path)?;
        let image = bytes(&stream)?;
        let expected = fs::read(&reference).unwrap();
        assert!(image == expected, "PNG stream mismatch for {name:?}");
        let decoder = BitmapDecoder::CreateAsync(&stream)?.join()?;
        println!(
            "Matched {name:?} {} x {}, {:.2} x {:.2} DPI, {} bytes",
            decoder.PixelWidth()?,
            decoder.PixelHeight()?,
            decoder.DpiX()?,
            decoder.DpiY()?,
            image.len()
        );
        count += 1;
    }
    assert!(count > 0);
    Ok(())
}
