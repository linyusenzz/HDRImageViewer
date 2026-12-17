mod inspector;
mod navigation;
mod zoom;
use crate::{
    cache::{self, Cache, Key},
    display::{self, Display},
    files,
    renderer::{Prepared, Renderer, Texture},
    settings::{Controls, Headroom, Mode, Preferences},
    wheel,
};
use std::path::PathBuf;
use windows_reactor::*;
use zoom::Zoom;

pub const TITLE: &str = "HDR Image Viewer · Rust";

#[derive(Clone, Copy)]
pub enum Action {
    Open,
    Step(i32),
    Zoom(i32),
    Scale(Zoom),
    GainMode,
    Inspector,
    Mode(Option<usize>),
    Headroom(Option<usize>),
    Target(Option<f32>),
    White(Option<f32>),
    Clip(bool),
    WheelZoom(bool),
    Refresh,
}

pub enum Message {
    Window(isize),
    OutputChanged,
    Wheel(i32, bool, windows::Foundation::Point),
    Display(Option<Display>),
    Surface(SwapChainPanelEvent),
    Attached(Result<(), String>),
    Action(Action),
    Selected(Result<Option<PathBuf>, String>),
    Located(Result<Key, String>),
    Neighbours(([bool; 2], Vec<Key>)),
    ShowArrows,
    HideArrows,
    ArrowFocus(bool),
    ReleaseScratch,
    Ready(Key, Result<Option<Box<Prepared>>, String>),
    Drag(Option<(f64, f64)>),
}

#[derive(Default)]
pub struct Viewer {
    renderer: Option<Renderer>,
    panel: ElementRef<SwapChainPanel>,
    canvas: ElementRef<Border>,
    binding: Option<SwapChainPanelBinding>,
    _observation: Option<ElementObservation>,
    visuals: WindowVisuals,
    viewport: (f64, f64),
    current: Option<Key>,
    cache: Cache,
    direction: i32,
    queue: Vec<Key>,
    neighbours: Option<ComponentTask>,
    navigation: navigation::Navigation,
    wheel: Option<wheel::Subscription>,
    idle: Option<ComponentTimer>,
    worker: Option<(Key, ComponentTask)>,
    requested: Option<Key>,
    controls: Controls,
    window: isize,
    display_task: Option<ComponentTask>,
    display_timer: Option<ComponentTimer>,
    display_known: bool,
    has_gain: bool,
    hdr: bool,
    apple: bool,
    info: String,
    error: Option<String>,
    loading: bool,
    pending: Option<PathBuf>,
    steps: i32,
    magnification: Zoom,
    drag: Option<(f64, f64)>,
}

impl Viewer {
    fn draw(&mut self) -> Result<(), String> {
        let zoom = self.zoom();
        if let Some(renderer) = &mut self.renderer {
            renderer.controls = self.controls;
            renderer.draw(zoom)?;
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
        self.viewport = (width, height);
        let w = (width * scale_x as f64).round().max(1.0) as u32;
        let h = (height * scale_y as f64).round().max(1.0) as u32;
        if self.renderer.is_none() {
            self.renderer = Some(Renderer::new(w, h)?);
        }
        let renderer = self.renderer.as_mut().unwrap();
        renderer.resize(w, h)?;
        renderer.set_scale(scale_x, scale_y)?;
        if self.binding != Some(binding) {
            let sender = ctx.sender();
            if !self
                .panel
                .request_set_swap_chain(renderer.swap_chain(), move |result| {
                    _ = sender.send(Message::Attached(
                        result.map_err(|e| format!("绑定显示表面失败：{e:?}")),
                    ));
                })
            {
                return Err("显示表面尚未就绪".into());
            }
            self.binding = Some(binding);
        }
        self.draw()
    }

    fn start(&mut self, ctx: &ComponentContext<Self>, path: PathBuf, steps: i32) {
        self.loading = true;
        self.error = None;
        self.queue.clear();
        if let Some(job) = self.neighbours.take() {
            job.cancel();
        }
        self.direction = if steps < 0 { -1 } else { 1 };
        ctx.spawn_background(move |_| {
            Message::Located(files::navigate(&path, steps).and_then(Key::read))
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
        let limit = prefetch.then(|| self.cache.remaining());
        let target = key.clone();
        let task = ctx.spawn_background(move |cancel| {
            let result = target
                .prepare(&device, limit, || cancel.is_cancelled())
                .map(|item| item.map(Box::new));
            Message::Ready(target, result)
        });
        self.worker = Some((key, task));
    }

    fn prefetch(&mut self, ctx: &ComponentContext<Self>) {
        if !self.loading && self.worker.is_none() && self.cache.remaining() > 0 {
            while let Some(key) = self.queue.pop() {
                if !self.cache.contains(&key) {
                    self.upload(ctx, key, true);
                    break;
                }
            }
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
        self.has_gain = texture.has_gain();
        self.hdr = texture.is_hdr();
        self.apple = texture.apple();
        self.info = texture.info();
        let renderer = self.renderer.as_mut().ok_or("显示表面尚未就绪")?;
        let last = renderer.select(texture);
        let path = key.path.clone();
        if let (Some(old), Some(previous)) = (self.current.replace(key), last)
            && old.path != path
            && old.path.parent() == path.parent()
        {
            self.cache.insert(old, previous);
        }
        self.magnification = Zoom::Fit;
        _ = self.canvas.request_focus();
        self.draw()?;
        self.schedule_neighbours(ctx, path);
        Ok(())
    }

    fn schedule_neighbours(&mut self, ctx: &ComponentContext<Self>, path: PathBuf) {
        let direction = self.direction;
        self.neighbours =
            Some(ctx.spawn_background(move |_| {
                Message::Neighbours(cache::neighbours(&path, direction))
            }));
    }

    fn mode(&self) -> Mode {
        self.controls.prefs.mode.effective(self.hdr, self.has_gain)
    }

    fn refresh(&mut self, ctx: &ComponentContext<Self>) {
        if let Some(task) = self.display_task.take() {
            task.cancel();
        }
        self.display_timer = None;
        let window = self.window;
        if window != 0 {
            self.display_task =
                Some(ctx.spawn_background(move |_| Message::Display(Display::query(window))));
        }
    }

    fn handle(&mut self, message: Message, ctx: &ComponentContext<Self>) -> Result<(), String> {
        match message {
            Message::Window(window) => {
                self.window = window;
                let completion = ctx.completion();
                let sub = wheel::subscribe(move |delta, ctrl, position| {
                    _ = completion
                        .clone()
                        .complete(Message::Wheel(delta, ctrl, position));
                });
                self.wheel = sub.ok();
                self.refresh(ctx);
            }
            Message::Wheel(delta, ctrl, position) => {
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
                    navigation::Wheel::Zoom => self.wheel_zoom(delta, point)?,
                    navigation::Wheel::Step(steps) => {
                        self.handle(Message::Action(Action::Step(steps)), ctx)?
                    }
                    navigation::Wheel::Pending => {}
                }
            }
            Message::OutputChanged => {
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
            Message::Action(Action::Open) => {
                if !ctx
                    .run_window(|window| Message::Selected(files::pick(window.as_raw() as isize)))
                {
                    return Err("无法打开文件选择器".into());
                }
            }
            Message::Selected(result) => {
                if let Some(path) = result? {
                    self.steps = 0;
                    if self.loading || self.binding.is_none() {
                        self.pending = Some(path);
                    } else {
                        self.start(ctx, path, 0);
                    }
                }
            }
            Message::Action(Action::Step(direction)) => {
                if self.loading {
                    self.steps = self.steps.saturating_add(direction);
                } else if let Some(path) = self.current.as_ref() {
                    self.start(ctx, path.path.clone(), direction);
                }
            }
            Message::Located(result) => {
                if self.redirect(ctx, result.as_ref().ok().map(|k| &k.path)) {
                    return Ok(());
                }
                let key = match result {
                    Ok(key) => key,
                    Err(error) => {
                        self.loading = false;
                        return Err(error);
                    }
                };
                if !files::supported(&key.path) {
                    self.loading = false;
                    return Err("暂不支持此图片格式".into());
                }
                if self.current.as_ref() == Some(&key) {
                    // A step beyond the end keeps the active texture and zoom.
                    self.loading = false;
                    self.schedule_neighbours(ctx, key.path);
                } else if let Some(texture) = self.cache.take(&key) {
                    self.cancel_worker();
                    self.show(ctx, key, texture)?;
                } else {
                    self.requested = Some(key.clone());
                    self.upload(ctx, key, false);
                }
            }
            Message::ShowArrows => self.navigation.show(ctx),
            Message::HideArrows => self.navigation.expire(ctx),
            Message::ArrowFocus(keyboard) => self.navigation.focus(ctx, keyboard),
            Message::Neighbours((available, keys)) => {
                if !self.loading {
                    self.navigation.update(ctx, available);
                    self.cache.retain(&keys);
                    self.queue = keys;
                    self.prefetch(ctx);
                }
            }
            Message::ReleaseScratch => {
                if let Some(r) = &self.renderer {
                    r.scratch.release();
                }
                self.idle = None;
            }
            Message::Ready(key, result) => {
                if matches!(&result,Ok(Some(item)) if item.spare.is_some()) {
                    self.idle = Some(
                        ctx.set_timeout(std::time::Duration::from_secs(2), Message::ReleaseScratch),
                    );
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
                    let Some(prepared) = result? else {
                        // The active request overtook a prefetch with a smaller budget.
                        self.loading = true;
                        self.requested = Some(key.clone());
                        self.upload(ctx, key, false);
                        return Ok(());
                    };
                    let texture = self.renderer.as_ref().unwrap().finish(*prepared);
                    self.show(ctx, key, texture)?;
                } else {
                    if let Ok(Some(prepared)) = result {
                        let texture = self.renderer.as_ref().unwrap().finish(*prepared);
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
                    Action::Inspector if self.current.is_some() => {
                        self.controls.prefs.inspector = !previous.prefs.inspector;
                        if !self.controls.prefs.inspector {
                            _ = self.canvas.request_focus();
                        }
                    }
                    Action::GainMode if self.hdr => {
                        self.controls.prefs.mode = mode.next(self.has_gain)
                    }
                    Action::Mode(Some(index)) if self.hdr => {
                        if let Some(&choice) = Mode::ALL.get(index)
                            && choice != mode
                            && (choice != Mode::Gain || self.has_gain)
                        {
                            self.controls.prefs.mode = choice;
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
                            .map_err(|e| format!("保存显示偏好失败：{e}"))?;
                    }
                }
            }
            Message::Drag(point) => {
                if point.is_some() && self.drag.is_none() {
                    self.navigation.show(ctx);
                }
                if let (Some((x, y)), Some((last_x, last_y))) = (point, self.drag)
                    && self.zoom() > 1.
                    && let Some(renderer) = &mut self.renderer
                {
                    renderer.pan_by(
                        ((x - last_x) / self.viewport.0) as f32,
                        ((y - last_y) / self.viewport.1) as f32,
                    );
                    self.draw()?;
                }
                self.drag = point;
            }
        }
        Ok(())
    }
}

fn shortcut(info: KeyEventInfo) -> Option<Action> {
    match (info.key, info.modifiers) {
        (VirtualKey::I, InputModifiers::NONE) if !info.status.was_down => Some(Action::Inspector),
        (VirtualKey::G, InputModifiers::NONE) if !info.status.was_down => Some(Action::GainMode),
        (VirtualKey::O, InputModifiers::CONTROL) if !info.status.was_down => Some(Action::Open),
        (VirtualKey::LEFT | VirtualKey::PAGE_UP, InputModifiers::NONE) => Some(Action::Step(-1)),
        (VirtualKey::RIGHT | VirtualKey::PAGE_DOWN, InputModifiers::NONE) => Some(Action::Step(1)),
        (VirtualKey(0xbb | 0x6b), _) => Some(Action::Zoom(1)),
        (VirtualKey(0xbd | 0x6d), _) => Some(Action::Zoom(-1)),
        (VirtualKey(0x31 | 0x61), InputModifiers::CONTROL) => Some(Action::Scale(Zoom::Pixels(1.))),
        (VirtualKey(0x30 | 0x60), _) => Some(Action::Scale(Zoom::Fit)),
        _ => None,
    }
}

impl Component for Viewer {
    type Input = Option<PathBuf>;
    type Message = Message;

    fn create(path: &Self::Input, ctx: &ComponentContext<Self>) -> Self {
        let mut visuals = WindowVisuals::new()
            .theme(WindowTheme::Dark)
            .backdrop(SystemBackdrop::Mica);
        if let Ok(exe) = std::env::current_exe() {
            let icon = exe.with_file_name("AppIcon.ico");
            if icon.is_file() {
                visuals = visuals.icon(icon.to_string_lossy().as_ref());
            }
        }
        let navigation = navigation::Navigation::default();
        let observer = ctx.sender();
        _ = ctx.run_window(move |window| {
            let handle = window.as_raw() as isize;
            display::observe(handle, move || {
                _ = observer.send(Message::OutputChanged);
            });
            Message::Window(handle)
        });
        let panel = ElementRef::new();
        let sender = ctx.sender();
        let observation = panel.observe_surface_metrics(move |event| {
            _ = sender.send(Message::Surface(event));
        });
        Self {
            panel,
            navigation,
            controls: Controls {
                prefs: Preferences::load(),
                ..Controls::default()
            },
            visuals,
            _observation: Some(observation),
            pending: path.clone(),
            ..Self::default()
        }
    }

    fn update(&mut self, message: Message, ctx: &ComponentContext<Self>) {
        if let Err(message) = self.handle(message, ctx) {
            self.error = Some(message);
        }
    }

    fn view(&self, _: &Self::Input, ctx: &mut ViewContext<Self>) -> View {
        let title = self
            .current
            .as_ref()
            .and_then(|p| p.path.file_name())
            .map(|name| format!("{}   —   {TITLE}", name.to_string_lossy()))
            .unwrap_or_else(|| TITLE.into());
        ctx.window_visuals(self.visuals.clone());
        let action = |a| ctx.callback(move |()| Message::Action(a));

        let loaded = self.current.is_some();
        let mut surface = vec![View::from(SwapChainPanel::new().element_ref(&self.panel))];
        if !loaded && !self.loading {
            let intro = StackPanel::new()
                .spacing(14.0)
                .horizontal_alignment(HorizontalAlignment::Center)
                .vertical_alignment(VerticalAlignment::Center)
                .children((
                    FontIcon::new()
                        .glyph("\u{eb9f}")
                        .font_size(46.0)
                        .opacity(0.75),
                    TextBlock::new()
                        .text("将图片拖到此处")
                        .font_size(21.0)
                        .font_weight(FontWeight::SEMI_BOLD)
                        .horizontal_alignment(HorizontalAlignment::Center),
                    Button::new()
                        .style(ButtonStyle::Accent)
                        .content("打开图片")
                        .padding(Thickness::xy(30.0, 7.0))
                        .horizontal_alignment(HorizontalAlignment::Center)
                        .on_click(action(Action::Open))
                        .tooltip("打开图片 (Ctrl+O)"),
                ));
            surface.push(intro.into());
        }
        if (self.loading && (!loaded || self.requested.is_some())) || self.error.is_some() {
            let status = self.error.as_deref().unwrap_or("正在打开图片…");
            surface.push(
                Border::new()
                    .corner_radius(7.0)
                    .background(Color::argb(235, 43, 43, 45))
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
        let nav = ctx.sender();
        let canvas = Border::new()
            .on_preview_key_down(RoutedCallback::new(move |key| {
                shortcut(key).is_some_and(|action| nav.send(Message::Action(action)))
            }))
            .element_ref(&self.canvas)
            .is_tab_stop(true)
            .focus_on_pointer_release(true)
            .automation_name("图片查看区")
            .content(Grid::new().children(surface))
            .capture_pointer_on_press(true)
            .on_pointer_pressed(ctx.callback(|p: PointerEventInfo| {
                Message::Drag(p.is_left_button_pressed.then_some((p.x, p.y)))
            }))
            .on_pointer_moved(move |p: PointerEventInfo| {
                if p.is_left_button_pressed {
                    _ = move_sender.send(Message::Drag(Some((p.x, p.y))));
                }
            })
            .on_pointer_released(ctx.callback(|_: PointerEventInfo| Message::Drag(None)))
            .on_pointer_capture_lost(ctx.callback(|()| Message::Drag(None)))
            .on_double_tapped(action(Action::Scale(Zoom::Fit)));

        let mut content = vec![self.navigation.overlay(canvas, ctx)];
        if loaded {
            if self.controls.prefs.inspector {
                content.push(self.inspector(ctx));
            }
            let button = |glyph: &'static str, label: &'static str, command| {
                Button::new()
                    .style(ButtonStyle::Subtle)
                    .is_enabled(match command {
                        Action::Step(-1) => self.navigation.available[0],
                        Action::Step(1) => self.navigation.available[1],
                        _ => true,
                    })
                    .width(38.0)
                    .height(34.0)
                    .content(FontIcon::new().font_size(16.0).glyph(glyph))
                    .on_click(action(command))
                    .automation_name(label)
                    .tooltip(label)
            };
            let left = StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(4.0)
                .children((
                    button("\u{e8e5}", "打开图片 (Ctrl+O)", Action::Open),
                    button("\u{e76b}", "上一张 (←)", Action::Step(-1)),
                    button("\u{e76c}", "下一张 (→)", Action::Step(1)),
                ));
            let right = self.zoom_controls(ctx);
            let narrow = self.viewport.0
                + if self.controls.prefs.inspector {
                    304.
                } else {
                    0.
                }
                < 700.;
            let info = TextBlock::new()
                .text(if narrow && self.hdr { "" } else { &self.info })
                .font_size(13.0)
                .opacity(0.85)
                .vertical_alignment(VerticalAlignment::Center)
                .text_alignment(TextAlignment::Center)
                .text_trimming(TextTrimming::CharacterEllipsis);
            let middle = if self.hdr {
                let label = if self.has_gain {
                    "切换增益图模式"
                } else {
                    "切换 HDR 模式"
                };
                let toggle = Button::new()
                    .grid_column(1)
                    .content(TextBlock::new().text(self.mode().label()))
                    .on_click(action(Action::GainMode))
                    .automation_name(label)
                    .tooltip("切换显示模式 (G)");
                View::from(
                    Grid::new()
                        .columns([GridLength::STAR, GridLength::Auto])
                        .horizontal_alignment(HorizontalAlignment::Center)
                        .children((info.margin(Thickness::xy(8., 0.)), toggle)),
                )
            } else {
                View::from(info)
            };
            content.push(
                Grid::new()
                    .grid_row(1)
                    .grid_column_span(2)
                    .margin(Thickness::xy(12.0, 9.0))
                    .columns([GridLength::Auto, GridLength::STAR, GridLength::Auto])
                    .children((left, Border::new().grid_column(1).content(middle), right))
                    .into(),
            );
        }
        let key_sender = ctx.sender();
        let body =
            Border::new()
                .on_preview_key_down(RoutedCallback::new(move |key| {
                    shortcut(key).is_some_and(|a| {
                        matches!(
                            a,
                            Action::Inspector
                                | Action::GainMode
                                | Action::Open
                                | Action::Scale(Zoom::Pixels(_))
                        ) && key_sender.send(Message::Action(a))
                    })
                }))
                .drop_policy(DragDropPolicy::new().storage_items(
                    DragDropAction::new(DragDropOperation::Copy).caption("打开图片"),
                ))
                .on_drop(ctx.callback(|data| {
                    let path = match data {
                        DroppedData::StorageItems(items) => items
                            .into_iter()
                            .map(|i| PathBuf::from(i.path))
                            .find(|path| files::supported(path)),
                        _ => None,
                    };
                    Message::Selected(path.map(Some).ok_or_else(|| "请拖入支持的图片".into()))
                }))
                .content(
                    Grid::new()
                        .columns([GridLength::STAR, GridLength::Auto])
                        .rows([GridLength::STAR, GridLength::Auto])
                        .children(content),
                );
        ctx.window_frame(title, body)
    }
}
