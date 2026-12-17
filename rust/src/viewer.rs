use crate::{
    cache::{self, Cache, Key},
    files,
    renderer::{Prepared, Renderer, Texture},
};
use std::path::PathBuf;
use windows_reactor::*;

pub const TITLE: &str = "HDR Image Viewer · Rust";

#[derive(Clone, Copy)]
pub enum Action {
    Open,
    Step(i32),
    Zoom(i32),
    Fit,
    GainMode,
}

pub enum Message {
    Surface(SwapChainPanelEvent),
    Attached(Result<(), String>),
    Action(Action),
    Selected(Result<Option<PathBuf>, String>),
    Located(Result<Key, String>),
    Neighbours(Vec<Key>),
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
    idle: Option<ComponentTimer>,
    worker: Option<(Key, ComponentTask)>,
    requested: Option<Key>,
    has_gain: bool,
    info: String,
    error: Option<String>,
    loading: bool,
    pending: Option<PathBuf>,
    steps: i32,
    zoom_steps: i32,
    drag: Option<(f64, f64)>,
}

impl Viewer {
    fn zoom(&self) -> f32 {
        2.0f32.powf(self.zoom_steps as f32 / 3.0)
    }

    fn draw(&mut self) -> Result<(), String> {
        let zoom = self.zoom();
        if let Some(renderer) = &mut self.renderer {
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
        self.zoom_steps = 0;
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

    fn handle(&mut self, message: Message, ctx: &ComponentContext<Self>) -> Result<(), String> {
        match message {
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
            Message::Neighbours(keys) => {
                if !self.loading {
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
            Message::Action(Action::GainMode) => {
                if self.has_gain
                    && let Some(renderer) = &mut self.renderer
                {
                    renderer.gain_mode = match renderer.gain_mode {
                        1 => 0,
                        0 => 3,
                        _ => 1,
                    };
                    self.draw()?;
                }
            }
            Message::Action(action) => {
                if self.current.is_none() {
                    return Ok(());
                }
                self.zoom_steps = match action {
                    Action::Zoom(delta) => (self.zoom_steps + delta).clamp(-9, 15),
                    _ => 0,
                };
                self.error = None;
                if let Some(renderer) = &mut self.renderer {
                    renderer.center();
                }
                self.draw()?;
            }
            Message::Drag(point) => {
                if let (Some((x, y)), Some((last_x, last_y))) = (point, self.drag)
                    && self.zoom_steps > 0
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
        (VirtualKey::G, InputModifiers::NONE) if !info.status.was_down => Some(Action::GainMode),
        (VirtualKey::O, InputModifiers::CONTROL) if !info.status.was_down => Some(Action::Open),
        (VirtualKey::LEFT | VirtualKey::PAGE_UP, InputModifiers::NONE) => Some(Action::Step(-1)),
        (VirtualKey::RIGHT | VirtualKey::PAGE_DOWN, InputModifiers::NONE) => Some(Action::Step(1)),
        (VirtualKey(0xbb | 0x6b), _) => Some(Action::Zoom(1)),
        (VirtualKey(0xbd | 0x6d), _) => Some(Action::Zoom(-1)),
        (VirtualKey(0x30 | 0x60), _) => Some(Action::Fit),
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
        let panel = ElementRef::new();
        let sender = ctx.sender();
        let observation = panel.observe_surface_metrics(move |event| {
            _ = sender.send(Message::Surface(event));
        });
        Self {
            panel,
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
        let canvas = Border::new()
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
            .on_double_tapped(action(Action::Fit));

        let mut content = vec![View::from(canvas)];
        if loaded {
            let button = |glyph: &'static str, label: &'static str, command| {
                Button::new()
                    .style(ButtonStyle::Subtle)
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
            let percent = if self.zoom_steps == 0 {
                "适应".into()
            } else {
                format!("{:.2}×", self.zoom())
            };
            let right = StackPanel::new()
                .grid_column(2)
                .orientation(Orientation::Horizontal)
                .children((
                    button("\u{e71f}", "缩小 (-)", Action::Zoom(-1)),
                    Button::new()
                        .style(ButtonStyle::Subtle)
                        .width(68.0)
                        .content(TextBlock::new().text(percent))
                        .on_click(action(Action::Fit))
                        .automation_name("适应窗口")
                        .tooltip("适应窗口 (0)"),
                    button("\u{e8a3}", "放大 (+)", Action::Zoom(1)),
                ));
            let info = TextBlock::new()
                .text(&self.info)
                .font_size(13.0)
                .opacity(0.85)
                .vertical_alignment(VerticalAlignment::Center)
                .text_alignment(TextAlignment::Center)
                .text_trimming(TextTrimming::CharacterEllipsis);
            let middle = if self.has_gain {
                let mode = match self.renderer.as_ref().unwrap().gain_mode {
                    1 => "HDR",
                    0 => "SDR",
                    _ => "增益图",
                };
                View::from(
                    StackPanel::new()
                        .orientation(Orientation::Horizontal)
                        .spacing(8.0)
                        .horizontal_alignment(HorizontalAlignment::Center)
                        .children((
                            info,
                            Button::new()
                                .content(TextBlock::new().text(mode))
                                .on_click(action(Action::GainMode))
                                .automation_name("切换增益图模式")
                                .tooltip("切换 HDR、SDR 和增益图 (G)"),
                        )),
                )
            } else {
                View::from(info)
            };
            content.push(
                Grid::new()
                    .grid_row(1)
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
                    shortcut(key).is_some_and(|a| key_sender.send(Message::Action(a)))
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
                        .rows([GridLength::STAR, GridLength::Auto])
                        .children(content),
                );
        ctx.window_frame(title, body)
    }
}
