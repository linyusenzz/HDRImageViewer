mod index;
pub use index::{Album, Catalog};
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{ERROR_CANCELLED, HWND};
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN,
    GetFileAttributesW, INVALID_FILE_ATTRIBUTES,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
use windows::Win32::UI::Shell::{
    Common::COMDLG_FILTERSPEC, FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM,
    FOS_NOCHANGEDIR, FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH,
};
use windows::core::{HSTRING, PCWSTR, w};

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
    pick_image(HWND(owner as *mut _)).map_err(|error| format!("无法选择图片：{error}"))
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
        dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
            pszName: w!("支持的图片"),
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
    let mut seen = std::collections::HashSet::new();
    paths
        .into_iter()
        .filter(|path| supported(path))
        .map(|path| std::path::absolute(&path).unwrap_or(path))
        .filter(|path| seen.insert(path.as_os_str().to_string_lossy().to_lowercase()))
        .collect()
}

fn local(attributes: u32) -> bool {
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
        let navigate = |p: &Path, step| catalog.navigate(p, step, &None, || false);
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
