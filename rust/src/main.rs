#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[macro_use]
mod i18n;
mod activation;
mod apple;
mod batch;
#[cfg(test)]
mod bench;
mod bmff;
mod cache;
mod color;
mod decode;
mod display;
mod exr;
mod files;
mod gain;
mod heif;
mod jxl;
mod motion;
mod native;
mod overflow;
mod renderer;
mod settings;
mod viewer;
mod wheel;

use windows_reactor::{App, WindowPolicy};

fn main() {
    let preferences = settings::Preferences::load();
    i18n::init(preferences.language);
    let mut args = std::env::args_os().skip(1).peekable();
    let new_window = args.next_if(|arg| arg == "--new-window").is_some();
    let mut paths = files::selection(args.map(std::path::PathBuf::from));
    if paths.is_empty() {
        paths = files::selection(activation::activated_files());
    }
    let Some(startup) = activation::start(&paths, new_window) else {
        return;
    };
    let first = cache::LaunchImage::begin(paths.first());
    let policy = WindowPolicy::new()
        .title(tr!(RustTitle))
        .theme(preferences.theme)
        .client_size(1305.0, 832.0);
    let result = App::run_component_with_policy::<viewer::Viewer>(
        (paths, preferences, startup, first),
        policy,
    );
    batch::shutdown();
    if let Err(error) = result {
        use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MessageBoxW};
        use windows::core::HSTRING;
        let message = format!("{}\n{error}", tr!(StartupError));
        // The window may not have been created yet.
        unsafe {
            MessageBoxW(
                None,
                &HSTRING::from(message),
                &HSTRING::from(tr!(RustTitle)),
                MB_ICONERROR,
            )
        };
        std::process::exit(1);
    }
}
