//! AppWindow.SetPresenter for Reactor's existing WinUI window. The system
//! presenter owns the non-client frame, taskbar behavior and window restore.
//! Interface IDs and slots from Microsoft.UI.winmd (InteractiveExperiences 2.1.9).
use std::ffi::c_void;
use windows::core::{HRESULT, IInspectable_Vtbl, Interface, Result, RuntimeName, factory, imp};

type Ptr = *mut c_void;

imp::define_winrt_interface!(Statics, StaticsVtbl, 0x3c315c24_d540_5d72_b518_b226b83627cb);
#[repr(C)]
pub struct StaticsVtbl {
    base: IInspectable_Vtbl,
    create_overloads: [usize; 3],
    get_from_window_id: unsafe extern "system" fn(Ptr, u64, *mut Ptr) -> HRESULT,
}

imp::define_winrt_interface!(
    AppWindow,
    AppWindowVtbl,
    0xcfa788b3_643b_5c5e_ad4e_321d48a82acd
);
impl RuntimeName for AppWindow {
    const NAME: &'static str = "Microsoft.UI.Windowing.AppWindow";
}
#[repr(C)]
pub struct AppWindowVtbl {
    base: IInspectable_Vtbl,
    before_set_presenter_by_kind: [usize; 20],
    set_presenter_by_kind: unsafe extern "system" fn(Ptr, i32) -> HRESULT,
}

pub(super) fn set_fullscreen(window: isize, fullscreen: bool) -> Result<()> {
    const DEFAULT: i32 = 0;
    const FULL_SCREEN: i32 = 2;
    let statics = factory::<AppWindow, Statics>()?;
    let kind = if fullscreen { FULL_SCREEN } else { DEFAULT };
    // SAFETY: On Reactor's UI thread, WindowId is the HWND as a single u64.
    // GetFromWindowId returns the default IAppWindow interface, owned here.
    unsafe {
        let mut raw = std::ptr::null_mut();
        (statics.vtable().get_from_window_id)(statics.as_raw(), window as usize as u64, &mut raw)
            .ok()?;
        let app: AppWindow = imp::from_abi(raw)?;
        (app.vtable().set_presenter_by_kind)(app.as_raw(), kind).ok()
    }
}
