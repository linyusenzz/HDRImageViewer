use std::cmp::Ordering;
use std::ffi::OsString;
use std::os::windows::{ffi::OsStringExt, fs::MetadataExt};
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{ERROR_CANCELLED, HWND};
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
    FILE_ATTRIBUTE_RECALL_ON_OPEN,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
use windows::Win32::UI::Shell::{
    Common::COMDLG_FILTERSPEC, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR,
    FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH, StrCmpLogicalW,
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
pub fn pick(owner: isize) -> Result<Option<PathBuf>, String> {
    pick_image(HWND(owner as *mut _)).map_err(|error| format!("无法选择图片：{error}"))
}

fn pick_image(owner: HWND) -> windows::core::Result<Option<PathBuf>> {
    let pattern = HSTRING::from(format!("*.{}", EXTENSIONS.join(";*.")));
    // The filter strings live through Show. The shell owns the dialog and
    // transfers the selected path to us as a CoTaskMem allocation.
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(
            dialog.GetOptions()? | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST | FOS_NOCHANGEDIR,
        )?;
        dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
            pszName: w!("支持的图片"),
            pszSpec: PCWSTR(pattern.as_ptr()),
        }])?;
        if let Err(error) = dialog.Show(Some(owner)) {
            return if error.code() == ERROR_CANCELLED.to_hresult() {
                Ok(None)
            } else {
                Err(error)
            };
        }
        let path = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let file = OsString::from_wide(path.as_wide());
        CoTaskMemFree(Some(path.as_ptr().cast()));
        Ok(Some(file.into()))
    }
}

fn local_visible(attributes: u32) -> bool {
    let excluded = FILE_ATTRIBUTE_HIDDEN
        | FILE_ATTRIBUTE_OFFLINE
        | FILE_ATTRIBUTE_RECALL_ON_OPEN
        | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;
    attributes & excluded.0 == 0
}

fn compare(left: &HSTRING, right: &HSTRING) -> Ordering {
    // Both HSTRINGs include a trailing NUL for the duration of this call.
    unsafe { StrCmpLogicalW(left, right) }.cmp(&0)
}

fn candidates(current: &Path) -> Result<(HSTRING, impl Iterator<Item = HSTRING>), String> {
    let current_name = HSTRING::from(current.file_name().ok_or("缺少图片文件名")?);
    let folder = current
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let entries = std::fs::read_dir(folder).map_err(|error| format!("无法读取文件夹：{error}"))?;
    let names = entries.flatten().filter_map(|entry| {
        let name = entry.file_name();
        (supported(Path::new(&name))
            && entry
                .metadata()
                .is_ok_and(|m| m.is_file() && local_visible(m.file_attributes())))
        .then(|| HSTRING::from(name))
    });
    Ok((current_name, names))
}

/// Find the nearest candidate on each side in one pass with constant storage.
pub fn adjacent(current: &Path) -> Result<[Option<PathBuf>; 2], String> {
    let (name, entries) = candidates(current)?;
    let mut closest: [Option<HSTRING>; 2] = [None, None];
    for candidate in entries {
        let side = compare(&candidate, &name);
        if side == Ordering::Equal {
            continue;
        }
        let slot = &mut closest[usize::from(side == Ordering::Greater)];
        if slot
            .as_ref()
            .is_none_or(|best| compare(best, &candidate) == side)
        {
            *slot = Some(candidate);
        }
    }
    Ok(closest.map(|item| item.map(|s| current.with_file_name(s.to_os_string()))))
}

/// Move in Explorer order, clamping a burst of steps to the first or last
/// available image. Enumerate the folder once without opening any images.
pub fn navigate(current: &Path, steps: i32) -> Result<PathBuf, String> {
    if steps == 0 {
        return Ok(current.to_owned());
    }
    let (current_name, entries) = candidates(current)?;
    let direction = steps.cmp(&0);
    let candidates = entries.filter(|candidate| compare(candidate, &current_name) == direction);
    let nearest_first = |a: &HSTRING, b: &HSTRING| {
        if steps > 0 {
            compare(a, b)
        } else {
            compare(b, a)
        }
    };
    let distance = steps.unsigned_abs() as usize;
    if distance == 1 {
        // The usual arrow-key case needs only the closest name in memory.
        return Ok(candidates.min_by(nearest_first).map_or_else(
            || current.to_owned(),
            |name| current.with_file_name(name.to_os_string()),
        ));
    }
    let mut names: Vec<_> = candidates.collect();
    if names.is_empty() {
        return Ok(current.to_owned());
    }
    // Select the requested rank without sorting or allocating by step count.
    let index = distance.min(names.len()) - 1;
    let (_, name, _) = names.select_nth_unstable_by(index, nearest_first);
    Ok(current.with_file_name(name.to_os_string()))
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
        assert!(local_visible(0));
        for attr in [
            FILE_ATTRIBUTE_HIDDEN,
            FILE_ATTRIBUTE_OFFLINE,
            FILE_ATTRIBUTE_RECALL_ON_OPEN,
            FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
        ] {
            assert!(!local_visible(attr.0));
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
        for path in files {
            std::fs::remove_file(path)?;
        }
        std::fs::remove_dir(dir)
    }
}
