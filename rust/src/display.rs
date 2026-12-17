//! Per-window Windows HDR output information. Query DXGI on a worker and
//! only repeat when the owning monitor or the display configuration changes.
use windows::{
    Win32::{
        Devices::Display::*,
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        Graphics::{
            Dxgi::{Common::DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020, *},
            Gdi::{HMONITOR, MONITOR_DEFAULTTONEAREST, MonitorFromWindow},
        },
        UI::{
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    },
    core::Interface,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Display {
    pub hdr: bool,
    // Linear scRGB units throughout, including the system SDR white.
    pub white: f32,
    pub peak: f32,
    pub sustained: f32,
}

impl Default for Display {
    fn default() -> Self {
        Self {
            hdr: false,
            white: 1.,
            peak: 0.,
            sustained: 0.,
        }
    }
}

impl Display {
    fn hdr(white: u32, peak_nits: f32, sustained_nits: f32) -> Self {
        let white = (white as f32 / 1000.).clamp(1., 12.5);
        let scene = |nits: f32| {
            if nits.is_finite() && nits > 0. {
                (nits / 80.).clamp(1., 128.)
            } else {
                0.
            }
        };
        Self {
            hdr: true,
            white,
            peak: if peak_nits > white * 80. {
                scene(peak_nits)
            } else {
                0.
            },
            sustained: scene(sustained_nits),
        }
    }

    pub fn stops(self) -> f32 {
        (self.peak / self.white).max(1.).log2()
    }

    pub fn default_target(self) -> f32 {
        if self.peak > 0. {
            (self.peak * 80.).clamp(100., 4000.)
        } else {
            1000.
        }
    }

    pub fn query(window: isize) -> Option<Self> {
        // Recreate the factory so DXGI doesn't serve the old output topology.
        unsafe {
            let monitor = MonitorFromWindow(HWND(window as _), MONITOR_DEFAULTTONEAREST);
            let factory = CreateDXGIFactory1::<IDXGIFactory1>().ok()?;
            for index in 0.. {
                let adapter = factory.EnumAdapters1(index).ok()?;
                for output_index in 0.. {
                    let Ok(output) = adapter.EnumOutputs(output_index) else {
                        break;
                    };
                    let Ok(desc) = output.cast::<IDXGIOutput6>().and_then(|v| v.GetDesc1()) else {
                        continue;
                    };
                    if desc.Monitor != monitor {
                        continue;
                    }
                    if desc.ColorSpace != DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020 {
                        return Some(Self::default());
                    }
                    return Some(Self::hdr(
                        white_level(&desc.DeviceName).unwrap_or(1000),
                        desc.MaxLuminance,
                        desc.MaxFullFrameLuminance,
                    ));
                }
            }
        }
        None
    }
}

fn white_level(device: &[u16; 32]) -> Option<u32> {
    let flags = QDC_ONLY_ACTIVE_PATHS;
    let (mut n, mut m) = (0, 0);
    // All display paths are read into owned structs. Only the initialized
    // output prefix is inspected if the topology shrinks during the query.
    unsafe {
        GetDisplayConfigBufferSizes(flags, &mut n, &mut m)
            .ok()
            .ok()?;
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); n as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); m as usize];
        QueryDisplayConfig(
            flags,
            &mut n,
            paths.as_mut_ptr(),
            &mut m,
            modes.as_mut_ptr(),
            None,
        )
        .ok()
        .ok()?;
        let name = |v: &[u16; 32]| v.iter().position(|c| *c == 0).unwrap_or(32);
        for path in paths.iter().take(n as usize) {
            let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                    size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                    adapterId: path.sourceInfo.adapterId,
                    id: path.sourceInfo.id,
                },
                ..Default::default()
            };
            if DisplayConfigGetDeviceInfo(&mut source.header) != 0
                || device[..name(device)]
                    != source.viewGdiDeviceName[..name(&source.viewGdiDeviceName)]
            {
                continue;
            }
            let mut white = DISPLAYCONFIG_SDR_WHITE_LEVEL {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
                    size: size_of::<DISPLAYCONFIG_SDR_WHITE_LEVEL>() as u32,
                    adapterId: path.targetInfo.adapterId,
                    id: path.targetInfo.id,
                },
                ..Default::default()
            };
            if DisplayConfigGetDeviceInfo(&mut white.header) == 0 && white.SDRWhiteLevel > 0 {
                return Some(white.SDRWhiteLevel);
            }
        }
    }
    None
}

pub enum WindowEvent {
    CloseDialog,
    Output,
    HostFocus,
}

pub fn host_has_focus(window: isize) -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
    window != 0 && unsafe { GetFocus() == HWND(window as _) }
}

struct Watch {
    modal: std::rc::Rc<std::cell::Cell<bool>>,
    monitor: std::cell::Cell<HMONITOR>,
    notify: Box<dyn Fn(WindowEvent)>,
}

/// Install once from Reactor's window callback. The HWND owns the
/// subscription until WM_NCDESTROY on this same thread.
pub fn observe(
    window: isize,
    modal: std::rc::Rc<std::cell::Cell<bool>>,
    notify: impl Fn(WindowEvent) + 'static,
) {
    let hwnd = HWND(window as _);
    unsafe {
        let state = Box::into_raw(Box::new(Watch {
            modal,
            monitor: MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST).into(),
            notify: Box::new(notify),
        }));
        if !SetWindowSubclass(hwnd, Some(watch_proc), state as usize, state as usize).as_bool() {
            drop(Box::from_raw(state));
        }
    }
}

unsafe extern "system" fn watch_proc(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    id: usize,
    data: usize,
) -> LRESULT {
    unsafe {
        let ptr = data as *mut Watch;
        if msg == WM_NCDESTROY {
            let _ = RemoveWindowSubclass(hwnd, Some(watch_proc), id);
            drop(Box::from_raw(ptr));
        } else {
            let watch = &*ptr;
            // A WinUI ContentDialog must be hidden before its XamlRoot is destroyed.
            if msg == WM_CLOSE && watch.modal.get() {
                (watch.notify)(WindowEvent::CloseDialog);
                return LRESULT(0);
            }
            if msg == WM_SETFOCUS {
                (watch.notify)(WindowEvent::HostFocus);
            }
            let refresh = match msg {
                WM_MOVE => {
                    let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                    watch.monitor.replace(monitor) != monitor
                }
                WM_DISPLAYCHANGE | WM_SETTINGCHANGE | WM_EXITSIZEMOVE | WM_DPICHANGED => true,
                _ => false,
            };
            if refresh {
                (watch.notify)(WindowEvent::Output);
            }
        }
        DefSubclassProc(hwnd, msg, w, l)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn normalize_luminance_and_reject_missing_limits() {
        let display = Display::hdr(2500, 800., 200.);
        assert_eq!(
            (
                display.white,
                display.peak,
                display.sustained,
                display.stops()
            ),
            (2.5, 10., 2.5, 2.)
        );
        assert_eq!(Display::hdr(0, 40., f32::NAN).stops(), 0.);
        assert_eq!(Display::hdr(0, 40., f32::NAN).sustained, 0.);
        assert_eq!(Display::default().default_target(), 1000.);
    }
}
