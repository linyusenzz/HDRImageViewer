#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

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
mod renderer;
mod settings;
mod viewer;
mod wheel;

use windows_reactor::{App, WindowPolicy, WindowTheme};

fn main() {
    let paths = files::selection(std::env::args_os().skip(1).map(std::path::PathBuf::from));
    let policy = WindowPolicy::new()
        .title(viewer::TITLE)
        .theme(WindowTheme::System)
        .client_size(1305.0, 832.0)
        .minimum_client_size(420.0, 320.0);
    let result = App::run_component_with_policy::<viewer::Viewer>(paths, policy);
    batch::shutdown();
    if let Err(error) = result {
        use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MessageBoxW};
        use windows::core::HSTRING;
        let message =
            format!("无法启动查看器，请确认已安装 Windows App Runtime 2.6.4 或兼容版本。\n{error}");
        // The window may not have been created yet.
        unsafe {
            MessageBoxW(
                None,
                &HSTRING::from(message),
                &HSTRING::from(viewer::TITLE),
                MB_ICONERROR,
            )
        };
        std::process::exit(1);
    }
}
