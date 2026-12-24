//! WinUI popup focus for the native CommandBar. Reactor 0.101 exposes
//! neither a CommandBar element reference nor its inherited IsOpen property.
//! Projections follow Microsoft.UI.Xaml.winmd (WinUI 2.3.9) and
//! Microsoft.UI.winmd (InteractiveExperiences 2.1.9).
use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    sync::{Arc, Mutex, OnceLock},
};
use windows::{
    Foundation::EventHandler,
    Win32::{
        Foundation::{HWND, POINT},
        Graphics::Gdi::ScreenToClient,
        UI::{HiDpi::GetDpiForWindow, WindowsAndMessaging::GetCursorPos},
    },
    core::{
        AgileReference, HRESULT, HSTRING, IInspectable, IInspectable_Vtbl, Interface, Result,
        RuntimeName, RuntimeType, Weak, factory, imp,
    },
};
use windows_collections::{IMap, IObservableVector, IVector, IVectorView};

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
    before_focused: [usize; 17],
    get_focused: unsafe extern "system" fn(Ptr, *mut Ptr) -> HRESULT,
    get_focused_with_root: unsafe extern "system" fn(Ptr, Ptr, *mut Ptr) -> HRESULT,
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
    before_update_layout: [usize; 110],
    update_layout: unsafe extern "system" fn(Ptr) -> HRESULT,
    before_focus: [usize; 5],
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
    parent: usize,
    disconnect: usize,
    open_popups: usize,
    open_popups_for_root: unsafe extern "system" fn(Ptr, Ptr, *mut Ptr) -> HRESULT,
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
    set_id: unsafe extern "system" fn(Ptr, Ptr, Ptr) -> HRESULT,
}

imp::define_interface!(
    Popup,
    PopupVtbl,
    0x4e3ab19d_2f95_579c_9535_906c58629437,
    inspectable
);
impl RuntimeName for Popup {
    const NAME: &'static str = "Microsoft.UI.Xaml.Controls.Primitives.Popup";
}
impl RuntimeType for Popup {
    const SIGNATURE: imp::ConstBuffer = {
        imp::define_winrt_interface!(
            DefaultInterface,
            PopupVtbl,
            0x4e3ab19d_2f95_579c_9535_906c58629437
        );
        imp::ConstBuffer::for_class::<Self, DefaultInterface>()
    };
}
#[repr(C)]
pub struct PopupVtbl {
    base: IInspectable_Vtbl,
    child: Get<Ptr>,
    set_child: usize,
    is_open: Get<bool>,
}

imp::define_winrt_interface!(
    MenuFlyoutItem,
    MenuFlyoutItemVtbl,
    0x4252df5a_44f9_5ee8_b1cc_53de9aaa4095
);
#[repr(C)]
pub struct MenuFlyoutItemVtbl {
    base: IInspectable_Vtbl,
    text: Get<HSTRING>,
    set_text: unsafe extern "system" fn(Ptr, Ptr) -> HRESULT,
    before_icon: [usize; 5],
    set_icon: unsafe extern "system" fn(Ptr, Ptr) -> HRESULT,
    accel: usize,
    set_accel: unsafe extern "system" fn(Ptr, Ptr) -> HRESULT,
}

imp::define_interface!(
    MenuFlyoutItemBase,
    IInspectable_Vtbl,
    0x4bee2715_44a1_5f94_86e8_02ddbe3dc6b9,
    inspectable
);
impl RuntimeName for MenuFlyoutItemBase {
    const NAME: &'static str = "Microsoft.UI.Xaml.Controls.MenuFlyoutItemBase";
}
impl RuntimeType for MenuFlyoutItemBase {
    const SIGNATURE: imp::ConstBuffer = {
        imp::define_winrt_interface!(
            DefaultInterface,
            IInspectable_Vtbl,
            0x4bee2715_44a1_5f94_86e8_02ddbe3dc6b9
        );
        imp::ConstBuffer::for_class::<Self, DefaultInterface>()
    };
}

imp::define_winrt_interface!(
    MenuFlyout,
    MenuFlyoutVtbl,
    0xf4c77c6c_1fa5_5d85_8559_5d02b7d4e5e7
);
#[repr(C)]
pub struct MenuFlyoutVtbl {
    base: IInspectable_Vtbl,
    items: Get<Ptr>,
}

imp::define_winrt_interface!(
    IconElement,
    IInspectable_Vtbl,
    0x18f69350_279e_50ea_8d23_138e717ed939
);
imp::define_winrt_interface!(
    Brush,
    IInspectable_Vtbl,
    0x2de3cb83_1329_5679_88f8_c822bc5442cb
);
imp::define_winrt_interface!(
    FontFamily,
    IInspectable_Vtbl,
    0x18fa5bc1_7294_527c_bb02_b213e0b3a2a3
);
impl RuntimeName for FontFamily {
    const NAME: &'static str = "Microsoft.UI.Xaml.Media.FontFamily";
}
imp::define_winrt_interface!(
    FontFamilyFactory,
    FontFamilyFactoryVtbl,
    0x61b88a77_d0f9_5e9e_8c28_eda01fede22e
);
#[repr(C)]
pub struct FontFamilyFactoryVtbl {
    base: IInspectable_Vtbl,
    create_instance_with_name:
        unsafe extern "system" fn(Ptr, Ptr, Ptr, *mut Ptr, *mut Ptr) -> HRESULT,
}

imp::define_winrt_interface!(
    ApplicationNative,
    ApplicationNativeVtbl,
    0x06a8f4e7_1146_55af_820d_ebd55643b021
);
impl RuntimeName for ApplicationNative {
    const NAME: &'static str = "Microsoft.UI.Xaml.Application";
}
#[repr(C)]
pub struct ApplicationNativeVtbl {
    base: IInspectable_Vtbl,
    resources: Get<Ptr>,
}

imp::define_winrt_interface!(
    ApplicationStatics,
    ApplicationStaticsVtbl,
    0x4e0d09f5_4358_512c_a987_503b52848e95
);
#[repr(C)]
pub struct ApplicationStaticsVtbl {
    base: IInspectable_Vtbl,
    current: Get<Ptr>,
}

imp::define_winrt_interface!(Control, ControlVtbl, 0x857d6e8a_d45a_5c69_a99c_bf6a5c54fb38);
#[repr(C)]
pub struct ControlVtbl {
    base: IInspectable_Vtbl,
    before_font_size: [usize; 6],
    font_size: usize,
    set_font_size: unsafe extern "system" fn(Ptr, f64) -> HRESULT,
    font_family: usize,
    set_font_family: unsafe extern "system" fn(Ptr, Ptr) -> HRESULT,
    before_fg: [usize; 9],
    set_foreground: unsafe extern "system" fn(Ptr, Ptr) -> HRESULT,
    before_bg: [usize; 15],
    set_background: unsafe extern "system" fn(Ptr, Ptr) -> HRESULT,
}

imp::define_winrt_interface!(
    TextBlockNative,
    TextBlockNativeVtbl,
    0x1ac8d84f_392c_5c7e_83f5_a53e3bf0abb0
);
#[repr(C)]
pub struct TextBlockNativeVtbl {
    base: IInspectable_Vtbl,
    before_selected: [usize; 31],
    selected_text: Get<HSTRING>,
}

imp::define_winrt_interface!(
    ScrollViewerNative,
    ScrollViewerNativeVtbl,
    0x1dc28c2e_996c_5394_89c3_4dc656b4ad46
);
#[repr(C)]
pub struct ScrollViewerNativeVtbl {
    base: IInspectable_Vtbl,
    before_change_view: [usize; 78],
    change_view_anim: unsafe extern "system" fn(Ptr, Ptr, Ptr, Ptr, bool, *mut bool) -> HRESULT,
}

imp::define_winrt_interface!(
    ElementFlyout,
    ElementFlyoutVtbl,
    0xc3c01020_320c_5cf6_9d24_d396bbfa4d8b
);
#[repr(C)]
pub struct ElementFlyoutVtbl {
    base: IInspectable_Vtbl,
    before_context_flyout: [usize; 39],
    context_flyout: Get<Ptr>,
    set_context_flyout: unsafe extern "system" fn(Ptr, Ptr) -> HRESULT,
}

imp::define_winrt_interface!(
    StyleNative,
    IInspectable_Vtbl,
    0x65e1d164_572f_5b0e_a80f_9c02441fac49
);
imp::define_winrt_interface!(
    ContentDialogNative,
    ContentDialogNativeVtbl,
    0xac2145a3_4a32_5305_a81d_47509515bfce
);
#[repr(C)]
pub struct ContentDialogNativeVtbl {
    base: IInspectable_Vtbl,
    before_primary_style: [usize; 29],
    set_primary_button_style: unsafe extern "system" fn(Ptr, Ptr) -> HRESULT,
}

imp::define_winrt_interface!(
    InfoBarNative,
    InfoBarNativeVtbl,
    0xc1c3a438_dd79_5d22_9e42_5a3cdf8113a9
);
#[repr(C)]
pub struct InfoBarNativeVtbl {
    base: IInspectable_Vtbl,
    before_action_button: [usize; 21],
    set_action_button: unsafe extern "system" fn(Ptr, Ptr) -> HRESULT,
}

imp::define_winrt_interface!(Bar, BarVtbl, 0x3d8c2927_5ac5_51bb_8bec_13ff4c1bd6c8);
imp::define_winrt_interface!(
    Commands,
    CommandsVtbl,
    0xb7ca8ee3_a07a_5f69_8ab8_be4e3e4cf0c8
);
imp::define_winrt_interface!(Item, ItemVtbl, 0xf8eb20b4_373e_5327_9942_66a1ea21f5f9);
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
    before_set_label: [usize; 4],
    set_label_position: unsafe extern "system" fn(Ptr, i32) -> HRESULT,
}
#[repr(C)]
pub struct ItemVtbl {
    base: IInspectable_Vtbl,
    before_in_overflow: [usize; 2],
    in_overflow: Get<bool>,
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

fn element_window_root(focused: &impl Interface, window: isize) -> Result<Option<Root>> {
    // SAFETY: query UIElement before using XamlRoot on a focused DependencyObject.
    unsafe {
        let element = focused.cast::<Element>()?;
        let root: Root = read(&element, element.vtable().root)?;
        let second = root.cast::<Root2>()?;
        let environment: Environment = read(&second, second.vtable().environment)?;
        let mut id = 0;
        (environment.vtable().window_id)(environment.as_raw(), &mut id).ok()?;
        // Same Win32 WindowId representation as Reactor's native transient menus.
        Ok((id == window as usize as u64).then_some(root))
    }
}

fn root_from_focused(manager: &Focus, window: isize) -> Option<Root> {
    // SAFETY: GetFocusedElement() (slot 19) returns the currently focused element
    // on the UI thread (if any) before FocusManager.GotFocus fires.
    let focused: IInspectable = unsafe { read(manager, manager.vtable().get_focused).ok()? };
    element_window_root(&focused, window).ok()?
}

pub fn cursor_in_title_bar(window: isize) -> bool {
    if window == 0 {
        return false;
    }
    let hwnd = HWND(window as _);
    let mut point = POINT::default();
    unsafe {
        if GetCursorPos(&mut point).is_err() || !ScreenToClient(hwnd, &mut point).as_bool() {
            return false;
        }
        let dpi = GetDpiForWindow(hwnd).max(96);
        let title_px = (48 * dpi).div_ceil(96) as i32;
        point.y >= 0 && point.y < title_px
    }
}

// The element owns its pointer handlers. Those handlers must only hold a
// weak reference back to the menu so dropping the window breaks the chain.
#[derive(Default)]
pub struct CanvasMenu {
    owner: RefCell<Option<ElementFlyout>>,
    detached: Cell<Option<IInspectable>>,
}

impl CanvasMenu {
    pub fn clear(&self) {
        self.detached.take();
        self.owner.take();
    }

    // WinUI opens ContextFlyout after PointerReleased even if the release
    // itself is handled. Temporarily detach it for this dispatch only.
    pub fn suspend(&self) {
        let Some(el) = self.owner.borrow().clone() else {
            return;
        };
        // SAFETY: UIElement slots 39/40 get and set the same FlyoutBase.
        unsafe {
            if let Ok(flyout) = read::<IInspectable>(&el, el.vtable().context_flyout)
                && (el.vtable().set_context_flyout)(el.as_raw(), std::ptr::null_mut()).is_ok()
            {
                self.detached.set(Some(flyout));
            }
        }
    }

    pub fn resume(&self) {
        let Some(flyout) = self.detached.take() else {
            return;
        };
        let owner = self.owner.borrow().clone();
        if let Some(el) = owner {
            // SAFETY: Return the exact interface obtained by suspend().
            unsafe {
                let _ = (el.vtable().set_context_flyout)(el.as_raw(), flyout.as_raw());
            }
        }
    }
}

pub struct Subscription {
    pub canvas_menu: std::rc::Rc<CanvasMenu>,
    window: isize,
    root: Arc<WindowRoot>,
    command_bar: RefCell<Weak<Bar>>,
}

#[derive(Default)]
struct WindowRoot {
    value: OnceLock<AgileReference<Root>>,
    // The WinRT callback requires Send + Sync even for UI-thread events.
    listener: Mutex<Option<(AgileReference<Focus>, i64)>>,
}

impl WindowRoot {
    fn revoke(&self) {
        // Never hold the lock across a possibly reentrant COM call.
        let listener = self
            .listener
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some((manager, token)) = listener
            && let Ok(manager) = manager.resolve()
        {
            // SAFETY: token belongs to this FocusManager.GotFocus registration.
            unsafe {
                let _ = (manager.vtable().remove)(manager.as_raw(), token);
            }
        }
    }
}

impl Drop for WindowRoot {
    fn drop(&mut self) {
        self.revoke();
    }
}

pub fn subscribe(window: isize, ready: impl Fn() + Send + Sync + 'static) -> Result<Subscription> {
    let manager = factory::<Focus, Focus>()?;
    let subscription = Subscription {
        canvas_menu: Default::default(),
        window,
        root: Arc::default(),
        command_bar: Default::default(),
    };
    let root = &subscription.root;
    if let Some(eager) = root_from_focused(&manager, window)
        && let Ok(agile) = AgileReference::new(&eager)
    {
        let _ = root.value.set(agile);
        return Ok(subscription);
    }
    let captured = Arc::downgrade(root);
    let listener = EventHandler::<Args>::new(move |_, args| {
        if let Some(captured) = captured.upgrade()
            && captured.value.get().is_none()
            && let Some(args) = args.as_ref()
            // SAFETY: NewFocusedElement returns DependencyObject.
            && let Ok(focused) = unsafe { read::<Dependency>(args, args.vtable().focused) }
            && let Ok(Some(root)) = element_window_root(&focused, window)
            && let Ok(root) = AgileReference::new(&root)
            && captured.value.set(root).is_ok()
        {
            captured.revoke();
            ready();
        }
        Ok(())
    });
    let source = AgileReference::new(&manager)?;
    let mut token = 0;
    // SAFETY: FocusManager.GotFocus takes EventHandler<FocusManagerGotFocusEventArgs>.
    unsafe { (manager.vtable().add)(manager.as_raw(), listener.as_raw(), &mut token).ok()? };
    *root.listener.lock().unwrap_or_else(|e| e.into_inner()) = Some((source, token));
    if subscription.has_root() {
        // Also cover synchronous focus delivery inside add().
        root.revoke();
    }
    Ok(subscription)
}

fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn load_xaml(markup: &str) -> Result<IInspectable> {
    let reader = factory::<Reader, Reader>()?;
    let markup = HSTRING::from(markup);
    let mut raw = std::ptr::null_mut();
    // SAFETY: XamlReader.Load takes HSTRING and returns IInspectable.
    unsafe {
        (reader.vtable().load)(reader.as_raw(), std::mem::transmute_copy(&markup), &mut raw)
            .ok()?;
        imp::from_abi(raw)
    }
}

fn lookup_theme_brush(key: &str) -> Option<Brush> {
    let statics = factory::<ApplicationNative, ApplicationStatics>().ok()?;
    // SAFETY: IApplicationStatics::Current returns IApplication; IApplication::Resources
    // returns ResourceDictionary which implements IMap<IInspectable, IInspectable>.
    unsafe {
        let app: ApplicationNative = read(&statics, statics.vtable().current).ok()?;
        let resources: IInspectable = read(&app, app.vtable().resources).ok()?;
        let map = resources.cast::<IMap<IInspectable, IInspectable>>().ok()?;
        let boxed_key =
            windows::Foundation::PropertyValue::CreateString(&HSTRING::from(key)).ok()?;
        map.Lookup(&boxed_key).ok()?.cast::<Brush>().ok()
    }
}

fn secondary_text_brush(light: bool, matches_system_theme: bool) -> Option<Brush> {
    if matches_system_theme && let Some(brush) = lookup_theme_brush("TextFillColorSecondaryBrush") {
        return Some(brush);
    }
    // When the window overrides the system theme (e.g. Dark window on Light OS),
    // Application.Current.Resources resolves against the OS theme; match WinUI 3's
    // TextFillColorSecondaryBrush palette directly so contrast stays legible.
    let color = if light { "#9E000000" } else { "#C5FFFFFF" };
    let markup = format!(
        r#"<SolidColorBrush xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation" Color="{color}"/>"#
    );
    load_xaml(&markup).ok()?.cast::<Brush>().ok()
}

pub struct ContextItem {
    pub id: &'static str,
    pub label: &'static str,
    pub shortcut: &'static str,
    pub glyph: &'static str,
    pub critical: bool,
}

impl Subscription {
    pub fn has_root(&self) -> bool {
        self.root.value.get().is_some()
    }

    fn root(&self) -> Option<Root> {
        self.root.value.get()?.resolve().ok()
    }

    fn walk(&self, mut visit: impl FnMut(&Dependency) -> bool) {
        let Some(root) = self.root() else {
            return;
        };
        let Ok(tree) = factory::<Tree, Tree>() else {
            return;
        };
        // SAFETY: the root returns UIElement. All VisualTreeHelper inputs
        // and returned children use the default DependencyObject interface.
        unsafe {
            let Ok(content) = read::<Element>(&root, root.vtable().content) else {
                return;
            };
            let Ok(first) = content.cast::<Dependency>() else {
                return;
            };
            let mut pending = vec![first];
            while let Some(node) = pending.pop() {
                if visit(&node) {
                    return;
                }
                let mut n = 0;
                if (tree.vtable().count)(tree.as_raw(), node.as_raw(), &mut n).is_err() {
                    continue;
                }
                for index in (0..n).rev() {
                    let mut child = std::ptr::null_mut();
                    if (tree.vtable().child)(tree.as_raw(), node.as_raw(), index, &mut child)
                        .is_ok()
                        && let Ok(dep) = imp::from_abi(child)
                    {
                        pending.push(dep);
                    }
                }
            }
        }
    }

    fn automation_id(props: &Automation, node: &Dependency) -> Option<HSTRING> {
        let mut id = HSTRING::new();
        unsafe {
            (props.vtable().id)(props.as_raw(), node.as_raw(), &mut id)
                .ok()
                .ok()?;
        }
        Some(id)
    }

    fn find<T: Interface>(&self, target: &str) -> Option<T> {
        let props = factory::<Automation, Automation>().ok()?;
        let mut found = None;
        self.walk(|node| {
            if let Ok(control) = node.cast::<T>()
                && Self::automation_id(&props, node).is_some_and(|id| id == target)
            {
                found = Some(control);
                return true;
            }
            false
        });
        found
    }

    // Narrowing the window can replace the whole CommandBar. Never keep the
    // previous one alive, or reuse a bar detached from this XamlRoot.
    fn bar(&self) -> Option<Bar> {
        let cached = self.command_bar.borrow().clone();
        if let Some(bar) = cached.upgrade()
            && let Ok(element) = bar.cast::<Element>()
            && let Ok(root) = unsafe { read::<Root>(&element, element.vtable().root) }
            && self.root().is_some_and(|current| current == root)
        {
            return Some(bar);
        }
        let bar = self.find::<Bar>("ViewerCommandBar")?;
        self.command_bar
            .replace(bar.downgrade().unwrap_or_default());
        Some(bar)
    }

    fn open_bar(&self) -> Option<Bar> {
        let bar = self.bar()?;
        let mut open = false;
        // SAFETY: get IsOpen on this window's AppBar.
        unsafe {
            (bar.vtable().open)(bar.as_raw(), &mut open).ok().ok()?;
        }
        open.then_some(bar)
    }

    pub fn has_open_popups(&self) -> bool {
        let Some(root) = self.root() else {
            return false;
        };
        let Ok(tree) = factory::<Tree, Tree>() else {
            return false;
        };
        unsafe {
            let mut raw = std::ptr::null_mut();
            if (tree.vtable().open_popups_for_root)(tree.as_raw(), root.as_raw(), &mut raw).is_err()
            {
                return false;
            }
            let Ok(popups) = imp::from_abi::<IVectorView<Popup>>(raw) else {
                return false;
            };
            let count = popups.Size().unwrap_or(0);
            for i in 0..count {
                if let Ok(popup) = popups.GetAt(i) {
                    let mut open = false;
                    if (popup.vtable().is_open)(popup.as_raw(), &mut open).is_ok() && open {
                        return true;
                    }
                }
            }
            false
        }
    }

    /// True whenever the CommandBar overflow menu or any WinUI popup/flyout
    /// (such as ZoomMenu or the canvas ContextFlyout) is currently open.
    pub fn is_open(&self) -> bool {
        self.has_open_popups() || self.open_bar().is_some()
    }

    /// Never move focus back to the canvas while WinUI is opening More or
    /// displaying any popup/flyout.
    pub fn focus_if_open(&self) -> bool {
        if let Some(bar) = self.open_bar() {
            let _ = self.focus_commands(&bar);
            return true;
        }
        self.has_open_popups()
    }

    fn focused_element(&self) -> Option<IInspectable> {
        let root = self.root()?;
        let manager = factory::<Focus, Focus>().ok()?;
        // SAFETY: GetFocusedElement(XamlRoot) returns an optional IInspectable.
        unsafe {
            let mut raw = std::ptr::null_mut();
            (manager.vtable().get_focused_with_root)(manager.as_raw(), root.as_raw(), &mut raw)
                .ok()
                .ok()?;
            imp::from_abi::<IInspectable>(raw).ok()
        }
    }

    pub fn focused_id(&self) -> Option<HSTRING> {
        let node = self.focused_element()?.cast::<Dependency>().ok()?;
        Self::automation_id(&factory::<Automation, Automation>().ok()?, &node)
    }

    /// True if the currently focused WinUI element is a TextBlock with active text selection.
    pub fn focused_has_selected_text(&self) -> bool {
        let Some(obj) = self.focused_element() else {
            return false;
        };
        unsafe {
            let Ok(tb) = obj.cast::<TextBlockNative>() else {
                return false;
            };
            let mut text = HSTRING::new();
            (tb.vtable().selected_text)(tb.as_raw(), &mut text).is_ok() && !text.is_empty()
        }
    }

    /// True if the currently focused WinUI element is a Space-consuming interactive control
    /// (Button/ToggleButton/ToggleSwitch/CheckBox/ComboBox/Slider/SelectorBarItem/TextBox/NumberBox).
    pub fn focused_consumes_space(&self) -> bool {
        self.focused_element()
            .and_then(|obj| obj.GetRuntimeClassName().ok())
            .is_some_and(|name| class_consumes_space(&name.to_string_lossy()))
    }

    /// Scroll the Inspector ScrollViewer back to top (used by Alt+Enter / File Info).
    pub fn scroll_inspector_top(&self) {
        let Some(sv) = self.find::<ScrollViewerNative>("InspectorScroll") else {
            return;
        };
        if let Some(zero) = windows::Foundation::PropertyValue::CreateDouble(0.0)
            .ok()
            .and_then(|v| v.cast::<windows::Foundation::IReference<f64>>().ok())
        {
            let mut started = false;
            unsafe {
                let _ = (sv.vtable().change_view_anim)(
                    sv.as_raw(),
                    std::ptr::null_mut(),
                    zero.as_raw(),
                    std::ptr::null_mut(),
                    false,
                    &mut started,
                );
            }
        }
    }

    /// Enrich Reactor's native MenuFlyout attached to the image canvas with icons,
    /// right-aligned KeyboardAcceleratorTextOverride, AutomationIds, and critical Delete foreground.
    pub fn enhance_context_menu(&self, specs: &[ContextItem]) {
        let Some(el) = self.find::<ElementFlyout>("CanvasContextMenuOwner") else {
            return;
        };
        // SAFETY: UIElement.ContextFlyout returns FlyoutBase. Other controls
        // (e.g. the inspector) may have their own editing menus.
        let Ok(flyout) = (unsafe { read::<IInspectable>(&el, el.vtable().context_flyout) })
            .and_then(|v| v.cast::<MenuFlyout>())
        else {
            return;
        };
        self.canvas_menu.owner.replace(Some(el));
        let Ok(props) = factory::<Automation, Automation>() else {
            return;
        };
        let Ok(items) =
            (unsafe { read::<IVector<MenuFlyoutItemBase>>(&flyout, flyout.vtable().items) })
        else {
            return;
        };
        let Ok(count) = items.Size() else {
            return;
        };
        if let Ok(first) = items.GetAt(0)
            && let Ok(dep) = first.cast::<Dependency>()
            && Self::automation_id(&props, &dep).is_some_and(|id| id == "SaveAsMenuItem")
        {
            return;
        }
        let mut spec_idx = 0usize;
        for i in 0..count {
            let Ok(entry) = items.GetAt(i) else {
                continue;
            };
            let Ok(item) = entry.cast::<MenuFlyoutItem>() else {
                continue;
            };
            let Some(spec) = specs.get(spec_idx) else {
                break;
            };
            spec_idx += 1;
            let text = HSTRING::from(spec.label);
            let accel = HSTRING::from(spec.shortcut);
            let id = HSTRING::from(spec.id);
            unsafe {
                let _ = (item.vtable().set_text)(item.as_raw(), std::mem::transmute_copy(&text));
                let _ = (item.vtable().set_accel)(item.as_raw(), std::mem::transmute_copy(&accel));
                if let Ok(dep) = entry.cast::<Dependency>() {
                    let _ = (props.vtable().set_id)(
                        props.as_raw(),
                        dep.as_raw(),
                        std::mem::transmute_copy(&id),
                    );
                }
            }
            let icon_markup = format!(
                r#"<FontIcon xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation" Glyph="{}"/>"#,
                escape_xml(spec.glyph)
            );
            if let Ok(icon_obj) = load_xaml(&icon_markup)
                && let Ok(icon) = icon_obj.cast::<IconElement>()
            {
                unsafe {
                    let _ = (item.vtable().set_icon)(item.as_raw(), icon.as_raw());
                }
            }
            if spec.critical
                && let Ok(brush_obj) = load_xaml(
                    r##"<SolidColorBrush xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation" Color="#FFC42B1C"/>"##,
                )
                && let Ok(brush) = brush_obj.cast::<Brush>()
                && let Ok(control) = entry.cast::<Control>()
            {
                unsafe {
                    let _ = (control.vtable().set_foreground)(control.as_raw(), brush.as_raw());
                }
            }
        }
    }

    /// Apply critical red styling to the active Delete confirmation ContentDialog primary button.
    pub fn style_delete_dialog(&self) {
        let Some(root) = self.root() else {
            return;
        };
        let Ok(tree) = factory::<Tree, Tree>() else {
            return;
        };
        let Ok(style) = load_xaml(
            r##"<Style xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation" TargetType="Button">
                <Setter Property="Background" Value="#FFC42B1C"/>
                <Setter Property="Foreground" Value="#FFFFFFFF"/>
                <Setter Property="BorderBrush" Value="#FFC42B1C"/>
            </Style>"##,
        )
        .and_then(|obj| obj.cast::<StyleNative>()) else {
            return;
        };
        unsafe {
            let mut raw = std::ptr::null_mut();
            if (tree.vtable().open_popups_for_root)(tree.as_raw(), root.as_raw(), &mut raw).is_err()
            {
                return;
            }
            let Ok(popups) = imp::from_abi::<IVectorView<Popup>>(raw) else {
                return;
            };
            for i in 0..popups.Size().unwrap_or(0) {
                if let Ok(popup) = popups.GetAt(i)
                    && let Ok(child) = read::<IInspectable>(&popup, popup.vtable().child)
                    && let Ok(dialog) = child.cast::<ContentDialogNative>()
                {
                    let _ =
                        (dialog.vtable().set_primary_button_style)(dialog.as_raw(), style.as_raw());
                }
            }
        }
    }

    /// Apply Consolas 12pt and secondary text foreground to RenderStatusTextBox
    /// (Reactor 0.101 TextBox does not expose FontFamily/FontSize/Foreground).
    /// Returns `(styled, foreground_applied)`.
    pub fn style_render_status(&self, light: bool, matches_system_theme: bool) -> (bool, bool) {
        let Some(control) = self.find::<Control>("RenderStatusTextBox") else {
            return (false, false);
        };
        let Ok(ff_factory) = factory::<FontFamily, FontFamilyFactory>() else {
            return (false, false);
        };
        let family_name = HSTRING::from("Consolas");
        let mut inner: Option<IInspectable> = None;
        let mut raw_ff = std::ptr::null_mut();
        // SAFETY: IFontFamilyFactory::CreateInstanceWithName creates a FontFamily
        // returning its default IFontFamily interface, and IControl::SetFontFamily /
        // SetFontSize / SetForeground match Microsoft.UI.Xaml.winmd (WinUI 2.3.9).
        unsafe {
            if (ff_factory.vtable().create_instance_with_name)(
                ff_factory.as_raw(),
                std::mem::transmute_copy(&family_name),
                std::ptr::null_mut(),
                (&raw mut inner).cast(),
                &mut raw_ff,
            )
            .is_err()
            {
                return (false, false);
            }
            let Ok(font_family) = imp::from_abi::<FontFamily>(raw_ff) else {
                return (false, false);
            };
            if (control.vtable().set_font_family)(control.as_raw(), font_family.as_raw()).is_err() {
                return (false, false);
            }
            if (control.vtable().set_font_size)(control.as_raw(), 12.0).is_err() {
                return (false, false);
            }
            let fg_applied =
                secondary_text_brush(light, matches_system_theme).is_some_and(|brush| {
                    (control.vtable().set_foreground)(control.as_raw(), brush.as_raw()).is_ok()
                });
            (true, fg_applied)
        }
    }

    /// Place a native RestartNowButton inline in LanguageRestartInfoBar's ActionButton slot.
    pub fn attach_restart_action(
        &self,
        label: &str,
        click: impl Fn() + Send + Sync + 'static,
    ) -> bool {
        let Some(info) = self.find::<InfoBarNative>("LanguageRestartInfoBar") else {
            return false;
        };
        let markup = format!(
            r#"<Button xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation"
                AutomationProperties.AutomationId="RestartNowButton"
                Content="{}"/>"#,
            escape_xml(label)
        );
        let Ok(control) = load_xaml(&markup) else {
            return false;
        };
        let Ok(button) = control.cast::<ButtonBase>() else {
            return false;
        };
        let handler: Routed = Click(Box::new(click)).into();
        let mut token = 0;
        unsafe {
            if (button.vtable().click)(button.as_raw(), handler.as_raw(), &mut token).is_err() {
                return false;
            }
            (info.vtable().set_action_button)(info.as_raw(), button.as_raw()).is_ok()
        }
    }

    fn focus_commands(&self, bar: &Bar) -> Result<()> {
        let commands = bar.cast::<Commands>()?;
        // SAFETY: SecondaryCommands is an IObservableVector<ICommandBarElement>.
        // WinUI Focus returns false for a disabled or non-focusable item.
        unsafe {
            for (primary, source) in [
                (true, commands.vtable().primary),
                (false, commands.vtable().secondary),
            ] {
                let items: IObservableVector<Item> = read(&commands, source)?;
                for index in 0..items.Size()? {
                    let item = items.GetAt(index)?;
                    if primary {
                        let mut in_overflow = false;
                        (item.vtable().in_overflow)(item.as_raw(), &mut in_overflow).ok()?;
                        if !in_overflow {
                            continue;
                        }
                    }
                    let item = item.cast::<Element>()?;
                    if !crate::display::host_has_focus(self.window) {
                        return Ok(());
                    }
                    let mut focused = false;
                    const PROGRAMMATIC: i32 = 3;
                    (item.vtable().focus)(item.as_raw(), PROGRAMMATIC, &mut focused).ok()?;
                    if focused {
                        return Ok(());
                    }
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

// Reactor 0.101 knows AppBarButton but not AppBarToggleButton. Keep the
// primary vector entirely native and the secondary vector entirely Reactor
// managed so neither side changes the other's indices during a resize.
imp::define_winrt_interface!(Reader, ReaderVtbl, 0x82a4cd9e_435e_5aeb_8c4f_300cece45cae);
impl RuntimeName for Reader {
    const NAME: &'static str = "Microsoft.UI.Xaml.Markup.XamlReader";
}
#[repr(C)]
pub struct ReaderVtbl {
    base: IInspectable_Vtbl,
    load: unsafe extern "system" fn(Ptr, Ptr, *mut Ptr) -> HRESULT,
}
imp::define_winrt_interface!(
    ButtonBase,
    ButtonBaseVtbl,
    0x65714269_2473_5327_a652_0ea6bce7f403
);
#[repr(C)]
pub struct ButtonBaseVtbl {
    base: IInspectable_Vtbl,
    before_click: [usize; 8],
    click: unsafe extern "system" fn(Ptr, Ptr, *mut i64) -> HRESULT,
}

#[windows_core::interface("dae23d85-69ca-5bdf-805b-6161a3a215cc")]
unsafe trait Routed: windows_core::IUnknown {
    fn invoke(&self, sender: Ptr, args: Ptr) -> HRESULT;
}
#[windows_core::implement(Routed)]
struct Click(Box<dyn Fn() + Send + Sync>);
impl Routed_Impl for Click_Impl {
    unsafe fn invoke(&self, _: Ptr, _: Ptr) -> HRESULT {
        (self.0)();
        HRESULT(0)
    }
}

pub struct Button {
    pub id: &'static str,
    pub name: &'static str,
    pub label: &'static str,
    pub glyph: &'static str,
    pub help: &'static str,
    pub checked: Option<bool>,
    pub enabled: bool,
    pub click: Box<dyn Fn() + Send + Sync>,
}
impl Button {
    // All strings are static application resources. Never load markup
    // supplied by a document or interpolate filenames into a command.
    fn build(self) -> Result<Item> {
        let Self {
            id,
            name,
            label,
            glyph,
            help,
            checked,
            enabled,
            click,
        } = self;
        let (tag, state) = if let Some(value) = checked {
            ("AppBarToggleButton", format!(" IsChecked=\"{value}\""))
        } else {
            ("AppBarButton", String::new())
        };
        let (label, name, help) = (escape_xml(label), escape_xml(name), escape_xml(help));
        let control = load_xaml(&format!(
            r#"<{tag} xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation"
            AutomationProperties.AutomationId="{id}" AutomationProperties.Name="{name}"
            AutomationProperties.HelpText="{help}" ToolTipService.ToolTip="{help}"
            Label="{label}" IsEnabled="{enabled}"{state}>
            <{tag}.Icon><FontIcon Glyph="{glyph}"/></{tag}.Icon></{tag}>"#
        ))?;
        // SAFETY: The command owns the handler, which captures only the sender.
        unsafe {
            let button = control.cast::<ButtonBase>()?;
            let handler: Routed = Click(click).into();
            let mut token = 0;
            (button.vtable().click)(button.as_raw(), handler.as_raw(), &mut token).ok()?;
            control.cast()
        }
    }
}

impl Subscription {
    pub fn focus_command(&self, id: &str) -> bool {
        // ReplaceAll schedules a layout pass. Resolve focus only after the
        // new buttons are attached and overflow has been calculated.
        if let Some(bar) = self.bar().and_then(|bar| bar.cast::<Element>().ok()) {
            // SAFETY: UIElement.UpdateLayout on this window's command bar.
            unsafe {
                let _ = (bar.vtable().update_layout)(bar.as_raw());
            }
        }
        let Some(item) = self
            .find::<Element>(id)
            .or_else(|| self.find::<Element>("MoreButton"))
        else {
            return false;
        };
        let mut focused = false;
        // SAFETY: UIElement.Focus(FocusState.Programmatic) on a live command.
        unsafe { (item.vtable().focus)(item.as_raw(), 3, &mut focused).is_ok() && focused }
    }

    pub fn set_primary(
        &self,
        commands: impl IntoIterator<Item = Button>,
        labels: bool,
    ) -> Result<()> {
        let bar = self
            .bar()
            .ok_or_else(windows_core::Error::empty)?
            .cast::<Commands>()?;
        let mut parts = Vec::new();
        for button in commands {
            if button.checked.is_some() {
                let separator = load_xaml(
                    r#"<AppBarSeparator xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation"/>"#,
                )?;
                parts.push(Some(separator.cast::<Item>()?));
            }
            parts.push(Some(button.build()?));
        }
        // SAFETY: ICommandBar.DefaultLabelPosition takes CommandBarDefaultLabelPosition.
        const RIGHT: i32 = 1;
        const COLLAPSED: i32 = 2;
        unsafe {
            (bar.vtable().set_label_position)(bar.as_raw(), if labels { RIGHT } else { COLLAPSED })
                .ok()?;
        }
        // SAFETY: PrimaryCommands is an IObservableVector<ICommandBarElement>.
        let items: IObservableVector<Item> = unsafe { read(&bar, bar.vtable().primary)? };
        items.ReplaceAll(&parts)
    }
}

pub(crate) fn class_consumes_space(class: &str) -> bool {
    let short = class.rsplit('.').next().unwrap_or(class);
    matches!(
        short,
        "Button"
            | "ToggleButton"
            | "DropDownButton"
            | "HyperlinkButton"
            | "AppBarButton"
            | "AppBarToggleButton"
            | "RepeatButton"
            | "CheckBox"
            | "RadioButton"
            | "ToggleSwitch"
            | "ComboBox"
            | "ComboBoxItem"
            | "Slider"
            | "Thumb"
            | "SelectorBar"
            | "SelectorBarItem"
            | "TextBox"
            | "NumberBox"
            | "Expander"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn space_focus_scope_matches_interactive_controls() {
        assert!(class_consumes_space("Microsoft.UI.Xaml.Controls.Button"));
        assert!(class_consumes_space(
            "Microsoft.UI.Xaml.Controls.ToggleSwitch"
        ));
        assert!(class_consumes_space("Microsoft.UI.Xaml.Controls.Slider"));
        assert!(class_consumes_space("Microsoft.UI.Xaml.Controls.ComboBox"));
        assert!(class_consumes_space(
            "Microsoft.UI.Xaml.Controls.SelectorBarItem"
        ));
        assert!(!class_consumes_space("Microsoft.UI.Xaml.Controls.Border"));
        assert!(!class_consumes_space(
            "Microsoft.UI.Xaml.Controls.TextBlock"
        ));
        assert!(!class_consumes_space(
            "Microsoft.UI.Xaml.Controls.ScrollViewer"
        ));
    }

    #[test]
    fn control_vtable_slots_match_winui_icontrol_abi() {
        let base = std::mem::size_of::<IInspectable_Vtbl>();
        let slot = std::mem::size_of::<usize>();
        assert_eq!(
            std::mem::offset_of!(ControlVtbl, set_font_size),
            base + 7 * slot
        );
        assert_eq!(
            std::mem::offset_of!(ControlVtbl, set_font_family),
            base + 9 * slot
        );
        assert_eq!(
            std::mem::offset_of!(ControlVtbl, set_foreground),
            base + 19 * slot
        );
    }
}
