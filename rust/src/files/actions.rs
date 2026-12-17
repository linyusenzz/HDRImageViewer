//! File operations shared by the title bar, shortcuts and canvas menu.
//! Only the pickers, Explorer and Clipboard publication run on the UI thread.
use super::*;
use crate::{
    cache::Key,
    renderer::output::{Bitmap, Transfer},
};
use std::{
    fs,
    io::{self, Write},
    sync::atomic::{AtomicU64, Ordering},
};
use windows::{
    ApplicationModel::DataTransfer::{Clipboard, DataPackage, DataPackageOperation},
    Graphics::Imaging::{BitmapAlphaMode, BitmapEncoder, BitmapPixelFormat},
    Storage::{IStorageItem, StorageDeleteOption, StorageFile, Streams::*},
    Win32::{System::WinRT::*, UI::Shell::*},
    core::{Interface, Result as WinResult},
};

pub(crate) struct Apartment;
impl Apartment {
    pub(crate) fn enter() -> WinResult<Self> {
        unsafe { RoInitialize(RO_INIT_MULTITHREADED)? };
        Ok(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { RoUninitialize() }
    }
}

pub fn reveal(path: &Path) -> WinResult<()> {
    unsafe {
        let mut item = std::ptr::null_mut();
        SHParseDisplayName(&HSTRING::from(path), None, &mut item, 0, None)?;
        let result = SHOpenFolderAndSelectItems(item, None, 0);
        CoTaskMemFree(Some(item.cast()));
        result
    }
}

pub fn publish(package: &DataPackage) -> WinResult<()> {
    Clipboard::SetContent(package)?;
    Clipboard::Flush()
}

pub fn copy_path(path: &Path) -> WinResult<()> {
    let package = DataPackage::new()?;
    package.SetRequestedOperation(DataPackageOperation::Copy)?;
    package.SetText(&HSTRING::from(path))?;
    publish(&package)
}

fn encode(image: Bitmap) -> WinResult<InMemoryRandomAccessStream> {
    let stream = InMemoryRandomAccessStream::new()?;
    let encoder = BitmapEncoder::CreateAsync(BitmapEncoder::PngEncoderId()?, &stream)?.join()?;
    encoder.SetPixelData(
        BitmapPixelFormat::Bgra8,
        BitmapAlphaMode::Ignore,
        image.width,
        image.height,
        96.,
        96.,
        &image.pixels,
    )?;
    encoder.FlushAsync()?.join()?;
    stream.Seek(0)?;
    Ok(stream)
}

pub struct CopyData {
    pub package: DataPackage,
    pub stream: Option<InMemoryRandomAccessStream>,
}

pub fn image_package(path: &Path, bitmap: Option<Bitmap>) -> WinResult<CopyData> {
    let _apt = Apartment::enter()?;
    let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(path))?.join()?;
    let package = DataPackage::new()?;
    package.SetRequestedOperation(DataPackageOperation::Copy)?;
    package.Properties()?.SetTitle(&file.Name()?)?;
    let stream = bitmap.map(encode).transpose()?;
    let source = if let Some(s) = &stream {
        RandomAccessStreamReference::CreateFromStream(s)?
    } else {
        RandomAccessStreamReference::CreateFromFile(&file)?
    };
    package.SetBitmap(&source)?;
    let items: windows_collections::IIterable<IStorageItem> =
        windows_collections::IIterable::from_marshaled(vec![Some(file.cast::<IStorageItem>()?)])?;
    package.SetStorageItemsReadOnly(&items)?;
    Ok(CopyData { package, stream })
}

fn unchanged(key: &Key) -> Result<(), String> {
    if Key::read(key.path.clone())? != *key {
        return Err("文件已更改，请刷新后重试".into());
    }
    Ok(())
}

pub fn delete(key: &Key) -> Result<(), String> {
    let _apt = Apartment::enter().map_err(|e| e.to_string())?;
    let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(key.path.as_path()))
        .and_then(|op| op.join())
        .map_err(|e| e.to_string())?;
    unchanged(key)?;
    file.DeleteAsync(StorageDeleteOption::Default)
        .and_then(|op| op.join())
        .map_err(|e| e.to_string())
}

pub struct Destination {
    pub path: PathBuf,
    pub transfer: Option<Transfer>,
}

pub fn choose_destination(
    owner: isize,
    path: &Path,
    transfer: Option<Transfer>,
) -> WinResult<Option<Destination>> {
    let png = transfer.is_some();
    let ext = path.extension().unwrap_or_default().to_string_lossy();
    let ending = if png { "png" } else { &ext };
    let description = if let Some(t) = transfer {
        t.label().to_string()
    } else {
        format!("原始文件 ({ext})")
    };
    let description = HSTRING::from(description);
    let pattern = HSTRING::from(format!("*.{ending}"));
    let suffix = transfer.map_or("副本", Transfer::suffix);
    let name = format!(
        "{}-{suffix}.{ending}",
        path.file_stem().unwrap_or_default().to_string_lossy()
    );
    unsafe {
        let dialog: IFileSaveDialog =
            CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(
            dialog.GetOptions()?
                | FOS_FORCEFILESYSTEM
                | FOS_OVERWRITEPROMPT
                | FOS_NOCHANGEDIR
                | FOS_STRICTFILETYPES,
        )?;
        dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
            pszName: PCWSTR(description.as_ptr()),
            pszSpec: PCWSTR(pattern.as_ptr()),
        }])?;
        dialog.SetDefaultExtension(&HSTRING::from(ending))?;
        dialog.SetFileName(&HSTRING::from(name))?;
        if let Err(e) = dialog.Show(Some(HWND(owner as *mut _))) {
            return if e.code() == ERROR_CANCELLED.to_hresult() {
                Ok(None)
            } else {
                Err(e)
            };
        }
        let name = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = PathBuf::from(OsString::from_wide(name.as_wide()));
        CoTaskMemFree(Some(name.as_ptr().cast()));
        Ok(Some(Destination { path, transfer }))
    }
}

// GPU readback is RGBA16 little-endian. Stream RGB48 in PNG network byte
// order with one row of scratch space instead of a second full-size image.
fn write_hdr(output: &mut fs::File, image: Bitmap) -> Result<(), png::EncodingError> {
    let mut writer = io::BufWriter::new(output);
    let mut encoder = png::Encoder::new(&mut writer, image.width, image.height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Sixteen);
    encoder.set_compression(png::Compression::Fast);
    let mut png = encoder.write_header()?;
    let transfer = if image.transfer == Transfer::Pq {
        16
    } else {
        18
    };
    png.write_chunk(png::chunk::ChunkType(*b"cICP"), &[9, transfer, 0, 1])?;
    let mut stream = png.stream_writer_with_size(128 * 1024)?;
    let mut row = vec![0; image.width as usize * 6];
    for scan in image.pixels.chunks_exact(image.width as usize * 8) {
        for (out, px) in row
            .as_chunks_mut::<6>()
            .0
            .iter_mut()
            .zip(scan.as_chunks::<8>().0)
        {
            out.copy_from_slice(&[px[1], px[0], px[3], px[2], px[5], px[4]]);
        }
        stream.write_all(&row)?;
    }
    stream.finish()?;
    png.finish()?;
    writer.flush()?;
    Ok(())
}

fn write_png(output: &mut fs::File, image: Bitmap) -> Result<(), String> {
    if image.transfer != Transfer::Sdr {
        return write_hdr(output, image).map_err(|e| e.to_string());
    }
    fn read_png(image: Bitmap) -> WinResult<Vec<u8>> {
        let _apt = Apartment::enter()?;
        let stream = encode(image)?;
        let n =
            u32::try_from(stream.Size()?).map_err(|_| windows::Win32::Foundation::E_OUTOFMEMORY)?;
        let bytes = stream
            .ReadAsync(&Buffer::Create(n)?, n, InputStreamOptions::None)?
            .join()?;
        let reader = DataReader::FromBuffer(&bytes)?;
        let mut encoded = vec![0; n as usize];
        reader.ReadBytes(&mut encoded)?;
        Ok(encoded)
    }
    let encoded = read_png(image).map_err(|e| e.to_string())?;
    output.write_all(&encoded).map_err(|e| e.to_string())
}

// A failed encode leaves the destination and source untouched. The save
// dialog already confirmed replacement of an existing destination.
pub fn save(key: &Key, dest: Destination, image: Option<Bitmap>) -> Result<(), String> {
    unchanged(key)?;
    let path = dest.path;
    if dest.transfer != image.as_ref().map(|b| b.transfer) {
        return Err("输出格式与像素数据不匹配".into());
    }
    let expected = if dest.transfer.is_some() {
        std::ffi::OsStr::new("png")
    } else {
        key.path.extension().unwrap_or_default()
    };
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case(expected))
    {
        return Err("文件扩展名与输出格式不匹配".into());
    }
    match fs::canonicalize(&path) {
        Ok(existing) => {
            let source = fs::canonicalize(&key.path).map_err(|e| e.to_string())?;
            if source
                .as_os_str()
                .eq_ignore_ascii_case(existing.as_os_str())
            {
                return Err("请另选文件名，不能覆盖原图".into());
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.to_string()),
    }
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let temp = path.with_file_name(format!(
        ".hdr-export-{}-{}.tmp",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let mut output = fs::File::create_new(&temp).map_err(|e| e.to_string())?;
    let result = (|| {
        if let Some(data) = image {
            write_png(&mut output, data)?;
        } else {
            let mut input = fs::File::open(&key.path).map_err(|e| e.to_string())?;
            let n = io::copy(&mut input, &mut output).map_err(|e| e.to_string())?;
            if n != key.length {
                return Err("复制期间源文件大小发生变化".into());
            }
        }
        output.sync_all().map_err(|e| e.to_string())?;
        drop(output);
        unchanged(key)?;
        fs::rename(&temp, &path).map_err(|e| e.to_string())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    fn image() -> Bitmap {
        Bitmap {
            transfer: Transfer::Sdr,
            width: 2,
            height: 1,
            pixels: vec![0, 0, 255, 255, 0, 255, 0, 255],
        }
    }

    #[test]
    fn png_original_and_unpublished_clipboard_package() -> Result<(), String> {
        let dir = std::env::temp_dir().join(format!("hdr-action-test-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let source = dir.join("中文原图.png");
        let png = dir.join("sdr.png");
        let copy = dir.join("copy.png");
        fs::write(&source, b"source").unwrap();
        let key = Key::read(source.clone())?;
        let destination = |path: &Path, png: bool| Destination {
            path: path.to_owned(),
            transfer: png.then_some(Transfer::Sdr),
        };
        assert!(save(&key, destination(&source, true), Some(image())).is_err());
        assert_eq!(fs::read(&source).unwrap(), b"source");
        save(&key, destination(&png, true), Some(image()))?;
        assert_eq!(&fs::read(&png).unwrap()[..8], b"\x89PNG\r\n\x1a\n");
        let bitmap = crate::decode::load(&png)?;
        assert_eq!((bitmap.width, bitmap.height), (2, 1));
        let pngkey = Key::read(png.clone())?;
        save(&pngkey, destination(&copy, false), None)?;
        assert_eq!(fs::read(&png).unwrap(), fs::read(&copy).unwrap());

        // Verify both clipboard representations without altering the desktop clipboard.
        {
            let _apt = Apartment::enter().unwrap();
            let data = image_package(&png, Some(image())).unwrap();
            let view = data.package.GetView().unwrap();
            assert_eq!(
                view.GetStorageItemsAsync()
                    .unwrap()
                    .join()
                    .unwrap()
                    .Size()
                    .unwrap(),
                1
            );
            let reference = view.GetBitmapAsync().unwrap().join().unwrap();
            assert!(
                reference
                    .OpenReadAsync()
                    .unwrap()
                    .join()
                    .unwrap()
                    .Size()
                    .unwrap()
                    > 8
            );
        }
        fs::write(&source, b"changed").unwrap();
        assert!(save(&key, destination(&copy, false), None).is_err());
        assert_eq!(fs::read(&png).unwrap(), fs::read(&copy).unwrap());
        for path in [png, copy, source] {
            fs::remove_file(path).unwrap();
        }
        fs::remove_dir(dir).unwrap();
        Ok(())
    }
}
