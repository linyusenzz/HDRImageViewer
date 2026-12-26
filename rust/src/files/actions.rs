//! File operations shared by the title bar, shortcuts and canvas menu.
//! Only the pickers and Clipboard publication run on the UI thread.
#[cfg(test)]
mod clipboard_tests;
mod jxr;
mod preserve;
mod sdr_crop;
mod tiff;
use super::*;
use crate::{
    cache::Key,
    renderer::output::{Bitmap, Codec, ExportFormat, GainCodec, JpegCrop},
};
use std::{
    fs,
    io::{self, Write},
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};
use windows::{
    ApplicationModel::DataTransfer::{Clipboard, DataPackage, DataPackageOperation},
    Graphics::Imaging::{
        BitmapAlphaMode, BitmapDecoder, BitmapEncoder, BitmapPixelFormat, BitmapTransform,
        ColorManagementMode, ExifOrientationMode,
    },
    Storage::{IStorageItem, StorageDeleteOption, StorageFile, Streams::*},
    Win32::{
        Foundation::E_INVALIDARG,
        System::{Com::IStream, DataExchange::GetClipboardSequenceNumber, WinRT::*},
        UI::Shell::*,
    },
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
    // Explorer's shell extensions may require an STA. This function runs
    // on its own thread, independent of both WinUI and the MTA worker pool.
    unsafe {
        RoInitialize(RO_INIT_SINGLETHREADED)?;
        let _apartment = Apartment;
        let mut item = std::ptr::null_mut();
        SHParseDisplayName(&HSTRING::from(path), None, &mut item, 0, None)?;
        let result = SHOpenFolderAndSelectItems(item, None, 0);
        CoTaskMemFree(Some(item.cast()));
        result
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Publication {
    Done,
    Superseded,
    Retry(Duration),
}

fn clipboard_sequence() -> u32 {
    // SAFETY: this reads the window station's sequence counter without opening
    // the clipboard or retrieving its data.
    unsafe { GetClipboardSequenceNumber() }
}

pub struct ClipboardWrite {
    sequence: u32,
    retries: usize,
    content_set: bool,
}

impl ClipboardWrite {
    // Snapshot before background image encoding so a later copy in another
    // application takes precedence even over our first deferred publication.
    pub fn begin() -> Self {
        Self {
            sequence: clipboard_sequence(),
            retries: 0,
            content_set: false,
        }
    }

    pub fn content_set(&self) -> bool {
        self.content_set
    }

    pub fn publish(&mut self, package: &DataPackage) -> WinResult<Publication> {
        self.attempt(
            clipboard_sequence,
            || Clipboard::SetContent(package),
            Clipboard::Flush,
        )
    }

    fn attempt(
        &mut self,
        sequence: impl Fn() -> u32,
        set: impl FnOnce() -> WinResult<()>,
        flush: impl FnOnce() -> WinResult<()>,
    ) -> WinResult<Publication> {
        if sequence() != self.sequence {
            return Ok(Publication::Superseded);
        }
        // If Flush alone fails, retry just Flush. Replacing the clipboard a
        // second time would create duplicate history entries.
        let result = if self.content_set {
            flush()
        } else {
            set().and_then(|()| {
                self.content_set = true;
                self.sequence = sequence();
                flush()
            })
        };
        match result {
            Ok(()) => Ok(Publication::Done),
            Err(error) => {
                // Match HomePage.FileActions.cs. A zero sequence gives no
                // reliable way to detect intervening writes during a retry.
                let Some(&ms) = [50, 100].get(self.retries).filter(|_| self.sequence != 0) else {
                    return Err(error);
                };
                self.retries += 1;
                Ok(Publication::Retry(Duration::from_millis(ms)))
            }
        }
    }
}

pub fn path_package(path: &Path) -> WinResult<CopyData> {
    let mut quoted = OsString::from("\"");
    quoted.push(path);
    quoted.push("\"");
    let package = DataPackage::new()?;
    package.SetRequestedOperation(DataPackageOperation::Copy)?;
    package.SetText(&HSTRING::from(quoted.as_os_str()))?;
    Ok(CopyData {
        package,
        stream: None,
    })
}

fn encode(image: Bitmap) -> WinResult<InMemoryRandomAccessStream> {
    let (codec, pixels, alpha) = match image.format {
        ExportFormat::Png => (
            BitmapEncoder::PngEncoderId()?,
            BitmapPixelFormat::Bgra8,
            BitmapAlphaMode::Straight,
        ),
        ExportFormat::Tiff => (
            BitmapEncoder::TiffEncoderId()?,
            BitmapPixelFormat::Rgba16,
            BitmapAlphaMode::Straight,
        ),
        ExportFormat::Jpeg => (
            BitmapEncoder::JpegEncoderId()?,
            BitmapPixelFormat::Bgra8,
            BitmapAlphaMode::Ignore,
        ),
        _ => return Err(windows::Win32::Foundation::E_INVALIDARG.into()),
    };
    encode_pixels(
        codec,
        pixels,
        alpha,
        (image.width, image.height),
        (96., 96.),
        &image.pixels,
    )
}

fn encode_pixels(
    codec: windows_core::GUID,
    format: BitmapPixelFormat,
    alpha: BitmapAlphaMode,
    (w, h): (u32, u32),
    (x, y): (f64, f64),
    pixels: &[u8],
) -> WinResult<InMemoryRandomAccessStream> {
    let stream = InMemoryRandomAccessStream::new()?;
    let encoder = BitmapEncoder::CreateAsync(codec, &stream)?.join()?;
    encoder.SetPixelData(format, alpha, w, h, x, y, pixels)?;
    encoder.FlushAsync()?.join()?;
    stream.Seek(0)?;
    Ok(stream)
}

// A bitmap consumer may ignore EXIF or ICC and need not support the file's
// codec. Match the release's WIC conversion on the worker, before publication.
fn clipboard_png(file: &StorageFile) -> WinResult<InMemoryRandomAccessStream> {
    let input = file.OpenReadAsync()?.join()?;
    let decoder = BitmapDecoder::CreateAsync(&input)?.join()?;
    let size = (
        decoder.OrientedPixelWidth()?,
        decoder.OrientedPixelHeight()?,
    );
    let count = crate::decode::pixel_count(size.0, size.1, 4).map_err(|_| E_INVALIDARG)?;
    let dpi = |v: f64| if v.is_finite() && v > 0. { v } else { 96. };
    let resolution = (dpi(decoder.DpiX()?), dpi(decoder.DpiY()?));
    let format = BitmapPixelFormat::Bgra8;
    let alpha = BitmapAlphaMode::Premultiplied;
    let pixels = decoder
        .GetPixelDataTransformedAsync(
            format,
            alpha,
            &BitmapTransform::new()?,
            ExifOrientationMode::RespectExifOrientation,
            ColorManagementMode::ColorManageToSRgb,
        )?
        .join()?
        .DetachPixelData()?;
    if pixels.len() != count * 4 {
        return Err(E_INVALIDARG.into());
    }
    encode_pixels(
        BitmapEncoder::PngEncoderId()?,
        format,
        alpha,
        size,
        resolution,
        &pixels,
    )
}

pub struct CopyData {
    pub package: DataPackage,
    pub stream: Option<InMemoryRandomAccessStream>,
}

pub fn image_package(key: &Key, bitmap: Option<Bitmap>) -> Result<CopyData, String> {
    unchanged(key)?;
    let copy = make_image_package(&key.path, bitmap).map_err(|e| e.to_string())?;
    // Do not pair a rendered snapshot with a file replaced during encoding.
    unchanged(key)?;
    Ok(copy)
}

fn make_image_package(path: &Path, bitmap: Option<Bitmap>) -> WinResult<CopyData> {
    let _apt = Apartment::enter()?;
    let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(path))?.join()?;
    let package = DataPackage::new()?;
    package.SetRequestedOperation(DataPackageOperation::Copy)?;
    package.Properties()?.SetTitle(&file.Name()?)?;
    let stream = match bitmap {
        Some(pixels) => Some(encode(pixels)?),
        // Preserve the original stream fallback when WIC cannot convert the file.
        None => clipboard_png(&file).ok(),
    };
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
        return Err(tr!(FileChanged).into());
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
    pub format: Option<ExportFormat>,
}

fn format_extensions(format: ExportFormat) -> &'static [&'static str] {
    use ExportFormat::*;
    match format {
        Preserve | Jpeg | Gain(GainCodec::Jpeg, _) => &["jpg", "jpeg"],
        Tiff | FloatTiff => &["tif", "tiff"],
        Gain(GainCodec::Heic, _) | Pq(Codec::Heic) | Hlg(Codec::Heic, _) => &["heic", "heif"],
        Png | Pq(Codec::Png) | Hlg(Codec::Png, _) => &["png"],
        Exr => &["exr"],
        Jxr => &["jxr"],
        Pq(Codec::Jxl) | Hlg(Codec::Jxl, _) => &["jxl"],
        Gain(GainCodec::Avif, _) | Pq(Codec::Avif) | Hlg(Codec::Avif, _) => &["avif"],
    }
}

fn format_pattern(format: ExportFormat) -> String {
    format_extensions(format)
        .iter()
        .map(|ext| format!("*.{ext}"))
        .collect::<Vec<_>>()
        .join(";")
}

fn format_available(format: ExportFormat, cropped: bool, has_dll: &impl Fn(&str) -> bool) -> bool {
    use ExportFormat::*;
    match format {
        Exr => has_dll("HdrImageViewer.Native.dll"),
        Pq(Codec::Jxl) | Hlg(Codec::Jxl, _) => has_dll("libjxl.dll"),
        Pq(Codec::Avif) | Hlg(Codec::Avif, _) => has_dll("libavif-16.dll"),
        Pq(Codec::Heic) | Hlg(Codec::Heic, _) => has_dll("libheif.dll"),
        Gain(GainCodec::Jpeg, _) => has_dll("libuhdr.dll"),
        Gain(GainCodec::Avif | GainCodec::Heic, _) => {
            has_dll("libuhdr.dll") && has_dll("libheif-uhdr.dll")
        }
        Preserve => !cropped || has_dll("libuhdr.dll"),
        Png | Jpeg | Tiff | FloatTiff | Jxr | Pq(Codec::Png) | Hlg(Codec::Png, _) => true,
    }
}

impl Destination {
    fn extension_matches(&self, source: &Path) -> bool {
        let Some(ext) = self.path.extension() else {
            return false;
        };
        match self.format {
            Some(format) => format_extensions(format)
                .iter()
                .any(|expected| ext.eq_ignore_ascii_case(expected)),
            None => source
                .extension()
                .filter(|expected| !expected.is_empty())
                .is_some_and(|expected| ext.eq_ignore_ascii_case(expected)),
        }
    }
}

fn is_jpeg(path: &Path) -> bool {
    // Validate the source on the save worker even when the extension is
    // wrong. Never copy HEIF or JXL gain-map bytes into a JPEG destination.
    use std::io::Read;
    let mut bytes = [0; 2];
    fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut bytes))
        .is_ok()
        && crate::decode::Container::detect(&bytes) == crate::decode::Container::Jpeg
}

// HomePage.Export.cs names a single image by its mode, not by its transfer
// curve. A crop still needs its own name when the whole frame was selected.
fn suggested_name(
    path: &Path,
    format: Option<ExportFormat>,
    cropped: bool,
    source_hdr: bool,
) -> OsString {
    use ExportFormat::*;
    let Some(format) = format else {
        return path.file_name().unwrap_or_default().to_owned();
    };
    let suffix = match (format, cropped) {
        (Preserve, true) => "crop-gainmap-preserve",
        (Preserve, false) => "gainmap-preserve",
        (Gain(..), true) => "crop-ultra-hdr",
        (Gain(..), false) => "ultra-hdr",
        (Png | Jpeg | Tiff, true) if source_hdr => "crop-sdr-preview",
        (Png | Jpeg | Tiff, true) => "crop",
        // Full-image SDR conversion is an extra option in the Rust viewer.
        (Png | Jpeg | Tiff, false) => format.suffix(),
        (_, true) => "crop-single-layer-hdr",
        (_, false) => "single-layer-hdr",
    };
    let mut name = path.file_stem().unwrap_or_default().to_owned();
    name.push(format!("-{suffix}.{}", format.extension()));
    name
}

struct SaveFilter {
    format: Option<ExportFormat>,
    description: HSTRING,
    pattern: HSTRING,
}

// Keep the order of HomePage.Export.cs and HdrExportBackendCatalog. The
// transfer curve or gain-map channels come from the preceding options dialog.
fn save_filters(
    source: &Path,
    default: Option<ExportFormat>,
    cropped: bool,
) -> WinResult<Vec<SaveFilter>> {
    save_filters_with(source, default, cropped, crate::native::available)
}

fn save_filters_with(
    source: &Path,
    default: Option<ExportFormat>,
    cropped: bool,
    has_dll: impl Fn(&str) -> bool,
) -> WinResult<Vec<SaveFilter>> {
    use ExportFormat::*;
    let filter = |format: ExportFormat, description: &str| SaveFilter {
        format: Some(format),
        description: HSTRING::from(description),
        pattern: HSTRING::from(format_pattern(format)),
    };
    let filters = match default {
        None => {
            let Some(ext) = source.extension().filter(|e| !e.is_empty()) else {
                return Err(windows::core::Error::new(
                    E_INVALIDARG,
                    tr!(StatusSaveAsNoExtension),
                ));
            };
            let ext = ext.to_string_lossy();
            vec![SaveFilter {
                format: None,
                description: HSTRING::from(format!("{} ({ext})", tr!(Original))),
                pattern: HSTRING::from(format!("*.{ext}")),
            }]
        }
        Some(Png | Tiff | Jpeg) => vec![
            filter(Png, tr!(CropFormatPngSdr)),
            filter(Tiff, tr!(CropFormatTiffSdr)),
            filter(Jpeg, tr!(CropFormatJpegSdr)),
        ],
        Some(Preserve) => vec![filter(Preserve, "JPEG Ultra HDR / gain-map")],
        Some(Gain(_, rgb)) => vec![
            filter(
                Gain(GainCodec::Jpeg, rgb),
                "JPEG Ultra HDR / gain-map (libultrahdr)",
            ),
            filter(Gain(GainCodec::Avif, rgb), "AVIF Gain Map (libultrahdr)"),
            filter(Gain(GainCodec::Heic, rgb), "HEIC Gain Map (libultrahdr)"),
        ],
        Some(single) => {
            let coded = |codec| match single {
                Hlg(_, nits) => Hlg(codec, nits),
                _ => Pq(codec),
            };
            vec![
                filter(coded(Codec::Png), "PNG 16-bit HDR (built-in PNG writer)"),
                filter(FloatTiff, "TIFF float HDR (built-in TIFF writer)"),
                filter(Jxr, "JPEG XR HDR (WIC JPEG XR encoder)"),
                filter(Exr, "OpenEXR (HdrImageViewer.Native OpenEXR)"),
                filter(coded(Codec::Jxl), "JPEG XL HDR (libjxl)"),
                filter(coded(Codec::Avif), "AVIF HDR (libavif)"),
                filter(coded(Codec::Heic), "HEIF/HEIC HDR (libheif)"),
            ]
        }
    };
    let available: Vec<_> = filters
        .into_iter()
        .filter(|entry| {
            entry
                .format
                .is_none_or(|format| format_available(format, cropped, &has_dll))
        })
        .collect();
    if available.is_empty() {
        return Err(windows::core::Error::new(E_INVALIDARG, tr!(LibraryMissing)));
    }
    Ok(available)
}

fn selected_destination(
    source: &Path,
    path: PathBuf,
    filters: &[SaveFilter],
    index: u32,
) -> WinResult<Destination> {
    // IFileDialog indexes filters from 1. Never infer an encoder from a
    // typed extension or change the name after the overwrite prompt.
    let filter = index
        .checked_sub(1)
        .and_then(|i| filters.get(i as usize))
        .ok_or(E_INVALIDARG)?;
    let dest = Destination {
        path,
        format: filter.format,
    };
    if !dest.extension_matches(source) {
        return Err(windows::core::Error::new(
            E_INVALIDARG,
            tr!(ExtensionMismatch),
        ));
    }
    Ok(dest)
}

pub fn choose_destination(
    owner: isize,
    path: &Path,
    format: Option<ExportFormat>,
    cropped: bool,
    source_hdr: bool,
) -> WinResult<Option<Destination>> {
    let filters = save_filters(path, format, cropped)?;
    let specs: Vec<_> = filters
        .iter()
        .map(|filter| COMDLG_FILTERSPEC {
            pszName: PCWSTR(filter.description.as_ptr()),
            pszSpec: PCWSTR(filter.pattern.as_ptr()),
        })
        .collect();
    let default = filters.iter().position(|f| f.format == format).unwrap_or(0);
    let name = suggested_name(path, filters[default].format, cropped, source_hdr);
    let Some((target, index)) = choose_path(owner, &specs, default, name)? else {
        return Ok(None);
    };
    selected_destination(path, target, &filters, index).map(Some)
}

pub fn choose_analysis_report(owner: isize, path: &Path) -> WinResult<Option<PathBuf>> {
    let spec = COMDLG_FILTERSPEC {
        pszName: windows::core::w!("HTML (*.html)"),
        pszSpec: windows::core::w!("*.html"),
    };
    let mut name = path.file_stem().unwrap_or_default().to_os_string();
    name.push("-analysis.html");
    Ok(choose_path(owner, &[spec], 0, name)?.map(|(path, _)| path))
}

fn choose_path(
    owner: isize,
    specs: &[COMDLG_FILTERSPEC],
    default: usize,
    name: OsString,
) -> WinResult<Option<(PathBuf, u32)>> {
    let ending = Path::new(&name).extension().unwrap_or_default();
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
        dialog.SetFileTypes(specs)?;
        dialog.SetFileTypeIndex(default as u32 + 1)?;
        dialog.SetDefaultExtension(&HSTRING::from(ending))?;
        dialog.SetFileName(&HSTRING::from(name.as_os_str()))?;
        if let Err(e) = dialog.Show(Some(HWND(owner as *mut _))) {
            return if e.code() == ERROR_CANCELLED.to_hresult() {
                Ok(None)
            } else {
                Err(e)
            };
        }
        let index = dialog.GetFileTypeIndex()?;
        let name = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let target = PathBuf::from(OsString::from_wide(name.as_wide()));
        CoTaskMemFree(Some(name.as_ptr().cast()));
        Ok(Some((target, index)))
    }
}

// GPU readback is RGBA16 little-endian. Stream RGB48 in PNG network byte
// order with one row of scratch space instead of a second full-size image.
fn write_hdr(
    output: &mut impl Write,
    image: Bitmap,
    transfer: u8,
) -> Result<(), png::EncodingError> {
    let mut writer = io::BufWriter::new(output);
    let mut encoder = png::Encoder::new(&mut writer, image.width, image.height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Sixteen);
    encoder.set_compression(png::Compression::Fast);
    let mut png = encoder.write_header()?;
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

fn write_image(output: &mut impl Write, image: Bitmap) -> Result<(), String> {
    if image.format == ExportFormat::FloatTiff {
        return tiff::write(output, image).map_err(|e| e.to_string());
    }
    if !image.format.supports_size(image.width, image.height)
        || (image.format.hdr()
            && image.pixels.len() != image.width as usize * image.height as usize * 8)
    {
        return Err(tr!(InvalidSize).into());
    }
    if let ExportFormat::Gain(codec, rgb) = image.format {
        return crate::gain::encode(output, image, codec, rgb);
    }
    if image.format == ExportFormat::Jxr {
        return jxr::write(output, image);
    }
    if let Some((codec, transfer)) = image.format.coded() {
        return match codec {
            Codec::Png => write_hdr(output, image, transfer).map_err(|e| e.to_string()),
            Codec::Jxl => crate::jxl::encode(output, image, transfer),
            Codec::Avif => crate::heif::avif(output, image, transfer),
            Codec::Heic => crate::heif::heic(output, image, transfer),
        };
    }
    let _apt = Apartment::enter().map_err(|e| e.to_string())?;
    encode(image)
        .and_then(|stream| write_stream(output, &stream))
        .map_err(|e| e.to_string())
}

// Read through the stream itself. After a long idle gap between export
// workers, reusing WinRT's cached Buffer factory can crash in Buffer::Create.
fn write_stream(output: &mut impl Write, stream: &InMemoryRandomAccessStream) -> WinResult<()> {
    let mut remaining = stream.Size()?;
    if remaining == 0 {
        return Err(windows::Win32::Foundation::E_FAIL.into());
    }
    // SAFETY: the caller holds the apartment and the encoded stream stays
    // alive for the lifetime of this local adapter.
    let reader: IStream = unsafe { CreateStreamOverRandomAccessStream(stream)? };
    let capacity = remaining.min(256 * 1024) as u32;
    let mut scratch = vec![0; capacity as usize];
    while remaining > 0 {
        let count = remaining.min(u64::from(capacity)) as u32;
        let mut n = 0;
        // SAFETY: count never exceeds the writable buffer. Read is synchronous.
        unsafe {
            reader
                .Read(scratch.as_mut_ptr().cast(), count, Some(&mut n))
                .ok()?;
        }
        if n == 0 || n > count {
            return Err(windows::Win32::Foundation::E_FAIL.into());
        }
        output.write_all(&scratch[..n as usize])?;
        remaining -= u64::from(n);
    }
    Ok(())
}

// A failed encode leaves the destination and source untouched. The save
// dialog already confirmed replacement of an existing destination.
pub enum SaveData {
    Original,
    OriginalGainJpeg,
    Rendered(Bitmap),
    Crop(JpegCrop),
    SdrCrop {
        format: ExportFormat,
        rect: [u32; 4],
        source: (u32, u32),
    },
}

impl From<Option<Bitmap>> for SaveData {
    fn from(value: Option<Bitmap>) -> Self {
        value.map_or(Self::Original, Self::Rendered)
    }
}

#[cfg(test)]
pub fn save(key: &Key, dest: Destination, image: impl Into<SaveData>) -> Result<(), String> {
    save_cancellable(key, dest, image.into(), &|| false)
}

pub fn save_cancellable(
    key: &Key,
    dest: Destination,
    image: SaveData,
    cancelled: &dyn Fn() -> bool,
) -> Result<(), String> {
    save_inner(key, dest, image, Commit::Replace(cancelled))
}

// The ordinary save picker confirms replacement. Batch files may never
// replace a name, including one created while the encoder was working.
enum Commit<'a> {
    Replace(&'a dyn Fn() -> bool),
    New(&'a dyn Fn() -> bool),
}
impl Commit<'_> {
    fn check(&self) -> io::Result<()> {
        match self {
            Self::Replace(cancelled) if cancelled() => Err(io::Error::other(tr!(CancelWrite))),
            Self::New(cancelled) if cancelled() => Err(io::Error::other(tr!(BatchStateCanceled))),
            _ => Ok(()),
        }
    }
}

struct CheckedOutput<'a> {
    file: fs::File,
    mode: Commit<'a>,
}
impl Write for CheckedOutput<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.mode.check()?;
        self.file.write(data)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.mode.check()?;
        self.file.flush()
    }
}

pub fn save_new(
    key: &Key,
    dest: Destination,
    image: Option<Bitmap>,
    cancelled: &dyn Fn() -> bool,
) -> Result<(), String> {
    save_inner(key, dest, image.into(), Commit::New(cancelled))
}

fn copy_original(input: &mut impl io::Read, output: &mut impl Write) -> io::Result<u64> {
    let mut buffer = vec![0; 512 * 1024];
    let mut total = 0;
    loop {
        match input.read(&mut buffer) {
            Ok(0) => return Ok(total),
            Ok(n) => {
                output.write_all(&buffer[..n])?;
                total += n as u64;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
}

fn save_inner(
    key: &Key,
    dest: Destination,
    image: SaveData,
    mode: Commit<'_>,
) -> Result<(), String> {
    mode.check().map_err(|e| e.to_string())?;
    // Batch rendering already verified the decoded source before upload.
    // All modes recheck it immediately before the atomic rename below.
    if !matches!((&mode, &image), (Commit::New(_), SaveData::Rendered(_))) {
        unchanged(key)?;
    }
    let actual = match &image {
        SaveData::Original => None,
        SaveData::OriginalGainJpeg if is_jpeg(&key.path) => Some(ExportFormat::Preserve),
        SaveData::Rendered(b) if b.format != ExportFormat::Preserve => Some(b.format),
        SaveData::Crop(_) => Some(ExportFormat::Preserve),
        SaveData::SdrCrop { format, .. } if !format.hdr() => Some(*format),
        _ => return Err(tr!(NeedsPlanes).into()),
    };
    if dest.format != actual {
        return Err(tr!(PixelMismatch).into());
    }
    if !dest.extension_matches(&key.path) {
        return Err(tr!(ExtensionMismatch).into());
    }
    let path = dest.path;
    match fs::canonicalize(&path) {
        Ok(existing) => {
            let source = fs::canonicalize(&key.path).map_err(|e| e.to_string())?;
            if crate::files::index::same_path(&source, &existing) {
                return Err(tr!(ProtectSource).into());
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
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    if dest.format == Some(ExportFormat::Exr) {
        // The native encoder opens the path itself. Hold our new file open
        // without sharing delete access while the bridge is writing to it.
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
        options.share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE).0);
    }
    let mut output = CheckedOutput {
        file: options.open(&temp).map_err(|e| e.to_string())?,
        mode,
    };
    let result = (|| {
        // Some native encoders produce a complete buffer before their first
        // write. Check again here after opening the temporary file.
        output.mode.check().map_err(|e| e.to_string())?;
        match image {
            SaveData::Crop(crop) => preserve::write(&mut output, &key.path, crop)?,
            SaveData::SdrCrop {
                format,
                rect,
                source,
            } => {
                sdr_crop::write(&mut output, &key.path, source, rect, format)
                    .map_err(|e| e.to_string())?;
            }
            SaveData::Rendered(data) => {
                if data.format == ExportFormat::Exr {
                    crate::exr::encode(&temp, data.width, data.height, &data.pixels)?;
                } else {
                    write_image(&mut output, data)?;
                }
            }
            SaveData::Original | SaveData::OriginalGainJpeg => {
                let mut input = fs::File::open(&key.path).map_err(|e| e.to_string())?;
                let n = copy_original(&mut input, &mut output).map_err(|e| e.to_string())?;
                if n != key.length {
                    return Err(tr!(SizeChanged).into());
                }
            }
        }
        output.mode.check().map_err(|e| e.to_string())?;
        if output.file.metadata().map_err(|e| e.to_string())?.len() == 0 {
            return Err(tr!(ExportFileEmptyNotReplaced).into());
        }
        if matches!(output.mode, Commit::Replace(_)) {
            output.file.sync_all().map_err(|e| e.to_string())?;
        }
        drop(output.file);
        unchanged(key)?;
        // The rename is the commit point. A successful rename wins over a
        // late cancellation, even if the viewer has yet to receive the result.
        output.mode.check().map_err(|e| e.to_string())?;
        match output.mode {
            Commit::Replace(_) => fs::rename(&temp, &path).map_err(|e| e.to_string()),
            // Same directory, without MOVEFILE_REPLACE_EXISTING.
            Commit::New(_) => unsafe {
                windows::Win32::Storage::FileSystem::MoveFileW(
                    &HSTRING::from(temp.as_path()),
                    &HSTRING::from(path.as_path()),
                )
                .map_err(|e| e.to_string())
            },
        }
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_dialog_preserves_mode_and_parameters_in_catalog_order() {
        use ExportFormat::*;
        let source = Path::new("source.JPEG");
        let check = |default, choices: &[(Option<ExportFormat>, &str, &[&str])]| {
            let filters = save_filters_with(source, default, false, |_| true).unwrap();
            assert_eq!(filters.len(), choices.len());
            assert!(filters.iter().any(|f| f.format == default));
            for (i, &(format, pattern, exts)) in choices.iter().enumerate() {
                assert_eq!(filters[i].pattern.to_string_lossy(), pattern);
                for ext in exts {
                    let target = PathBuf::from(format!("导出.{}", ext.to_ascii_uppercase()));
                    let dest = selected_destination(source, target.clone(), &filters, i as u32 + 1)
                        .unwrap();
                    assert_eq!(dest.path, target);
                    assert_eq!(dest.format, format);
                }
            }
        };
        check(None, &[(None, "*.JPEG", &["JPEG"])]);
        check(
            Some(Preserve),
            &[(Some(Preserve), "*.jpg;*.jpeg", &["jpg", "jpeg"])],
        );
        check(
            Some(Jpeg),
            &[
                (Some(Png), "*.png", &["png"]),
                (Some(Tiff), "*.tif;*.tiff", &["tif", "tiff"]),
                (Some(Jpeg), "*.jpg;*.jpeg", &["jpg", "jpeg"]),
            ],
        );
        for rgb in [false, true] {
            check(
                Some(Gain(GainCodec::Jpeg, rgb)),
                &[
                    (
                        Some(Gain(GainCodec::Jpeg, rgb)),
                        "*.jpg;*.jpeg",
                        &["jpg", "jpeg"],
                    ),
                    (Some(Gain(GainCodec::Avif, rgb)), "*.avif", &["avif"]),
                    (
                        Some(Gain(GainCodec::Heic, rgb)),
                        "*.heic;*.heif",
                        &["heic", "heif"],
                    ),
                ],
            );
        }
        for hlg in [false, true] {
            let coded = |c| Some(if hlg { Hlg(c, 725) } else { Pq(c) });
            check(
                coded(Codec::Png),
                &[
                    (coded(Codec::Png), "*.png", &["png"]),
                    (Some(FloatTiff), "*.tif;*.tiff", &["tif", "tiff"]),
                    (Some(Jxr), "*.jxr", &["jxr"]),
                    (Some(Exr), "*.exr", &["exr"]),
                    (coded(Codec::Jxl), "*.jxl", &["jxl"]),
                    (coded(Codec::Avif), "*.avif", &["avif"]),
                    (coded(Codec::Heic), "*.heic;*.heif", &["heic", "heif"]),
                ],
            );
        }
    }

    #[test]
    fn save_dialog_rejects_unknown_types_and_mismatched_names() {
        let source = Path::new("source.JPEG");
        let filters = save_filters_with(source, Some(ExportFormat::Png), false, |_| true).unwrap();
        for (index, target) in [
            (0, "a.png"),
            (4, "a.png"),
            (1, "a"),
            (2, "a.png"),
            (3, "a.webp"),
        ] {
            assert!(selected_destination(source, target.into(), &filters, index).is_err());
        }
        assert!(selected_destination(source, "a.jpeg".into(), &filters, 3).is_ok());
        assert!(selected_destination(source, "a.tiff".into(), &filters, 2).is_ok());
        let copy = save_filters_with(source, None, false, |_| true).unwrap();
        assert!(selected_destination(source, "a.jpg".into(), &copy, 1).is_err());
    }

    #[test]
    fn save_filters_omit_missing_native_dlls_and_reject_extensionless_copy() {
        use ExportFormat::*;
        let source = Path::new("photo.png");
        let single_no_exr = save_filters_with(source, Some(Pq(Codec::Png)), false, |dll| {
            dll != "HdrImageViewer.Native.dll"
        })
        .unwrap();
        assert_eq!(single_no_exr.len(), 6);
        assert!(!single_no_exr.iter().any(|f| f.format == Some(Exr)));

        let gain_jpeg_only =
            save_filters_with(source, Some(Gain(GainCodec::Jpeg, false)), false, |dll| {
                dll != "libheif-uhdr.dll"
            })
            .unwrap();
        assert_eq!(gain_jpeg_only.len(), 1);
        assert_eq!(gain_jpeg_only[0].format, Some(Gain(GainCodec::Jpeg, false)));

        assert!(
            save_filters_with(source, Some(Gain(GainCodec::Jpeg, false)), false, |_| false)
                .is_err()
        );
        assert!(save_filters_with(source, Some(Preserve), true, |_| false).is_err());
        assert!(save_filters_with(source, Some(Preserve), false, |_| false).is_ok());

        let err = save_filters_with(Path::new("no_extension"), None, false, |_| true)
            .err()
            .unwrap();
        assert!(err.message().contains(tr!(StatusSaveAsNoExtension)));
    }

    #[test]
    fn zero_byte_staged_output_does_not_replace_destination() -> Result<(), String> {
        let dir = std::env::temp_dir().join(format!("hdr-empty-stage-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let source = dir.join("empty.jpg");
        let target = dir.join("existing.jpg");
        fs::write(&source, b"").unwrap();
        fs::write(&target, b"keep-me").unwrap();
        let key = Key::read(source.clone())?;
        let result = save(
            &key,
            Destination {
                path: target.clone(),
                format: None,
            },
            SaveData::Original,
        );
        assert_eq!(result.unwrap_err(), tr!(ExportFileEmptyNotReplaced));
        assert_eq!(fs::read(&target).unwrap(), b"keep-me");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        fs::remove_file(target).unwrap();
        fs::remove_file(source).unwrap();
        fs::remove_dir(dir).unwrap();
        Ok(())
    }

    #[test]
    fn single_image_names_distinguish_crops_and_keep_the_source_stem() {
        use ExportFormat::*;
        let source = Path::new(r"C:\图库\旅行 01.原片.JPEG");
        let name = |format, crop, hdr| suggested_name(source, Some(format), crop, hdr);
        assert_eq!(
            suggested_name(source, None, false, true),
            "旅行 01.原片.JPEG"
        );
        for (format, ext) in [(Png, "png"), (Jpeg, "jpg"), (Tiff, "tif")] {
            assert_eq!(
                name(format, true, false),
                OsString::from(format!("旅行 01.原片-crop.{ext}"))
            );
            assert_eq!(
                name(format, true, true),
                OsString::from(format!("旅行 01.原片-crop-sdr-preview.{ext}"))
            );
            assert_eq!(
                name(format, false, true),
                OsString::from(format!("旅行 01.原片-SDR.{ext}"))
            );
        }
        let check = |format, suffix: &str, ext: &str| {
            for (crop, prefix) in [(false, ""), (true, "crop-")] {
                let expected = format!("旅行 01.原片-{prefix}{suffix}.{ext}");
                assert_eq!(name(format, crop, true), OsString::from(expected));
            }
        };
        for (codec, ext) in [
            (Codec::Png, "png"),
            (Codec::Jxl, "jxl"),
            (Codec::Avif, "avif"),
            (Codec::Heic, "heic"),
        ] {
            check(Pq(codec), "single-layer-hdr", ext);
            check(Hlg(codec, 725), "single-layer-hdr", ext);
        }
        for (format, ext) in [(FloatTiff, "tif"), (Exr, "exr"), (Jxr, "jxr")] {
            check(format, "single-layer-hdr", ext);
        }
        for (codec, ext) in [
            (GainCodec::Jpeg, "jpg"),
            (GainCodec::Heic, "heic"),
            (GainCodec::Avif, "avif"),
        ] {
            for rgb in [false, true] {
                check(Gain(codec, rgb), "ultra-hdr", ext);
            }
        }
        check(Preserve, "gainmap-preserve", "jpg");
    }

    #[test]
    fn preserve_original_jpeg_uses_jpg_without_reencoding_or_relaxing_copy_checks()
    -> Result<(), String> {
        let dir = std::env::temp_dir().join(format!("hdr-preserve-name-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        for (ext, jpeg) in [
            ("jpg", true),
            ("JPEG", true),
            ("jpe", true),
            ("png", false),
            ("png", true),
            ("jpg", false),
        ] {
            let original: &[u8] = if jpeg {
                b"\xff\xd8original JPEG bitstream"
            } else {
                b"\x89PNG\r\n\x1a\n"
            };
            let source = dir.join(format!("原图.{ext}"));
            fs::write(&source, original).unwrap();
            let key = Key::read(source.clone())?;
            let format = Some(ExportFormat::Preserve);
            let target = dir.join(suggested_name(&source, format, false, true));
            assert_eq!(target, dir.join("原图-gainmap-preserve.jpg"));
            let dest = |path: &Path, format| Destination {
                path: path.to_owned(),
                format,
            };
            assert!(save(&key, dest(&source, None), SaveData::Original).is_err());
            assert!(save(&key, dest(&source, format), SaveData::OriginalGainJpeg).is_err());
            if ext != "jpg" {
                assert!(save(&key, dest(&target, None), SaveData::Original).is_err());
            }
            let result = save(&key, dest(&target, format), SaveData::OriginalGainJpeg);
            if !jpeg {
                assert!(result.is_err());
                assert!(!target.exists());
            } else {
                result?;
                assert_eq!(fs::read(&target).unwrap(), original);
                fs::remove_file(target).unwrap();
            }
            assert_eq!(fs::read(&source).unwrap(), original);
            fs::remove_file(source).unwrap();
        }
        fs::remove_dir(dir).unwrap();
        Ok(())
    }

    fn image() -> Bitmap {
        Bitmap {
            format: ExportFormat::Png,
            width: 2,
            height: 1,
            pixels: vec![0, 0, 255, 255, 0, 255, 0, 255],
        }
    }

    #[test]
    fn single_save_cancellation_leaves_no_partial_file_or_replacement() -> Result<(), String> {
        use std::{cell::Cell, os::windows::fs::OpenOptionsExt};

        let dir = std::env::temp_dir().join(format!("hdr-cancel-save-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let source = dir.join("原图.jpg");
        let original = vec![0xab; 512 * 1024 + 37];
        fs::write(&source, &original).unwrap();
        let key = Key::read(source.clone())?;
        let target = dir.join("副本.jpg");
        let copy = || Destination {
            path: target.clone(),
            format: None,
        };

        assert!(save_cancellable(&key, copy(), SaveData::Original, &|| true).is_err());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);

        // Cancel a copy after the first bytes are written, and a rendered
        // export only after its temporary file is closed, just before rename.
        for after_close in [false, true] {
            let (dest, image) = if after_close {
                let format = ExportFormat::FloatTiff;
                (
                    Destination {
                        path: dir.join("副本.tif"),
                        format: Some(format),
                    },
                    SaveData::Rendered(Bitmap {
                        width: 32,
                        height: 8,
                        format,
                        pixels: vec![0; 32 * 8 * 16],
                    }),
                )
            } else {
                (copy(), SaveData::Original)
            };
            let path = dest.path.clone();
            fs::write(&path, b"previous").unwrap();
            let stopped = Cell::new(false);
            let result = save_cancellable(&key, dest, image, &|| {
                let mut options = fs::OpenOptions::new();
                options.read(true);
                if after_close {
                    // An exclusive read can only succeed once the writer has
                    // closed its handle. No timing assumptions or sleeps.
                    options.share_mode(0);
                }
                let ready = fs::read_dir(&dir).unwrap().any(|entry| {
                    let path = entry.unwrap().path();
                    path.extension().is_some_and(|ext| ext == "tmp")
                        && options.open(path).is_ok_and(|file| {
                            let len = file.metadata().unwrap().len();
                            len > 0 && (after_close || len < key.length)
                        })
                });
                stopped.set(ready);
                ready
            });
            assert!(
                result.is_err() && stopped.get(),
                "{after_close}: {result:?}"
            );
            assert_eq!(fs::read(&path).unwrap(), b"previous");
            assert_eq!(fs::read(&source).unwrap(), original);
            assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
            fs::remove_file(path).unwrap();
        }

        fs::write(&target, b"previous").unwrap();
        save_cancellable(&key, copy(), SaveData::Original, &|| false)?;
        assert_eq!(fs::read(&target).unwrap(), original);
        fs::remove_file(target).unwrap();
        fs::remove_file(source).unwrap();
        fs::remove_dir(dir).unwrap();
        Ok(())
    }

    // Run alone so no other test keeps the first worker's apartment alive.
    #[cfg(feature = "reference-tests")]
    #[test]
    #[ignore = "waits 65 seconds for idle WinRT components to unload"]
    fn jpeg_export_after_worker_idle() {
        fn export() -> Vec<u8> {
            let mut output = Vec::new();
            let image = Bitmap {
                format: ExportFormat::Jpeg,
                width: 128,
                height: 64,
                pixels: [190, 180, 70, 255].repeat(128 * 64),
            };
            write_image(&mut output, image).unwrap();
            assert!(output.starts_with(&[0xff, 0xd8]) && output.ends_with(&[0xff, 0xd9]));
            output
        }

        let first = std::thread::spawn(export).join().unwrap();
        std::thread::sleep(Duration::from_secs(65));
        let second = std::thread::spawn(export).join().unwrap();
        assert_eq!(first, second);
    }

    #[test]
    fn streams_sdr_png_larger_than_the_copy_buffer() -> Result<(), String> {
        let dir = std::env::temp_dir().join(format!("hdr-large-png-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let source = dir.join("source");
        fs::write(&source, b"original").unwrap();
        let key = Key::read(source.clone())?;
        let path = dir.join("destination.png");
        let mut state = 41u32;
        let mut data = Vec::new();
        for _ in 0..512 * 256 {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            data.extend_from_slice(&state.to_le_bytes());
        }
        let image = Bitmap {
            width: 512,
            height: 256,
            format: ExportFormat::Png,
            pixels: data.clone(),
        };
        save(
            &key,
            Destination {
                format: Some(image.format),
                path: path.clone(),
            },
            Some(image),
        )?;
        assert!(path.metadata().unwrap().len() > 256 * 1024);
        let crate::decode::Pixels::Rgba8(decoded) = crate::decode::load(&path)?.pixels else {
            panic!("missing RGBA")
        };
        for pixel in data.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        assert!(data == decoded);
        fs::remove_file(path).unwrap();
        fs::remove_file(source).unwrap();
        fs::remove_dir(dir).unwrap();
        Ok(())
    }

    #[test]
    fn unpublished_clipboard_path_always_has_double_quotes() -> WinResult<()> {
        let _apt = Apartment::enter()?;
        for path in [
            r"C:\照片\旅行 01.原片.jpg",
            r"\\nas\图库\2.png",
            r"C:\x.png",
        ] {
            let copy = path_package(Path::new(path))?;
            let view = copy.package.GetView()?;
            assert_eq!(view.RequestedOperation()?, DataPackageOperation::Copy);
            assert_eq!(
                view.GetTextAsync()?.join()?,
                HSTRING::from(format!("\"{path}\""))
            );
            assert!(copy.stream.is_none());
        }
        Ok(())
    }

    #[test]
    fn clipboard_retries_are_bounded_and_skip_newer_writes() {
        // Inject all clipboard operations, including the sequence counter.
        let mut write = ClipboardWrite {
            sequence: 41,
            retries: 0,
            content_set: false,
        };
        let busy = || Err(windows::Win32::Foundation::CLIPBRD_E_CANT_OPEN.into());
        for delay in [50, 100] {
            assert_eq!(
                write.attempt(|| 41, busy, || unreachable!()).unwrap(),
                Publication::Retry(Duration::from_millis(delay))
            );
        }
        assert!(write.attempt(|| 41, busy, || unreachable!()).is_err());
        assert_eq!(
            write
                .attempt(|| 42, || unreachable!(), || unreachable!())
                .unwrap(),
            Publication::Superseded
        );
        let mut unknown = ClipboardWrite {
            sequence: 0,
            retries: 0,
            content_set: false,
        };
        assert!(unknown.attempt(|| 0, busy, || unreachable!()).is_err());
    }

    #[test]
    fn clipboard_flush_retry_keeps_the_installed_package() {
        for replaced in [false, true] {
            let sequence = std::cell::Cell::new(7);
            let mut write = ClipboardWrite {
                sequence: 7,
                retries: 0,
                content_set: false,
            };
            let result = write.attempt(
                || sequence.get(),
                || {
                    sequence.set(8);
                    Ok(())
                },
                || Err(windows::Win32::Foundation::CLIPBRD_E_CANT_OPEN.into()),
            );
            assert_eq!(
                result.unwrap(),
                Publication::Retry(Duration::from_millis(50))
            );
            assert!(write.content_set());
            if replaced {
                sequence.set(9);
            }
            let result = write.attempt(
                || sequence.get(),
                || unreachable!(),
                || {
                    assert!(!replaced);
                    Ok(())
                },
            );
            assert_eq!(
                result.unwrap(),
                if replaced {
                    Publication::Superseded
                } else {
                    Publication::Done
                }
            );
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
            format: png.then_some(ExportFormat::Png),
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
            let data = image_package(&pngkey, Some(image())).unwrap();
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
