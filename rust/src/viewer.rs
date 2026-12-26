mod actions;
mod analysis;
mod chrome;
mod compare;
mod crop;
mod filmstrip;
mod fit;
mod gesture;
use gesture::Contact;
mod inspector;
mod library;
mod live;
mod loading;
mod navigation;
mod pages;
mod panels;
mod shortcuts;
use pages::Page;
mod zoom;
use crate::{
    cache::{self, Cache, Key},
    decode::Load,
    display::{self, Display},
    files,
    renderer::{Prepared, Renderer, Texture},
    settings::{Controls, Headroom, Mode, Preferences},
    wheel,
};
use std::{
    cell::Cell,
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use windows_reactor::*;
use zoom::Zoom;

// PreviewKeyDown tunnels from the window to the control synchronously.
// GotFocus/LostFocus are queued and can lag the first key after a focus change.
#[derive(Clone, Copy, PartialEq)]
enum FocusKind {
    Ordinary,
    Adjust,
    Tabs,
    Text,
    Selectable,
}

impl FocusKind {
    fn allows(self, action: Action, viewing: bool) -> bool {
        if !viewing {
            return matches!(action, Action::Escape);
        }
        match action {
            // Space toggles Live Photo playback unless a button/slider/combo/tab/text control has focus.
            Action::PlayMotion => matches!(self, Self::Ordinary | Self::Selectable),
            Action::Escape => true,
            Action::Step(_) => matches!(self, Self::Ordinary | Self::Selectable),
            Action::Scale(_) | Action::Zoom(_) => {
                matches!(self, Self::Ordinary | Self::Selectable | Self::Tabs)
            }
            // Selectable TextBlocks only block Ctrl+C when text is actually selected
            // (checked dynamically at dispatch time via FocusManager).
            Action::File(actions::Command::Copy) => self != Self::Text,
            _ => self != Self::Text,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Action {
    Library,
    Rate(u8),
    Clean,
    Page(Page),
    Open,
    PlayMotion,
    Batch,
    Crop,
    File(actions::Command),
    Step(i32),
    Reload,
    Zoom(i32),
    Scale(Zoom),
    GainMode,
    ComparePhotos,
    LockView,
    Inspector,
    CloseInspector,
    Analysis,
    Tab(usize),
    Fullscreen,
    Escape,
    Filmstrip(Option<bool>),
    Mode(Option<usize>),
    Headroom(Option<usize>),
    Target(Option<f32>),
    White(Option<f32>),
    Refresh,
}

pub enum Message {
    Library(library::Update),
    KeyEdit(shortcuts::Edit),
    Shortcut(Action, Arc<AtomicBool>),
    ZoomSliderStep(i32),
    ZoomSlider(f32),
    Frame,
    RequestFrame,
    SettingsError(String),
    PeakSliderStep(i32),
    Live(u64, live::Update),
    Preference(pages::Change),
    Restart,
    Scheme(ColorScheme),
    Window(isize),
    ApplyFullscreen,
    SyncCommands,
    SyncContextMenu,
    StyleDeleteDialog,
    ScrollInspectorTop,
    AttachRestartAction,
    StyleRenderStatus,
    Crop(crop::Update),
    File(actions::Update),
    Size(WindowSize),
    WindowEvent(display::WindowEvent),
    DiagnosticsExpanded(bool),
    ExifExpanded(bool),
    DetailExpanded(&'static str, bool),
    Exif(Key, String),
    CompareExif(bool),
    Pair(compare::Update),
    ReferenceExif(Key, String),
    Wheel(wheel::WheelEvent),
    Display(Option<Display>),
    Surface(SwapChainPanelEvent),
    Attached(Result<(), String>),
    Action(Action),
    Selected(Result<Vec<PathBuf>, String>),
    DropFiles(Vec<PathBuf>),
    DropReady(Vec<PathBuf>),
    Located(Result<Option<Key>, String>, Vec<PathBuf>),
    Album(files::Album, u64, bool),
    Neighbours(Vec<Key>, Option<PathBuf>, loading::Scan),
    BeginDecode(Key),
    Strip(filmstrip::Update),
    Opening(loading::Update),
    Tools(analysis::Update),
    ShowArrows,
    HideArrows,
    ArrowFocus(bool),
    ChromeHover(bool),
    ChromeFocus(bool),
    ReleasePrefetch,
    ReleaseScratch,
    Restored(u64, Key, Result<Box<Prepared>, String>),
    ResumePreload(Key, Option<Vec<Key>>, Option<PathBuf>),
    First(Result<(Key, Box<Prepared>), String>),
    Ready(Key, Result<Load<Box<Prepared>>, String>),
    Drag(Contact),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SurfaceBinding {
    Panel(SwapChainPanelBinding),
    #[cfg(test)]
    Mock(u64),
}

#[derive(Default)]
pub struct Viewer {
    library: library::Library,
    clean_view: bool,
    pending_key: ShortcutScope,
    key_editor: shortcuts::Editor,
    live: live::Live,
    comparison: Option<compare::Comparison>,
    lock_view: bool,
    locked_anchor: Option<(f32, f32)>,
    batch: crate::batch::Handle,
    renderer: Option<Renderer>,
    panel: ElementRef<SwapChainPanel>,
    canvas: ElementRef<Border>,
    inspector_toggle: ElementRef<ToggleButton>,
    focus_inspector_command: bool,
    settings_switches: pages::Switches,
    binding: Option<SurfaceBinding>,
    pending_binding: Option<SurfaceBinding>,
    attaching: bool,
    _observation: Option<ElementObservation>,
    visuals: WindowVisuals,
    scheme: ColorScheme,
    page: Page,
    restarting: bool,
    viewport: (f64, f64),
    viewport_scale: (f32, f32),
    current: Option<Key>,
    cache: Cache,
    direction: i32,
    last_step: Option<std::time::Instant>,
    queue: Vec<Key>,
    neighbours: Option<ComponentTask>,
    checking_neighbours: bool,
    pace: loading::Pace,
    scrub_since: Option<std::time::Instant>,
    decode_delay: Option<ComponentTimer>,
    catalog: files::Catalog,
    strip: filmstrip::Strip,
    explicit: Option<Arc<[PathBuf]>>,
    active_explicit: Option<Arc<[PathBuf]>>,
    // Only an explicit open can advance through the initial selection.
    // Never infer this from a zero step (also used for reloads and clicks).
    opening_file: Option<PathBuf>,
    failed_file: Option<PathBuf>,
    drop_task: Option<ComponentTask>,
    drop_count: Option<usize>,
    reload: bool,
    skipped: Vec<PathBuf>,
    retry: i32,
    navigation: navigation::Navigation,
    wheel: Option<wheel::Subscription>,
    overflow: Option<crate::overflow::Subscription>,
    native_commands: bool,
    command_state: Option<chrome::CommandState>,
    restart_action_attached: bool,
    restart_action_attempts: u8,
    restart_action_in_flight: bool,
    render_status_styled: bool,
    render_status_fg_styled: bool,
    render_status_attempts: u8,
    render_status_in_flight: bool,
    render_status_light: Option<bool>,
    focus_timer: Option<ComponentTimer>,
    context_menu_requested: bool,
    right_wheel_zoom: Arc<AtomicBool>,
    idle: Option<ComponentTimer>,
    restore: fit::Restore,
    last_draw: Option<std::time::Instant>,
    settle_jump: Option<ComponentTimer>,
    predecode: Option<cache::Predecode>,
    first_worker: Option<(PathBuf, ComponentTask)>,
    // Each decoder holds one reference until its last native call returns.
    // Cancellation stops message delivery, not necessarily native work.
    decoders: Arc<()>,
    locator: Option<ComponentTask>,
    worker: Option<(Key, ComponentTask)>,
    requested: Option<Key>,
    controls: Controls,
    idle_mode: Option<Mode>,
    window: isize,
    display_source: Option<display::advanced::Subscription>,
    display_task: Option<ComponentTask>,
    display_timer: Option<ComponentTimer>,
    kind: crate::decode::Container,
    has_gain: bool,
    hdr: bool,
    diagnostics_open: bool,
    detail_expanded: std::collections::BTreeMap<&'static str, bool>,
    status: String,
    status_cache: std::cell::RefCell<Option<chrome::Status>>,
    format: String,
    decoder: String,
    pub(super) last_export_status: Option<String>,
    exif_open: bool,
    exif: Option<String>,
    exif_job: Option<ComponentTask>,
    tab: usize,
    tools: analysis::Tools,
    chrome: chrome::Chrome,
    panels: panels::Panels,
    crop: Option<crop::Crop>,
    file_actions: actions::FileActions,
    error: Option<String>,
    loading: bool,
    opening: loading::Opening,
    opening_at_launch: bool,
    pending: Option<PathBuf>,
    steps: i32,
    magnification: Zoom,
    zoom_motion: Option<zoom::Motion>,
    animations_enabled: bool,
    frame_now: Option<std::time::Instant>,
    frames: Option<ElementObservation>,
    moves: Rc<gesture::Moves>,
    settings_writer: crate::settings::Writer,
    contacts: gesture::Contacts,
}

impl Action {
    // File commands still address the whole document while the crop handles
    // are visible. Only ApplyCrop operates on the selected rectangle.
    fn allowed_while_cropping(self) -> bool {
        matches!(
            self,
            Self::Escape
                | Self::Step(_)
                | Self::Open
                | Self::Batch
                | Self::Reload
                | Self::Page(_)
                | Self::File(_)
                | Self::Filmstrip(None)
                | Self::Fullscreen
                | Self::Zoom(_)
                | Self::Scale(_)
        )
    }
}

const MAX_RESTART_ACTION_ATTEMPTS: u8 = 2;
const MAX_RENDER_STATUS_STYLE_ATTEMPTS: u8 = 2;

#[derive(Clone, Default)]
struct ShortcutScope(Rc<Cell<Option<PendingKey>>>);

struct PendingKey {
    action: Action,
    allowed: Arc<AtomicBool>,
}

impl PartialEq for ShortcutScope {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl ShortcutScope {
    fn wrap(&self, kind: FocusKind, control: impl Into<View>) -> Border {
        let pending = self.0.clone();
        Border::new()
            .on_preview_key_down(RoutedCallback::new(move |_| {
                if let Some(decision) = pending.take()
                    && !kind.allows(decision.action, true)
                {
                    decision.allowed.store(false, Ordering::Relaxed);
                }
                false // let the focused control handle its own editing keys
            }))
            .content(control)
    }
}

impl Viewer {
    fn shortcut_scope(&self, kind: FocusKind, control: impl Into<View>) -> Border {
        self.pending_key.wrap(kind, control)
    }

    // Reactor exposes Slider.StepFrequency (pointer snapping), but not
    // RangeBase.SmallChange. Keep the release's ten-unit arrow increments
    // independent of snapping, and let WinUI handle Home/End and paging.
    fn stepped_slider(
        &self,
        ctx: &ViewContext<Self>,
        step: fn(i32) -> Message,
        slider: Slider,
    ) -> Border {
        let sender = ctx.sender();
        self.shortcut_scope(
            FocusKind::Adjust,
            Border::new()
                .on_preview_key_down(RoutedCallback::new(move |key: KeyEventInfo| {
                    if key.modifiers.contains(InputModifiers::ALT) {
                        return false;
                    }
                    match key.key {
                        VirtualKey::LEFT | VirtualKey::DOWN => sender.send(step(-10)),
                        VirtualKey::RIGHT | VirtualKey::UP => sender.send(step(10)),
                        _ => false,
                    }
                }))
                .content(slider),
        )
    }

    fn frame_now(&self) -> std::time::Instant {
        self.frame_now.unwrap_or_else(std::time::Instant::now)
    }

    fn sync_frames(&mut self, ctx: &ComponentContext<Self>) {
        // Keep a burst on one subscription until a frame has no input.
        let active = self.moves.pending()
            || self.moves.sampled.get()
            || self.zoom_motion.is_some()
            || self.panels.moving()
            || self
                .renderer
                .as_ref()
                .is_some_and(Renderer::pending_present);
        self.moves.observing.set(active);
        if !active {
            self.frames = None;
        } else if self.frames.is_none() {
            let sender = ctx.sender();
            self.frames = Some(self.panel.observe_surface(move |event| {
                if matches!(event, SwapChainPanelEvent::Rendering) {
                    _ = sender.send(Message::Frame);
                }
            }));
        }
    }

    fn apply_moves(&mut self, ctx: &ComponentContext<Self>) -> Result<(), String> {
        for contact in self.moves.take() {
            self.handle(Message::Drag(contact), ctx)?;
        }
        if let Some(point) = self.moves.crop.take() {
            self.handle(Message::Crop(crop::Update::Move(point)), ctx)?;
        }
        if let Some(value) = self.moves.split.take() {
            self.handle(Message::Tools(analysis::Update::Position(value)), ctx)?;
        }
        if let Some(value) = self.moves.pair_divider.take() {
            self.update_pair(ctx, compare::Update::Divider(value))?;
        }
        Ok(())
    }

    fn draw_inner(&mut self, mark_analysis_dirty: bool) -> Result<(), String> {
        self.invalidate_pair_probe();
        let zoom = self.zoom();
        if let Some(renderer) = &mut self.renderer {
            renderer.set_compare_scale(match self.magnification {
                Zoom::Fit => crate::renderer::CompareScale::Fit,
                Zoom::Fill => crate::renderer::CompareScale::Fill,
                _ => crate::renderer::CompareScale::Pixels,
            });
            renderer.controls = self.controls;
            renderer.cropping = self.crop.is_some();
            renderer.set_heatmap(self.tools.heatmap && self.crop.is_none());
            renderer.highlight = self.tools.highlight();
            renderer.split = if self.crop.is_none() {
                self.tools.split
            } else {
                None
            };
            renderer.draw(zoom)?;
            if let Some(crop) = &mut self.crop
                && let Some(layout) = renderer.image_layout(zoom)
            {
                crop.present(layout, self.viewport, self.viewport_scale);
            }
            self.last_draw = Some(std::time::Instant::now());
            if mark_analysis_dirty {
                self.tools.view_changed();
            }
        }
        Ok(())
    }

    fn draw(&mut self) -> Result<(), String> {
        match self.draw_inner(true) {
            Err(_) if self.can_fallback_from_difference() => self.fallback_from_difference(),
            result => result,
        }
    }

    pub(super) fn draw_preserving_analysis(&mut self) -> Result<(), String> {
        self.draw_inner(false)
    }

    fn reset_for_device_lost(&mut self) -> (Option<SurfaceBinding>, Option<PathBuf>) {
        self.cancel_worker();
        self.comparison = None;
        if let Some(job) = self.locator.take() {
            job.cancel();
        }
        if let Some(job) = self.neighbours.take() {
            job.cancel();
        }
        self.restore.cancel();
        self.live.reset();
        self.strip.stop();
        self.queue.clear();
        self.settle_jump = None;
        self.decode_delay = None;
        self.checking_neighbours = false;
        self.idle = None;
        self.zoom_motion = None;
        self.crop = None;
        self.cache = Cache::default();
        self.tools.clear();
        self.loading = false;
        self.opening_at_launch = false;
        self.attaching = false;
        let first_path = self.first_worker.take().map(|(path, task)| {
            task.cancel();
            path
        });
        let requested_path = self.requested.take().map(|k| k.path).or(first_path);
        let resume_path = self
            .pending
            .take()
            .or(requested_path)
            .or_else(|| self.current.as_ref().map(|k| k.path.clone()));
        let previous_binding = self.binding.take().or_else(|| self.pending_binding.take());
        self.renderer = None;
        self.status_cache.get_mut().take();
        (previous_binding, resume_path)
    }

    fn apply_device_lost_recovery<T>(
        &mut self,
        rebuild: impl FnOnce(u32, u32) -> Option<T>,
        commit: impl FnOnce(&mut Self, T),
    ) -> bool {
        let w = (self.viewport.0 * self.viewport_scale.0 as f64)
            .round_ties_even()
            .max(1.0) as u32;
        let h = (self.viewport.1 * self.viewport_scale.1 as f64)
            .round_ties_even()
            .max(1.0) as u32;
        let (previous_binding, resume_path) = self.reset_for_device_lost();
        self.pending_binding = previous_binding;
        let Some(rebuilt) = rebuild(w, h) else {
            self.pending = None;
            self.reload = false;
            return false;
        };
        commit(self, rebuilt);
        self.attaching = true;
        if let Some(path) = resume_path {
            self.reload = true;
            self.pending = Some(path);
        } else {
            self.reload = false;
        }
        self.error = None;
        true
    }

    fn recover_device_lost(&mut self, ctx: &ComponentContext<Self>) -> bool {
        if !self.renderer.as_ref().is_some_and(Renderer::device_lost) {
            return false;
        }
        let viewport = self.viewport;
        let scale = self.viewport_scale;
        let panel = self.panel.clone();
        self.apply_device_lost_recovery(
            move |w, h| {
                let mut renderer = Renderer::new(w, h).ok()?;
                renderer.set_panel(viewport, scale.0, scale.1).ok()?;
                let sender = ctx.sender();
                if !panel.request_set_swap_chain(renderer.swap_chain(), move |result| {
                    _ = sender.send(Message::Attached(
                        result.map_err(|e| format!("{} · {e:?}", tr!(SurfaceHdrHost))),
                    ));
                }) {
                    return None;
                }
                Some(renderer)
            },
            |viewer, renderer| viewer.renderer = Some(renderer),
        )
    }

    fn has_viewport(&self) -> bool {
        self.viewport.0 > 0.0
            && self.viewport.1 > 0.0
            && self.viewport_scale.0 > 0.0
            && self.viewport_scale.1 > 0.0
    }

    fn apply_rebuild_renderer<T>(
        &mut self,
        rebuild: impl FnOnce(u32, u32) -> Result<T, String>,
        commit: impl FnOnce(&mut Self, T),
    ) -> Result<(), String> {
        if !self.has_viewport() {
            return Err(tr!(ExceptionImageDisplayAreaNotReady).into());
        }
        let (width, height) = self.viewport;
        let (scale_x, scale_y) = self.viewport_scale;
        let w = (width * scale_x as f64).round_ties_even().max(1.0) as u32;
        let h = (height * scale_y as f64).round_ties_even().max(1.0) as u32;
        let rebuilt = rebuild(w, h)?;
        commit(self, rebuilt);
        if let Some(binding) = self.binding.take() {
            self.pending_binding = Some(binding);
        }
        self.attaching = true;
        Ok(())
    }

    fn rebuild_renderer(&mut self, ctx: &ComponentContext<Self>) -> Result<(), String> {
        let viewport = self.viewport;
        let (scale_x, scale_y) = self.viewport_scale;
        let panel = self.panel.clone();
        self.apply_rebuild_renderer(
            move |w, h| {
                let mut renderer = Renderer::new(w, h)?;
                renderer.set_panel(viewport, scale_x, scale_y)?;
                let sender = ctx.sender();
                if !panel.request_set_swap_chain(renderer.swap_chain(), move |result| {
                    _ = sender.send(Message::Attached(
                        result.map_err(|e| format!("{} · {e:?}", tr!(SurfaceHdrHost))),
                    ));
                }) {
                    return Err(tr!(ExceptionImageDisplayAreaNotReady).into());
                }
                Ok(renderer)
            },
            |viewer, renderer| viewer.renderer = Some(renderer),
        )
    }

    fn finish_attached(&mut self, result: Result<(), String>) -> Result<Option<PathBuf>, String> {
        self.attaching = false;
        if let Err(e) = result {
            self.predecode = None;
            if let Some(binding) = self.binding.take() {
                self.pending_binding = Some(binding);
            }
            return Err(e);
        }
        if self.binding.is_none() {
            self.binding = self.pending_binding.take();
        } else {
            self.pending_binding = None;
        }
        if !self.loading {
            Ok(self.pending.take())
        } else {
            Ok(None)
        }
    }

    pub(super) fn reset_restart_action(&mut self) {
        self.restart_action_attached = false;
        self.restart_action_attempts = 0;
        self.restart_action_in_flight = false;
    }

    fn restart_banner_visible(&self) -> bool {
        self.page == Page::Settings
            && self.controls.prefs.language != crate::i18n::preference()
            && !self.chrome.restart_dismissed
    }

    fn next_restart_action_attempt(&mut self, has_root: bool) -> bool {
        if !self.restart_banner_visible() {
            self.reset_restart_action();
            return false;
        }
        if !self.restart_action_attached
            && !self.restart_action_in_flight
            && self.restart_action_attempts < MAX_RESTART_ACTION_ATTEMPTS
            && has_root
        {
            self.restart_action_in_flight = true;
            true
        } else {
            false
        }
    }

    fn finish_restart_action_attempt(&mut self, attached: bool) {
        self.restart_action_in_flight = false;
        if attached {
            self.restart_action_attached = true;
        } else {
            self.restart_action_attempts = self.restart_action_attempts.saturating_add(1);
        }
    }

    fn matches_system_theme(&self) -> bool {
        match self.controls.prefs.theme {
            WindowTheme::System => true,
            WindowTheme::Light => self.scheme == ColorScheme::Light,
            WindowTheme::Dark => self.scheme != ColorScheme::Light,
        }
    }

    fn render_status_visible(&self) -> bool {
        self.page == Page::Image
            && !self.opening_at_launch
            && self.crop.is_none()
            && self.inspector_visible()
            && self.tab == 0
            && self.diagnostics_open
    }

    fn reset_render_status_style(&mut self) {
        self.render_status_styled = false;
        self.render_status_fg_styled = false;
        self.render_status_attempts = 0;
        self.render_status_in_flight = false;
        self.render_status_light = None;
    }

    fn next_render_status_style_attempt(&mut self, has_root: bool) -> bool {
        if !self.render_status_visible() {
            self.reset_render_status_style();
            return false;
        }
        let light = self.light();
        if self.render_status_light.is_some_and(|prev| prev != light) {
            self.reset_render_status_style();
        }
        if !self.render_status_styled
            && !self.render_status_in_flight
            && self.render_status_attempts < MAX_RENDER_STATUS_STYLE_ATTEMPTS
            && has_root
        {
            self.render_status_in_flight = true;
            true
        } else {
            false
        }
    }

    fn finish_render_status_style_attempt(&mut self, styled: bool, fg_styled: bool) {
        self.render_status_in_flight = false;
        if styled {
            self.render_status_styled = true;
            self.render_status_fg_styled = fg_styled;
            self.render_status_light = Some(self.light());
        } else {
            self.render_status_attempts = self.render_status_attempts.saturating_add(1);
        }
    }

    fn surface(
        &mut self,
        event: SwapChainPanelEvent,
        ctx: &ComponentContext<Self>,
    ) -> Result<(), String> {
        let SwapChainPanelEvent::Metrics {
            binding,
            width,
            height,
            scale_x,
            scale_y,
        } = event
        else {
            return Ok(());
        };
        if width <= 0.0 || height <= 0.0 || scale_x <= 0.0 || scale_y <= 0.0 {
            return Ok(());
        }
        let resized = self.viewport != (width, height) || self.viewport_scale != (scale_x, scale_y);
        if !resized
            && self.renderer.is_some()
            && self.binding == Some(SurfaceBinding::Panel(binding))
        {
            return Ok(());
        }
        if resized {
            self.finish_zoom();
        }
        self.viewport = (width, height);
        self.viewport_scale = (scale_x, scale_y);
        let w = (width * scale_x as f64).round_ties_even().max(1.0) as u32;
        let h = (height * scale_y as f64).round_ties_even().max(1.0) as u32;
        let renderer = match &mut self.renderer {
            Some(renderer) => renderer,
            None => self.renderer.insert(Renderer::new(w, h)?),
        };
        renderer.set_panel(self.viewport, scale_x, scale_y)?;
        if resized && matches!(self.magnification, Zoom::Fit | Zoom::Fill) {
            renderer.center();
        }
        let binding = SurfaceBinding::Panel(binding);
        if self.binding != Some(binding) {
            let sender = ctx.sender();
            if !self
                .panel
                .request_set_swap_chain(renderer.swap_chain(), move |result| {
                    _ = sender.send(Message::Attached(
                        result.map_err(|e| format!("{} · {e:?}", tr!(SurfaceHdrHost))),
                    ));
                })
            {
                return Err(tr!(ExceptionImageDisplayAreaNotReady).into());
            }
            self.binding = Some(binding);
            self.pending_binding = None;
            self.attaching = true;
        }
        self.draw()
    }

    fn apply_open_files(
        &mut self,
        paths: Vec<PathBuf>,
        has_renderer: bool,
        rebuild: impl FnOnce(&mut Self) -> Result<(), String>,
    ) -> Option<PathBuf> {
        let path = paths.first().cloned()?;
        // Preserve the source album until the new selection has actually
        // opened. On a decode error the active filtered list is restored.
        self.library.stop();
        // An explicit open can target the current image again.
        // Reload it and reset zoom even when its file key matches.
        self.reload = true;
        self.opening_file = Some(path.clone());
        self.explicit = (paths.len() > 1).then(|| Arc::from(paths));
        self.steps = 0;
        self.skipped.clear();
        if (!has_renderer || (self.binding.is_none() && !self.attaching)) && self.has_viewport() {
            match rebuild(self) {
                Ok(()) => {
                    self.pending = Some(path);
                    self.error = None;
                }
                Err(e) => {
                    self.pending = None;
                    self.reload = false;
                    self.error = Some(e);
                }
            }
            return None;
        }
        if self.loading || self.binding.is_none() || !has_renderer {
            self.pending = Some(path);
            None
        } else {
            Some(path)
        }
    }

    fn open_files(&mut self, ctx: &ComponentContext<Self>, paths: Vec<PathBuf>) {
        let has_renderer = self.renderer.is_some();
        if let Some(path) =
            self.apply_open_files(paths, has_renderer, |viewer| viewer.rebuild_renderer(ctx))
        {
            self.start(ctx, path, 0);
        } else if self.loading && self.pending.is_some() {
            self.interrupt_decode(ctx);
        }
    }

    fn next_selected_file(&mut self) -> Option<PathBuf> {
        let failed = self.opening_file.as_ref()?;
        let next = self.explicit.as_ref()?.get(self.skipped.len() + 1)?.clone();
        self.skipped.push(failed.clone());
        self.opening_file = Some(next.clone());
        Some(next)
    }

    fn start(&mut self, ctx: &ComponentContext<Self>, path: PathBuf, steps: i32) {
        self.library.stop();
        self.loading = true;
        self.opening.clear();
        self.decode_delay = None;
        self.checking_neighbours = false;
        self.settle_jump = None;
        self.strip.stop();
        self.error = None;
        self.queue.clear();
        if let Some(job) = self.neighbours.take() {
            job.cancel();
        }
        let now = self.frame_now();
        self.pace = loading::Pace::for_step(
            steps,
            self.last_step
                .map(|last| now.saturating_duration_since(last)),
        );
        if self.pace != loading::Pace::Scrub {
            self.scrub_since = None;
        }
        self.direction = preload_direction(
            self.direction,
            steps,
            self.last_step.is_some_and(|last| {
                now.saturating_duration_since(last) < std::time::Duration::from_millis(650)
            }),
        );
        self.last_step = (steps != 0).then_some(now);
        self.failed_file = None;
        if steps != 0 {
            self.opening_file = None;
        }
        self.retry = files::retry_direction(steps);
        if let Some(first) = self.predecode.take()
            && steps == 0
            && path == first.path
            && !self.reload
            && let Some(renderer) = self.renderer.as_ref()
        {
            let device = renderer.uploader();
            let active = self.decoders.clone();
            let worker = ctx.spawn_background(move |cancel| {
                let _active = active;
                Message::First(first.submit(&device, move || cancel.is_cancelled()))
            });
            self.first_worker = Some((path, worker));
            self.opening.schedule(ctx, self.pace);
            return;
        }
        let catalog = self.catalog.clone();
        let explicit = self.explicit.clone();
        self.locator = Some(ctx.spawn_background(move |cancel| {
            let mut skipped = Vec::new();
            let key = Key::locate(
                &catalog,
                path,
                steps,
                &explicit,
                || cancel.is_cancelled(),
                &mut skipped,
            );
            Message::Located(key, skipped)
        }));
    }

    fn cancel_worker(&mut self) {
        if let Some((_, task)) = self.worker.take() {
            task.cancel();
        }
    }

    fn upload(
        &mut self,
        ctx: &ComponentContext<Self>,
        key: Key,
        prefetch: bool,
    ) -> Result<(), String> {
        // Promote an in-progress neighbour instead of decoding the same file twice.
        if self.worker.as_ref().is_some_and(|(k, _)| k == &key) {
            return Ok(());
        }
        self.cancel_worker();
        let Some(renderer) = self.renderer.as_ref() else {
            if prefetch {
                self.queue.clear();
                return Ok(());
            }
            self.loading = false;
            self.requested = None;
            return Err(tr!(ExceptionImageDisplayAreaNotReady).into());
        };
        let device = renderer.uploader();
        let limit = prefetch.then(|| {
            (
                self.cache.available_for(&self.queue),
                self.controls.prefs.loading.skip_cloud,
            )
        });
        if matches!(limit, Some((0, _))) {
            self.queue.clear();
            return Ok(());
        }
        let target = key.clone();
        let active = self.decoders.clone();
        let task = ctx.spawn_background(move |cancel| {
            let _active = active;
            use crate::decode::Container;
            let kind = Container::from_extension(&target.path);
            let prepare = move || {
                let result = target.prepare(&device, limit, || cancel.is_cancelled());
                Message::Ready(target, result)
            };
            match kind {
                Container::Heif
                | Container::Avif
                | Container::Jxl
                | Container::Exr
                | Container::Radiance => prepare(),
                _ => crate::decode::on_imaging_worker(prepare),
            }
        });
        self.worker = Some((key, task));
        Ok(())
    }

    fn next_prefetch_key(&mut self) -> Option<Key> {
        if self.page == Page::Image
            && !self.loading
            && self.worker.is_none()
            && self.controls.prefs.loading.preload
        {
            while let Some(key) = self.queue.pop() {
                if !self.is_reference_key(&key)
                    && !self.cache.contains(&key)
                    && self.cache.fits(&key, &self.queue)
                {
                    return Some(key);
                }
            }
        }
        None
    }

    fn record_prefetch_over_budget(&mut self, key: &Key, bytes: u64) {
        // Remember only the oversized neighbour so smaller queued neighbours still prefetch.
        self.cache.remember_size(key, bytes);
    }

    fn prefetch(&mut self, ctx: &ComponentContext<Self>) {
        if let Some(key) = self.next_prefetch_key() {
            _ = self.upload(ctx, key, true);
        }
        self.load_strip(ctx);
    }

    fn can_toggle_strip(&self) -> bool {
        self.current.is_some() && self.crop.is_none() && self.strip.album.paths.len() > 1
    }

    fn strip_visible(&self) -> bool {
        self.can_toggle_strip() && !self.chrome.fullscreen() && self.controls.prefs.filmstrip
    }

    fn load_strip(&mut self, ctx: &ComponentContext<Self>) {
        if self.page == Page::Image
            && !self.loading
            && (self.neighbours.is_none() || self.checking_neighbours)
            && self.strip_visible()
        {
            self.strip.load(
                ctx,
                self.controls.prefs.loading.skip_cloud,
                &self.queue,
                self.worker.as_ref().map(|(key, _)| key),
                self.settle_jump.is_some() || self.checking_neighbours,
            );
        }
    }

    // Don't wait for obsolete texture uploads on a burst. Once two native
    // decoders overlap, coalesce further requests until one returns. Location
    // is deliberately allowed to finish so steps use the resolved target.
    fn interrupt_decode(&mut self, ctx: &ComponentContext<Self>) {
        if !self.loading || (self.steps == 0 && self.pending.is_none()) || self.binding.is_none() {
            return;
        }
        // Absolute destinations do not need the previous metadata lookup.
        // Relative steps still need its result as their starting point.
        if self.pending.is_some()
            && let Some(job) = self.locator.take()
        {
            job.cancel();
            self.redirect(ctx, None);
            return;
        }
        if self.decode_delay.take().is_some() {
            let key = self.requested.take();
            self.redirect(ctx, key.as_ref().map(|k| &k.path));
            return;
        }
        if Arc::strong_count(&self.decoders) > 2 {
            return;
        }
        let path = if let Some(key) = self.requested.take() {
            self.cancel_worker();
            key.path
        } else if let Some((path, job)) = self.first_worker.take() {
            job.cancel();
            path
        } else {
            return;
        };
        self.redirect(ctx, Some(&path));
    }

    // Input bursts advance from the last resolved target, including requests
    // that arrived during decode. Avoid showing obsolete frames.
    fn redirect(&mut self, ctx: &ComponentContext<Self>, path: Option<&PathBuf>) -> bool {
        let steps = std::mem::take(&mut self.steps);
        if let Some(chosen) = self.pending.take() {
            self.start(ctx, chosen, steps);
            true
        } else if steps != 0
            && let Some(path) = path.or(self.current.as_ref().map(|k| &k.path))
        {
            self.start(ctx, path.clone(), steps);
            true
        } else {
            false
        }
    }

    fn present_target(&mut self, ctx: &ComponentContext<Self>, key: Key) -> Result<(), String> {
        self.restore.cancel();
        _ = self.stop_live();
        let cached = self.cache.take(&key);
        let cached = if !self.reload && self.is_reference_key(&key) {
            self.renderer
                .as_mut()
                .and_then(Renderer::take_reference)
                .or(cached)
        } else {
            cached
        };
        if self.reload {
            self.cancel_worker();
        }
        if let Some(texture) =
            cached.filter(|t| !(self.reload || self.comparing() && t.cached_frame()))
        {
            if self
                .worker
                .as_ref()
                .is_some_and(|(active, _)| !self.ahead_of_hit(&key, active))
            {
                self.cancel_worker();
            }
            self.show(ctx, key, texture)?;
        } else {
            self.requested = Some(key.clone());
            self.upload(ctx, key, false)?;
            self.opening.schedule(ctx, self.pace);
        }
        Ok(())
    }

    fn show(
        &mut self,
        ctx: &ComponentContext<Self>,
        key: Key,
        texture: Texture,
    ) -> Result<(), String> {
        self.loading = false;
        if self.opening_file.take().is_some() {
            self.library.reset();
        }
        self.live.reset();
        self.moves.split.take();
        self.moves.crop.take();
        self.status_cache.get_mut().take();
        self.has_gain = texture.has_gain();
        self.hdr = texture.is_hdr();
        if let Some(job) = self.exif_job.take() {
            job.cancel();
        }
        self.exif = None;
        self.detail_expanded.remove("FileName");
        self.last_export_status = None;
        self.kind = texture.kind;
        let (label, decoder) = self.kind.description(&key.path);
        self.decoder = decoder;
        self.format = texture.format_name(&label);
        let size = if key.length >= 1048576 {
            format!("{:.1} MB", key.length as f64 / 1048576.)
        } else {
            format!("{:.1} KB", key.length as f64 / 1024.)
        };
        let (width, height) = texture.dimensions();
        self.library.remember(ctx, &key, &texture);
        if let Some(preview) = &texture.thumbnail {
            self.strip.remember(&key, preview);
        }
        self.status = format!("{} · {width} × {height} · {size}", self.format);
        let anchor = self.switch_anchor();
        let shared_reference = !self.reload && self.is_reference_key(&key);
        let renderer = self
            .renderer
            .as_mut()
            .ok_or(tr!(ExceptionImageDisplayAreaNotReady))?;
        let last = if shared_reference {
            renderer.select_shared_reference(texture)
        } else {
            renderer.select(texture)
        };
        if let Some(crop) = &mut self.crop {
            crop.change_source((width, height));
        }
        let path = key.path.clone();
        let compact = self.can_cache_current();
        let old = self.current.replace(key);
        self.validate_crop_mode();
        self.tools.new_image();
        self.zoom_motion = None;
        if let Some(anchor) = anchor {
            self.restore_view_anchor(anchor);
        } else {
            self.magnification = Zoom::Fit;
        }
        self.contacts = Default::default();
        _ = self.canvas.request_focus();
        self.draw()?;
        if let (Some(old), Some(mut previous)) = (old, last)
            && self.controls.prefs.loading.preload
            && !crate::files::index::same_path(&old.path, &path)
            && old
                .path
                .parent()
                .zip(path.parent())
                .is_some_and(|(a, b)| crate::files::index::same_path(a, b))
        {
            // Present the destination first. Keep the previous fit and
            // actual-size views without displacing the next full upload.
            if compact
                && let Some(renderer) = &self.renderer
                && renderer.cache_fit(&mut previous)
            {
                renderer.trim_allocations();
            }
            // The previous view can leave at 100% after its trim timer fired.
            // A cache hit on the next page schedules no new upload.
            if previous.can_cache_fit() && self.idle.is_none() {
                self.idle = Some(
                    ctx.set_timeout(std::time::Duration::from_secs(2), Message::ReleaseScratch),
                );
            }
            self.cache.leave(old, previous);
        }
        self.schedule_neighbours(ctx, path);
        self.live.probe(
            ctx,
            self.current.as_ref().unwrap().clone(),
            self.kind,
            self.controls.prefs.loading.skip_cloud,
        );
        if !self.skipped.is_empty() {
            self.file_actions
                .notify(ctx, &tr!(SkippedImages, self.skipped.len()));
        }
        self.skipped.clear();
        Ok(())
    }

    fn schedule_neighbours(&mut self, ctx: &ComponentContext<Self>, path: PathBuf) {
        self.checking_neighbours = false;
        self.settle_jump = None;
        self.queue.clear();
        let loading = self.controls.prefs.loading;
        let explicit = self.explicit.clone();
        if let Some(previous) = self.neighbours.take() {
            previous.cancel();
        }
        let catalog = self.catalog.clone();
        let force = std::mem::take(&mut self.reload);
        let budget = self
            .renderer
            .as_ref()
            .filter(|_| loading.preload)
            .map(|r| r.budget_query(&self.cache, loading.radius, self.direction));
        let current = self.current.clone();
        self.neighbours = Some(ctx.spawn_background(move |cancel| {
            let album = catalog
                .album(&path, &explicit, force, || cancel.is_cancelled())
                .unwrap_or_default();
            let budget = budget.map_or(0, |query| query());
            let fixed =
                budget > 0 && !cancel.is_cancelled() && current.is_some_and(|k| k.on_fixed_disk());
            Message::Album(album, budget, fixed)
        }));
        self.active_explicit = self.explicit.clone();
    }

    fn mode(&self) -> Mode {
        if self.current.is_none() {
            return self
                .idle_mode
                .unwrap_or(self.controls.prefs.mode)
                .effective(true, true);
        }
        self.controls.prefs.mode.effective(self.hdr, self.has_gain)
    }

    fn refresh(&mut self, ctx: &ComponentContext<Self>) {
        if let Some(task) = self.display_task.take() {
            task.cancel();
        }
        self.display_timer = None;
        let window = self.window;
        if window != 0 {
            let info = self.display_source.as_ref().and_then(|s| s.read().ok());
            self.display_task =
                Some(ctx.spawn_background(move |_| Message::Display(Display::query(window, info))));
        }
    }

    fn canvas_menu_visible(&self) -> bool {
        self.page == Page::Image && self.current.is_some() && self.crop.is_none()
    }

    fn sync_canvas_menu(&mut self, has_root: bool, schedule: impl FnOnce() -> bool) {
        // Reactor retains the flyout when only the current image changes.
        // Decorate it after the menu mounts or the XamlRoot becomes available.
        if self.canvas_menu_visible() {
            if has_root && !self.context_menu_requested {
                self.context_menu_requested = schedule();
            }
        } else if self.context_menu_requested {
            self.context_menu_requested = false;
            if let Some(menu) = &self.overflow {
                menu.canvas_menu.clear();
            }
        }
    }

    fn handle(&mut self, message: Message, ctx: &ComponentContext<Self>) -> Result<(), String> {
        if self.peeking()
            && matches!(
                message,
                Message::Action(_)
                    | Message::Selected(_)
                    | Message::DropFiles(_)
                    | Message::Strip(filmstrip::Update::Jump(_))
            )
        {
            self.update_pair(ctx, compare::Update::Peek(false))?;
        }
        if matches!(message, Message::Crop(crop::Update::End))
            && let Some(point) = self.moves.crop.take()
        {
            self.handle(Message::Crop(crop::Update::Move(point)), ctx)?;
        }
        // Restore the canvas menu even if a page or modal consumes the release.
        if matches!(message, Message::Drag(Contact::Up(_) | Contact::Cancel))
            && let Some(menu) = &self.overflow
        {
            menu.canvas_menu.resume();
        }
        // A slow shell drop must not supersede a later open, navigation or
        // page change. ComponentTask cancellation also discards queued results.
        if matches!(
            message,
            Message::DropFiles(_)
                | Message::Selected(_)
                | Message::Library(library::Update::Open | library::Update::Apply)
                | Message::Action(
                    Action::Open | Action::Step(_) | Action::Reload | Action::Page(_)
                )
                | Message::Strip(filmstrip::Update::Jump(_))
        ) {
            if let Some(task) = self.drop_task.take() {
                task.cancel();
            }
            self.drop_count = None;
        }
        if matches!(message, Message::DropFiles(_) | Message::DropReady(_))
            && (self.page != Page::Image || self.file_actions.modal() || self.file_actions.busy())
        {
            return Ok(());
        }
        // The export overlay owns interaction until the temporary file is closed.
        // Keep window, display and background completion events flowing.
        if self.file_actions.exporting()
            && !matches!(message, Message::Action(Action::Refresh))
            && matches!(
                message,
                Message::Action(_)
                    | Message::Selected(_)
                    | Message::Crop(_)
                    | Message::Drag(_)
                    | Message::ZoomSliderStep(_)
                    | Message::PeakSliderStep(_)
            )
        {
            return Ok(());
        }
        // Analysis, motion and crop tools all depend on one full-width
        // source projection. Return to B before entering those workspaces.
        if matches!(
            message,
            Message::Action(
                Action::ComparePhotos
                    | Action::Analysis
                    | Action::Inspector
                    | Action::Crop
                    | Action::PlayMotion
                    | Action::Page(_)
            )
        ) {
            self.library.open = false;
            self.clean_view = false;
        }
        if self.comparing()
            && matches!(
                message,
                Message::Action(Action::Analysis | Action::Tab(1..) | Action::Crop)
            )
            && self.page == Page::Image
        {
            self.exit_comparison()?;
        }
        match message {
            Message::RequestFrame => {}
            Message::Frame => {
                let last_draw = self.last_draw;
                self.moves.sampled.set(self.moves.pending());
                self.apply_moves(ctx)?;
                self.zoom_frame()?;
                if last_draw == self.last_draw
                    && let Some(renderer) = &mut self.renderer
                {
                    renderer.present()?;
                }
            }
            Message::SettingsError(error) => return Err(error),
            Message::Library(event) => self.library_event(ctx, event)?,
            Message::Action(Action::Rate(n)) => {
                self.library_event(ctx, library::Update::Rating(n))?
            }
            Message::Action(Action::Library)
                if self.crop.is_none() && !self.chrome.fullscreen() =>
            {
                self.library.open = !self.library.open;
                _ = self.canvas.request_focus();
            }
            Message::Action(Action::Library) => {}
            Message::Action(Action::Clean) if self.current.is_some() && self.crop.is_none() => {
                self.library.open = false;
                if self.comparing() {
                    self.exit_comparison()?;
                }
                self.stop_live()?;
                if self.tools.heatmap || self.tools.split.is_some() {
                    self.update_analysis(ctx, analysis::Update::ResetAssist)?;
                }
                let leave = self.clean_view && self.chrome.target_fullscreen();
                self.clean_view = !leave;
                self.request_fullscreen(ctx, !leave)?;
                self.navigation.show(ctx);
            }
            Message::Action(Action::Clean) => {}
            Message::KeyEdit(edit) => self.edit_key(edit, ctx)?,
            Message::ZoomSlider(_) | Message::ZoomSliderStep(_)
                if self.page != Page::Image || self.file_actions.modal() => {}
            Message::ZoomSlider(value) => {
                self.navigation.show(ctx);
                self.slide_zoom(value)?;
            }
            // Read the current value on dispatch so key repeats accumulate.
            Message::ZoomSliderStep(delta) => {
                let percent = self.zoom_percent().clamp(1., 800.);
                let next = (percent + delta as f64).clamp(1., 800.);
                if next != percent {
                    self.navigation.show(ctx);
                    self.slide_zoom(next as f32 / 100.)?;
                }
            }
            Message::PeakSliderStep(delta) => {
                let peak = self.controls.target();
                let next = (peak + delta as f32).clamp(100., 4000.);
                if next != peak {
                    return self.handle(Message::Action(Action::Target(Some(next))), ctx);
                }
            }
            Message::Shortcut(action, allowed) => {
                if allowed.load(Ordering::Relaxed) && !self.file_actions.modal() {
                    if matches!(action, Action::File(actions::Command::Copy))
                        && self
                            .overflow
                            .as_ref()
                            .is_some_and(|menu| menu.focused_has_selected_text())
                    {
                        return Ok(());
                    }
                    if matches!(action, Action::PlayMotion)
                        && self
                            .overflow
                            .as_ref()
                            .is_some_and(|menu| menu.focused_consumes_space())
                    {
                        return Ok(());
                    }
                    return self.handle(Message::Action(action), ctx);
                }
            }
            Message::Restored(id, key, result) => self.finish_restore(ctx, id, key, result)?,
            // A pointer-opened menu can still leave keyboard focus on the
            // canvas. Let Escape dismiss More before exiting the current tool.
            Message::Action(Action::Escape)
                if self.page == Page::Image
                    && !self.file_actions.modal()
                    && self
                        .overflow
                        .as_ref()
                        .is_some_and(|menu| menu.close_if_open()) => {}
            Message::Action(Action::Escape) if self.library.open => {
                self.library_event(ctx, library::Update::Close)?;
            }
            // Escape closes crop tools first. A second press leaves fullscreen.
            Message::Action(Action::Crop | Action::Escape)
                if self.page == Page::Image && self.crop.is_some() =>
            {
                // Cancel stays available even when the next file has only a
                // cached frame. Never open a deferred save after cancellation.
                self.restore.pending = None;
                self.toggle_crop(ctx)?;
            }
            Message::Action(
                a @ (Action::Crop
                | Action::ComparePhotos
                | Action::PlayMotion
                | Action::File(
                    actions::Command::Copy
                    | actions::Command::Save
                    | actions::Command::Export
                    | actions::Command::ApplyCrop,
                )),
            ) if self.defer_until_restored(a) => {}
            Message::Action(Action::Escape) if self.restore.pending.is_some() => {
                self.restore.pending = None;
            }
            Message::Live(generation, update) => self.update_live(ctx, generation, update)?,
            Message::Crop(update) => {
                if matches!(update, crop::Update::Reset)
                    && self.crop.as_ref().is_some_and(|c| c.pixels().is_none())
                {
                    // Restore enough visible image for a usable frame even at 1% zoom.
                    self.set_zoom_target(false, Zoom::Fit, (0., 0.))?;
                }
                if let Some(crop) = &mut self.crop {
                    crop.change(update);
                }
            }
            Message::Action(Action::Crop)
                if self.page == Page::Image && !self.loading && !self.chrome.fullscreen() =>
            {
                self.stop_live()?;
                self.toggle_crop(ctx)?
            }
            Message::Action(action) if self.crop.is_some() && !action.allowed_while_cropping() => {}
            Message::Drag(_) | Message::Wheel(..) if self.crop.is_some() => {}
            Message::Scheme(scheme) => self.scheme = scheme,
            Message::Restart => {
                if self.page != Page::Settings
                    || self.restarting
                    || self.controls.prefs.language == crate::i18n::preference()
                {
                    return Ok(());
                }
                if self.batch.busy() {
                    return Err(tr!(CloseBatch).into());
                }
                if self.file_actions.busy() {
                    return Err(tr!(StatusExportAlreadyInProgress).into());
                }
                self.settings_writer
                    .flush()
                    .map_err(|e| format!("{} · {e}", tr!(SettingsFailed)))?;
                let launch = || -> std::io::Result<()> {
                    let mut process = std::process::Command::new(std::env::current_exe()?);
                    // Restarting a secondary window must also leave the primary alone.
                    process.arg("--new-window");
                    if let Some(key) = &self.current
                        && key.path.is_file()
                    {
                        process.arg(&key.path);
                    }
                    // A language restart must not redirect to this closing window.
                    let hwnd = windows::Win32::Foundation::HWND(self.window as _);
                    let primary = crate::activation::unpublish(hwnd);
                    if let Err(error) = process.spawn() {
                        if primary {
                            crate::activation::publish(hwnd);
                        }
                        return Err(error);
                    }
                    Ok(())
                };
                launch().map_err(|e| format!("{} · {e}", tr!(RestartError)))?;
                self.restarting = true;
                _ = ctx.close_window();
            }
            Message::Preference(change) => {
                if self.page == Page::Settings {
                    self.change_preference(ctx, change)?;
                }
            }
            Message::Action(Action::Page(page)) => {
                self.stop_live()?;
                self.go_to(ctx, page)?
            }
            Message::Action(Action::Escape) if self.page != Page::Image => {
                self.go_to(ctx, Page::Image)?
            }
            Message::Action(_) | Message::Drag(_) | Message::Wheel(..) | Message::Selected(_)
                if self.page != Page::Image => {}
            Message::Pair(update) => self.update_pair(ctx, update)?,
            Message::Action(Action::ComparePhotos) => self.toggle_comparison(ctx)?,
            Message::Action(Action::LockView) => self.toggle_view_lock(ctx),
            Message::CompareExif(enabled) => self.set_comparison_exif(ctx, enabled),
            Message::ReferenceExif(key, text) => self.reference_exif(key, text),
            Message::File(update) => self.update_file(ctx, update)?,
            Message::Action(Action::File(command)) => self.command(ctx, command)?,
            Message::Tools(update) => self.update_analysis(ctx, update)?,
            Message::Size(size) => {
                if size.width > 0. {
                    let minimum = size.width <= 420. && display::at_minimum_width(self.window);
                    self.chrome.resize(size.width, size.height, minimum);
                }
            }
            Message::Window(window) => {
                let sender = ctx.completion();
                self.context_menu_requested = false;
                self.overflow = crate::overflow::subscribe(window, move || {
                    _ = sender.clone().complete(Message::SyncCommands);
                })
                .ok();
                self.window = window;
                let completion = ctx.completion();
                let right_wheel = self.right_wheel_zoom.clone();
                let sub = wheel::subscribe(move |event| {
                    // PointerReleased can arrive before the queued zoom update.
                    if event.right_zoom() {
                        right_wheel.store(true, Ordering::Relaxed);
                    }
                    _ = completion.clone().complete(Message::Wheel(event));
                });
                self.wheel = sub.ok();
                let completion = ctx.completion();
                self.display_source = display::advanced::Subscription::new(window, move || {
                    _ = completion
                        .clone()
                        .complete(Message::WindowEvent(display::WindowEvent::Output));
                })
                .ok();
                self.refresh(ctx);
            }
            Message::Wheel(event) => {
                if self.file_actions.modal()
                    || (self.library.open && self.library.hover.get())
                    || self.overflow.as_ref().is_some_and(|menu| menu.is_open())
                {
                    return Ok(());
                }
                let narrow_inspector = (self.chrome.width - 32.).clamp(240., 324.) + 12.;
                if self.inspector_visible()
                    && !self.chrome.wide()
                    && f64::from(event.position.X) >= self.viewport.0 - narrow_inspector
                {
                    return Ok(());
                }
                if self.strip_visible()
                    && !event.horizontal
                    && let Some((_, y)) = self.navigation.local_point(
                        event.position,
                        (self.viewport.0, self.viewport.1 + filmstrip::HEIGHT),
                    )
                    && y >= self.viewport.1
                {
                    self.strip.wheel(event.delta);
                    return Ok(());
                }
                let Some(point) = self.navigation.local_point(event.position, self.viewport) else {
                    return Ok(());
                };
                if self.current.is_none() {
                    return Ok(());
                }
                if self.comparison_exif_open() && point.1 < self.comparison_panel_height() + 80. {
                    return Ok(());
                }
                match gesture::classify_wheel(event, self.controls.prefs.pinch, self.can_pan()) {
                    gesture::TouchpadAction::Ignore => {}
                    gesture::TouchpadAction::Pinch(delta) => {
                        self.navigation.show(ctx);
                        self.wheel_zoom(delta, point)?;
                    }
                    gesture::TouchpadAction::Pan(dx, dy) => {
                        self.navigation.show(ctx);
                        self.pan_touchpad(dx, dy, point.0)?;
                    }
                    gesture::TouchpadAction::RightWheelZoom(delta) => {
                        self.navigation.show(ctx);
                        self.wheel_zoom(delta, point)?;
                    }
                    gesture::TouchpadAction::MouseWheel => {
                        self.navigation.show(ctx);
                        match self.navigation.wheel(
                            event.delta,
                            event.ctrl,
                            self.controls.prefs.wheel_zoom,
                        ) {
                            navigation::Wheel::Zoom => self.wheel_zoom(event.delta, point)?,
                            navigation::Wheel::Step(steps) => {
                                self.handle(Message::Action(Action::Step(steps)), ctx)?
                            }
                            navigation::Wheel::Pending => {}
                        }
                    }
                }
            }
            Message::DiagnosticsExpanded(open) => self.diagnostics_open = open,
            Message::ExifExpanded(open) => self.exif_open = open,
            Message::DetailExpanded(id, open) => {
                self.detail_expanded.insert(id, open);
            }
            Message::Exif(key, text) => {
                if self.current.as_ref() == Some(&key) {
                    self.exif = Some(text);
                    self.exif_job = None;
                }
            }
            Message::WindowEvent(display::WindowEvent::OpenFiles(paths)) => {
                crate::activation::activate(self.window);
                self.stop_live()?;
                self.go_to(ctx, Page::Image)?;
                self.handle(Message::Selected(Ok(paths)), ctx)?;
            }
            Message::WindowEvent(display::WindowEvent::CloseDialog) => {
                self.file_actions.close_with_window(ctx);
            }
            Message::SyncCommands => self.sync_commands(ctx),
            Message::SyncContextMenu => {
                if self.canvas_menu_visible()
                    && let Some(menu) = &self.overflow
                {
                    menu.enhance_context_menu(&Self::context_menu_specs());
                }
            }
            Message::StyleDeleteDialog => {
                if let Some(menu) = &self.overflow {
                    menu.style_delete_dialog();
                }
            }
            Message::ScrollInspectorTop => {
                if let Some(menu) = &self.overflow {
                    menu.scroll_inspector_top();
                }
            }
            Message::AttachRestartAction => {
                if self.restart_banner_visible()
                    && !self.restart_action_attached
                    && let Some(menu) = &self.overflow
                {
                    let sink = ctx.completion();
                    let attached =
                        menu.attach_restart_action(tr!(SettingsRestartNow_Content), move || {
                            _ = sink.clone().complete(Message::Restart);
                        });
                    self.finish_restart_action_attempt(attached);
                } else {
                    self.restart_action_in_flight = false;
                }
            }
            Message::StyleRenderStatus => {
                if self.render_status_visible()
                    && (!self.render_status_styled
                        || self.render_status_light != Some(self.light()))
                    && let Some(menu) = &self.overflow
                {
                    let (styled, fg_styled) =
                        menu.style_render_status(self.light(), self.matches_system_theme());
                    self.finish_render_status_style_attempt(styled, fg_styled);
                } else {
                    self.render_status_in_flight = false;
                }
            }
            Message::WindowEvent(display::WindowEvent::HostFocus) => {
                self.focus_timer = None;
                // If focus is still parked on the host after WinUI processes
                // WM_SETFOCUS, XAML will not receive any navigation keys.
                if self.page == Page::Image
                    && self.current.is_some()
                    && !self.file_actions.modal()
                    && display::host_has_focus(self.window)
                {
                    // Never steal focus back to the canvas during a click in the
                    // title bar (e.g. MoreButton) or while any popup/flyout is open
                    // or opening. Wait for pointer release and verify no popup opened.
                    if display::primary_pressed() {
                        self.focus_timer = Some(ctx.set_timeout(
                            std::time::Duration::from_millis(48),
                            Message::WindowEvent(display::WindowEvent::HostFocus),
                        ));
                    } else if crate::overflow::cursor_in_title_bar(self.window) {
                        // A fast click on MoreButton can release before CommandBar.IsOpen
                        // flips. Leave titlebar focus alone so WinUI opens More cleanly.
                    } else if !self
                        .overflow
                        .as_ref()
                        .is_some_and(|menu| menu.focus_if_open())
                    {
                        _ = self.canvas.request_focus();
                    }
                }
            }
            Message::WindowEvent(
                event @ (display::WindowEvent::Settings | display::WindowEvent::Output),
            ) => {
                if matches!(event, display::WindowEvent::Settings) {
                    self.animations_enabled = Self::system_animations();
                }
                self.display_timer = Some(ctx.set_timeout(
                    std::time::Duration::from_millis(180),
                    Message::Action(Action::Refresh),
                ));
            }
            Message::Action(Action::Refresh) => {
                self.status_cache.get_mut().take();
                self.refresh(ctx)
            }
            Message::Display(display) => {
                self.display_task = None;
                let display = display.unwrap_or_default();
                if self.controls.display != display {
                    self.controls.display = display;
                    self.draw()?;
                }
            }
            Message::Surface(event) => self.surface(event, ctx)?,
            Message::Attached(result) => {
                // FocusManager can publish XamlRoot before the title template
                // exists. Retry once after the first surface attaches, even
                // if opening without a file won't change the command state.
                if self.page == Page::Image && !self.native_commands {
                    _ = ctx.run_window(|_| Message::SyncCommands);
                }
                if let Some(path) = self.finish_attached(result)? {
                    self.start(ctx, path, 0);
                } else {
                    self.draw()?;
                }
            }
            Message::Action(Action::PlayMotion) => {
                if self.comparing() && self.live.clip.is_some() {
                    self.exit_comparison()?;
                }
                self.toggle_live(ctx)?
            }
            Message::Action(Action::Escape) if self.live.active() && !self.chrome.fullscreen() => {
                self.stop_live()?
            }
            Message::Action(Action::Escape)
                if self.inspector_visible()
                    && !self.chrome.wide()
                    && !self.file_actions.modal() =>
            {
                // Dismiss only this overlay. Keep the pinned desktop preference.
                self.chrome.narrow_inspector_requested = false;
                self.focus_inspector_command = self.native_commands;
                if !self.native_commands {
                    _ = self.canvas.request_focus();
                }
            }
            Message::Action(Action::Escape) if self.comparing() && !self.file_actions.modal() => {
                self.exit_comparison()?;
            }
            Message::Action(Action::Batch) => self.batch.open(ctx)?,
            Message::Action(Action::Open) => {
                self.stop_live()?;
                if !ctx
                    .run_window(|window| Message::Selected(files::pick(window.as_raw() as isize)))
                {
                    return Err(tr!(PickerError).into());
                }
            }
            Message::Selected(result) => self.open_files(ctx, files::selection(result?)),
            Message::DropFiles(paths) => {
                self.library.stop();
                self.drop_task = Some(ctx.spawn_background(move |cancel| {
                    if let [dir] = paths.as_slice()
                        && dir.is_dir()
                    {
                        return Message::Library(library::Update::Folder(library::folder_start(
                            dir,
                            || cancel.is_cancelled(),
                        )));
                    }
                    Message::DropReady(files::dropped(paths, || cancel.is_cancelled()))
                }));
            }
            Message::DropReady(paths) => {
                self.drop_task = None;
                self.drop_count = Some(paths.len());
                self.open_files(ctx, paths);
            }
            Message::Action(Action::Fullscreen | Action::Escape)
                if self.chrome.target_fullscreen()
                    || (self.current.is_some()
                        && matches!(message, Message::Action(Action::Fullscreen))) =>
            {
                self.request_fullscreen(ctx, !self.chrome.target_fullscreen())?;
            }
            Message::ApplyFullscreen => self.apply_fullscreen(ctx)?,
            Message::Action(Action::Reload) => {
                if !self.loading
                    && let Some(path) = self.current.as_ref().map(|k| k.path.clone())
                {
                    self.cancel_worker();
                    self.cache = Cache::default();
                    if self.renderer.is_none() || (self.binding.is_none() && !self.attaching) {
                        self.rebuild_renderer(ctx)?;
                        self.reload = true;
                        self.pending = Some(path);
                    } else if self.binding.is_none() {
                        self.reload = true;
                        self.pending = Some(path);
                    } else {
                        self.reload = true;
                        self.start(ctx, path, 0);
                    }
                }
            }
            Message::Action(Action::Step(direction)) => {
                if self.loading {
                    self.steps = queued_step(self.steps, direction);
                    self.interrupt_decode(ctx);
                } else if let Some(path) = self.current.as_ref() {
                    self.start(ctx, path.path.clone(), direction);
                }
            }
            Message::BeginDecode(key) => {
                if self.requested.as_ref() == Some(&key) && self.decode_delay.take().is_some() {
                    self.scrub_since = None;
                    self.requested = None;
                    self.present_target(ctx, key)?;
                }
            }
            Message::Located(result, skipped) => {
                self.locator = None;
                if self.redirect(
                    ctx,
                    result
                        .as_ref()
                        .ok()
                        .and_then(Option::as_ref)
                        .map(|k| &k.path),
                ) {
                    return Ok(());
                }
                if result.is_err()
                    && let Some(next) = self.next_selected_file()
                {
                    self.start(ctx, next, 0);
                    return Ok(());
                }
                self.skipped.extend(skipped);
                let key = match result {
                    Ok(Some(key)) => key,
                    Ok(None) => {
                        self.loading = false;
                        return Err(tr!(SkippedEnd, self.skipped.len()));
                    }
                    Err(error) => {
                        self.loading = false;
                        return Err(error);
                    }
                };
                if !files::supported(&key.path) {
                    self.loading = false;
                    return Err(tr!(BadImage).into());
                }
                if self.skipped.last() == Some(&key.path) {
                    self.loading = false;
                    return Err(tr!(SkippedEnd, self.skipped.len()));
                }
                if !self.reload && self.current.as_ref() == Some(&key) {
                    // A step beyond the end keeps the active texture and zoom.
                    self.loading = false;
                    self.schedule_neighbours(ctx, key.path);
                    if !self.skipped.is_empty() {
                        return Err(tr!(SkippedEnd, self.skipped.len()));
                    }
                    return Ok(());
                }
                if self.defer_miss(&key, self.frame_now()) {
                    self.cancel_worker();
                    self.requested = Some(key.clone());
                    self.decode_delay = Some(ctx.set_timeout(
                        std::time::Duration::from_millis(20),
                        Message::BeginDecode(key),
                    ));
                } else {
                    self.present_target(ctx, key)?;
                }
            }
            Message::ChromeHover(v) => {
                self.navigation.hover = v;
                if self.chrome.fullscreen() {
                    self.navigation.show(ctx);
                }
            }
            Message::ChromeFocus(v) => {
                self.navigation.focused = v;
                if self.chrome.fullscreen() {
                    self.navigation.show(ctx);
                }
            }
            Message::ShowArrows => self.navigation.show(ctx),
            Message::HideArrows => self.navigation.expire(ctx),
            Message::ArrowFocus(keyboard) => self.navigation.focus(ctx, keyboard),
            Message::Opening(update) => self.update_opening(ctx, update),
            Message::Strip(update) => {
                match update {
                    filmstrip::Update::Recenter => {
                        self.strip.center();
                        return Ok(());
                    }
                    filmstrip::Update::Jump(path) => {
                        if self.file_actions.modal() {
                            return Ok(());
                        }
                        if !self.loading
                            && self
                                .current
                                .as_ref()
                                .is_some_and(|k| crate::files::index::same_path(&k.path, &path))
                        {
                            return Ok(());
                        }
                        self.steps = 0;
                        if self.loading {
                            self.pending = Some(path);
                            self.interrupt_decode(ctx);
                        } else {
                            self.start(ctx, path, 0);
                        }
                    }
                    filmstrip::Update::Metrics(metrics) => {
                        self.strip.moved(metrics);
                        self.strip.wait_for_idle(ctx);
                    }
                    filmstrip::Update::Idle => self.strip.idle(),
                    filmstrip::Update::Ready(batch) => self.strip.ready(batch),
                }
                self.strip.settle(ctx);
                self.load_strip(ctx);
            }
            Message::Album(album, budget, fixed) => {
                self.neighbours = None;
                if !self.loading {
                    // After a non-adjacent jump in the same album, let the user
                    // finish scrubbing before decoding a new neighbourhood.
                    // The image, cached previews and index are ready immediately.
                    let distance = album.index.abs_diff(self.strip.album.index);
                    let jump = Arc::ptr_eq(&album.paths, &self.strip.album.paths) && distance > 1;
                    let loading = self.controls.prefs.loading;
                    let jump_from = if jump && loading.preload && distance > loading.radius {
                        self.strip.album.target(0).map(PathBuf::from)
                    } else {
                        None
                    };
                    self.cache.set_budget(budget);
                    self.navigation.update(ctx, album.available());
                    let preview = self.renderer.as_ref().and_then(Renderer::thumbnail);
                    self.strip.estimate_width(self.chrome.width);
                    self.strip
                        .select(album, preview, self.controls.prefs.filmstrip);
                    // Publish the directory before any neighbour file opens.
                    // Nearby network files can return well before the rest.
                    if budget > 0 && loading.preload && loading.radius > 0 {
                        if self.pace.pause_near(jump, fixed) {
                            self.pause_scan(ctx, None, jump_from);
                        } else {
                            self.scan_neighbours(ctx, None, jump_from, !fixed);
                        }
                    } else {
                        self.cache.plan(&mut Vec::new(), None);
                    }
                    if self.strip_visible() {
                        self.strip.settle(ctx);
                        self.strip.wait_for_idle(ctx);
                        self.load_strip(ctx);
                    }
                }
            }
            Message::Neighbours(mut keys, jump_from, more) => {
                self.neighbours = None;
                self.checking_neighbours = more != loading::Scan::Done;
                if !self.loading {
                    match more {
                        loading::Scan::Now => {
                            self.scan_neighbours(ctx, Some(keys.clone()), jump_from, false);
                        }
                        loading::Scan::Later => {
                            self.pause_scan(ctx, Some(keys.clone()), jump_from);
                        }
                        loading::Scan::Done => self.cache.plan(&mut keys, jump_from.as_deref()),
                    }
                    if self.strip_visible() {
                        for key in &keys {
                            if let Some(preview) = self.cache.thumbnail(key) {
                                self.strip.seed(&key.path, preview);
                            }
                        }
                    }
                    self.queue = keys;
                    self.prefetch(ctx);
                }
            }
            Message::ResumePreload(key, near, jump_from) => {
                if self.current.as_ref() == Some(&key) && self.settle_jump.take().is_some() {
                    self.scan_neighbours(ctx, near, jump_from, false);
                }
            }
            Message::ReleasePrefetch => {
                self.idle = None;
                // Once a burst of large uploads is over, reclaim the decoder
                // buffer and neighbour surfaces. Keep the current source for
                // zoom, analysis and export until its normal idle deadline.
                if self.prefetch_quiet()
                    && let Some(renderer) = &self.renderer
                {
                    renderer.scratch.release();
                    let pending_neighbours = self.cache.compact(renderer);
                    renderer.trim_allocations();
                    if !pending_neighbours && !renderer.can_cache_active() {
                        return Ok(());
                    }
                }
                self.idle = Some(ctx.set_timeout(
                    std::time::Duration::from_secs(2) - fit::PREFETCH_IDLE,
                    Message::ReleaseScratch,
                ));
            }
            Message::ReleaseScratch => {
                self.idle = None;
                let cache_current = self.can_cache_current();
                if let Some(r) = &mut self.renderer {
                    r.scratch.release();
                    let drawing = self
                        .last_draw
                        .is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(1));
                    if self.worker.is_some()
                        || self.restore.task.is_some()
                        || self.loading
                        || drawing
                        || self.settle_jump.is_some()
                    {
                        // Do not trim in the middle of a gesture, decode or presentation.
                        self.idle = Some(ctx.set_timeout(
                            std::time::Duration::from_secs(1),
                            Message::ReleaseScratch,
                        ));
                    } else {
                        self.cache.compact(r);
                        if cache_current {
                            r.cache_active_fit();
                        }
                        r.trim_allocations();
                    }
                }
            }
            Message::First(result) => {
                let Some((_, task)) = self.first_worker.take() else {
                    return Ok(());
                };
                match result {
                    Ok((key, item)) => {
                        // Reuse the normal completion checks for redirects, scratch
                        // cleanup, texture selection and neighbour scheduling.
                        self.worker = Some((key.clone(), task));
                        self.requested = Some(key.clone());
                        return self.handle(Message::Ready(key, Ok(Load::Ready(item))), ctx);
                    }
                    Err(e) => return self.handle(Message::Located(Err(e), Vec::new()), ctx),
                }
            }
            Message::Ready(key, result) => {
                if let Ok(Load::Ready(item)) = &result
                    && item.needs_cleanup()
                {
                    self.idle = Some(if item.large_upload() {
                        ctx.set_timeout(fit::PREFETCH_IDLE, Message::ReleasePrefetch)
                    } else {
                        ctx.set_timeout(std::time::Duration::from_secs(2), Message::ReleaseScratch)
                    });
                }
                if !self.worker.as_ref().is_some_and(|(k, _)| k == &key) {
                    return Ok(());
                }
                self.worker = None;
                if self.requested.as_ref() == Some(&key) {
                    self.requested = None;
                    if self.redirect(ctx, Some(&key.path)) {
                        return Ok(());
                    }
                    self.loading = false;
                    if result.is_err()
                        && let Some(next) = self.next_selected_file()
                    {
                        self.start(ctx, next, 0);
                        return Ok(());
                    }
                    if result.is_err() && self.retry != 0 && !self.skipped.contains(&key.path) {
                        self.skipped.push(key.path.clone());
                        self.start(ctx, key.path, self.retry);
                        return Ok(());
                    }
                    let Load::Ready(prepared) = result? else {
                        // The active request overtook a prefetch with a smaller budget.
                        self.loading = true;
                        self.requested = Some(key.clone());
                        self.upload(ctx, key, false)?;
                        return Ok(());
                    };
                    let renderer = self
                        .renderer
                        .as_ref()
                        .ok_or(tr!(ExceptionImageDisplayAreaNotReady))?;
                    let texture = renderer.finish(*prepared);
                    self.show(ctx, key, texture)?;
                } else {
                    if let Ok(Load::OverBudget(bytes)) = result {
                        self.record_prefetch_over_budget(&key, bytes);
                    }
                    if let Ok(Load::Ready(prepared)) = result
                        && !self.is_reference_key(&key)
                        && let Some(renderer) = self.renderer.as_ref()
                    {
                        let mut texture = renderer.finish(*prepared);
                        // If a large prefetch would evict a recent view, fit
                        // it once on the GPU before admitting it to the cache.
                        if texture.bytes > self.cache.remaining()
                            && self.can_cache_current()
                            && renderer.cache_fit(&mut texture)
                        {
                            renderer.trim_allocations();
                        }
                        if let Some(preview) = &texture.thumbnail {
                            self.strip.remember(&key, preview);
                            if self.strip_visible() {
                                self.strip.seed(&key.path, preview);
                            }
                        }
                        self.cache.insert(key, texture);
                    }
                    self.prefetch(ctx);
                }
            }
            Message::Action(action @ (Action::Zoom(_) | Action::Scale(_))) => {
                self.change_zoom(action)?
            }
            Message::Action(action) => {
                let previous = self.controls;
                let mode = self.mode();
                match action {
                    Action::Filmstrip(checked) => {
                        let show = checked.unwrap_or(!previous.prefs.filmstrip);
                        if show == previous.prefs.filmstrip {
                            return Ok(());
                        }
                        self.controls.prefs.filmstrip = show;
                        if self.strip_visible() {
                            let preview = self.renderer.as_ref().and_then(Renderer::thumbnail);
                            self.strip.select(self.strip.album.clone(), preview, true);
                            self.load_strip(ctx);
                        } else {
                            self.strip.hide();
                        }
                        _ = self.canvas.request_focus();
                    }
                    Action::Inspector | Action::CloseInspector | Action::Analysis
                        if !self.chrome.fullscreen() || matches!(action, Action::Inspector) =>
                    {
                        // In fullscreen the I key can request the panel for
                        // when the viewer returns to windowed mode.
                        let show = match action {
                            Action::CloseInspector => false,
                            Action::Analysis => true,
                            _ => !self.inspector_visible(),
                        };
                        if matches!(action, Action::Analysis) {
                            self.tab = 1;
                        }
                        self.chrome.set_inspector(&mut self.controls.prefs, show);
                        if matches!(action, Action::CloseInspector) && self.native_commands {
                            self.focus_inspector_command = true;
                        } else if !show
                            && !(matches!(action, Action::CloseInspector)
                                && self.inspector_toggle.request_focus())
                            && !self
                                .overflow
                                .as_ref()
                                .and_then(|bar| bar.focused_id())
                                .is_some_and(|id| id == "TopInspectorToggleButton")
                        {
                            _ = self.canvas.request_focus();
                        }
                    }
                    Action::Tab(tab) if self.inspector_visible() => self.tab = tab,
                    Action::GainMode if self.current.is_some() && self.hdr => {
                        self.controls.prefs.mode = mode.next(self.has_gain)
                    }
                    Action::Mode(Some(index)) if self.hdr || self.current.is_none() => {
                        if let Some(&choice) = Mode::ALL.get(index)
                            && choice != mode
                            && (choice != Mode::Gain || self.has_gain || self.current.is_none())
                        {
                            if self.current.is_none() {
                                // A selection in the empty window is temporary.
                                self.idle_mode = Some(choice);
                            } else {
                                self.controls.prefs.mode = choice;
                            }
                        }
                    }
                    Action::Headroom(Some(index)) if mode == Mode::Adaptive => {
                        self.controls.headroom = match index {
                            1 => Headroom::Manual,
                            2 => Headroom::Abl,
                            _ => Headroom::System,
                        };
                    }
                    Action::White(nits) if mode.uses_white() => {
                        if let Some(v) = nits.or(self.controls.white_nits) {
                            self.controls.white_saved = Some(v);
                        }
                        self.controls.white_nits = nits;
                    }
                    Action::Target(nits)
                        if mode == Mode::Adaptive && previous.headroom == Headroom::Manual =>
                    {
                        self.controls.peak_nits = nits
                    }
                    _ => return Ok(()),
                }
                if previous != self.controls {
                    if previous.prefs.inspector == self.controls.prefs.inspector {
                        self.draw()?;
                    }
                    if previous.prefs != self.controls.prefs {
                        self.save_preferences(ctx, self.controls.prefs)?;
                    }
                }
            }
            Message::Drag(event) => self.contact(ctx, event)?,
        }
        Ok(())
    }
}

fn preload_direction(previous: i32, steps: i32, recent: bool) -> i32 {
    let sign = if steps < 0 { -1 } else { 1 };
    if matches!(steps, 0 | i32::MIN | i32::MAX) {
        sign
    } else if steps.unsigned_abs() > 1 || (recent && previous.signum() == sign) {
        2 * sign
    } else {
        sign
    }
}

#[test]
fn direction_bias_follows_bursts_and_resets_after_reversal_or_pause() {
    assert_eq!(preload_direction(1, 1, true), 2);
    assert_eq!(preload_direction(2, -1, true), -1);
    assert_eq!(preload_direction(-1, -1, true), -2);
    assert_eq!(preload_direction(-2, -1, false), -1);
    assert_eq!(preload_direction(2, 0, true), 1);
    assert_eq!(preload_direction(-2, i32::MIN, true), -1);
}

fn queued_step(previous: i32, next: i32) -> i32 {
    // Home/End are absolute destinations, not offsets to add to a pending step.
    if matches!(next, i32::MIN | i32::MAX) {
        next
    } else if matches!(previous, i32::MIN | i32::MAX) {
        previous
    } else {
        previous.saturating_add(next)
    }
}

fn fixed_shortcut(info: KeyEventInfo) -> Option<Action> {
    match (info.key, info.modifiers) {
        (VirtualKey::ENTER, InputModifiers::CONTROL) if !info.status.was_down => {
            Some(Action::Clean)
        }
        (VirtualKey(v @ 0x31..=0x35), InputModifiers::NONE) if !info.status.was_down => {
            Some(Action::Rate((v - 0x30) as u8))
        }
        (VirtualKey(0x7a), InputModifiers::NONE) if !info.status.was_down => {
            Some(Action::Fullscreen)
        }
        (VirtualKey(0x1b), InputModifiers::NONE) if !info.status.was_down => Some(Action::Escape),
        (VirtualKey(0xbc), InputModifiers::CONTROL) if !info.status.was_down => {
            Some(Action::Page(Page::Settings))
        }
        (VirtualKey::S, InputModifiers::CONTROL) if !info.status.was_down => {
            Some(Action::File(actions::Command::Save))
        }
        (VirtualKey::E, InputModifiers::CONTROL) if !info.status.was_down => {
            Some(Action::File(actions::Command::Reveal))
        }
        (VirtualKey::ENTER, mods)
            if !info.status.was_down
                && mods.contains(InputModifiers::ALT)
                && !mods.contains(InputModifiers::CONTROL) =>
        {
            Some(Action::File(actions::Command::Info))
        }
        (VirtualKey::C, InputModifiers::CONTROL) if !info.status.was_down => {
            Some(Action::File(actions::Command::Copy))
        }
        (VirtualKey::C, mods)
            if !info.status.was_down
                && mods.contains(InputModifiers::SHIFT)
                && mods.contains(InputModifiers::CONTROL)
                && !mods.contains(InputModifiers::ALT) =>
        {
            Some(Action::File(actions::Command::Path))
        }
        (VirtualKey(0x2e), InputModifiers::NONE) if !info.status.was_down => {
            Some(Action::File(actions::Command::Delete))
        }
        (VirtualKey(0x20), InputModifiers::NONE) if !info.status.was_down => {
            Some(Action::PlayMotion)
        }
        (VirtualKey::O, InputModifiers::CONTROL) if !info.status.was_down => Some(Action::Open),
        (VirtualKey::HOME, InputModifiers::NONE) => Some(Action::Step(i32::MIN)),
        (VirtualKey::END, InputModifiers::NONE) => Some(Action::Step(i32::MAX)),
        (VirtualKey(0x74), InputModifiers::NONE) if !info.status.was_down => Some(Action::Reload),
        (VirtualKey::LEFT, InputModifiers::NONE | InputModifiers::SHIFT)
        | (VirtualKey::PAGE_UP, InputModifiers::NONE) => Some(Action::Step(-1)),
        (VirtualKey::RIGHT, InputModifiers::NONE | InputModifiers::SHIFT)
        | (VirtualKey::PAGE_DOWN, InputModifiers::NONE) => Some(Action::Step(1)),
        (VirtualKey(0xbb | 0x6b), mods) if !mods.contains(InputModifiers::ALT) => {
            Some(Action::Zoom(1))
        }
        (VirtualKey(0xbd | 0x6d), mods) if !mods.contains(InputModifiers::ALT) => {
            Some(Action::Zoom(-1))
        }
        (VirtualKey(0x31 | 0x61), InputModifiers::CONTROL) => Some(Action::Scale(Zoom::Pixels(1.))),
        (VirtualKey(0x30 | 0x60), InputModifiers::NONE | InputModifiers::CONTROL) => {
            Some(Action::Scale(Zoom::Fit))
        }
        _ => None,
    }
}

#[test]
fn crop_shortcuts_preserve_file_actions_and_control_editing_keys() {
    use actions::Command;
    for action in [
        Action::Open,
        Action::File(Command::Save),
        Action::File(Command::Info),
        Action::File(Command::Path),
        Action::File(Command::Copy),
        Action::File(Command::Reveal),
        Action::File(Command::Delete),
        Action::Filmstrip(None),
    ] {
        assert!(action.allowed_while_cropping());
        assert!(FocusKind::Ordinary.allows(action, true));
        assert!(!FocusKind::Text.allows(action, true));
    }
    assert!(Action::Step(1).allowed_while_cropping());
    for action in [
        Action::Batch,
        Action::Reload,
        Action::Page(Page::Settings),
        Action::Page(Page::About),
        Action::Page(Page::Image),
    ] {
        assert!(action.allowed_while_cropping());
    }
    assert!(!FocusKind::Adjust.allows(Action::Step(1), true));
    for action in [
        Action::Inspector,
        Action::Analysis,
        Action::PlayMotion,
        Action::Filmstrip(Some(false)),
    ] {
        assert!(!action.allowed_while_cropping());
    }
}

#[test]
fn crop_zoom_keys_yield_to_sliders_but_fullscreen_and_escape_still_work() {
    for action in [
        Action::Zoom(1),
        Action::Zoom(-1),
        Action::Scale(Zoom::Fit),
        Action::Scale(Zoom::Fill),
        Action::Scale(Zoom::Pixels(1.)),
    ] {
        assert!(action.allowed_while_cropping());
        assert!(FocusKind::Ordinary.allows(action, true));
        assert!(!FocusKind::Adjust.allows(action, true));
        assert!(!FocusKind::Text.allows(action, true));
    }
    for action in [Action::Fullscreen, Action::Escape] {
        assert!(action.allowed_while_cropping());
        assert!(FocusKind::Ordinary.allows(action, true));
        assert!(FocusKind::Adjust.allows(action, true));
    }
    assert!(!FocusKind::Text.allows(Action::Fullscreen, true));
}

#[test]
fn preview_shortcuts_respect_editing_and_page_focus() {
    use FocusKind::*;
    let delete = Action::File(actions::Command::Delete);
    for action in [delete, Action::Open, Action::Fullscreen, Action::Inspector] {
        assert!(Ordinary.allows(action, true));
        assert!(!Text.allows(action, true));
        assert!(!Ordinary.allows(action, false));
    }
    for action in [
        Action::Step(1),
        Action::Zoom(-1),
        Action::Scale(Zoom::Fit),
        Action::Scale(Zoom::Pixels(1.)),
    ] {
        assert!(Ordinary.allows(action, true));
        assert!(!Text.allows(action, true));
        assert!(!Adjust.allows(action, true));
    }
    assert!(Adjust.allows(Action::File(actions::Command::Copy), true));
    assert!(!Tabs.allows(Action::Step(1), true));
    assert!(Tabs.allows(Action::Scale(Zoom::Fit), true));
    assert!(Selectable.allows(Action::File(actions::Command::Copy), true));
    assert!(Ordinary.allows(Action::PlayMotion, true));
    assert!(Selectable.allows(Action::PlayMotion, true));
    assert!(!Adjust.allows(Action::PlayMotion, true));
    assert!(!Tabs.allows(Action::PlayMotion, true));
    assert!(!Text.allows(Action::PlayMotion, true));
    assert!(Text.allows(Action::Escape, false));
}

#[test]
fn failed_open_only_advances_within_a_new_explicit_selection() {
    let mut viewer = Viewer::default();
    let paths = ["bad.png", "gone.jpg", "last.avif"].map(PathBuf::from);
    assert_eq!(
        viewer.apply_open_files(paths.to_vec(), false, |_| Ok(())),
        None
    );
    assert_eq!(viewer.next_selected_file(), Some(paths[1].clone()));
    assert_eq!(viewer.next_selected_file(), Some(paths[2].clone()));
    assert_eq!(viewer.next_selected_file(), None);
    assert_eq!(viewer.skipped, paths[..2]);
    assert_eq!(viewer.opening_file.as_ref(), Some(&paths[2]));
    viewer.opening_file = None;
    viewer.skipped.clear();
    assert_eq!(viewer.next_selected_file(), None);
    viewer.apply_open_files(vec![paths[0].clone()], false, |_| Ok(()));
    assert_eq!(viewer.next_selected_file(), None);
}

#[test]
fn absolute_jump_supersedes_pending_steps_and_keeps_retry_direction() {
    assert_eq!(queued_step(2, -1), 1);
    assert_eq!(queued_step(-1, i32::MAX), i32::MAX);
    assert_eq!(queued_step(i32::MAX, i32::MIN), i32::MIN);
    assert_eq!(queued_step(i32::MIN, 1), i32::MIN);
}

#[test]
fn device_lost_recovery_failure_clears_loading_and_avoids_stuck_state() {
    let exe = std::env::current_exe().unwrap();
    let key = Key::read(exe.clone()).unwrap();
    let mut viewer = Viewer {
        viewport: (1280., 720.),
        viewport_scale: (1.5, 1.5),
        current: Some(key.clone()),
        requested: Some(key.clone()),
        pending: Some(exe.clone()),
        queue: vec![key],
        loading: true,
        opening_at_launch: true,
        reload: true,
        error: Some("stale".into()),
        ..Viewer::default()
    };

    let mut seen_dims = None;
    let recovered = viewer.apply_device_lost_recovery(
        |w, h| {
            seen_dims = Some((w, h));
            None::<()>
        },
        |_, _| unreachable!(),
    );

    assert!(!recovered);
    assert_eq!(seen_dims, Some((1920, 1080)));
    assert!(viewer.renderer.is_none());
    assert!(viewer.binding.is_none());
    assert!(viewer.pending_binding.is_none());
    assert!(!viewer.loading);
    assert!(!viewer.opening_at_launch);
    assert!(viewer.requested.is_none());
    assert!(viewer.pending.is_none());
    assert!(!viewer.reload);
    assert!(viewer.crop.is_none());
    assert!(viewer.queue.is_empty());
    // Draw with renderer == None must succeed as a no-op without panicking.
    assert!(viewer.draw().is_ok());
}

#[test]
fn device_lost_recovery_success_triggers_reload_on_attached_and_handles_attach_error() {
    let exe = std::env::current_exe().unwrap();
    let key = Key::read(exe.clone()).unwrap();
    let mut viewer = Viewer {
        viewport: (800., 600.),
        viewport_scale: (1.0, 1.0),
        current: Some(key),
        loading: true,
        opening_at_launch: true,
        error: Some("DXGI_ERROR_DEVICE_REMOVED".into()),
        ..Viewer::default()
    };

    let mut committed = false;
    let recovered = viewer.apply_device_lost_recovery(
        |w, h| {
            assert_eq!((w, h), (800, 600));
            Some(())
        },
        |_, ()| committed = true,
    );

    assert!(recovered);
    assert!(committed);
    assert!(!viewer.loading);
    assert!(!viewer.opening_at_launch);
    assert!(viewer.reload);
    assert_eq!(viewer.pending.as_ref(), Some(&exe));
    assert!(viewer.error.is_none());

    // Attached(Ok(())) must pop the pending reload path because loading was cleared.
    let reload_path = viewer.finish_attached(Ok(())).unwrap();
    assert_eq!(reload_path.as_ref(), Some(&exe));
    assert!(viewer.pending.is_none());

    // Attached(Err(_)) clears active binding and surfaces the host error.
    let err = viewer
        .finish_attached(Err("attach failed".into()))
        .unwrap_err();
    assert_eq!(err, "attach failed");
    assert!(viewer.binding.is_none());
    assert!(viewer.pending_binding.is_none());
}

#[test]
fn device_lost_failed_rebuild_preserves_binding_for_later_open_and_subsequent_opens() {
    let exe = std::env::current_exe().unwrap();
    let second = exe.with_file_name("second.png");
    let third = exe.with_file_name("third.png");
    let key = Key::read(exe.clone()).unwrap();
    let initial_binding = SurfaceBinding::Mock(42);
    let mut viewer = Viewer {
        viewport: (1280., 720.),
        viewport_scale: (1.0, 1.0),
        binding: Some(initial_binding),
        current: Some(key),
        loading: false,
        ..Viewer::default()
    };

    // Step 1 & 2: GPU device lost and the first automatic rebuild fails.
    // The previous binding token must remain in pending_binding rather than being dropped.
    let recovered = viewer.apply_device_lost_recovery(|_, _| None::<()>, |_, _| unreachable!());
    assert!(!recovered);
    assert!(viewer.binding.is_none());
    assert_eq!(viewer.pending_binding, Some(initial_binding));
    assert!(!viewer.attaching);

    // Step 3: User opens an image again -> rebuild_renderer succeeds, then Attached(Ok(())) fires.
    let mut has_renderer = false;
    let mut rebuilt_dims = None;
    let started = viewer.apply_open_files(vec![second.clone()], false, |v| {
        v.apply_rebuild_renderer(
            |w, h| {
                rebuilt_dims = Some((w, h));
                Ok(())
            },
            |_, ()| has_renderer = true,
        )
    });
    assert!(started.is_none());
    assert!(has_renderer);
    assert_eq!(rebuilt_dims, Some((1280, 720)));
    assert!(viewer.attaching);
    assert!(viewer.binding.is_none());
    assert_eq!(viewer.pending_binding, Some(initial_binding));
    assert_eq!(viewer.pending.as_ref(), Some(&second));

    // Attached(Ok(())) restores self.binding from pending_binding and pops the pending image.
    let resumed = viewer.finish_attached(Ok(())).unwrap();
    assert_eq!(resumed.as_ref(), Some(&second));
    assert_eq!(viewer.binding, Some(initial_binding));
    assert!(viewer.pending_binding.is_none());
    assert!(!viewer.attaching);
    assert!(viewer.pending.is_none());

    // Step 4: Opening a subsequent image starts loading immediately instead of hanging in pending.
    let next_started = viewer.apply_open_files(vec![third.clone()], has_renderer, |_| {
        unreachable!("renderer is already rebuilt and attached")
    });
    assert_eq!(next_started.as_ref(), Some(&third));
    assert!(viewer.binding.is_some());
    assert!(viewer.pending.is_none());

    // Attached(Err(_)) clears active binding but preserves the token in pending_binding so a
    // subsequent open can rebuild, reattach, and restore binding without hanging.
    let err = viewer
        .finish_attached(Err("host attach error".into()))
        .unwrap_err();
    assert_eq!(err, "host attach error");
    assert!(viewer.binding.is_none());
    assert_eq!(viewer.pending_binding, Some(initial_binding));
    assert!(!viewer.attaching);

    let mut rebuilt_after_err = false;
    let retry_started = viewer.apply_open_files(vec![third.clone()], has_renderer, |v| {
        v.apply_rebuild_renderer(|_, _| Ok(()), |_, ()| rebuilt_after_err = true)
    });
    assert!(retry_started.is_none());
    assert!(rebuilt_after_err);
    assert!(viewer.attaching);
    assert_eq!(viewer.pending.as_ref(), Some(&third));

    let retry_resumed = viewer.finish_attached(Ok(())).unwrap();
    assert_eq!(retry_resumed.as_ref(), Some(&third));
    assert_eq!(viewer.binding, Some(initial_binding));
    assert!(viewer.pending_binding.is_none());
    assert!(!viewer.attaching);
}

#[test]
fn settings_restart_action_stops_after_bounded_attempts_and_resets_on_context_change() {
    let mut viewer = Viewer {
        page: Page::Settings,
        ..Viewer::default()
    };
    let initial = crate::i18n::preference();
    let alt = (0..=16)
        .filter_map(crate::i18n::Language::choice)
        .find(|&lang| lang != initial)
        .expect("at least one alternate language");
    viewer.controls.prefs.language = alt;

    // Without a XAML root, nothing is scheduled yet.
    assert!(!viewer.next_restart_action_attempt(false));

    // Attempt 1 scheduled; while in-flight, repeated update ticks must not double-schedule.
    assert!(viewer.next_restart_action_attempt(true));
    assert!(!viewer.next_restart_action_attempt(true));
    viewer.finish_restart_action_attempt(false);
    assert!(!viewer.restart_action_attached);

    // Attempt 2 scheduled and fails -> stops permanently while keeping fallback button visible.
    assert!(viewer.next_restart_action_attempt(true));
    viewer.finish_restart_action_attempt(false);
    assert!(!viewer.restart_action_attached);
    assert!(!viewer.next_restart_action_attempt(true));
    assert!(!viewer.next_restart_action_attempt(true));

    // Leaving Settings resets the retry budget cleanly.
    viewer.page = Page::Image;
    assert!(!viewer.next_restart_action_attempt(true));
    assert_eq!(viewer.restart_action_attempts, 0);

    // Returning to Settings allows fresh attempts and stops immediately once attached.
    viewer.page = Page::Settings;
    assert!(viewer.next_restart_action_attempt(true));
    viewer.finish_restart_action_attempt(true);
    assert!(viewer.restart_action_attached);
    assert!(!viewer.next_restart_action_attempt(true));

    // Changing language or dismissing the banner resets attachment state.
    viewer.reset_restart_action();
    assert!(!viewer.restart_action_attached);
    assert_eq!(viewer.restart_action_attempts, 0);
    assert!(viewer.next_restart_action_attempt(true));
    viewer.finish_restart_action_attempt(false);
    viewer.chrome.restart_dismissed = true;
    assert!(!viewer.next_restart_action_attempt(true));
    assert_eq!(viewer.restart_action_attempts, 0);
}

#[test]
fn prefetch_over_budget_skips_oversized_neighbour_and_continues_to_next() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let p_minus = dir.join(format!("hdr_viewer_prefetch_minus_{pid}.tmp"));
    let p_plus = dir.join(format!("hdr_viewer_prefetch_plus_{pid}.tmp"));
    std::fs::write(&p_minus, b"small").unwrap();
    std::fs::write(&p_plus, b"large").unwrap();
    let k_minus = Key::read(p_minus.clone()).unwrap();
    let k_plus = Key::read(p_plus.clone()).unwrap();

    let mut viewer = Viewer {
        // Queue pops from the back: +1 is tried first, -1 second.
        queue: vec![k_minus.clone(), k_plus.clone()],
        ..Viewer::default()
    };
    viewer.controls.prefs.loading.preload = true;

    assert_eq!(viewer.next_prefetch_key(), Some(k_plus.clone()));
    viewer.record_prefetch_over_budget(&k_plus, cache::BUDGET + 1);

    // +1 is remembered as oversized, but -1 remains queued and is dispatched next.
    assert!(!viewer.cache.fits(&k_plus, &[]));
    assert_eq!(viewer.next_prefetch_key(), Some(k_minus));
    assert!(viewer.next_prefetch_key().is_none());

    let _ = std::fs::remove_file(p_minus);
    let _ = std::fs::remove_file(p_plus);
}

#[test]
fn render_status_styling_is_bounded_and_resets_on_visibility_or_theme_change() {
    let mut viewer = Viewer {
        diagnostics_open: true,
        tab: 0,
        ..Viewer::default()
    };
    viewer.chrome.width = 1305.;
    viewer.controls.prefs.inspector = true;

    // Bounded attempts when styling fails (e.g. control not realized yet).
    assert!(viewer.next_render_status_style_attempt(true));
    assert!(!viewer.next_render_status_style_attempt(true));
    viewer.finish_render_status_style_attempt(false, false);
    assert!(viewer.next_render_status_style_attempt(true));
    viewer.finish_render_status_style_attempt(false, false);
    assert!(!viewer.next_render_status_style_attempt(true));
    assert!(!viewer.render_status_fg_styled);

    // Collapsing DiagnosticsExpander resets attempts cleanly.
    viewer.diagnostics_open = false;
    assert!(!viewer.next_render_status_style_attempt(true));
    assert_eq!(viewer.render_status_attempts, 0);

    // Expanding again succeeds once and stops scheduling.
    viewer.diagnostics_open = true;
    assert!(viewer.next_render_status_style_attempt(true));
    viewer.finish_render_status_style_attempt(true, true);
    assert!(viewer.render_status_styled);
    assert!(viewer.render_status_fg_styled);
    assert!(!viewer.next_render_status_style_attempt(true));

    // Switching Light/Dark theme re-triggers styling once to refresh secondary brush.
    viewer.controls.prefs.theme = if viewer.light() {
        WindowTheme::Dark
    } else {
        WindowTheme::Light
    };
    assert!(viewer.next_render_status_style_attempt(true));
    viewer.finish_render_status_style_attempt(true, true);
    assert!(!viewer.next_render_status_style_attempt(true));
}

pub(crate) fn window_visuals() -> WindowVisuals {
    let mut visuals = WindowVisuals::new().backdrop(SystemBackdrop::Mica);
    if let Ok(exe) = std::env::current_exe() {
        let icon = exe.with_file_name("AppIcon.ico");
        if icon.is_file() {
            visuals = visuals.icon(icon.to_string_lossy().as_ref());
        }
    }
    visuals
}

impl Component for Viewer {
    type Input = (
        Vec<PathBuf>,
        Preferences,
        crate::activation::Startup,
        cache::LaunchImage,
    );
    type Message = Message;

    fn create(
        (path, preferences, startup, first): &Self::Input,
        ctx: &ComponentContext<Self>,
    ) -> Self {
        let visuals = window_visuals();
        let navigation = navigation::Navigation::default();
        let file_actions = actions::FileActions::default();
        let modal = file_actions.modal_guard.clone();
        let observer = ctx.sender();
        let startup = startup.clone();
        _ = ctx.run_window(move |window| {
            let handle = window.as_raw() as isize;
            display::observe(handle, startup, modal, move |event| {
                _ = observer.send(Message::WindowEvent(event));
            });
            Message::Window(handle)
        });
        let panel = ElementRef::new();
        let sender = ctx.sender();
        let observation = panel.observe_surface_metrics(move |event| {
            _ = sender.send(Message::Surface(event));
        });
        Self {
            library: library::Library::init(ctx),
            file_actions,
            panel,
            chrome: chrome::Chrome {
                width: 1305.,
                height: 832.,
                ..Default::default()
            },
            navigation,
            strip: filmstrip::Strip::new(ctx),
            controls: Controls {
                prefs: *preferences,
                ..Controls::default()
            },
            visuals,
            animations_enabled: Self::system_animations(),
            _observation: Some(observation),
            predecode: first.take(),
            pending: path.first().cloned(),
            opening_file: path.first().cloned(),
            opening_at_launch: !path.is_empty(),
            explicit: (path.len() > 1).then(|| Arc::from(path.clone())),
            ..Self::default()
        }
    }

    fn update(&mut self, message: Message, ctx: &ComponentContext<Self>) {
        self.frame_now = Some(std::time::Instant::now());
        let previous_layout = self.panel_layout();
        if let Err(message) = self.handle(message, ctx)
            && !self.recover_device_lost(ctx)
        {
            if !self.loading {
                self.failed_file = self.opening_file.take();
                self.explicit = self.active_explicit.clone();
                self.reload = false;
                self.skipped.clear();
            }
            self.error = Some(message);
        }
        if !self.loading {
            self.opening.clear();
        }
        let has_root = self.overflow.as_ref().is_some_and(|m| m.has_root());
        if self.next_restart_action_attempt(has_root)
            && !ctx.run_window(|_| Message::AttachRestartAction)
        {
            self.finish_restart_action_attempt(false);
        }
        if self.next_render_status_style_attempt(has_root)
            && !ctx.run_window(|_| Message::StyleRenderStatus)
        {
            self.finish_render_status_style_attempt(false, false);
        }
        if self.current.is_some() || self.error.is_some() {
            self.opening_at_launch = false;
        }
        // Deleting the last image, or failing to load its successor, leaves
        // no texture to crop. Keep the frame only while a replacement loads.
        if self.current.is_none() && !self.loading {
            self.crop = None;
        }
        self.sync_canvas_menu(has_root, || ctx.run_window(|_| Message::SyncContextMenu));
        self.sync_panels(previous_layout, ctx);
        self.sync_frames(ctx);
        self.queue_commands(ctx);
        self.sync_fit(ctx);
        self.sync_analysis(ctx);
        self.sync_pair_probe(ctx);
        if ((self.inspector_visible() && self.tab == 0 && self.exif_open)
            || self.comparison_exif_open())
            && !self.loading
            && self.exif.is_none()
            && self.exif_job.is_none()
            && let Some(key) = self.current.clone()
        {
            self.exif_job = Some(ctx.spawn_background(move |_| {
                let text = files::exif(&key.path)
                    .ok()
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| tr!(ExifNoMetadata).into());
                Message::Exif(key, text)
            }));
        }
    }

    fn view(&self, _: &Self::Input, ctx: &mut ViewContext<Self>) -> View {
        let viewing = self.page == Page::Image;
        let title = if viewing {
            self.current
                .as_ref()
                .and_then(|p| p.path.file_name())
                .map(|name| format!("{}   —   {}", name.to_string_lossy(), tr!(RustTitle)))
                .unwrap_or_else(|| tr!(RustTitle).into())
        } else {
            tr!(AppTitle).into()
        };
        ctx.window_visuals(self.visuals.clone().theme(self.controls.prefs.theme));
        ctx.on_color_scheme(ctx.callback(Message::Scheme));
        ctx.window_title(title);
        ctx.on_window_size(ctx.callback(Message::Size));
        let action = |a| ctx.callback(move |()| Message::Action(a));

        let loaded = self.current.is_some();
        let mut surface = vec![View::from(SwapChainPanel::new().element_ref(&self.panel))];
        if let Some(preview) = self.opening_overlay() {
            surface.push(preview);
        }
        if viewing && !loaded && !self.loading && !self.opening_at_launch {
            if let (Some(path), Some(error)) = (&self.failed_file, &self.error) {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                surface.push(
                    ScrollViewer::new()
                        .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
                        .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
                        .vertical_alignment(VerticalAlignment::Center)
                        .content(
                            StackPanel::new()
                                .max_width(420.)
                                .margin(16.)
                                .spacing(10.)
                                .horizontal_alignment(HorizontalAlignment::Center)
                                .children((
                                    TextBlock::new()
                                        .automation_id("OpenFailureTitle")
                                        .text(tr!(OpenImageFailed, name))
                                        .font_size(18.)
                                        .font_weight(FontWeight::SEMI_BOLD)
                                        .text_alignment(TextAlignment::Center)
                                        .text_wrapping(TextWrapping::Wrap)
                                        .max_lines(2)
                                        .text_trimming(TextTrimming::CharacterEllipsis)
                                        .tooltip(path.to_string_lossy()),
                                    Button::new()
                                        .automation_id("ReopenImageButton")
                                        .horizontal_alignment(HorizontalAlignment::Center)
                                        .content(tr!(ReopenImage))
                                        .on_click(action(Action::Open)),
                                    Expander::new()
                                        .automation_id("OpenFailureDetails")
                                        .header(tr!(FailureDetails))
                                        .horizontal_alignment(HorizontalAlignment::Stretch)
                                        .content(
                                            TextBlock::new()
                                                .text(format!("{}\n{error}", path.display()))
                                                .is_text_selection_enabled(true)
                                                .text_wrapping(TextWrapping::Wrap),
                                        ),
                                )),
                        )
                        .into(),
                );
            } else {
                let intro = StackPanel::new()
                    .spacing(8.0)
                    .max_width(420.)
                    .horizontal_alignment(HorizontalAlignment::Center)
                    .vertical_alignment(VerticalAlignment::Center)
                    .children((
                        FontIcon::new().glyph("\u{eb9f}").font_size(40.0),
                        TextBlock::new()
                            .text(tr!(WorkspaceNoImage))
                            .font_size(20.0)
                            .font_weight(FontWeight::SEMI_BOLD)
                            .horizontal_alignment(HorizontalAlignment::Center),
                        TextBlock::new()
                            .text(tr!(WorkspaceReady))
                            .text_wrapping(TextWrapping::WrapWholeWords)
                            .text_alignment(TextAlignment::Center)
                            .horizontal_alignment(HorizontalAlignment::Center),
                    ));
                surface.push(intro.into());
            }
        }
        if (self.loading && (!loaded || self.requested.is_some()))
            || (self.restore.task.is_some()
                && (self.restore.pending.is_some()
                    || !self
                        .renderer
                        .as_ref()
                        .is_some_and(|r| r.fit_exact(self.zoom()))))
            || (self.error.is_some() && (loaded || self.failed_file.is_none()))
            || (self.error.is_none() && self.file_actions.notice.is_some())
        {
            let status = self
                .error
                .as_deref()
                .or(self.file_actions.notice.as_deref())
                .unwrap_or(tr!(Opening));
            surface.push(
                Border::new()
                    .corner_radius(7.0)
                    .background(self.panel_color())
                    .padding(Thickness::xy(16.0, 9.0))
                    .margin(16.0)
                    .horizontal_alignment(HorizontalAlignment::Center)
                    .vertical_alignment(VerticalAlignment::Bottom)
                    .content(
                        TextBlock::new()
                            .text(status)
                            .text_wrapping(TextWrapping::Wrap),
                    )
                    .into(),
            );
        }

        let moves = self.moves.clone();
        let move_sender = ctx.sender();
        let contacts = self.moves.clone();
        let sender = ctx.sender();
        let transition = Callback::new(move |event| {
            for sample in contacts.transition(event) {
                _ = sender.send(Message::Drag(sample));
            }
        });
        let press = transition.clone();
        let release = transition.clone();
        let cancel = Callback::new(move |()| transition.call(Contact::Cancel));
        let canvas_menu = self
            .overflow
            .as_ref()
            .map(|m| Rc::downgrade(&m.canvas_menu));
        let on_press = self.right_wheel_zoom.clone();
        let on_release = self.right_wheel_zoom.clone();
        let sampler = self
            .tools
            .sampler(loaded && self.inspector_visible() && self.tab != 0, ctx);
        let pair_sample = self.pair_sampler(ctx);
        let pair_exit = self.pair_leave(ctx);
        let modal = self.file_actions.modal_guard.clone();
        let bindings = self.controls.prefs.shortcuts;
        let canvas = Border::new()
            .on_preview_key_down(RoutedCallback::new(move |key| {
                if modal.get() || !viewing {
                    return false;
                }
                shortcuts::resolve(bindings, key).is_some() // already queued by the window
            }))
            .element_ref(&self.canvas)
            .is_tab_stop(viewing)
            .opacity(if viewing { 1. } else { 0. })
            .is_hit_test_visible(viewing)
            .focus_on_pointer_release(true)
            .automation_name(tr!(ViewerArea))
            .content(Grid::new().children(surface))
            .capture_pointer_on_press(true)
            .on_pointer_pressed(RoutedCallback::new(move |p: PointerEventInfo| {
                on_press.store(false, Ordering::Relaxed);
                press.call(if p.is_left_button_pressed {
                    Contact::Down(p.pointer_id, (p.x, p.y))
                } else {
                    Contact::Cancel
                });
                false
            }))
            .on_pointer_moved(move |p: PointerEventInfo| {
                if p.is_left_button_pressed && moves.record(p.pointer_id, (p.x, p.y)) {
                    _ = move_sender.send(Message::RequestFrame);
                }
                if let Some(sample) = &sampler {
                    sample(p.x, p.y);
                }
                if let Some(sample) = &pair_sample {
                    sample(p.x, p.y);
                }
            })
            .on_pointer_exited(move |_: PointerEventInfo| {
                if let Some(leave) = &pair_exit {
                    leave();
                }
            })
            .on_pointer_released(RoutedCallback::new(move |p: PointerEventInfo| {
                if on_release.swap(false, Ordering::Relaxed)
                    && let Some(menu) = canvas_menu.as_ref().and_then(|m| m.upgrade())
                {
                    menu.suspend();
                }
                release.call(Contact::Up(p.pointer_id));
                false
            }))
            .on_pointer_canceled(cancel.clone())
            .on_pointer_capture_lost(cancel)
            .on_double_tapped(action(Action::Scale(Zoom::Fit)));

        let scene = self.navigation.overlay(
            canvas,
            ctx,
            viewing && self.crop.is_none(),
            self.light(),
            self.animations_enabled,
        );
        let scene = if self.canvas_menu_visible() {
            scene.menu(self.context_menu(ctx))
        } else {
            scene
        };
        // Inserting or removing the inspector must not recycle its Border as
        // the toolbar, nor recreate a focused control in a neighbouring layer.
        let mut content = vec![keyed("canvas", scene)];
        if !viewing {
            content.push(keyed("page", self.page_view(ctx)));
        } else if let Some(crop) = &self.crop {
            content.push(keyed("crop", crop.overlay(ctx, self.viewport, &self.moves)));
            content.push(keyed("crop-tools", crop.panel(ctx, self)));
            content.push(keyed("toolbar", self.toolbar(ctx)));
        } else if self.opening_at_launch {
            // With a file argument, the empty inspector and zoom menu would
            // be replaced as soon as the first image arrives. Reserve their
            // space so the swap chain is already sized for the image.
            if self.inspector_visible() && self.chrome.wide() {
                content.push(keyed(
                    "inspector-space",
                    Border::new().grid_column(1).width(chrome::INSPECTOR_WIDTH),
                ));
            }
            content.push(keyed(
                "toolbar-space",
                Border::new().grid_row(2).height(44.),
            ));
        } else {
            if loaded {
                if let Some(overlay) = self.comparison_overlay(ctx) {
                    content.push(keyed("photo-comparison", overlay));
                } else if !self.clean_view
                    && let Some(overlay) = self.live_overlay(ctx)
                {
                    content.push(keyed("live", overlay));
                }
                if !self.live.active()
                    && let Some(position) = self.tools.split
                {
                    content.push(keyed("divider", self.divider(ctx, position)));
                }
                if !self.clean_view
                    && let Some(overlay) = self.measurement_overlay(ctx)
                {
                    content.push(keyed("measure-region", overlay));
                }
                if !self.clean_view
                    && let Some(marker) = self.peak_marker()
                {
                    content.push(keyed("peak-marker", marker));
                }
                if self.strip_visible() {
                    content.push(keyed(
                        "filmstrip",
                        self.strip
                            .view(ctx, self.panels.filmstrip, self.light(), &self.library),
                    ));
                }
            }
            if self.inspector_mounted() {
                content.push(keyed("inspector", self.inspector(ctx)));
            }
            if self.toolbar_mounted() {
                content.push(keyed("toolbar", self.toolbar(ctx)));
            }
        }
        if self.library.open && viewing && self.crop.is_none() && !self.chrome.fullscreen() {
            content.push(keyed("organizer", self.organizer(ctx)));
        } else {
            self.library.hover.set(false);
        }
        if let Some(overlay) = self.export_overlay(ctx) {
            content.push(keyed("export", overlay));
        }
        let key_sender = ctx.sender();
        let modal = self.file_actions.modal_guard.clone();
        let pending = self.pending_key.0.clone();
        let recording = self.key_editor.recording;
        let cropping = self.crop.is_some();
        let comparing = viewing && self.comparing();
        let release = key_sender.clone();
        let keys = RoutedCallback::new(move |key: KeyEventInfo| {
            pending.take();
            if comparing && !modal.get() && compare::peek_key(key) {
                if !key.status.was_down {
                    _ = key_sender.send(Message::Pair(compare::Update::Peek(true)));
                }
                return true;
            }
            if let Some(index) = recording {
                if !key.status.was_down && !matches!(key.key.0, 0x10..=0x12 | 0xa0..=0xa5) {
                    _ = key_sender.send(Message::KeyEdit(shortcuts::Edit::Press(index, key)));
                }
                return key.key != VirtualKey(9) && !key.modifiers.contains(InputModifiers::ALT);
            }
            if !modal.get()
                && let Some(a) = shortcuts::resolve(bindings, key)
                && (!cropping || a.allowed_while_cropping())
                && FocusKind::Ordinary.allows(a, viewing)
            {
                // Queue one decision per key, so a later key or focus change
                // cannot overwrite an earlier event's routing result.
                let allowed = Arc::new(AtomicBool::new(true));
                pending.set(Some(PendingKey {
                    action: a,
                    allowed: allowed.clone(),
                }));
                _ = key_sender.send(Message::Shortcut(a, allowed));
            }
            false
        });
        let body = Border::new()
            .drop_policy(DragDropPolicy::new().storage_items(
                DragDropAction::new(DragDropOperation::Copy).caption(tr!(ToolbarOpenImage)),
            ))
            .on_drop(ctx.callback(|data| {
                let paths = match data {
                    DroppedData::StorageItems(items) => items
                        .into_iter()
                        .map(|item| PathBuf::from(item.path))
                        .collect(),
                    _ => Vec::new(),
                };
                Message::DropFiles(paths)
            }))
            .content(
                Grid::new()
                    .columns([GridLength::STAR, GridLength::Auto])
                    .rows([GridLength::STAR, GridLength::Auto, GridLength::Auto])
                    .keyed_children(content),
            );
        Border::new()
            .on_preview_key_down(keys)
            .on_key_up(RoutedCallback::new(move |key: KeyEventInfo| {
                if comparing && key.key.0 == compare::PEEK_KEY {
                    _ = release.send(Message::Pair(compare::Update::Peek(false)));
                    return true;
                }
                false
            }))
            .content(
                Grid::new()
                    .rows([GridLength::Auto, GridLength::STAR])
                    .children((
                        if viewing {
                            self.title_bar(ctx)
                        } else {
                            self.page_title(ctx).into()
                        },
                        Border::new()
                            .grid_row(1)
                            .content(body.content_dialog(self.file_dialog(ctx))),
                    )),
            )
            .into()
    }
}
