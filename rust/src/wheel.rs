//! Minimal Windows App SDK projections for the wheel event that isn't
//! exposed by Reactor's PointerEventInfo. Interface IDs and vtable order
//! from Microsoft.UI.winmd (InteractiveExperiences 2.1.9).
use std::ffi::c_void;
use windows::{
    Foundation::TypedEventHandler,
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
    modifiers: Get<u32>,
}
#[repr(C)]
pub struct PointVtbl {
    base: IInspectable_Vtbl,
    before_position: [usize; 4],
    position: Get<windows::Foundation::Point>,
    properties: Get<Ptr>,
}
#[repr(C)]
pub struct PropertiesVtbl {
    base: IInspectable_Vtbl,
    before_horizontal: [usize; 4],
    horizontal: Get<bool>,
    before_delta: [usize; 8],
    delta: Get<i32>,
}

pub struct Subscription(Source, i64);
impl Drop for Subscription {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.0.vtable().remove)(self.0.as_raw(), self.1);
        }
    }
}

fn read(args: &Args) -> Result<Option<(i32, bool, windows::Foundation::Point)>> {
    unsafe {
        let mut raw = std::ptr::null_mut();
        (args.vtable().current_point)(args.as_raw(), &mut raw).ok()?;
        let point: Point = imp::from_abi(raw)?;
        let mut raw = std::ptr::null_mut();
        let mut position = windows::Foundation::Point::default();
        (point.vtable().position)(point.as_raw(), &mut position).ok()?;
        (point.vtable().properties)(point.as_raw(), &mut raw).ok()?;
        let props: Properties = imp::from_abi(raw)?;
        let mut horizontal = false;
        (props.vtable().horizontal)(props.as_raw(), &mut horizontal).ok()?;
        if horizontal {
            return Ok(None);
        }
        let (mut delta, mut modifiers) = (0, 0);
        (props.vtable().delta)(props.as_raw(), &mut delta).ok()?;
        (args.vtable().modifiers)(args.as_raw(), &mut modifiers).ok()?;
        Ok(Some((delta, modifiers & 2 != 0, position)))
    }
}

pub fn subscribe(
    notify: impl Fn(i32, bool, windows::Foundation::Point) + Send + Sync + 'static,
) -> Result<Subscription> {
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
                && let Ok(Some((delta, ctrl, position))) = read(args)
            {
                notify(delta, ctrl, position);
            }
            Ok(())
        });
        let mut token = 0;
        (source.vtable().add)(source.as_raw(), handler.as_raw(), &mut token).ok()?;
        Ok(Subscription(source, token))
    }
}
