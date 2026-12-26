pub mod actions;
mod exif;
pub mod index;
pub use exif::summary as exif;
pub fn date_taken(path: &Path) -> Option<String> {
    exif::date_taken(path)
}
pub use index::{Album, Catalog, retry_direction};
use std::ffi::OsString;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{ERROR_CANCELLED, HWND};
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
    FILE_ATTRIBUTE_RECALL_ON_OPEN, GetFileAttributesW, INVALID_FILE_ATTRIBUTES,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
use windows::Win32::UI::Shell::{
    Common::COMDLG_FILTERSPEC, FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM,
    FOS_NOCHANGEDIR, FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH,
};
use windows::core::{HSTRING, PCWSTR};

pub const EXTENSIONS: &[&str] = &[
    "jpg", "jpeg", "jpe", "png", "bmp", "tiff", "tif", "gif", "hdr", "rgbe", "jxr", "hdp", "wdp",
    "heic", "heif", "avif", "exr", "webp", "jxl",
];

pub fn supported(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| EXTENSIONS.iter().any(|item| ext.eq_ignore_ascii_case(item)))
}

/// Called on the WinUI STA. Cancelling the dialog leaves the current image alone.
pub fn pick(owner: isize) -> Result<Vec<PathBuf>, String> {
    pick_image(HWND(owner as *mut _)).map_err(|error| format!("{} · {error}", tr!(PickerError)))
}

pub fn pick_directory(owner: isize) -> windows::core::Result<Option<PathBuf>> {
    pick_directory_with_title(owner, tr!(OutputFolder))
}

pub fn pick_directory_with_title(
    owner: isize,
    title: &str,
) -> windows::core::Result<Option<PathBuf>> {
    use windows::Win32::UI::Shell::{FOS_PATHMUSTEXIST, FOS_PICKFOLDERS};
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(
            dialog.GetOptions()?
                | FOS_PICKFOLDERS
                | FOS_FORCEFILESYSTEM
                | FOS_PATHMUSTEXIST
                | FOS_NOCHANGEDIR,
        )?;
        dialog.SetTitle(&HSTRING::from(title))?;
        if let Err(error) = dialog.Show(Some(HWND(owner as _))) {
            return if error.code() == ERROR_CANCELLED.to_hresult() {
                Ok(None)
            } else {
                Err(error)
            };
        }
        let name = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = PathBuf::from(OsString::from_wide(name.as_wide()));
        CoTaskMemFree(Some(name.as_ptr().cast()));
        Ok(Some(path))
    }
}

fn pick_image(owner: HWND) -> windows::core::Result<Vec<PathBuf>> {
    let pattern = HSTRING::from(format!("*.{}", EXTENSIONS.join(";*.")));
    // The filter strings live through Show. The shell owns the dialog and
    // transfers the selected path to us as a CoTaskMem allocation.
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(
            dialog.GetOptions()?
                | FOS_ALLOWMULTISELECT
                | FOS_FORCEFILESYSTEM
                | FOS_FILEMUSTEXIST
                | FOS_NOCHANGEDIR,
        )?;
        let label = HSTRING::from(tr!(ImagesFilter));
        dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
            pszName: PCWSTR(label.as_ptr()),
            pszSpec: PCWSTR(pattern.as_ptr()),
        }])?;
        if let Err(error) = dialog.Show(Some(owner)) {
            return if error.code() == ERROR_CANCELLED.to_hresult() {
                Ok(Vec::new())
            } else {
                Err(error)
            };
        }
        let selected = dialog.GetResults()?;
        let mut paths = Vec::new();
        for i in 0..selected.GetCount()? {
            let path = selected.GetItemAt(i)?.GetDisplayName(SIGDN_FILESYSPATH)?;
            let file = OsString::from_wide(path.as_wide());
            CoTaskMemFree(Some(path.as_ptr().cast()));
            paths.push(file.into());
        }
        Ok(paths)
    }
}

pub fn selection(paths: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    unique_paths(paths, &mut std::collections::HashSet::new()).collect()
}

pub(crate) fn unique_paths(
    paths: impl IntoIterator<Item = PathBuf>,
    seen: &mut std::collections::HashSet<String>,
) -> impl Iterator<Item = PathBuf> {
    paths
        .into_iter()
        .filter(|path| supported(path))
        .map(|path| std::path::absolute(&path).unwrap_or(path))
        .filter(move |path| seen.insert(path.as_os_str().to_string_lossy().to_lowercase()))
}

// BufReader::seek discards all buffered data, even for the next atom's
// header. Track the logical cursor so nearby absolute seeks can reuse it.
pub(crate) struct MetadataReader<'a> {
    reader: BufReader<std::fs::File>,
    position: u64,
    cancelled: &'a dyn Fn() -> bool,
}

impl<'a> MetadataReader<'a> {
    /// The file must be freshly opened, at byte zero.
    pub fn new(file: std::fs::File, cancelled: &'a dyn Fn() -> bool) -> Self {
        Self {
            reader: BufReader::with_capacity(16 * 1024, file),
            position: 0,
            cancelled,
        }
    }

    fn check(&self) -> io::Result<()> {
        if (self.cancelled)() {
            return Err(io::Error::other(tr!(LoadingCancelled)));
        }
        Ok(())
    }
}

impl Read for MetadataReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.check()?;
        let count = self.reader.read(buf)?;
        self.position += count as u64;
        Ok(count)
    }
}

impl BufRead for MetadataReader<'_> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        self.check()?;
        self.reader.fill_buf()
    }

    fn consume(&mut self, amount: usize) {
        self.reader.consume(amount);
        self.position += amount as u64;
    }
}

impl Seek for MetadataReader<'_> {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        self.check()?;
        let offset = match from {
            SeekFrom::Start(target) => {
                i64::try_from(i128::from(target) - i128::from(self.position)).ok()
            }
            SeekFrom::Current(delta) => Some(delta),
            SeekFrom::End(_) => None,
        };
        if let Some(delta) = offset
            && let Some(target) = self.position.checked_add_signed(delta)
        {
            self.reader.seek_relative(delta)?;
            self.position = target;
        } else {
            self.position = self.reader.seek(from)?;
        }
        Ok(self.position)
    }
}

// Reactor drops expose only the item's name and path. Match the release's
// StorageFile filter without reading file contents or opening cloud items.
// Run attribute lookups on a worker, since a path can be on a network share.
pub fn dropped(paths: Vec<PathBuf>, cancelled: impl Fn() -> bool) -> Vec<PathBuf> {
    let mut images = selection(paths);
    images.retain(|path| {
        if cancelled() {
            return false;
        }
        let attributes = unsafe { GetFileAttributesW(&HSTRING::from(path.as_os_str())) };
        attributes != INVALID_FILE_ATTRIBUTES && attributes & FILE_ATTRIBUTE_DIRECTORY.0 == 0
    });
    images
}

pub(crate) fn local(attributes: u32) -> bool {
    let excluded = FILE_ATTRIBUTE_OFFLINE
        | FILE_ATTRIBUTE_RECALL_ON_OPEN
        | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;
    attributes != INVALID_FILE_ATTRIBUTES && attributes & excluded.0 == 0
}

/// Directory listings include online-only items. Recheck at the last
/// possible moment before any speculative decode, even after a cache hit.
pub fn can_read_background(path: &Path) -> bool {
    local(unsafe { GetFileAttributesW(&HSTRING::from(path.as_os_str())) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_seeks_reuse_the_buffer_and_respect_cancellation() -> io::Result<()> {
        let data = (0..65536).map(|v| (v % 251) as u8).collect::<Vec<_>>();
        let path = std::env::temp_dir().join(format!("hdr-metadata-{}.bin", std::process::id()));
        std::fs::write(&path, &data)?;
        let cancelled = std::cell::Cell::new(false);
        let check = || cancelled.get();
        let mut reader = MetadataReader::new(std::fs::File::open(&path)?, &check);
        let mut bytes = [0; 8];
        reader.read_exact(&mut bytes)?;
        let buffered_end = reader.reader.get_mut().stream_position()?;
        assert_eq!(buffered_end, 16 * 1024);
        for start in [12, 4096, 2, 0] {
            reader.seek(SeekFrom::Start(start as u64))?;
            reader.read_exact(&mut bytes)?;
            assert_eq!(bytes, data[start..start + 8]);
            assert_eq!(reader.reader.get_mut().stream_position()?, buffered_end);
        }
        reader.seek(SeekFrom::Start(32768))?;
        assert_eq!(reader.fill_buf()?[0], data[32768]);
        reader.consume(12);
        assert_eq!(reader.stream_position()?, 32780);
        assert_eq!(reader.seek(SeekFrom::Current(-2))?, 32778);
        reader.read_exact(&mut bytes)?;
        assert_eq!(bytes, data[32778..32786]);
        cancelled.set(true);
        assert!(reader.read_exact(&mut bytes).is_err());
        assert!(reader.seek(SeekFrom::Start(0)).is_err());
        drop(reader);
        std::fs::remove_file(path)
    }

    #[test]
    #[ignore = "requires HDR_VIEWER_INTEGRATION"]
    fn exif_reads_camera_model_on_demand() {
        let dir = PathBuf::from(std::env::var_os("HDR_VIEWER_INTEGRATION").unwrap());
        let jpeg = std::fs::read(dir.join("codecs/ultrahdr-Monochrome.jpg")).unwrap();
        // An EXIF IFD0 with just a CameraModel ASCII tag, offset 26.
        let data =
            b"Exif\0\0II\x2a\0\x08\0\0\0\x01\0\x10\x01\x02\0\x08\0\0\0\x1a\0\0\0\0\0\0\0RustCam\0";
        let mut output = vec![0xff, 0xd8, 0xff, 0xe1];
        output.extend_from_slice(&((data.len() + 2) as u16).to_be_bytes());
        output.extend_from_slice(data);
        output.extend_from_slice(&jpeg[2..]);
        let path =
            std::env::temp_dir().join(format!("hdr-rust-{}-exif-test.jpg", std::process::id()));
        let mut f = std::fs::File::create_new(&path).unwrap();
        std::io::Write::write_all(&mut f, &output).unwrap();
        drop(f);
        let result = exif(&path);
        std::fs::remove_file(path).unwrap();
        let text = result.unwrap();
        assert!(text.contains("RustCam"), "{text}");
    }

    #[test]
    fn supported_extensions_and_placeholders() {
        assert!(supported(Path::new("图像.JpEg")));
        assert!(supported(Path::new("photo.RGBE")));
        assert!(supported(Path::new("photo.JXR")));
        assert!(supported(Path::new("photo.HEIC")));
        assert!(supported(Path::new("photo.heif")));
        assert!(supported(Path::new("photo.AVIF")));
        assert!(supported(Path::new("photo.JXL")));
        assert!(supported(Path::new("photo.exr")));
        assert!(supported(Path::new("photo.WEBP")));
        assert!(!supported(Path::new("image.png.txt")));
        assert!(!supported(Path::new("no-extension")));
        assert!(local(0));
        for attr in [
            FILE_ATTRIBUTE_OFFLINE,
            FILE_ATTRIBUTE_RECALL_ON_OPEN,
            FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
        ] {
            assert!(!local(attr.0));
        }
    }

    #[test]
    fn drop_ignores_folders_with_image_suffixes_and_preserves_file_order() -> std::io::Result<()> {
        let dir = std::env::temp_dir().join(format!("hdr-drop-test-{}.jpg", std::process::id()));
        std::fs::create_dir(&dir)?;
        let first = dir.join("图片3.png");
        let second = dir.join("图片1.heic");
        std::fs::write(&first, [])?;
        std::fs::write(&second, [])?;
        let paths = vec![
            dir.clone(),
            first.clone(),
            dir.join("图片3.PNG"),
            second.clone(),
        ];
        let actual = dropped(paths.clone(), || false);
        assert!(dropped(paths, || true).is_empty());
        assert!(dropped(vec![dir.clone()], || false).is_empty());
        std::fs::remove_file(&first)?;
        std::fs::remove_file(&second)?;
        std::fs::remove_dir(&dir)?;
        assert_eq!(actual, [first, second]);
        Ok(())
    }

    #[test]
    fn finds_natural_neighbors_and_stops_at_edges() -> std::io::Result<()> {
        let dir = std::env::temp_dir().join(format!("hdr-files-test-{}", std::process::id()));
        std::fs::create_dir(&dir)?;
        let first = dir.join("图片1.png");
        let middle = dir.join("图片2.JPG");
        let third = dir.join("图片5.avif");
        let last = dir.join("图片10.hdr");
        let other = dir.join("图片3.txt");
        let files = [&first, &middle, &third, &last, &other];
        for path in files {
            std::fs::write(path, [])?;
        }
        let catalog = Catalog::default();
        let navigate = |p: &Path, step| {
            catalog
                .navigate(p, step, &None, || false, |p| Some(p.to_owned()))
                .unwrap()
        };
        let adjacent = |p: &Path| {
            catalog.album(p, &None, false, || false).map(|a| {
                let [prev, next] = a.available();
                [
                    prev.then(|| a.target(-1).unwrap().to_owned()),
                    next.then(|| a.target(1).unwrap().to_owned()),
                ]
            })
        };
        assert_eq!(adjacent(&first).unwrap(), [None, Some(middle.clone())]);
        assert_eq!(
            adjacent(&third).unwrap(),
            [Some(middle.clone()), Some(last.clone())]
        );
        assert_eq!(adjacent(&last).unwrap(), [Some(third.clone()), None]);
        assert_eq!(navigate(&first, 1).unwrap(), middle);
        assert_eq!(navigate(&middle, 1).unwrap(), third);
        assert_eq!(navigate(&last, -1).unwrap(), third);
        assert_eq!(navigate(&first, 2).unwrap(), third);
        assert_eq!(navigate(&last, -2).unwrap(), middle);
        assert_eq!(navigate(&middle, 0).unwrap(), middle);
        assert_eq!(navigate(&middle, i32::MAX).unwrap(), last);
        assert_eq!(navigate(&middle, i32::MIN).unwrap(), first);
        assert_eq!(navigate(&last, 1).unwrap(), last);
        assert_eq!(navigate(&first, -1).unwrap(), first);
        assert_eq!(navigate(&last, 5).unwrap(), last);
        assert_eq!(navigate(&first, -5).unwrap(), first);
        drop(catalog);
        for path in files {
            std::fs::remove_file(path)?;
        }
        std::fs::remove_dir(dir)
    }
}
