//! Per-window Windows App SDK display information. The interfaces, slots and
//! DisplayAdvancedColorKind values come from Microsoft.Graphics.winmd in
//! Microsoft.WindowsAppSDK.InteractiveExperiences 2.1.9.
use std::ffi::c_void;
use windows::{
    Foundation::TypedEventHandler,
    core::{
        EventRevoker, HRESULT, IInspectable, IInspectable_Vtbl, Interface, Result, RuntimeName,
        RuntimeType, factory, imp,
    },
};

type Ptr = *mut c_void;
type Get<T> = unsafe extern "system" fn(Ptr, *mut T) -> HRESULT;

imp::define_winrt_interface!(Statics, StaticsVtbl, 0x2de85048_37fa_56c0_ac30_47e2044d7ea8);
#[repr(C)]
pub struct StaticsVtbl {
    base: IInspectable_Vtbl,
    create_for_window: unsafe extern "system" fn(Ptr, u64, *mut Ptr) -> HRESULT,
}

imp::define_interface!(
    Information,
    InformationVtbl,
    0xf0d58d4f_84ce_5b27_b222_4f8f7dc0aaeb,
    inspectable
);
impl RuntimeName for Information {
    const NAME: &'static str = "Microsoft.Graphics.Display.DisplayInformation";
}
impl RuntimeType for Information {
    const SIGNATURE: imp::ConstBuffer = {
        imp::define_winrt_interface!(
            DefaultInterface,
            InformationVtbl,
            0xf0d58d4f_84ce_5b27_b222_4f8f7dc0aaeb
        );
        imp::ConstBuffer::for_class::<Self, DefaultInterface>()
    };
}
#[repr(C)]
pub struct InformationVtbl {
    base: IInspectable_Vtbl,
    queue_stereo_and_profile: [usize; 8],
    advanced: Get<Ptr>,
    add: unsafe extern "system" fn(Ptr, Ptr, *mut i64) -> HRESULT,
    remove: unsafe extern "system" fn(Ptr, i64) -> HRESULT,
}

imp::define_winrt_interface!(Color, ColorVtbl, 0xb44f0f47_7065_5175_ba3e_714489c85a3e);
#[repr(C)]
pub struct ColorVtbl {
    base: IInspectable_Vtbl,
    kind: Get<i32>,
    primaries_and_white_point: [usize; 4],
    peak: Get<f64>,
    minimum: Get<f64>,
    sustained: Get<f64>,
    white: Get<f64>,
    _hdr_metadata_supported: usize,
    available: unsafe extern "system" fn(Ptr, i32, *mut u8) -> HRESULT,
}

#[derive(Clone, Copy, Debug)]
pub struct Reading {
    pub hdr: bool,
    pub hdr_available: bool,
    pub white_nits: f32,
    pub peak_nits: f32,
    pub sustained_nits: f32,
}

// Owned by the viewer on the UI thread. Only the numeric snapshot leaves it.
pub struct Subscription {
    _changed: EventRevoker,
    source: Information,
}

impl Subscription {
    pub fn new(window: isize, changed: impl Fn() + Send + Sync + 'static) -> Result<Self> {
        let statics = factory::<Information, Statics>()?;
        let handler = TypedEventHandler::<Information, IInspectable>::new(move |_, _| {
            changed();
            Ok(())
        });
        // SAFETY: CreateForWindowId takes a Win32 WindowId (one u64). The
        // event accepts TypedEventHandler<DisplayInformation, Object>.
        unsafe {
            let mut raw = std::ptr::null_mut();
            (statics.vtable().create_for_window)(
                statics.as_raw(),
                window as usize as u64,
                &mut raw,
            )
            .ok()?;
            let source: Information = imp::from_abi(raw)?;
            let mut token = 0;
            (source.vtable().add)(source.as_raw(), handler.as_raw(), &mut token).ok()?;
            Ok(Self {
                _changed: EventRevoker::new(source.clone(), token, source.vtable().remove),
                source,
            })
        }
    }

    pub fn read(&self) -> Result<Reading> {
        // SAFETY: GetAdvancedColorInfo returns the default interface of
        // DisplayAdvancedColorInfo. All four readings belong to one snapshot.
        unsafe {
            let mut raw = std::ptr::null_mut();
            (self.source.vtable().advanced)(self.source.as_raw(), &mut raw).ok()?;
            let color: Color = imp::from_abi(raw)?;
            let mut kind = 0;
            (color.vtable().kind)(color.as_raw(), &mut kind).ok()?;
            let nits = |get: Get<f64>| -> Result<f32> {
                let mut value = 0.;
                get(color.as_raw(), &mut value).ok()?;
                Ok(value as f32)
            };
            let mut avail = 0u8;
            let hdr_available = kind == 2
                || ((color.vtable().available)(color.as_raw(), 2, &mut avail).is_ok()
                    && avail != 0);
            Ok(Reading {
                hdr: kind == 2,
                hdr_available,
                white_nits: nits(color.vtable().white)?,
                peak_nits: nits(color.vtable().peak)?,
                sustained_nits: nits(color.vtable().sustained)?,
            })
        }
    }
}

#[cfg(all(test, feature = "reference-tests"))]
#[test]
#[ignore = "opens a temporary WinUI window, run separately with one test thread"]
fn window_color_subscription() {
    use std::sync::{Arc, OnceLock};
    use windows_reactor::*;

    static OUTCOME: OnceLock<std::result::Result<(), String>> = OnceLock::new();

    fn check(window: isize) -> std::result::Result<(), String> {
        for _ in 0..2 {
            let held = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let weak = Arc::downgrade(&held);
            let sub = Subscription::new(window, move || {
                held.store(true, std::sync::atomic::Ordering::Relaxed);
            })
            .map_err(|e| format!("subscribe: {e}"))?;
            let snapshot = sub.read().map_err(|e| format!("read: {e}"))?;
            eprintln!("DisplayInformation: {snapshot:?}");
            let screen = super::Display::query(window, Some(snapshot))
                .ok_or("No display configuration from the window")?;
            let fallback = super::Display::query(window, None);
            eprintln!("Resolved: {screen:?}; DXGI only: {fallback:?}");
            if screen.hdr != snapshot.hdr
                || (screen.hdr
                    && snapshot.white_nits >= 80.
                    && snapshot.white_nits <= 1000.
                    && (screen.white * 80. - snapshot.white_nits).abs() > 0.041)
            {
                return Err("The display did not use the window's color kind and SDR white".into());
            }
            if weak.upgrade().is_none() || !snapshot.white_nits.is_finite() {
                return Err("Lost event handler or invalid SDR white".into());
            }
            // Retain the source during removal. Releasing the source itself
            // must not be what releases the handler.
            let source = sub.source.clone();
            drop(sub);
            if weak.upgrade().is_some() {
                return Err("Failed to revoke AdvancedColorInfoChanged".into());
            }
            drop(source);
        }
        Ok(())
    }

    struct Probe;
    impl Component for Probe {
        type Input = ();
        type Message = isize;
        fn create(_: &(), ctx: &ComponentContext<Self>) -> Self {
            _ = ctx.run_window(|window| window.as_raw() as isize);
            Self
        }
        fn update(&mut self, hwnd: isize, ctx: &ComponentContext<Self>) {
            _ = OUTCOME.set(check(hwnd));
            _ = ctx.close_window();
        }
        fn view(&self, _: &(), _: &mut ViewContext<Self>) -> View {
            TextBlock::new().text("DisplayInformation").into()
        }
    }
    App::run_component::<Probe>(()).unwrap();
    OUTCOME.get().unwrap().as_ref().unwrap();
}
