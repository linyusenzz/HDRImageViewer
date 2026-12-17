//! Resolve only the application's codec DLLs. Process-lifetime handles keep
//! the pixel destructors callable after decoder and worker shutdown.
use std::path::PathBuf;
use windows::{
    Win32::{
        Foundation::HMODULE,
        System::LibraryLoader::{
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
        },
    },
    core::HSTRING,
};

fn library_path(name: &str) -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir = exe.parent().ok_or(tr!(AppDir))?;
    let relative = std::path::Path::new(r"encoders\x64").join(name);
    let path = dir.join(&relative);
    if path.is_file() {
        return Ok(path);
    }
    #[cfg(any(test, debug_assertions))]
    {
        let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let dev = if name == "HdrImageViewer.Native.dll" {
            repo.join(r"native\HdrImageViewer.Native\build\x64\Release")
                .join(name)
        } else if name == "libuhdr.dll" {
            // The CLI links statically. The same pinned build produces the
            // shared library outside the normal release bundle.
            load("libheif-uhdr.dll")?;
            load("libjpeg-8.dll")?;
            repo.join(r"external\_deps\codec-upgrade\build-ultrahdr-66821e0a261a")
                .join(name)
        } else {
            repo.join("external").join(relative)
        };
        if dev.is_file() {
            return Ok(dev);
        }
    }
    Err(format!("{} · {}", tr!(LibraryMissing), path.display()))
}

pub fn load(name: &str) -> Result<HMODULE, String> {
    let path = library_path(name)?;
    // No bare filenames or current-directory search for dependencies.
    unsafe {
        LoadLibraryExW(
            &HSTRING::from(path.as_path()),
            None,
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
        .map_err(|e| format!("{} · {} · {e}", tr!(LoadFailed), path.display()))
    }
}

macro_rules! native_api {
    ($api:ident, $file:literal; $($name:ident($($arg:ty),*) $(-> $out:ty)?;)+) => {
        #[allow(non_snake_case)] // function names are the exact C exports
        struct $api { $($name: unsafe extern "C" fn($($arg),*) $(-> $out)?,)+ }
        impl $api {
            fn get() -> Result<&'static Self, String> {
                static API: std::sync::OnceLock<Result<$api,String>>=std::sync::OnceLock::new();
                API.get_or_init(|| {
                    let dll=$crate::native::load($file)?;
                    // SAFETY: the declarations at each call site match the bundled
                    // x64 C ABI. Every symbol must resolve before we expose the API.
                    unsafe {
                        Ok(Self { $($name: {
                            let symbol=concat!(stringify!($name),"\0");
                            let addr=windows::Win32::System::LibraryLoader::GetProcAddress(dll, windows::core::PCSTR(symbol.as_ptr()))
                                .ok_or_else(||format!("{} · {} · {}",$file,tr!(MissingData),stringify!($name)))?;
                            std::mem::transmute::<unsafe extern "system" fn() -> isize,
                                unsafe extern "C" fn($($arg),*) $(-> $out)?>(addr)
                        },)+ })
                    }
                }).as_ref().map_err(Clone::clone)
            }
        }
    }
}
pub(crate) use native_api;
