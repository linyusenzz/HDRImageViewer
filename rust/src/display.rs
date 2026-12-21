//! Per-window Windows HDR output information. Query DXGI on a worker and
//! only repeat when the owning monitor or the display configuration changes.
pub mod advanced;
mod edid;

use std::{
    rc::Rc,
    sync::atomic::{AtomicU8, Ordering},
};
use windows::{
    Win32::{
        Devices::Display::*,
        Foundation::{ERROR_INSUFFICIENT_BUFFER, HWND, LPARAM, LRESULT, WPARAM},
        Graphics::{
            Dxgi::{Common::DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020, *},
            Gdi::{HMONITOR, MONITOR_DEFAULTTONEAREST, MonitorFromWindow},
        },
        UI::{
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::IsWindowEnabled,
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    },
    core::Interface,
};

static LAST_HDR_AVAILABLE: AtomicU8 = AtomicU8::new(0);

/// Returns whether the last queried display supports HDR (even if inactive).
pub fn hdr_available() -> Option<bool> {
    match LAST_HDR_AVAILABLE.load(Ordering::Relaxed) {
        1 => Some(false),
        2 => Some(true),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Display {
    pub hdr: bool,
    pub edid_peak: bool,
    // Linear scRGB units throughout, including the system SDR white.
    pub white: f32,
    pub peak: f32,
    pub sustained: f32,
}

impl Default for Display {
    fn default() -> Self {
        Self {
            hdr: false,
            edid_peak: false,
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
            edid_peak: false,
            white,
            peak: if peak_nits > white * 80. {
                scene(peak_nits)
            } else {
                0.
            },
            sustained: scene(sustained_nits),
        }
    }

    // Match HomePage.ShouldUseEdidPeakFallback. Read the descriptor lazily
    // on the display worker, never on the UI or decoding hot path.
    fn resolve(
        white: u32,
        peak: f32,
        full: f32,
        lookup: impl FnOnce() -> Option<edid::Limits>,
    ) -> Self {
        let reported = Self::hdr(white, peak, full);
        let looks_like_full =
            full.is_finite() && full > 0. && (peak - full).abs() <= (peak * 0.02).max(1.);
        if reported.peak > 0. && !looks_like_full {
            return reported;
        }
        if let Some(limits) = lookup()
            && limits.peak > reported.white * 80.
            && (reported.peak == 0. || limits.peak > peak * 1.25)
        {
            return Self {
                edid_peak: true,
                ..Self::hdr(white, limits.peak, limits.sustained.unwrap_or(full))
            };
        }
        reported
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

    pub fn query(window: isize, info: Option<advanced::Reading>) -> Option<Self> {
        // Like HomePage.CreateDisplayConfiguration, use the window's active
        // color kind even when DXGI disagrees during a display transition.
        let output = if info.is_none_or(|v| v.hdr) {
            Self::output(window)
        } else {
            None
        };
        let result = Self::from_sources(info, output.as_ref());
        if let Some(available) = Self::resolve_hdr_available(info, result) {
            LAST_HDR_AVAILABLE.store(if available { 2 } else { 1 }, Ordering::Relaxed);
        }
        result
    }

    fn resolve_hdr_available(
        info: Option<advanced::Reading>,
        resolved: Option<Self>,
    ) -> Option<bool> {
        if let Some(info) = info {
            Some(info.hdr || info.hdr_available)
        } else {
            resolved.map(|d| d.hdr)
        }
    }

    fn from_sources(
        info: Option<advanced::Reading>,
        output: Option<&DXGI_OUTPUT_DESC1>,
    ) -> Option<Self> {
        if let Some(info) = info {
            if !info.hdr {
                return Some(Self::default());
            }
            let (peak, full) = match output {
                Some(d) if d.MaxLuminance.is_finite() && d.MaxLuminance > 0. => {
                    (d.MaxLuminance, d.MaxFullFrameLuminance)
                }
                _ => (info.peak_nits, info.sustained_nits),
            };
            // DISPLAYCONFIG_SDR_WHITE_LEVEL uses 1000 units per 80 nits.
            let white = if info.white_nits.is_finite() {
                (info.white_nits * 12.5).round() as u32
            } else {
                1000
            };
            return Some(Self::resolve(white, peak, full, || {
                let (_, target) = active_target(&output?.DeviceName)?;
                edid::read(target?)
            }));
        }
        let desc = output?;
        if desc.ColorSpace != DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020 {
            return Some(Self::default());
        }
        let (white, target) = active_target(&desc.DeviceName).unwrap_or((1000, None));
        Some(Self::resolve(
            white,
            desc.MaxLuminance,
            desc.MaxFullFrameLuminance,
            || target.and_then(edid::read),
        ))
    }

    fn output(window: isize) -> Option<DXGI_OUTPUT_DESC1> {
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
                    if desc.AttachedToDesktop.as_bool() && desc.Monitor == monitor {
                        return Some(desc);
                    }
                }
            }
        }
        None
    }
}

fn active_paths() -> Option<Vec<DISPLAYCONFIG_PATH_INFO>> {
    let flags = QDC_ONLY_ACTIVE_PATHS;
    // Hot-plugging can invalidate both buffer sizes between calls. Bound
    // retries so continuous topology changes cannot block a display worker.
    for _ in 0..3 {
        let (mut n, mut m) = (0, 0);
        unsafe { GetDisplayConfigBufferSizes(flags, &mut n, &mut m) }
            .ok()
            .ok()?;
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); n as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); m as usize];
        let status = unsafe {
            QueryDisplayConfig(
                flags,
                &mut n,
                paths.as_mut_ptr(),
                &mut m,
                modes.as_mut_ptr(),
                None,
            )
        };
        if status == ERROR_INSUFFICIENT_BUFFER {
            continue;
        }
        status.ok().ok()?;
        paths.truncate(n as usize);
        return Some(paths);
    }
    None
}

fn active_target(device: &[u16; 32]) -> Option<(u32, Option<DISPLAYCONFIG_PATH_TARGET_INFO>)> {
    unsafe {
        let name = |v: &[u16; 32]| v.iter().position(|c| *c == 0).unwrap_or(32);
        let mut matched = None;
        for path in active_paths()? {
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
            // Mirrored targets have the same GDI name. Keep the reported
            // white level and avoid picking one panel's metadata arbitrarily.
            if let Some((white, _)) = matched {
                return Some((white, None));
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
            let level =
                if DisplayConfigGetDeviceInfo(&mut white.header) == 0 && white.SDRWhiteLevel > 0 {
                    white.SDRWhiteLevel
                } else {
                    1000
                };
            matched = Some((level, Some(path.targetInfo)));
        }
        matched
    }
}

pub enum WindowEvent {
    OpenFiles(Vec<std::path::PathBuf>),
    CloseDialog,
    Output,
    Settings,
    HostFocus,
}

pub fn primary_pressed() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
    unsafe {
        let key = if GetSystemMetrics(SM_SWAPBUTTON) == 0 {
            VK_LBUTTON
        } else {
            VK_RBUTTON
        };
        GetAsyncKeyState(i32::from(key.0)) < 0
    }
}

pub fn host_has_focus(window: isize) -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
    window != 0 && unsafe { GetFocus() == HWND(window as _) }
}

struct Watch {
    modal: Rc<std::cell::Cell<bool>>,
    monitor: std::cell::Cell<HMONITOR>,
    notify: Box<dyn Fn(WindowEvent)>,
}

/// Install once from Reactor's window callback. The HWND owns the
/// subscription until WM_NCDESTROY on this same thread.
pub fn observe(
    window: isize,
    startup: crate::activation::Startup,
    modal: Rc<std::cell::Cell<bool>>,
    notify: impl Fn(WindowEvent) + 'static,
) {
    let hwnd = HWND(window as _);
    unsafe {
        let state = Rc::into_raw(Rc::new(Watch {
            modal,
            monitor: MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST).into(),
            notify: Box::new(notify),
        }));
        let subscribed =
            SetWindowSubclass(hwnd, Some(watch_proc), state as usize, state as usize).as_bool();
        if !subscribed {
            drop(Rc::from_raw(state));
        }
        startup.ready(hwnd, subscribed);
    }
}

// MainWindow.xaml.cs applies a minimum to the outer window in DIPs.
// Reactor's client minimum includes an extra frame and only covers resizing
// through the presenter. Also handle moves made by window managers.
fn minimum_window(dpi: u32) -> (i32, i32) {
    let pixels = |dips: u32| (dips * dpi.max(96)).div_ceil(96) as i32;
    (pixels(420), pixels(320))
}

// Reactor reports client DIPs. The release's minimum applies to the whole
// HWND, including its DPI-dependent resize frame.
pub fn at_minimum_width(window: isize) -> bool {
    let hwnd = HWND(window as _);
    let mut bounds = windows::Win32::Foundation::RECT::default();
    unsafe {
        window != 0
            && GetWindowRect(hwnd, &mut bounds).is_ok()
            && bounds.right - bounds.left <= minimum_window(GetDpiForWindow(hwnd)).0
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
        let ptr = data as *const Watch;
        if msg == WM_NCDESTROY {
            let _ = RemoveWindowSubclass(hwnd, Some(watch_proc), id);
            crate::activation::unpublish(hwnd);
            drop(Rc::from_raw(ptr));
        } else {
            // The HWND owns one strong reference until WM_NCDESTROY.
            // A synchronous notification can destroy it before we return.
            Rc::increment_strong_count(ptr);
            let watch = Rc::from_raw(ptr);
            if msg == WM_COPYDATA {
                // A native file picker runs its own message loop with its
                // owner disabled. Leave that operation and its source alone.
                if !watch.modal.get()
                    && IsWindowEnabled(hwnd).as_bool()
                    && let Some(paths) = crate::activation::receive(l)
                {
                    (watch.notify)(WindowEvent::OpenFiles(paths));
                    return LRESULT(1);
                }
                return LRESULT(0);
            }
            // The viewer removes WS_THICKFRAME while in borderless full screen.
            if matches!(msg, WM_GETMINMAXINFO | WM_WINDOWPOSCHANGING)
                && l.0 != 0
                && GetWindowLongPtrW(hwnd, GWL_STYLE) & WS_THICKFRAME.0 as isize != 0
            {
                let (width, height) = minimum_window(GetDpiForWindow(hwnd));
                if msg == WM_GETMINMAXINFO {
                    let result = DefSubclassProc(hwnd, msg, w, l);
                    let min = &mut (*(l.0 as *mut MINMAXINFO)).ptMinTrackSize;
                    min.x = min.x.max(width);
                    min.y = min.y.max(height);
                    return result;
                }
                let pos = &mut *(l.0 as *mut WINDOWPOS);
                if !pos.flags.contains(SWP_NOSIZE) && !IsIconic(hwnd).as_bool() {
                    pos.cx = pos.cx.max(width);
                    pos.cy = pos.cy.max(height);
                }
            }
            // A WinUI ContentDialog must be hidden before its XamlRoot is destroyed.
            if msg == WM_CLOSE && watch.modal.get() {
                (watch.notify)(WindowEvent::CloseDialog);
                return LRESULT(0);
            }
            if msg == WM_SETFOCUS {
                (watch.notify)(WindowEvent::HostFocus);
            }
            let refresh = match msg {
                WM_MOVE | WM_EXITSIZEMOVE => {
                    let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                    watch.monitor.replace(monitor) != monitor
                }
                WM_DISPLAYCHANGE => {
                    edid::invalidate();
                    watch
                        .monitor
                        .set(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST));
                    true
                }
                WM_SETTINGCHANGE | WM_DPICHANGED => true,
                _ => false,
            };
            if refresh {
                (watch.notify)(if msg == WM_SETTINGCHANGE {
                    WindowEvent::Settings
                } else {
                    WindowEvent::Output
                });
            }
        }
        DefSubclassProc(hwnd, msg, w, l)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_color_state_precedes_dxgi_and_keeps_windows_white() {
        let mut reading = advanced::Reading {
            hdr: true,
            hdr_available: true,
            white_nits: 240.,
            peak_nits: 720.,
            sustained_nits: 340.,
        };
        let mut output = DXGI_OUTPUT_DESC1 {
            MaxLuminance: 960.,
            MaxFullFrameLuminance: 400.,
            ..Default::default()
        };
        assert_eq!(
            Display::from_sources(Some(reading), Some(&output)),
            Some(Display::hdr(3000, 960., 400.))
        );
        // A slider adjustment on the same display changes available headroom.
        reading.white_nits = 120.;
        let adjusted = Display::from_sources(Some(reading), Some(&output)).unwrap();
        assert_eq!(adjusted.stops(), 3.);
        output.MaxLuminance = 0.;
        for desc in [Some(&output), None] {
            assert_eq!(
                Display::from_sources(Some(reading), desc),
                Some(Display::hdr(1500, 720., 340.))
            );
        }
        reading.hdr = false;
        output.ColorSpace = DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020;
        assert_eq!(
            Display::from_sources(Some(reading), Some(&output)),
            Some(Display::default())
        );
        assert_eq!(Display::from_sources(None, None), None);
        assert_eq!(
            Display::from_sources(None, Some(&DXGI_OUTPUT_DESC1::default())),
            Some(Display::default())
        );
    }

    #[test]
    fn window_limits_scale_with_the_current_display() {
        assert_eq!(minimum_window(96), (420, 320));
        assert_eq!(minimum_window(120), (525, 400));
        assert_eq!(minimum_window(144), (630, 480));
        assert_eq!(minimum_window(157), (687, 524));
    }

    #[test]
    #[ignore = "requires a non-mirrored physical primary monitor with EDID"]
    fn primary_monitor_descriptor() {
        use windows::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFOEXW,
        };
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        unsafe {
            let monitor = MonitorFromWindow(HWND::default(), MONITOR_DEFAULTTOPRIMARY);
            assert!(GetMonitorInfoW(monitor, &mut info.monitorInfo).as_bool());
        }
        let (white, target) = active_target(&info.szDevice).unwrap();
        let target = target.unwrap();
        let path = edid::monitor_path(target).expect("monitor interface returned no path");
        let bytes = edid::descriptor(&path).expect("monitor interface returned no descriptor");
        assert!(bytes.len() >= 128 && bytes.len().is_multiple_of(128));
        eprintln!(
            "EDID bytes={}, white level={}, HDR limits={:?}",
            bytes.len(),
            white,
            edid::read(target)
        );
    }
    #[test]
    fn edid_substitution_uses_release_thresholds() {
        let hdr = || {
            Some(edid::Limits {
                peak: 1000.,
                sustained: Some(240.),
            })
        };
        assert!(!Display::resolve(2500, 800., 200., || panic!("reliable peak")).edid_peak);
        assert!(!Display::resolve(2500, 800., 800., hdr).edid_peak);
        assert!(!Display::resolve(2500, 400., 391., || panic!("more than 2% apart")).edid_peak);
        for (peak, full) in [(400., 392.), (0., 0.), (200., 0.), (f32::NAN, 0.)] {
            let resolved = Display::resolve(2500, peak, full, hdr);
            assert!(resolved.edid_peak);
            assert_eq!((resolved.peak, resolved.sustained), (12.5, 3.));
        }
        let no_average = || {
            Some(edid::Limits {
                peak: 800.,
                sustained: None,
            })
        };
        assert_eq!(Display::resolve(2500, 0., 240., no_average).sustained, 3.);
        assert_eq!(
            Display::resolve(2500, 0., 240., || None),
            Display::hdr(2500, 0., 240.)
        );
        // Windows reports 1000 units per 80 nits. At 10,000 units
        // an 800 nit EDID peak equals SDR white, while 1,000 exceeds it.
        assert!(!Display::resolve(10000, 0., 0., no_average).edid_peak);
        assert!(Display::resolve(10000, 0., 0., hdr).edid_peak);
    }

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

    #[test]
    fn hdr_availability_tracks_inactive_capable_displays() {
        let capable_sdr = advanced::Reading {
            hdr: false,
            hdr_available: true,
            white_nits: 80.,
            peak_nits: 0.,
            sustained_nits: 0.,
        };
        let resolved = Display::from_sources(Some(capable_sdr), None);
        assert_eq!(resolved, Some(Display::default()));
        assert_eq!(
            Display::resolve_hdr_available(Some(capable_sdr), resolved),
            Some(true)
        );
        let sdr_only = advanced::Reading {
            hdr_available: false,
            ..capable_sdr
        };
        assert_eq!(
            Display::resolve_hdr_available(Some(sdr_only), resolved),
            Some(false)
        );
        assert_eq!(
            Display::resolve_hdr_available(None, Some(Display::hdr(1000, 1000., 400.))),
            Some(true)
        );
        assert_eq!(
            Display::resolve_hdr_available(None, Some(Display::default())),
            Some(false)
        );
        assert_eq!(Display::resolve_hdr_available(None, None), None);
    }
}
