//! On-demand EXIF summary for the inspector. File attributes remain useful
//! even when the image has no tags, the metadata is corrupt or access is offline.
mod containers;
#[cfg(test)]
mod tests;
mod tiff;

use std::{
    fs::OpenOptions,
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
};
use windows::{
    Win32::{
        Foundation::{FILETIME, SYSTEMTIME},
        Globalization::{GetLocaleInfoEx, LOCALE_SDECIMAL},
        Storage::FileSystem::{
            FILE_FLAG_OPEN_NO_RECALL, GetFileAttributesExW, GetFileExInfoStandard,
            WIN32_FILE_ATTRIBUTE_DATA,
        },
    },
    core::{HSTRING, PCWSTR},
};

#[derive(Default, Debug, PartialEq)]
struct Snapshot {
    camera: String,
    lens: String,
    taken: String,
    seconds: Option<f64>,
    aperture: Option<f64>,
    iso: u32,
    focal: Option<f64>,
    equivalent: u32,
    width: u32,
    height: u32,
    orientation: u32,
}

pub(super) fn date_taken(path: &Path) -> Option<String> {
    let attrs =
        unsafe { windows::Win32::Storage::FileSystem::GetFileAttributesW(&HSTRING::from(path)) };
    let taken = read_local(path, attrs)?.taken;
    (!taken.is_empty()).then_some(taken)
}

pub fn summary(path: &Path) -> windows::core::Result<String> {
    let mut attrs = WIN32_FILE_ATTRIBUTE_DATA::default();
    // SAFETY: GetFileExInfoStandard writes exactly one WIN32_FILE_ATTRIBUTE_DATA.
    unsafe {
        GetFileAttributesExW(
            &HSTRING::from(path),
            GetFileExInfoStandard,
            (&raw mut attrs).cast(),
        )?;
    }
    let size = (u64::from(attrs.nFileSizeHigh) << 32) | u64::from(attrs.nFileSizeLow);
    let tags = read_local(path, attrs.dwFileAttributes).unwrap_or_default();
    let mut decimal = [0u16; 16];
    // SAFETY: a null locale selects the user's Windows regional settings.
    let n = unsafe { GetLocaleInfoEx(PCWSTR::null(), LOCALE_SDECIMAL, Some(&mut decimal)) };
    let sep = if n > 1 {
        String::from_utf16_lossy(&decimal[..n as usize - 1])
    } else {
        ".".to_owned()
    };
    Ok(tags.format(size, modified(attrs.ftLastWriteTime), &sep))
}

fn read_local(path: &Path, attributes: u32) -> Option<Snapshot> {
    if !super::local(attributes) {
        return None;
    }
    // The file can become a placeholder after the directory query. Set
    // NO_RECALL and check the actual handle before loading any image bytes.
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_NO_RECALL.0)
        .open(path)
        .ok()?;
    let info = file.metadata().ok()?;
    if !super::local(info.file_attributes()) || !info.is_file() {
        return None;
    }
    containers::read(&mut super::MetadataReader::new(file, &|| false), info.len())
}

fn modified(time: FILETIME) -> Option<String> {
    // Keep the date's own DST offset, including files from past years.
    // Win32_System_Time is not otherwise needed by the viewer.
    windows_core::link!("kernel32.dll" "system" fn FileTimeToSystemTime(
        time: *const FILETIME, stamp: *mut SYSTEMTIME) -> windows_core::BOOL);
    windows_core::link!("kernel32.dll" "system" fn SystemTimeToTzSpecificLocalTimeEx(
        zone: *const std::ffi::c_void, utc: *const SYSTEMTIME, local: *mut SYSTEMTIME) -> windows_core::BOOL);
    let mut utc = SYSTEMTIME::default();
    let mut local = SYSTEMTIME::default();
    // SAFETY: the input and both output structs live throughout each call.
    // A null time-zone pointer requests this computer's current time zone.
    unsafe {
        FileTimeToSystemTime(&time, &mut utc).ok().ok()?;
        SystemTimeToTzSpecificLocalTimeEx(std::ptr::null(), &utc, &mut local)
            .ok()
            .ok()?;
    }
    (local.wYear > 1900).then(|| {
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            local.wYear, local.wMonth, local.wDay, local.wHour, local.wMinute, local.wSecond
        )
    })
}

// Positive values use the release's 0.# and 0.### formats.
fn decimal(value: f64, places: usize, sep: &str) -> String {
    let scale = 10_u64.pow(places as u32);
    let scaled = (value * scale as f64).round() as u64;
    let fraction = scaled % scale;
    let whole = scaled / scale;
    if fraction == 0 {
        whole.to_string()
    } else {
        let digits = format!("{fraction:0places$}");
        format!("{whole}{sep}{}", digits.trim_end_matches('0'))
    }
}

fn file_size(bytes: u64, sep: &str) -> String {
    let mut value = bytes as f64;
    for unit in ["B", "KB", "MB", "GB"] {
        if value < 1024. || unit == "GB" {
            return format!("{} {unit}", decimal(value, 1, sep));
        }
        value /= 1024.;
    }
    unreachable!()
}

impl Snapshot {
    fn exposure(&self, sep: &str) -> String {
        let mut parts = Vec::new();
        if let Some(s) = self.seconds {
            parts.push(if s < 1. {
                format!("1/{} s", (1. / s).round_ties_even() as u64)
            } else {
                format!("{} s", decimal(s, 3, sep))
            });
        }
        if let Some(f) = self.aperture {
            parts.push(format!("f/{}", decimal(f, 1, sep)));
        }
        if self.iso > 0 {
            parts.push(format!("ISO {}", self.iso));
        }
        match (self.focal, self.equivalent) {
            (Some(mm), 0) => parts.push(format!("{} mm", decimal(mm, 1, sep))),
            (Some(mm), eq) => parts.push(format!("{} mm ({eq} mm eq)", decimal(mm, 1, sep))),
            (None, eq) if eq > 0 => parts.push(format!("{eq} mm eq")),
            _ => {}
        }
        parts.join(", ")
    }

    fn format(self, size: u64, modified: Option<String>, sep: &str) -> String {
        let mut rows = Vec::new();
        let mut row = |label: &str, value: &str| {
            if !value.is_empty() {
                rows.push(format!("{label}: {value}"));
            }
        };
        row(tr!(ExifCamera), &self.camera);
        row(tr!(ExifLens), &self.lens);
        row(tr!(ExifDateTaken), &self.taken);
        row(tr!(ExifExposure), &self.exposure(sep));
        if self.width > 0 && self.height > 0 {
            row(
                tr!(ExifDimensions),
                &format!("{} x {}", self.width, self.height),
            );
        }
        if self.orientation > 0 {
            row(tr!(ExifOrientation), &self.orientation.to_string());
        }
        row(tr!(ExifFileSize), &file_size(size, sep));
        if let Some(date) = modified {
            row(tr!(ExifDateModified), &date);
        }
        rows.join("\n")
    }
}
