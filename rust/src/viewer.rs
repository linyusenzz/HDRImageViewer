mod actions;
mod analysis;
mod chrome;
mod crop;
mod filmstrip;
mod fit;
mod gesture;
use gesture::Contact;
mod inspector;
mod live;
mod navigation;
mod pages;
mod panels;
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
            // Space belongs to the focused button. The canvas handles it locally.
            Action::PlayMotion => false,
            Action::Escape => true,
            Action::Step(_) => matches!(self, Self::Ordinary | Self::Selectable),
            Action::Scale(_) | Action::Zoom(_) => {
                matches!(self, Self::Ordinary | Self::Selectable | Self::Tabs)
            }
            Action::File(actions::Command::Copy) => !matches!(self, Self::Selectable | Self::Text),
            _ => self != Self::Text,
        }
    }
}

#[derive(Clone, Copy)]
pub enum Action {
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
    Inspector,
    InspectorChecked(bool),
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
    Clip(bool),
    WheelZoom(bool),
    Refresh,
}

pub enum Message {
    Shortcut(Action, Arc<AtomicBool>),
    ZoomSliderStep(i32),
    ZoomSlider(f32),
    ZoomFrame,
    PanelFrame,
    PeakSliderStep(i32),
    Live(u64, live::Update),
    Preference(pages::Change),
    Restart,
    Scheme(ColorScheme),
    Window(isize),
    SyncCommands,
    Crop(crop::Update),
    File(actions::Update),
    Size(WindowSize),
    WindowEvent(display::WindowEvent),
    DiagnosticsExpanded(bool),
    ExifExpanded(bool),
    DetailExpanded(&'static str, bool),
    Exif(Key, String),
    Wheel(i32, bool, windows::Foundation::Point),
    Display(Option<Display>),
    Surface(SwapChainPanelEvent),
    Attached(Result<(), String>),
    Action(Action),
    Selected(Result<Vec<PathBuf>, String>),
    DropFiles(Vec<PathBuf>),
    DropReady(Vec<PathBuf>),
    Located(Result<Option<Key>, String>, Vec<PathBuf>),
    Neighbours((files::Album, Vec<Key>)),
    Strip(filmstrip::Update),
    Tools(analysis::Update),
    ShowArrows,
    HideArrows,
    ArrowFocus(bool),
    ChromeHover(bool),
    ChromeFocus(bool),
    ReleasePrefetch,
    ReleaseScratch,
    Restored(u64, Key, Result<Box<Prepared>, String>),
    ResumePreload(Key),
    Ready(Key, Result<Load<Box<Prepared>>, String>),
    Drag(Contact),
}

#[derive(Default)]
pub struct Viewer {
    pending_key: Rc<Cell<Option<Arc<AtomicBool>>>>,
    live: live::Live,
    batch: crate::batch::Handle,
    renderer: Option<Renderer>,
    panel: ElementRef<SwapChainPanel>,
    canvas: ElementRef<Border>,
    inspector_toggle: ElementRef<ToggleButton>,
    settings_switches: pages::Switches,
    binding: Option<SwapChainPanelBinding>,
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
    queue: Vec<Key>,
    neighbours: Option<ComponentTask>,
    catalog: files::Catalog,
    strip: filmstrip::Strip,
    explicit: Option<Arc<[PathBuf]>>,
    active_explicit: Option<Arc<[PathBuf]>>,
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
    focus_timer: Option<ComponentTimer>,
    idle: Option<ComponentTimer>,
    restore: fit::Restore,
    last_draw: Option<std::time::Instant>,
    settle_jump: Option<ComponentTimer>,
    worker: Option<(Key, ComponentTask)>,
    requested: Option<Key>,
    controls: Controls,
    idle_mode: Option<Mode>,
    window: isize,
    display_source: Option<display::advanced::Subscription>,
    display_task: Option<ComponentTask>,
    display_timer: Option<ComponentTimer>,
    display_known: bool,
    kind: crate::decode::Container,
    has_gain: bool,
    hdr: bool,
    apple: bool,
    diagnostics_open: bool,
    detail_expanded: std::collections::BTreeMap<&'static str, bool>,
    status: String,
    format: String,
    decoder: String,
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
    opening_at_launch: bool,
    pending: Option<PathBuf>,
    steps: i32,
    magnification: Zoom,
    zoom_motion: Option<zoom::Motion>,
    motion_settings: Option<windows::UI::ViewManagement::UISettings>,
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

impl Viewer {
    fn shortcut_scope(&self, kind: FocusKind, control: impl Into<View>) -> Border {
        let pending = self.pending_key.clone();
        Border::new()
            .on_preview_key_down(RoutedCallback::new(move |key| {
                if let Some(allowed) = pending.take()
                    && shortcut(key).is_some_and(|a| !kind.allows(a, true))
                {
                    allowed.store(false, Ordering::Relaxed);
                }
                false // let the focused control handle its own editing keys
            }))
            .content(control)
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

    fn draw(&mut self) -> Result<(), String> {
        let zoom = self.zoom();
        if let Some(renderer) = &mut self.renderer {
            renderer.controls = self.controls;
            renderer.cropping = self.crop.is_some();
            renderer.set_heatmap(self.tools.heatmap && self.crop.is_none());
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
            self.tools.dirty = true;
        }
        Ok(())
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
        if resized {
            self.finish_zoom();
        }
        self.viewport = (width, height);
        self.viewport_scale = (scale_x, scale_y);
        let w = (width * scale_x as f64).round_ties_even().max(1.0) as u32;
        let h = (height * scale_y as f64).round_ties_even().max(1.0) as u32;
        if self.renderer.is_none() {
            self.renderer = Some(Renderer::new(w, h)?);
        }
        let renderer = self.renderer.as_mut().unwrap();
        renderer.set_panel(self.viewport, scale_x, scale_y)?;
        if resized && matches!(self.magnification, Zoom::Fit | Zoom::Fill) {
            renderer.center();
        }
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
        }
        self.draw()
    }

    fn open_files(&mut self, ctx: &ComponentContext<Self>, paths: Vec<PathBuf>) {
        if let Some(path) = paths.first().cloned() {
            // An explicit open can target the current image again.
            // Reload it and reset zoom even when its file key matches.
            self.reload = true;
            self.explicit = (paths.len() > 1).then(|| Arc::from(paths));
            self.steps = 0;
            self.skipped.clear();
            if self.loading || self.binding.is_none() {
                self.pending = Some(path);
            } else {
                self.start(ctx, path, 0);
            }
        }
    }

    fn start(&mut self, ctx: &ComponentContext<Self>, path: PathBuf, steps: i32) {
        self.loading = true;
        self.settle_jump = None;
        self.strip.stop();
        self.error = None;
        self.queue.clear();
        if let Some(job) = self.neighbours.take() {
            job.cancel();
        }
        self.direction = if steps < 0 { -1 } else { 1 };
        self.retry = files::retry_direction(steps);
        let catalog = self.catalog.clone();
        let explicit = self.explicit.clone();
        ctx.spawn_background(move |cancel| {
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
        });
    }

    fn cancel_worker(&mut self) {
        if let Some((_, task)) = self.worker.take() {
            task.cancel();
        }
    }

    fn upload(&mut self, ctx: &ComponentContext<Self>, key: Key, prefetch: bool) {
        // Promote an in-progress neighbour instead of decoding the same file twice.
        if self.worker.as_ref().is_some_and(|(k, _)| k == &key) {
            return;
        }
        self.cancel_worker();
        let device = self.renderer.as_ref().expect("surface attached").uploader();
        let limit = prefetch.then(|| {
            (
                self.cache.available_for(&self.queue),
                self.controls.prefs.loading.skip_cloud,
            )
        });
        if matches!(limit, Some((0, _))) {
            self.queue.clear();
            return;
        }
        let target = key.clone();
        let task = ctx.spawn_background(move |cancel| {
            let result = target.prepare(&device, limit, || cancel.is_cancelled());
            Message::Ready(target, result)
        });
        self.worker = Some((key, task));
    }

    fn prefetch(&mut self, ctx: &ComponentContext<Self>) {
        if self.page == Page::Image
            && !self.loading
            && self.worker.is_none()
            && self.settle_jump.is_none()
            && self.controls.prefs.loading.preload
        {
            while let Some(key) = self.queue.pop() {
                if !self.cache.contains(&key) && self.cache.fits(&key, &self.queue) {
                    self.upload(ctx, key, true);
                    break;
                }
            }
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
            && self.neighbours.is_none()
            && self.settle_jump.is_none()
            && self.worker.is_none()
            && self.strip_visible()
        {
            self.strip.load(ctx, self.controls.prefs.loading.skip_cloud);
        }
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

    fn show(
        &mut self,
        ctx: &ComponentContext<Self>,
        key: Key,
        texture: Texture,
    ) -> Result<(), String> {
        self.loading = false;
        self.live.reset();
        self.has_gain = texture.has_gain();
        self.hdr = texture.is_hdr();
        self.apple = texture.apple();
        if let Some(job) = self.exif_job.take() {
            job.cancel();
        }
        self.exif = None;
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
        self.status = format!("{} · {width} × {height} · {size}", self.format);
        let renderer = self
            .renderer
            .as_mut()
            .ok_or(tr!(ExceptionImageDisplayAreaNotReady))?;
        let last = renderer.select(texture);
        if let Some(crop) = &mut self.crop {
            crop.change_source((width, height));
        }
        let path = key.path.clone();
        let compact = self.can_cache_current();
        let old = self.current.replace(key);
        self.validate_crop_mode();
        self.tools.clear_probe();
        self.zoom_motion = None;
        self.magnification = Zoom::Fit;
        self.contacts = Default::default();
        _ = self.canvas.request_focus();
        self.draw()?;
        if let (Some(old), Some(mut previous)) = (old, last)
            && self.controls.prefs.loading.preload
            && old.path != path
            && old.path.parent() == path.parent()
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
        self.live
            .probe(ctx, self.current.as_ref().unwrap().clone(), self.kind);
        if let Some(last) = self.skipped.last() {
            self.error = Some(tr!(
                SkippedImages,
                self.skipped.len(),
                last.file_name().unwrap_or_default().to_string_lossy()
            ));
        }
        self.skipped.clear();
        Ok(())
    }

    fn schedule_neighbours(&mut self, ctx: &ComponentContext<Self>, path: PathBuf) {
        let direction = self.direction;
        let loading = self.controls.prefs.loading;
        let explicit = self.explicit.clone();
        if let Some(previous) = self.neighbours.take() {
            previous.cancel();
        }
        let catalog = self.catalog.clone();
        let force = std::mem::take(&mut self.reload);
        self.neighbours = Some(ctx.spawn_background(move |cancel| {
            let album = catalog
                .album(&path, &explicit, force, || cancel.is_cancelled())
                .unwrap_or_default();
            let keys = cache::neighbours(&album, direction, loading);
            Message::Neighbours((album, keys))
        }));
        self.active_explicit = self.explicit.clone();
    }

    fn mode(&self) -> Mode {
        if self.current.is_none() {
            return self
                .idle_mode
                .unwrap_or(self.controls.prefs.mode)
                .effective(true, false);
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

    fn handle(&mut self, message: Message, ctx: &ComponentContext<Self>) -> Result<(), String> {
        // A slow shell drop must not supersede a later open, navigation or
        // page change. ComponentTask cancellation also discards queued results.
        if matches!(
            message,
            Message::DropFiles(_)
                | Message::Selected(_)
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
        match message {
            Message::ZoomFrame => self.zoom_frame(ctx)?,
            Message::PanelFrame => self.panel_tick(),
            Message::ZoomSlider(_) | Message::ZoomSliderStep(_)
                if self.page != Page::Image || self.file_actions.modal() => {}
            Message::ZoomSlider(value) => self.slide_zoom(value)?,
            // Read the current value on dispatch so key repeats accumulate.
            Message::ZoomSliderStep(delta) => {
                let percent = self.zoom_percent().clamp(1., 800.);
                let next = (percent + delta as f64).clamp(1., 800.);
                if next != percent {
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
                    self.change_preference(change)?;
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
                self.overflow = crate::overflow::subscribe(window, move || {
                    _ = sender.clone().complete(Message::SyncCommands);
                })
                .ok();
                self.window = window;
                let completion = ctx.completion();
                let sub = wheel::subscribe(move |delta, ctrl, position| {
                    _ = completion
                        .clone()
                        .complete(Message::Wheel(delta, ctrl, position));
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
            Message::Wheel(delta, ctrl, position) => {
                if self.file_actions.modal() {
                    return Ok(());
                }
                if self.inspector_visible()
                    && !self.chrome.wide()
                    && f64::from(position.X) >= self.viewport.0 - 352.
                {
                    return Ok(());
                }
                if self.strip_visible()
                    && let Some((_, y)) = self.navigation.local_point(
                        position,
                        (self.viewport.0, self.viewport.1 + filmstrip::HEIGHT),
                    )
                    && y >= self.viewport.1
                {
                    self.strip.wheel(delta);
                    return Ok(());
                }
                let Some(point) = self.navigation.local_point(position, self.viewport) else {
                    return Ok(());
                };
                if self.current.is_none() {
                    return Ok(());
                }
                self.navigation.show(ctx);
                match self
                    .navigation
                    .wheel(delta, ctrl, self.controls.prefs.wheel_zoom)
                {
                    navigation::Wheel::Zoom => self.wheel_zoom(ctx, delta, point)?,
                    navigation::Wheel::Step(steps) => {
                        self.handle(Message::Action(Action::Step(steps)), ctx)?
                    }
                    navigation::Wheel::Pending => {}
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
            Message::WindowEvent(display::WindowEvent::HostFocus) => {
                self.focus_timer = None;
                // If focus is still parked on the host after WinUI processes
                // WM_SETFOCUS, XAML will not receive any navigation keys.
                if self.page == Page::Image
                    && self.current.is_some()
                    && !self.file_actions.modal()
                    && display::host_has_focus(self.window)
                {
                    // The button can still own the pointer here. Moving focus
                    // before release cancels the click and prevents More opening.
                    if display::primary_pressed() {
                        self.focus_timer = Some(ctx.set_timeout(
                            std::time::Duration::from_millis(32),
                            Message::WindowEvent(display::WindowEvent::HostFocus),
                        ));
                    } else if !self
                        .overflow
                        .as_ref()
                        .is_some_and(|menu| menu.focus_if_open())
                    {
                        _ = self.canvas.request_focus();
                    }
                }
            }
            Message::WindowEvent(display::WindowEvent::Output) => {
                self.display_timer = Some(ctx.set_timeout(
                    std::time::Duration::from_millis(180),
                    Message::Action(Action::Refresh),
                ));
            }
            Message::Action(Action::Refresh) => self.refresh(ctx),
            Message::Display(display) => {
                self.display_task = None;
                self.display_known = display.is_some();
                let display = display.unwrap_or_default();
                if self.controls.display != display {
                    self.controls.display = display;
                    self.draw()?;
                }
            }
            Message::Surface(event) => self.surface(event, ctx)?,
            Message::Attached(result) => {
                if let Err(e) = result {
                    self.binding = None;
                    return Err(e);
                }
                if !self.loading
                    && let Some(path) = self.pending.take()
                {
                    self.start(ctx, path, 0);
                }
            }
            Message::Action(Action::PlayMotion) => self.toggle_live(ctx)?,
            Message::Action(Action::Escape) if self.live.active() && !self.chrome.fullscreen() => {
                self.stop_live()?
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
                self.drop_task = Some(ctx.spawn_background(move |cancel| {
                    Message::DropReady(files::dropped(paths, || cancel.is_cancelled()))
                }));
            }
            Message::DropReady(paths) => {
                self.drop_task = None;
                self.drop_count = Some(paths.len());
                self.open_files(ctx, paths);
            }
            Message::Action(Action::Fullscreen | Action::Escape)
                if self.current.is_some()
                    && (self.chrome.fullscreen()
                        || matches!(message, Message::Action(Action::Fullscreen))) =>
            {
                self.chrome
                    .toggle(self.window)
                    .map_err(|e| format!("{} · {e}", tr!(ToolbarFullScreen)))?;
                if self.crop.is_some() && matches!(self.magnification, Zoom::Pixels(_)) {
                    self.finish_zoom();
                    self.magnification = Zoom::Relative(self.zoom());
                }
                self.navigation.immersive = self.chrome.fullscreen();
                self.navigation.hover = false;
                self.navigation.focused = false;
                self.navigation
                    .set_top(if self.chrome.fullscreen() { 0. } else { 48. });
                self.navigation.show(ctx);
                if self.strip_visible() {
                    let preview = self.renderer.as_ref().and_then(Renderer::thumbnail);
                    self.strip.select(self.strip.album.clone(), preview, true);
                    self.load_strip(ctx);
                } else {
                    self.strip.hide();
                }
                _ = self.canvas.request_focus();
            }
            Message::Action(Action::Reload) => {
                if !self.loading && self.current.is_some() {
                    self.cancel_worker();
                    self.reload = true;
                    self.cache = Cache::default();
                    self.start(ctx, self.current.as_ref().unwrap().path.clone(), 0);
                }
            }
            Message::Action(Action::Step(direction)) => {
                if self.loading {
                    self.steps = queued_step(self.steps, direction);
                } else if let Some(path) = self.current.as_ref() {
                    self.start(ctx, path.path.clone(), direction);
                }
            }
            Message::Located(result, skipped) => {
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
                self.restore.cancel();
                _ = self.stop_live();
                let cached = self.cache.take(&key);
                if self.reload {
                    self.cancel_worker();
                }
                if let Some(texture) = cached.filter(|_| !self.reload) {
                    self.cancel_worker();
                    self.show(ctx, key, texture)?;
                } else {
                    self.requested = Some(key.clone());
                    self.upload(ctx, key, false);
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
            Message::Strip(update) => {
                match update {
                    filmstrip::Update::Recenter => {
                        self.strip.center();
                        return Ok(());
                    }
                    filmstrip::Update::Jump(path) => {
                        if !self.loading && self.current.as_ref().is_some_and(|k| k.path == path) {
                            return Ok(());
                        }
                        self.steps = 0;
                        if self.loading {
                            self.pending = Some(path);
                        } else {
                            self.start(ctx, path, 0);
                        }
                    }
                    filmstrip::Update::Metrics(metrics) => self.strip.moved(metrics),
                    filmstrip::Update::Ready(batch) => self.strip.ready(batch),
                }
                self.strip.settle(ctx);
                self.load_strip(ctx);
            }
            Message::Neighbours((album, mut keys)) => {
                self.neighbours = None;
                if !self.loading {
                    // After a non-adjacent jump in the same album, let the user
                    // finish scrubbing before decoding a new neighbourhood.
                    // The image, cached previews and index are ready immediately.
                    let distance = album.index.abs_diff(self.strip.album.index);
                    let jump = Arc::ptr_eq(&album.paths, &self.strip.album.paths) && distance > 1;
                    let loading = self.controls.prefs.loading;
                    let jump_from = if jump && loading.preload && distance > loading.radius {
                        self.strip.album.target(0)
                    } else {
                        None
                    };
                    self.cache.plan(&mut keys, jump_from);
                    if jump && let Some(key) = &self.current {
                        self.settle_jump = Some(ctx.set_timeout(
                            std::time::Duration::from_millis(500),
                            Message::ResumePreload(key.clone()),
                        ));
                    }
                    self.navigation.update(ctx, album.available());
                    let preview = self.renderer.as_ref().and_then(Renderer::thumbnail);
                    self.strip
                        .select(album, preview, self.controls.prefs.filmstrip);
                    if self.strip_visible() {
                        for key in &keys {
                            if let Some(preview) = self.cache.thumbnail(key) {
                                self.strip.seed(&key.path, preview);
                            }
                        }
                    }
                    if self.strip_visible() {
                        self.strip.settle(ctx);
                    }
                    self.queue = keys;
                    self.prefetch(ctx);
                }
            }
            Message::ResumePreload(key) => {
                if self.current.as_ref() == Some(&key) && self.settle_jump.take().is_some() {
                    self.prefetch(ctx);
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
                    if result.is_err() && self.retry != 0 && !self.skipped.contains(&key.path) {
                        self.skipped.push(key.path.clone());
                        self.start(ctx, key.path, self.retry);
                        return Ok(());
                    }
                    let Load::Ready(prepared) = result? else {
                        // The active request overtook a prefetch with a smaller budget.
                        self.loading = true;
                        self.requested = Some(key.clone());
                        self.upload(ctx, key, false);
                        return Ok(());
                    };
                    let texture = self.renderer.as_ref().unwrap().finish(*prepared);
                    self.show(ctx, key, texture)?;
                } else {
                    if let Ok(Load::OverBudget(bytes)) = result {
                        self.cache.remember_size(&key, bytes);
                        // Stop at the first neighbour that exceeds the texture budget.
                        self.queue.clear();
                    }
                    if let Ok(Load::Ready(prepared)) = result {
                        let renderer = self.renderer.as_ref().unwrap();
                        let mut texture = renderer.finish(*prepared);
                        // If a large prefetch would evict a recent view, fit
                        // it once on the GPU before admitting it to the cache.
                        if texture.bytes > self.cache.remaining()
                            && self.can_cache_current()
                            && renderer.cache_fit(&mut texture)
                        {
                            renderer.trim_allocations();
                        }
                        if self.strip_visible()
                            && let Some(preview) = &texture.thumbnail
                        {
                            self.strip.seed(&key.path, preview);
                        }
                        self.cache.insert(key, texture);
                    }
                    self.prefetch(ctx);
                }
            }
            Message::Action(action @ (Action::Zoom(_) | Action::Scale(_))) => {
                self.change_zoom(ctx, action)?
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
                    Action::Inspector
                    | Action::InspectorChecked(_)
                    | Action::CloseInspector
                    | Action::Analysis
                        if !self.chrome.fullscreen() || matches!(action, Action::Inspector) =>
                    {
                        // In fullscreen the I key can request the panel for
                        // when the viewer returns to windowed mode.
                        let show = match action {
                            Action::InspectorChecked(checked) => {
                                if checked == self.inspector_visible() {
                                    return Ok(());
                                }
                                checked
                            }
                            Action::CloseInspector => false,
                            Action::Analysis => true,
                            _ => !self.inspector_visible(),
                        };
                        if matches!(action, Action::Analysis) {
                            self.tab = 1;
                        }
                        self.chrome.set_inspector(&mut self.controls.prefs, show);
                        if !show
                            && !(matches!(action, Action::CloseInspector)
                                && self.inspector_toggle.request_focus())
                        {
                            _ = self.canvas.request_focus();
                        }
                    }
                    Action::Tab(tab) if self.inspector_visible() => self.tab = tab,
                    Action::GainMode if self.hdr => {
                        self.controls.prefs.mode = mode.next(self.has_gain)
                    }
                    Action::Mode(Some(index)) if self.hdr || self.current.is_none() => {
                        if let Some(&choice) = Mode::ALL.get(index)
                            && choice != mode
                            && (choice != Mode::Gain || self.has_gain)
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
                    Action::White(nits) if mode.uses_white() => self.controls.white_nits = nits,
                    Action::Target(nits)
                        if mode == Mode::Adaptive && previous.headroom == Headroom::Manual =>
                    {
                        self.controls.peak_nits = nits
                    }
                    Action::WheelZoom(zoom) => {
                        self.navigation.reset_wheel();
                        self.controls.prefs.wheel_zoom = zoom;
                    }
                    Action::Clip(clip) => self.controls.prefs.clip = clip,
                    _ => return Ok(()),
                }
                if previous != self.controls {
                    if previous.prefs.inspector == self.controls.prefs.inspector {
                        self.draw()?;
                    }
                    if previous.prefs != self.controls.prefs {
                        self.controls
                            .prefs
                            .save()
                            .map_err(|e| format!("{} · {e}", tr!(SettingsFailed)))?;
                    }
                }
            }
            Message::Drag(event) => self.contact(ctx, event)?,
        }
        Ok(())
    }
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

fn shortcut(info: KeyEventInfo) -> Option<Action> {
    match (info.key, info.modifiers) {
        (VirtualKey::F | VirtualKey(0x7a), InputModifiers::NONE) if !info.status.was_down => {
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
        (VirtualKey::B, InputModifiers::NONE) if !info.status.was_down => {
            Some(Action::Filmstrip(None))
        }
        (VirtualKey::I, InputModifiers::NONE) if !info.status.was_down => Some(Action::Inspector),
        (VirtualKey::G, InputModifiers::NONE) if !info.status.was_down => Some(Action::GainMode),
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
        Action::InspectorChecked(true),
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
    assert!(!Selectable.allows(Action::File(actions::Command::Copy), true));
    assert!(!Ordinary.allows(Action::PlayMotion, true));
    assert!(Text.allows(Action::Escape, false));
}

#[test]
fn absolute_jump_supersedes_pending_steps_and_keeps_retry_direction() {
    assert_eq!(queued_step(2, -1), 1);
    assert_eq!(queued_step(-1, i32::MAX), i32::MAX);
    assert_eq!(queued_step(i32::MAX, i32::MIN), i32::MIN);
    assert_eq!(queued_step(i32::MIN, 1), i32::MIN);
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
    type Input = (Vec<PathBuf>, Preferences, crate::activation::Startup);
    type Message = Message;

    fn create((path, preferences, startup): &Self::Input, ctx: &ComponentContext<Self>) -> Self {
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
            _observation: Some(observation),
            pending: path.first().cloned(),
            opening_at_launch: !path.is_empty(),
            explicit: (path.len() > 1).then(|| Arc::from(path.clone())),
            ..Self::default()
        }
    }

    fn update(&mut self, message: Message, ctx: &ComponentContext<Self>) {
        let previous_layout = self.panel_layout();
        if let Err(message) = self.handle(message, ctx) {
            if !self.loading {
                self.explicit = self.active_explicit.clone();
                self.reload = false;
                self.skipped.clear();
            }
            self.error = Some(message);
        }
        if self.current.is_some() || self.error.is_some() {
            self.opening_at_launch = false;
        }
        // Deleting the last image, or failing to load its successor, leaves
        // no texture to crop. Keep the frame only while a replacement loads.
        if self.current.is_none() && !self.loading {
            self.crop = None;
        }
        self.sync_panels(previous_layout, ctx);
        self.queue_commands(ctx);
        self.sync_fit(ctx);
        self.sync_analysis(ctx);
        if self.inspector_visible()
            && self.tab == 0
            && self.exif_open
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
        let title = self
            .current
            .as_ref()
            .and_then(|p| p.path.file_name())
            .map(|name| format!("{}   —   {}", name.to_string_lossy(), tr!(RustTitle)))
            .unwrap_or_else(|| tr!(RustTitle).into());
        ctx.window_visuals(self.visuals.clone().theme(self.controls.prefs.theme));
        ctx.on_color_scheme(ctx.callback(Message::Scheme));
        ctx.window_title(title);
        ctx.on_window_size(ctx.callback(Message::Size));
        let action = |a| ctx.callback(move |()| Message::Action(a));

        let loaded = self.current.is_some();
        let mut surface = vec![View::from(SwapChainPanel::new().element_ref(&self.panel))];
        let viewing = self.page == Page::Image;
        if viewing && !loaded && !self.loading && !self.opening_at_launch {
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
                        .horizontal_alignment(HorizontalAlignment::Center),
                ));
            surface.push(intro.into());
        }
        if (self.loading && (!loaded || self.requested.is_some()))
            || (self.restore.task.is_some()
                && (self.restore.pending.is_some()
                    || !self
                        .renderer
                        .as_ref()
                        .is_some_and(|r| r.fit_exact(self.zoom()))))
            || self.error.is_some()
            || self.file_actions.notice.is_some()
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

        let move_sender = ctx.sender();
        let sampler = self
            .tools
            .sampler(loaded && self.inspector_visible() && self.tab != 0, ctx);
        let nav = ctx.sender();
        let modal = self.file_actions.modal_guard.clone();
        let canvas = Border::new()
            .on_preview_key_down(RoutedCallback::new(move |key| {
                if modal.get() || !viewing {
                    return false;
                }
                match shortcut(key) {
                    Some(Action::PlayMotion) => nav.send(Message::Action(Action::PlayMotion)),
                    Some(_) => true, // already queued by the window
                    None => false,
                }
            }))
            .element_ref(&self.canvas)
            .is_tab_stop(viewing)
            .opacity(if viewing { 1. } else { 0. })
            .is_hit_test_visible(viewing)
            .focus_on_pointer_release(true)
            .automation_name(tr!(ViewerArea))
            .content(Grid::new().children(surface))
            .capture_pointer_on_press(true)
            .on_pointer_pressed(ctx.callback(|p: PointerEventInfo| {
                Message::Drag(if p.is_left_button_pressed {
                    Contact::Down(p.pointer_id, (p.x, p.y))
                } else {
                    Contact::Cancel
                })
            }))
            .on_pointer_moved(move |p: PointerEventInfo| {
                if p.is_left_button_pressed {
                    _ = move_sender.send(Message::Drag(Contact::Move(p.pointer_id, (p.x, p.y))));
                }
                if let Some(sample) = &sampler {
                    sample(p.x, p.y);
                }
            })
            .on_pointer_released(
                ctx.callback(|p: PointerEventInfo| Message::Drag(Contact::Up(p.pointer_id))),
            )
            .on_pointer_canceled(ctx.callback(|()| Message::Drag(Contact::Cancel)))
            .on_pointer_capture_lost(ctx.callback(|()| Message::Drag(Contact::Cancel)))
            .on_double_tapped(action(Action::Scale(Zoom::Fit)));

        let scene = self
            .navigation
            .overlay(canvas, ctx, viewing && self.crop.is_none());
        let scene = if viewing && loaded && self.crop.is_none() {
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
            content.push(keyed("crop", crop.overlay(ctx, self.viewport)));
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
                if let Some(overlay) = self.live_overlay(ctx) {
                    content.push(keyed("live", overlay));
                }
                if !self.live.active()
                    && let Some(position) = self.tools.split
                {
                    content.push(keyed("divider", self.divider(ctx, position)));
                }
                if self.strip_visible() {
                    content.push(keyed(
                        "filmstrip",
                        self.strip.view(ctx, self.panels.filmstrip),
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
        if let Some(overlay) = self.export_overlay(ctx) {
            content.push(keyed("export", overlay));
        }
        let key_sender = ctx.sender();
        let modal = self.file_actions.modal_guard.clone();
        let pending = self.pending_key.clone();
        let cropping = self.crop.is_some();
        let keys = RoutedCallback::new(move |key| {
            pending.take();
            if !modal.get()
                && let Some(a) = shortcut(key)
                && (!cropping || a.allowed_while_cropping())
                && FocusKind::Ordinary.allows(a, viewing)
            {
                // Queue one decision per key, so a later key or focus change
                // cannot overwrite an earlier event's routing result.
                let allowed = Arc::new(AtomicBool::new(true));
                pending.set(Some(allowed.clone()));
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
            .content(
                Grid::new()
                    .rows([GridLength::Auto, GridLength::STAR])
                    .children((
                        if viewing {
                            self.title_bar(ctx)
                        } else {
                            self.page_title(ctx)
                        },
                        Border::new()
                            .grid_row(1)
                            .content(body.content_dialog(self.file_dialog(ctx))),
                    )),
            )
            .into()
    }
}
