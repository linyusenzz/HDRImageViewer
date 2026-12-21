//! Resolve only the application's codec DLLs. Process-lifetime handles keep
//! the pixel destructors callable after decoder and worker shutdown.
use std::path::{Path, PathBuf};
use windows::{
    Win32::{
        Foundation::HMODULE,
        System::LibraryLoader::{
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
        },
    },
    core::HSTRING,
};

fn candidate_names(name: &str) -> &'static [&'static str] {
    match name {
        "libjxl.dll" => &["libjxl.dll", "jxl.dll"],
        "libjxl_threads.dll" => &["libjxl_threads.dll", "jxl_threads.dll"],
        "libjxl_cms.dll" => &["libjxl_cms.dll", "jxl_cms.dll"],
        _ => &[],
    }
}

fn find_single_path(name: &str) -> Result<(PathBuf, bool), String> {
    static DIRECTORY: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let dir = get_or_try_init(&DIRECTORY, &LOCK, || {
        let mut dir = std::env::current_exe().map_err(|e| e.to_string())?;
        if !dir.pop() {
            return Err(tr!(AppDir).to_owned());
        }
        Ok(dir)
    })?;
    let relative = Path::new(r"encoders\x64").join(name);
    let path = dir.join(&relative);
    if path.is_file() {
        return Ok((path, false));
    }
    #[cfg(any(test, debug_assertions))]
    {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let dev = if name == "HdrImageViewer.Native.dll" {
            repo.join(r"native\HdrImageViewer.Native\build\x64\Release")
                .join(name)
        } else if name == "libuhdr.dll" {
            // The CLI links statically. The same pinned build produces the
            // shared library outside the normal release bundle.
            repo.join(r"external\_deps\codec-upgrade\build-ultrahdr-66821e0a261a")
                .join(name)
        } else {
            repo.join("external").join(relative)
        };
        if dev.is_file() {
            return Ok((dev, true));
        }
    }
    Err(format!("{} · {}", tr!(LibraryMissing), path.display()))
}

fn find_path_direct(name: &str) -> Result<(PathBuf, bool), String> {
    let first = find_single_path(name);
    if first.is_ok() {
        return first;
    }
    for &alias in candidate_names(name).iter().skip(1) {
        if let Ok(found) = find_single_path(alias) {
            return Ok(found);
        }
    }
    first
}

fn find_jxl_cms_path() -> Result<(PathBuf, bool), String> {
    if let Ok((jxl_path, dev)) = find_path_direct("libjxl.dll")
        && let Some(dir) = jxl_path.parent()
    {
        for candidate in candidate_names("libjxl_cms.dll") {
            let sibling = dir.join(candidate);
            if sibling.is_file() {
                return Ok((sibling, dev));
            }
        }
    }
    find_path_direct("libjxl_cms.dll")
}

fn find_path(name: &str) -> Result<(PathBuf, bool), String> {
    if name == "libjxl_cms.dll" {
        return find_jxl_cms_path();
    }
    find_path_direct(name)
}

/// Lightweight file-presence probe for bundled codec DLLs without loading them.
pub fn available(name: &str) -> bool {
    let Ok((_, dev)) = find_path(name) else {
        return false;
    };
    if dev && name == "libuhdr.dll" {
        return find_path("libheif-uhdr.dll").is_ok() && find_path("libjpeg-8.dll").is_ok();
    }
    true
}

fn library_path(name: &str) -> Result<PathBuf, String> {
    let (path, dev) = find_path(name)?;
    #[cfg(any(test, debug_assertions))]
    if dev && name == "libuhdr.dll" {
        load("libheif-uhdr.dll")?;
        load("libjpeg-8.dll")?;
    }
    let _ = dev;
    Ok(path)
}

fn load_path(path: &Path) -> Result<HMODULE, String> {
    // No bare filenames or current-directory search for dependencies.
    unsafe {
        LoadLibraryExW(
            &HSTRING::from(path),
            None,
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
        .map_err(|e| format!("{} · {} · {e}", tr!(LoadFailed), path.display()))
    }
}

pub fn load(name: &str) -> Result<HMODULE, String> {
    if name == "libjxl_cms.dll" {
        return load_jxl_cms();
    }
    let path = library_path(name)?;
    load_path(&path)
}

/// Load `libjxl_cms.dll` (or `jxl_cms.dll`) next to `libjxl.dll`.
pub fn load_jxl_cms() -> Result<HMODULE, String> {
    let (path, _) = find_jxl_cms_path()?;
    load_path(&path)
}

/// Zero-contention once-initialized cache that never permanently caches `Err`.
pub(crate) fn get_or_try_init<T, E>(
    cell: &'static std::sync::OnceLock<T>,
    lock: &'static std::sync::Mutex<()>,
    init: impl FnOnce() -> Result<T, E>,
) -> Result<&'static T, E> {
    if let Some(value) = cell.get() {
        return Ok(value);
    }
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(value) = cell.get() {
        return Ok(value);
    }
    let loaded = init()?;
    Ok(cell.get_or_init(|| loaded))
}

macro_rules! native_api {
    ($api:ident, $file:literal; $($name:ident($($arg:ty),*) $(-> $out:ty)?;)+) => {
        #[allow(non_snake_case)] // function names are the exact C exports
        struct $api { $($name: unsafe extern "C" fn($($arg),*) $(-> $out)?,)+ }
        impl $api {
            fn get() -> Result<&'static Self, String> {
                static API: std::sync::OnceLock<$api> = std::sync::OnceLock::new();
                static LOAD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
                $crate::native::get_or_try_init(&API, &LOAD_LOCK, || {
                    let dll = $crate::native::load($file)?;
                    // SAFETY: the declarations at each call site match the bundled
                    // x64 C ABI. Every symbol must resolve before we expose the API.
                    unsafe {
                        Ok(Self { $($name: {
                            let symbol = concat!(stringify!($name), "\0");
                            let addr = windows::Win32::System::LibraryLoader::GetProcAddress(
                                dll,
                                windows::core::PCSTR(symbol.as_ptr()),
                            )
                            .ok_or_else(|| format!("{} · {} · {}", $file, tr!(MissingData), stringify!($name)))?;
                            std::mem::transmute::<
                                unsafe extern "system" fn() -> isize,
                                unsafe extern "C" fn($($arg),*) $(-> $out)?,
                            >(addr)
                        },)+ })
                    }
                })
            }
        }
    }
}
pub(crate) use native_api;

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Mutex, OnceLock,
        atomic::{AtomicUsize, Ordering},
    };

    #[test]
    fn missing_codec_library_probe_returns_false_without_loading() {
        assert!(!available("definitely-missing-codec-9f4c2a.dll"));
    }

    #[test]
    fn jxl_dll_aliases_and_cms_loader_resolve_bundled_libraries() {
        assert_eq!(candidate_names("libjxl.dll"), &["libjxl.dll", "jxl.dll"]);
        assert_eq!(
            candidate_names("libjxl_threads.dll"),
            &["libjxl_threads.dll", "jxl_threads.dll"]
        );
        assert_eq!(
            candidate_names("libjxl_cms.dll"),
            &["libjxl_cms.dll", "jxl_cms.dll"]
        );
        assert!(available("libjxl.dll"));
        assert!(available("libjxl_cms.dll"));
        assert!(load_jxl_cms().is_ok());
    }

    #[test]
    fn transient_load_failure_is_not_permanently_cached() {
        static CELL: OnceLock<u32> = OnceLock::new();
        static LOCK: Mutex<()> = Mutex::new(());
        let calls = AtomicUsize::new(0);

        let first = get_or_try_init(&CELL, &LOCK, || {
            calls.fetch_add(1, Ordering::Relaxed);
            Err("transient missing dll")
        });
        assert_eq!(first, Err("transient missing dll"));
        assert_eq!(calls.load(Ordering::Relaxed), 1);

        let second = get_or_try_init(&CELL, &LOCK, || {
            calls.fetch_add(1, Ordering::Relaxed);
            Ok::<u32, &str>(42)
        });
        assert_eq!(second, Ok(&42));
        assert_eq!(calls.load(Ordering::Relaxed), 2);

        let third = get_or_try_init(&CELL, &LOCK, || {
            calls.fetch_add(1, Ordering::Relaxed);
            Ok::<u32, &str>(99)
        });
        assert_eq!(third, Ok(&42));
        assert_eq!(calls.load(Ordering::Relaxed), 2);
    }
}
