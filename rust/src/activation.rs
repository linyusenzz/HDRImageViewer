//! Forward file launches to the first viewer using its Win32 window. A plain
//! launch can still open another window. Different portable builds and settings
//! directories are deliberately independent.
use std::{
    cell::Cell,
    ffi::{OsString, c_void},
    hash::{DefaultHasher, Hash, Hasher},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    rc::Rc,
    sync::OnceLock,
};
use windows::{
    Storage::{IStorageItem, StorageFile},
    Win32::{
        Foundation::{
            ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, HANDLE, HWND, LPARAM, WAIT_ABANDONED,
            WAIT_OBJECT_0, WPARAM,
        },
        System::{
            DataExchange::COPYDATASTRUCT,
            Threading::*,
            WinRT::{RO_INIT_SINGLETHREADED, RoInitialize, RoUninitialize},
        },
        UI::WindowsAndMessaging::*,
    },
    core::{
        HRESULT, HSTRING, IInspectable, IInspectable_Vtbl, Interface, PCWSTR, PWSTR, RuntimeName,
        factory, imp,
    },
};
use windows_collections::IVectorView;

const OPEN_IMAGES: usize = 0x48445201;
const MAX_BYTES: usize = 1024 * 1024;
const EXTENDED_ACTIVATION_KIND_FILE: i32 = 3;

type Ptr = *mut c_void;
type GetPtr = unsafe extern "system" fn(Ptr, *mut Ptr) -> HRESULT;

windows_core::link!("kernel32.dll" "system" fn GetCurrentPackageFullName(
    package_full_name_length: *mut u32,
    package_full_name: *mut u16,
) -> u32);

imp::define_winrt_interface!(
    AppInstanceStatics,
    AppInstanceStaticsVtbl,
    0x4f414b25_8330_5a9b_bbc1_8229d479649d
);
impl RuntimeName for AppInstanceStatics {
    const NAME: &'static str = "Microsoft.Windows.AppLifecycle.AppInstance";
}
#[repr(C)]
pub struct AppInstanceStaticsVtbl {
    base: IInspectable_Vtbl,
    get_current: GetPtr,
}

imp::define_winrt_interface!(
    AppInstance,
    AppInstanceVtbl,
    0x75766ae4_0239_5a26_b9da_d5bfc75a4866
);
#[repr(C)]
pub struct AppInstanceVtbl {
    base: IInspectable_Vtbl,
    before_args: [usize; 2],
    get_activated_event_args: GetPtr,
}

imp::define_winrt_interface!(
    AppActivationArguments,
    AppActivationArgumentsVtbl,
    0x14f99eaf_1580_5062_bdc8_d5d1c31138fb
);
#[repr(C)]
pub struct AppActivationArgumentsVtbl {
    base: IInspectable_Vtbl,
    kind: unsafe extern "system" fn(Ptr, *mut i32) -> HRESULT,
    data: GetPtr,
}

imp::define_winrt_interface!(
    FileActivatedEventArgs,
    FileActivatedEventArgsVtbl,
    0xbb2afc33_93b1_42ed_8b26_236dd9c78496
);
#[repr(C)]
pub struct FileActivatedEventArgsVtbl {
    base: IInspectable_Vtbl,
    files: GetPtr,
}

struct StaApartment;
impl StaApartment {
    fn enter() -> Option<Self> {
        unsafe { RoInitialize(RO_INIT_SINGLETHREADED).ok().map(|()| Self) }
    }
}
impl Drop for StaApartment {
    fn drop(&mut self) {
        unsafe { RoUninitialize() }
    }
}

fn is_packaged_status(status: u32) -> bool {
    status == ERROR_SUCCESS.0 || status == ERROR_INSUFFICIENT_BUFFER.0
}

fn is_packaged_process() -> bool {
    let mut len = 0u32;
    is_packaged_status(unsafe { GetCurrentPackageFullName(&mut len, std::ptr::null_mut()) })
}

// SAFETY: caller must pair each getter with its owning ABI interface and exact return type.
unsafe fn read_out<T: Interface>(object: &impl Interface, get: GetPtr) -> windows::core::Result<T> {
    let mut raw = std::ptr::null_mut();
    unsafe {
        get(object.as_raw(), &mut raw).ok()?;
        imp::from_abi(raw)
    }
}

fn read_activated_files() -> windows::core::Result<Vec<PathBuf>> {
    let statics = factory::<AppInstanceStatics, AppInstanceStatics>()?;
    let instance: AppInstance = unsafe { read_out(&statics, statics.vtable().get_current)? };
    let args: AppActivationArguments =
        unsafe { read_out(&instance, instance.vtable().get_activated_event_args)? };
    let mut kind = 0i32;
    unsafe { (args.vtable().kind)(args.as_raw(), &mut kind).ok()? };
    if kind != EXTENDED_ACTIVATION_KIND_FILE {
        return Ok(Vec::new());
    }
    let data: IInspectable = unsafe { read_out(&args, args.vtable().data)? };
    let file_args = data.cast::<FileActivatedEventArgs>()?;
    let files: IVectorView<IStorageItem> =
        unsafe { read_out(&file_args, file_args.vtable().files)? };
    let mut paths = Vec::new();
    for index in 0..files.Size()? {
        if let Ok(item) = files.GetAt(index)
            && let Ok(file) = item.cast::<StorageFile>()
            && let Ok(raw) = file.Path()
        {
            let os = raw.to_os_string();
            if !os.is_empty() {
                paths.push(PathBuf::from(os));
            }
        }
    }
    Ok(paths)
}

/// Inspect Windows App SDK file-association activation when packaged as MSIX.
/// Unpackaged launches (and non-file activations) return an empty list safely.
pub fn activated_files() -> Vec<PathBuf> {
    if !is_packaged_process() {
        return Vec::new();
    }
    let Some(_apt) = StaApartment::enter() else {
        return Vec::new();
    };
    read_activated_files().unwrap_or_default()
}

fn marker() -> &'static HSTRING {
    static MARKER: OnceLock<HSTRING> = OnceLock::new();
    MARKER.get_or_init(|| {
        let mut hash = DefaultHasher::new();
        std::env::current_exe().ok().hash(&mut hash);
        crate::settings::Preferences::path()
            .and_then(|p| std::path::absolute(p).ok())
            .hash(&mut hash);
        HSTRING::from(format!("HDRImageViewer.Rust.{:016x}", hash.finish()))
    })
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
        let _ = SetPropW(hwnd, marker(), Some(HANDLE(1usize as _)));
    }
}

pub fn unpublish(hwnd: HWND) -> bool {
    unsafe { RemovePropW(hwnd, marker()).is_ok() }
}

fn primary() -> Option<(HWND, u32)> {
    let key = marker();
    let exe = std::env::current_exe().ok()?;
    let mut previous = None;
    unsafe {
        while let Ok(hwnd) = FindWindowExW(None, previous, PCWSTR::null(), PCWSTR::null()) {
            previous = Some(hwnd);
            if GetPropW(hwnd, key).0 as usize != 1 {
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

    #[test]
    fn packaged_status_check_and_unpackaged_activation_fallback() {
        assert!(is_packaged_status(ERROR_SUCCESS.0));
        assert!(is_packaged_status(ERROR_INSUFFICIENT_BUFFER.0));
        assert!(!is_packaged_status(15700)); // APPMODEL_ERROR_NO_PACKAGE
        if !is_packaged_process() {
            assert!(activated_files().is_empty());
        }
    }
}
