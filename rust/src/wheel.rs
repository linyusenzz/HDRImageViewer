//! Minimal Windows App SDK projections for the wheel event that isn't
//! exposed by Reactor's PointerEventInfo. Interface IDs and vtable order
//! from Microsoft.UI.winmd (InteractiveExperiences 2.1.9).
use std::ffi::c_void;
use windows::{
    Foundation::TypedEventHandler,
    System::VirtualKeyModifiers,
    core::{HRESULT, IInspectable_Vtbl, Interface, Result, RuntimeName, RuntimeType, imp},
};

type Ptr = *mut c_void;
type Get<T> = unsafe extern "system" fn(Ptr, *mut T) -> HRESULT;
type GetForIsland = unsafe extern "system" fn(Ptr, Ptr, *mut Ptr) -> HRESULT;
macro_rules! class {
    ($name:ident,$table:ident,$id:literal,$class:literal) => {
        imp::define_interface!($name, $table, $id, inspectable);
        impl RuntimeName for $name {
            const NAME: &'static str = $class;
        }
        impl RuntimeType for $name {
            const SIGNATURE: imp::ConstBuffer = {
                imp::define_winrt_interface!(DefaultInterface, $table, $id);
                imp::ConstBuffer::for_class::<Self, DefaultInterface>()
            };
        }
    };
}

class!(
    Island,
    IInspectable_Vtbl,
    0x5b2504ba_361c_50aa_bd6e_4122c6d93889,
    "Microsoft.UI.Content.ContentIsland"
);
class!(
    Source,
    SourceVtbl,
    0x6a6c2764_c3f4_5be5_8447_c9a98766c240,
    "Microsoft.UI.Input.InputPointerSource"
);
class!(
    Args,
    ArgsVtbl,
    0x865b188c_2ed5_5df8_829f_ac0701d5c51a,
    "Microsoft.UI.Input.PointerEventArgs"
);
imp::define_winrt_interface!(
    IslandFactory,
    IslandFactoryVtbl,
    0x7b9eb7cc_8c43_5e0a_ab23_ab48628fd223
);
imp::define_winrt_interface!(
    SourceFactory,
    SourceFactoryVtbl,
    0xe8a19fd1_a914_533f_9b0f_6bf0065e6781
);
imp::define_winrt_interface!(Point, PointVtbl, 0x0d430ee6_252c_59a4_b2a2_d44264dc6a40);
imp::define_winrt_interface!(
    Properties,
    PropertiesVtbl,
    0xd760ed77_4b10_57a5_b3cc_d9bf3413e996
);

#[repr(C)]
pub struct IslandFactoryVtbl {
    base: IInspectable_Vtbl,
    create_and_find_for_compositor: [usize; 2],
    find_current: unsafe extern "system" fn(Ptr, *mut u32, *mut Ptr) -> HRESULT,
}
#[repr(C)]
pub struct SourceFactoryVtbl {
    base: IInspectable_Vtbl,
    get_for_island: GetForIsland,
}
#[repr(C)]
pub struct SourceVtbl {
    base: IInspectable_Vtbl,
    before_wheel: [usize; 21],
    add: unsafe extern "system" fn(Ptr, Ptr, *mut i64) -> HRESULT,
    remove: unsafe extern "system" fn(Ptr, i64) -> HRESULT,
}
#[repr(C)]
pub struct ArgsVtbl {
    base: IInspectable_Vtbl,
    current_point: Get<Ptr>,
    handled: [usize; 2],
    modifiers: Get<VirtualKeyModifiers>,
}
#[repr(C)]
pub struct PointVtbl {
    base: IInspectable_Vtbl,
    frame_id: usize,
    is_in_contact: usize,
    device_type: Get<i32>,
    pointer_id: usize,
    position: Get<windows::Foundation::Point>,
    properties: Get<Ptr>,
}
#[repr(C)]
pub struct PropertiesVtbl {
    base: IInspectable_Vtbl,
    before_horizontal: [usize; 4],
    horizontal: Get<bool>,
    before_right: [usize; 5],
    right_pressed: Get<bool>,
    before_delta: [usize; 2],
    delta: Get<i32>,
}

/// Wheel/touchpad gesture event delivered by `InputPointerSource::PointerWheelChanged`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WheelEvent {
    pub delta: i32,
    pub horizontal: bool,
    pub ctrl: bool,
    pub right_pressed: bool,
    pub touchpad: bool,
    pub position: windows::Foundation::Point,
}

impl WheelEvent {
    pub fn right_zoom(self) -> bool {
        self.right_pressed && self.delta != 0 && !self.horizontal && !self.touchpad
    }
}

const POINTER_DEVICE_MOUSE: i32 = 2;
const POINTER_DEVICE_TOUCHPAD: i32 = 3;

pub struct Subscription(Source, i64);
impl Drop for Subscription {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.0.vtable().remove)(self.0.as_raw(), self.1);
        }
    }
}

fn read(args: &Args) -> Result<WheelEvent> {
    unsafe {
        let mut raw = std::ptr::null_mut();
        (args.vtable().current_point)(args.as_raw(), &mut raw).ok()?;
        let point: Point = imp::from_abi(raw)?;
        let mut device_type = 0i32;
        (point.vtable().device_type)(point.as_raw(), &mut device_type).ok()?;
        let mut raw = std::ptr::null_mut();
        let mut position = windows::Foundation::Point::default();
        (point.vtable().position)(point.as_raw(), &mut position).ok()?;
        (point.vtable().properties)(point.as_raw(), &mut raw).ok()?;
        let props: Properties = imp::from_abi(raw)?;
        let mut horizontal = false;
        (props.vtable().horizontal)(props.as_raw(), &mut horizontal).ok()?;
        // Use this wheel packet, not the button state after dispatch to Reactor.
        let mut right_pressed = false;
        (props.vtable().right_pressed)(props.as_raw(), &mut right_pressed).ok()?;
        let mut delta = 0;
        let mut modifiers = VirtualKeyModifiers::None;
        (props.vtable().delta)(props.as_raw(), &mut delta).ok()?;
        (args.vtable().modifiers)(args.as_raw(), &mut modifiers).ok()?;
        let source_device = (device_type == POINTER_DEVICE_MOUSE)
            .then(current_input_device_type)
            .flatten();
        Ok(WheelEvent {
            delta,
            horizontal,
            ctrl: modifiers.contains(VirtualKeyModifiers::Control),
            right_pressed: device_type == POINTER_DEVICE_MOUSE && right_pressed,
            touchpad: is_touchpad_wheel(device_type, source_device),
            position,
        })
    }
}

fn current_input_device_type() -> Option<windows::Win32::UI::Input::INPUT_MESSAGE_DEVICE_TYPE> {
    use windows::Win32::UI::Input::{GetCurrentInputMessageSource, INPUT_MESSAGE_SOURCE};
    let mut source = INPUT_MESSAGE_SOURCE::default();
    unsafe { GetCurrentInputMessageSource(&mut source).ok()? };
    Some(source.deviceType)
}

/// Precision touchpads report `PointerDeviceType::Touchpad` (3) on WinAppSDK 2.x;
/// on older drivers that synthesize mouse wheel messages (`PointerDeviceType::Mouse`),
/// check Win32 `GetCurrentInputMessageSource` (`IMDT_TOUCHPAD`) directly rather than
/// guessing from sub-120 wheel deltas (which falsely classifies high-resolution mice).
pub(crate) fn is_touchpad_wheel(
    device_type: i32,
    source_device: Option<windows::Win32::UI::Input::INPUT_MESSAGE_DEVICE_TYPE>,
) -> bool {
    device_type == POINTER_DEVICE_TOUCHPAD
        || (device_type == POINTER_DEVICE_MOUSE
            && source_device == Some(windows::Win32::UI::Input::IMDT_TOUCHPAD))
}

pub fn subscribe(notify: impl Fn(WheelEvent) + Send + Sync + 'static) -> Result<Subscription> {
    let islands = windows::core::factory::<Island, IslandFactory>()?;
    let sources = windows::core::factory::<Source, SourceFactory>()?;
    // This viewer has one XAML island on its UI thread at startup.
    // FindAllForCurrentThread returns a WinRT array (length plus a
    // CoTaskMem-allocated buffer). Array releases each island and the buffer.
    unsafe {
        let mut raw = std::ptr::null_mut();
        let mut count = 0;
        (islands.vtable().find_current)(islands.as_raw(), &mut count, &mut raw).ok()?;
        if raw.is_null() {
            return Err(windows::Win32::Foundation::E_POINTER.into());
        }
        let list = windows::core::Array::<Island>::from_raw_parts(raw.cast(), count);
        let island = list
            .as_slice()
            .iter()
            .flatten()
            .next()
            .ok_or(windows::Win32::Foundation::E_POINTER)?;
        let mut raw = std::ptr::null_mut();
        (sources.vtable().get_for_island)(sources.as_raw(), island.as_raw(), &mut raw).ok()?;
        let source: Source = imp::from_abi(raw)?;
        let handler = TypedEventHandler::<Source, Args>::new(move |_, args| {
            if let Some(args) = args.as_ref()
                && let Ok(event) = read(args)
            {
                notify(event);
            }
            Ok(())
        });
        let mut token = 0;
        (source.vtable().add)(source.as_raw(), handler.as_raw(), &mut token).ok()?;
        Ok(Subscription(source, token))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::Input::{IMDT_MOUSE, IMDT_TOUCHPAD, IMDT_UNAVAILABLE};

    #[test]
    fn distinguishes_precision_touchpad_from_physical_mouse_wheel() {
        // Genuine precision touchpad reported directly by WinUI PointerDeviceType::Touchpad.
        assert!(is_touchpad_wheel(POINTER_DEVICE_TOUCHPAD, None));
        assert!(is_touchpad_wheel(POINTER_DEVICE_TOUCHPAD, Some(IMDT_MOUSE)));
        assert!(is_touchpad_wheel(
            POINTER_DEVICE_TOUCHPAD,
            Some(IMDT_TOUCHPAD)
        ));

        // Legacy precision touchpad driver synthesizing PointerDeviceType::Mouse with IMDT_TOUCHPAD.
        assert!(is_touchpad_wheel(POINTER_DEVICE_MOUSE, Some(IMDT_TOUCHPAD)));

        // Physical and high-resolution/free-spinning mice (even with sub-120 deltas, Ctrl, or tilt)
        // must never be misclassified as precision touchpads.
        assert!(!is_touchpad_wheel(POINTER_DEVICE_MOUSE, None));
        assert!(!is_touchpad_wheel(POINTER_DEVICE_MOUSE, Some(IMDT_MOUSE)));
        assert!(!is_touchpad_wheel(
            POINTER_DEVICE_MOUSE,
            Some(IMDT_UNAVAILABLE)
        ));

        // Other pointer device types (Touch = 0, Pen = 1) are not touchpads.
        assert!(!is_touchpad_wheel(0, Some(IMDT_TOUCHPAD)));
        assert!(!is_touchpad_wheel(1, Some(IMDT_TOUCHPAD)));

        // End-to-end check: high-res mouse delta (30) with Ctrl or horizontal tilt stays mouse.
        let high_res_ctrl = WheelEvent {
            delta: 30,
            horizontal: false,
            ctrl: true,
            right_pressed: false,
            touchpad: is_touchpad_wheel(POINTER_DEVICE_MOUSE, Some(IMDT_MOUSE)),
            position: windows::Foundation::Point::default(),
        };
        assert!(!high_res_ctrl.touchpad);

        let high_res_horiz = WheelEvent {
            delta: -40,
            horizontal: true,
            ctrl: false,
            right_pressed: false,
            touchpad: is_touchpad_wheel(POINTER_DEVICE_MOUSE, None),
            position: windows::Foundation::Point::default(),
        };
        assert!(!high_res_horiz.touchpad);
    }
}
