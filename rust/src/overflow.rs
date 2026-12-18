//! WinUI popup focus for the native CommandBar. Reactor 0.101 exposes
//! neither a CommandBar element reference nor its inherited IsOpen property.
//! Projections follow Microsoft.UI.Xaml.winmd (WinUI 2.3.9) and
//! Microsoft.UI.winmd (InteractiveExperiences 2.1.9).
use std::{
    ffi::c_void,
    sync::{Arc, OnceLock},
};
use windows::{
    Foundation::EventHandler,
    core::{
        AgileReference, EventRevoker, HRESULT, HSTRING, IInspectable_Vtbl, Interface, Result,
        RuntimeName, RuntimeType, factory, imp,
    },
};
use windows_collections::IObservableVector;

type Ptr = *mut c_void;
type Get<T> = unsafe extern "system" fn(Ptr, *mut T) -> HRESULT;

imp::define_winrt_interface!(Focus, FocusVtbl, 0xe73dce04_e23a_5fb3_96ab_7df04c51dff2);
impl RuntimeName for Focus {
    const NAME: &'static str = "Microsoft.UI.Xaml.Input.FocusManager";
}
#[repr(C)]
pub struct FocusVtbl {
    base: IInspectable_Vtbl,
    add: unsafe extern "system" fn(Ptr, Ptr, *mut i64) -> HRESULT,
    remove: unsafe extern "system" fn(Ptr, i64) -> HRESULT,
}

imp::define_interface!(
    Args,
    ArgsVtbl,
    0x50aca341_4519_59cf_83b1_c9c45cfdb816,
    inspectable
);
impl RuntimeName for Args {
    const NAME: &'static str = "Microsoft.UI.Xaml.Input.FocusManagerGotFocusEventArgs";
}
impl RuntimeType for Args {
    const SIGNATURE: imp::ConstBuffer = {
        imp::define_winrt_interface!(
            DefaultInterface,
            ArgsVtbl,
            0x50aca341_4519_59cf_83b1_c9c45cfdb816
        );
        imp::ConstBuffer::for_class::<Self, DefaultInterface>()
    };
}
#[repr(C)]
pub struct ArgsVtbl {
    base: IInspectable_Vtbl,
    focused: Get<Ptr>,
}

imp::define_winrt_interface!(Element, ElementVtbl, 0xc3c01020_320c_5cf6_9d24_d396bbfa4d8b);
#[repr(C)]
pub struct ElementVtbl {
    base: IInspectable_Vtbl,
    before_root: [usize; 103],
    root: Get<Ptr>,
    before_focus: [usize; 116],
    focus: unsafe extern "system" fn(Ptr, i32, *mut bool) -> HRESULT,
}

imp::define_winrt_interface!(Root, RootVtbl, 0x60cb215a_ad15_520a_8b01_4416824f0441);
imp::define_winrt_interface!(Root2, Root2Vtbl, 0xbdee0f42_71cb_50c5_829b_4614d98c5794);
imp::define_winrt_interface!(
    Environment,
    EnvironmentVtbl,
    0xc334236d_da88_566d_811d_74aef2eba978
);
#[repr(C)]
pub struct RootVtbl {
    base: IInspectable_Vtbl,
    content: Get<Ptr>,
}
#[repr(C)]
pub struct Root2Vtbl {
    base: IInspectable_Vtbl,
    environment: Get<Ptr>,
}
#[repr(C)]
pub struct EnvironmentVtbl {
    base: IInspectable_Vtbl,
    window_id: Get<u64>,
}

imp::define_winrt_interface!(
    Dependency,
    IInspectable_Vtbl,
    0xe7beaee7_160e_50f7_8789_d63463f979fa
);
imp::define_winrt_interface!(Tree, TreeVtbl, 0x5aece43c_7651_5bb5_855c_2198496e455e);
impl RuntimeName for Tree {
    const NAME: &'static str = "Microsoft.UI.Xaml.Media.VisualTreeHelper";
}
#[repr(C)]
pub struct TreeVtbl {
    base: IInspectable_Vtbl,
    find_elements: [usize; 4],
    child: unsafe extern "system" fn(Ptr, Ptr, i32, *mut Ptr) -> HRESULT,
    count: unsafe extern "system" fn(Ptr, Ptr, *mut i32) -> HRESULT,
}

imp::define_winrt_interface!(
    Automation,
    AutomationVtbl,
    0xb1e3e0f3_112f_5966_87dc_7862d4ad50e5
);
impl RuntimeName for Automation {
    const NAME: &'static str = "Microsoft.UI.Xaml.Automation.AutomationProperties";
}
#[repr(C)]
pub struct AutomationVtbl {
    base: IInspectable_Vtbl,
    before_id: [usize; 7],
    id: unsafe extern "system" fn(Ptr, Ptr, *mut HSTRING) -> HRESULT,
}

imp::define_winrt_interface!(Bar, BarVtbl, 0x3d8c2927_5ac5_51bb_8bec_13ff4c1bd6c8);
imp::define_winrt_interface!(
    Commands,
    CommandsVtbl,
    0xb7ca8ee3_a07a_5f69_8ab8_be4e3e4cf0c8
);
imp::define_winrt_interface!(
    Item,
    IInspectable_Vtbl,
    0xf8eb20b4_373e_5327_9942_66a1ea21f5f9
);
#[repr(C)]
pub struct BarVtbl {
    base: IInspectable_Vtbl,
    open: Get<bool>,
    set_open: unsafe extern "system" fn(Ptr, bool) -> HRESULT,
}
#[repr(C)]
pub struct CommandsVtbl {
    base: IInspectable_Vtbl,
    primary: Get<Ptr>,
    secondary: Get<Ptr>,
}

// SAFETY: the caller must pair each getter with its owning ABI interface
// and its exact return interface. A null result is translated to an error.
unsafe fn read<T: Interface>(object: &impl Interface, get: Get<Ptr>) -> Result<T> {
    let mut raw = std::ptr::null_mut();
    unsafe {
        get(object.as_raw(), &mut raw).ok()?;
        imp::from_abi(raw)
    }
}

fn window_root(args: &Args, window: isize) -> Result<Option<Root>> {
    // SAFETY: NewFocusedElement returns DependencyObject, not UIElement.
    unsafe {
        let focused: Dependency = read(args, args.vtable().focused)?;
        let element = focused.cast::<Element>()?;
        let root: Root = read(&element, element.vtable().root)?;
        let second = root.cast::<Root2>()?;
        let environment: Environment = read(&second, second.vtable().environment)?;
        let mut id = 0;
        (environment.vtable().window_id)(environment.as_raw(), &mut id).ok()?;
        // Same Win32 WindowId representation as Reactor's native transient menus.
        Ok((id == window as u64).then_some(root))
    }
}

pub struct Subscription {
    window: isize,
    _listener: EventRevoker,
    root: Arc<OnceLock<AgileReference<Root>>>,
}

pub fn subscribe(window: isize) -> Result<Subscription> {
    let manager = factory::<Focus, Focus>()?;
    let root = Arc::new(OnceLock::new());
    let captured = Arc::downgrade(&root);
    let listener = EventHandler::<Args>::new(move |_, args| {
        if let Some(captured) = captured.upgrade()
            && captured.get().is_none()
            && let Some(args) = args.as_ref()
            && let Ok(Some(root)) = window_root(args, window)
            && let Ok(root) = AgileReference::new(&root)
        {
            let _ = captured.set(root);
        }
        Ok(())
    });
    let mut token = 0;
    // SAFETY: FocusManager.GotFocus takes EventHandler<FocusManagerGotFocusEventArgs>.
    unsafe { (manager.vtable().add)(manager.as_raw(), listener.as_raw(), &mut token).ok()? };
    let remove = manager.vtable().remove;
    Ok(Subscription {
        window,
        _listener: EventRevoker::new(manager, token, remove),
        root,
    })
}

impl Subscription {
    // Only walk the current tree when the host got focus or Escape was pressed.
    // Narrowing the window can replace the whole CommandBar, so never retain it.
    fn open_bar(&self) -> Option<Bar> {
        let root = self.root.get()?.resolve().ok()?;
        let tree = factory::<Tree, Tree>().ok()?;
        // SAFETY: the root returns UIElement. All VisualTreeHelper inputs
        // and returned children use the default DependencyObject interface.
        unsafe {
            let content: Element = read(&root, root.vtable().content).ok()?;
            let mut pending = vec![content.cast::<Dependency>().ok()?];
            while let Some(node) = pending.pop() {
                if let Ok(bar) = node.cast::<Bar>() {
                    let mut open = false;
                    (bar.vtable().open)(bar.as_raw(), &mut open).ok().ok()?;
                    let props = factory::<Automation, Automation>().ok()?;
                    let mut id = HSTRING::new();
                    (props.vtable().id)(props.as_raw(), node.as_raw(), &mut id)
                        .ok()
                        .ok()?;
                    if id == "ViewerCommandBar" {
                        return open.then_some(bar);
                    }
                }
                let mut n = 0;
                (tree.vtable().count)(tree.as_raw(), node.as_raw(), &mut n)
                    .ok()
                    .ok()?;
                for index in (0..n).rev() {
                    let mut child = std::ptr::null_mut();
                    (tree.vtable().child)(tree.as_raw(), node.as_raw(), index, &mut child)
                        .ok()
                        .ok()?;
                    pending.push(imp::from_abi(child).ok()?);
                }
            }
        }
        None
    }

    /// Never move focus back to the canvas while WinUI is opening More.
    pub fn focus_if_open(&self) -> bool {
        let Some(bar) = self.open_bar() else {
            return false;
        };
        let _ = self.focus_commands(&bar);
        true
    }

    fn focus_commands(&self, bar: &Bar) -> Result<()> {
        let commands = bar.cast::<Commands>()?;
        // SAFETY: SecondaryCommands is an IObservableVector<ICommandBarElement>.
        // WinUI Focus returns false for a disabled or non-focusable item.
        unsafe {
            let items: IObservableVector<Item> = read(&commands, commands.vtable().secondary)?;
            for index in 0..items.Size()? {
                let item = items.GetAt(index)?.cast::<Element>()?;
                if !crate::display::host_has_focus(self.window) {
                    break;
                }
                let mut focused = false;
                const PROGRAMMATIC: i32 = 3;
                (item.vtable().focus)(item.as_raw(), PROGRAMMATIC, &mut focused).ok()?;
                if focused {
                    break;
                }
            }
        }
        Ok(())
    }

    pub fn close_if_open(&self) -> bool {
        self.open_bar().is_some_and(|bar| {
            // SAFETY: set IsOpen on this window's currently expanded AppBar.
            unsafe { (bar.vtable().set_open)(bar.as_raw(), false).is_ok() }
        })
    }
}
