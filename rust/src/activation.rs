//! Forward file launches to the first viewer using its Win32 window. A plain
//! launch can still open another window. Different portable builds and settings
//! directories are deliberately independent.
use std::{
    cell::Cell,
    ffi::OsString,
    hash::{DefaultHasher, Hash, Hasher},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    rc::Rc,
};
use windows::{
    Win32::{
        Foundation::{HANDLE, HWND, LPARAM, WAIT_ABANDONED, WAIT_OBJECT_0, WPARAM},
        System::{DataExchange::COPYDATASTRUCT, Threading::*},
        UI::WindowsAndMessaging::*,
    },
    core::{HSTRING, PCWSTR, PWSTR},
};

const OPEN_IMAGES: usize = 0x48445201;
const MAX_BYTES: usize = 1024 * 1024;

fn marker() -> HSTRING {
    let mut hash = DefaultHasher::new();
    std::env::current_exe().ok().hash(&mut hash);
    crate::settings::Preferences::path()
        .and_then(|p| std::path::absolute(p).ok())
        .hash(&mut hash);
    HSTRING::from(format!("HDRImageViewer.Rust.{:016x}", hash.finish()))
}

// Serialize simultaneous cold starts only until the HWND is published.
// Reactor initializes WinUI and invokes run_window on this same thread.
struct Registration(OwnedHandle);
impl Drop for Registration {
    fn drop(&mut self) {
        unsafe {
            let _ = ReleaseMutex(HANDLE(self.0.as_raw_handle()));
        }
    }
}
#[derive(Clone)]
pub struct Startup(Rc<Cell<Option<Registration>>>);

impl PartialEq for Startup {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl Startup {
    pub fn ready(self, hwnd: HWND, subscribed: bool) {
        if let Some(_guard) = self.0.take()
            && subscribed
        {
            publish(hwnd);
        }
    }
}

impl Registration {
    fn acquire() -> Option<Self> {
        let name = HSTRING::from(format!("Local\\{}", marker().to_string_lossy()));
        unsafe {
            let mutex = CreateMutexW(None, false, &name).ok()?;
            let owned = OwnedHandle::from_raw_handle(mutex.0);
            matches!(
                WaitForSingleObject(mutex, 2000),
                WAIT_OBJECT_0 | WAIT_ABANDONED
            )
            .then(|| Self(owned))
        }
    }
}

pub fn start(paths: &[PathBuf], new_window: bool) -> Option<Startup> {
    let mut gate = Registration::acquire();
    if gate.is_some()
        && let Some((hwnd, pid)) = primary()
    {
        // On a delivery error, keep the requested files in a local window.
        gate = None;
        if !new_window && !paths.is_empty() && forward(hwnd, pid, paths) {
            return None;
        }
    }
    Some(Startup(Rc::new(Cell::new(gate))))
}

pub fn publish(hwnd: HWND) {
    unsafe {
        let _ = SetPropW(hwnd, &marker(), Some(HANDLE(1usize as _)));
    }
}

pub fn unpublish(hwnd: HWND) -> bool {
    unsafe { RemovePropW(hwnd, &marker()).is_ok() }
}

fn primary() -> Option<(HWND, u32)> {
    let key = marker();
    let exe = std::env::current_exe().ok()?;
    let mut previous = None;
    unsafe {
        while let Ok(hwnd) = FindWindowExW(None, previous, PCWSTR::null(), PCWSTR::null()) {
            previous = Some(hwnd);
            if GetPropW(hwnd, &key).0 as usize != 1 {
                continue;
            }
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            // Do not send file names to another executable advertising our key.
            let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
                continue;
            };
            let _process = OwnedHandle::from_raw_handle(handle.0);
            let mut path = vec![0u16; 32768];
            let mut n = path.len() as u32;
            if QueryFullProcessImageNameW(
                handle,
                PROCESS_NAME_WIN32,
                PWSTR(path.as_mut_ptr()),
                &mut n,
            )
            .is_ok()
                && Path::new(&OsString::from_wide(&path[..n as usize])) == exe
            {
                return Some((hwnd, pid));
            }
        }
    }
    None
}

fn encode(paths: &[PathBuf]) -> Option<Vec<u16>> {
    let mut data = Vec::new();
    for path in paths {
        data.extend(path.as_os_str().encode_wide());
        data.push(0);
        if data.len() > MAX_BYTES / 2 {
            return None;
        }
    }
    Some(data)
}

fn forward(hwnd: HWND, pid: u32, paths: &[PathBuf]) -> bool {
    let Some(mut data) = encode(paths) else {
        return false;
    };
    let payload = COPYDATASTRUCT {
        dwData: OPEN_IMAGES,
        cbData: (data.len() * 2) as u32,
        lpData: data.as_mut_ptr().cast(),
    };
    let mut accepted = 0;
    unsafe {
        let _ = AllowSetForegroundWindow(pid);
        SendMessageTimeoutW(
            hwnd,
            WM_COPYDATA,
            WPARAM(0),
            LPARAM((&raw const payload) as isize),
            SMTO_ABORTIFHUNG | SMTO_BLOCK | SMTO_ERRORONEXIT,
            1500,
            Some(&mut accepted),
        )
        .0 != 0
            && accepted == 1
    }
}

fn decode(data: &[u16]) -> Option<Vec<PathBuf>> {
    let body = data.strip_suffix(&[0])?;
    let mut paths = Vec::new();
    for raw in body.split(|&c| c == 0) {
        let path = PathBuf::from(OsString::from_wide(raw));
        if !path.is_absolute() || !crate::files::supported(&path) {
            return None;
        }
        paths.push(path);
    }
    Some(paths)
}

// SAFETY: only called for WM_COPYDATA inside the target window procedure.
// Windows owns both buffers. Copy the paths before returning to the sender.
pub unsafe fn receive(param: LPARAM) -> Option<Vec<PathBuf>> {
    let packet = unsafe { (param.0 as *const COPYDATASTRUCT).as_ref()? };
    let count = packet.cbData as usize;
    if packet.dwData != OPEN_IMAGES
        || !(4..=MAX_BYTES).contains(&count)
        || !count.is_multiple_of(2)
        || packet.lpData.is_null()
        || !packet.lpData.cast::<u16>().is_aligned()
    {
        return None;
    }
    decode(unsafe { std::slice::from_raw_parts(packet.lpData.cast(), count / 2) })
}

pub fn activate(window: isize) {
    let hwnd = HWND(window as _);
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = SetForegroundWindow(hwnd);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserves_selected_paths_and_rejects_invalid_payloads() {
        let paths = [
            PathBuf::from(r"C:\照片\图 1.png"),
            PathBuf::from(r"D:\a.jxl"),
        ];
        let mut data = encode(&paths).unwrap();
        assert_eq!(decode(&data).unwrap(), paths);
        data.pop();
        assert!(decode(&data).is_none());
        for bad in ["", "a.png", r"C:\bad.txt", r"C:\a.png\.."] {
            assert!(decode(&encode(&[PathBuf::from(bad)]).unwrap()).is_none());
        }
        assert!(decode(&[0, 0]).is_none());
    }
}
