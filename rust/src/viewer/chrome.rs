//! The window title, photo toolbar and immersive mode share the same
//! breakpoints as the desktop viewer. Coordinates are in DIPs here.
mod presenter;

use super::*;
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::{
        Input::KeyboardAndMouse::ReleaseCapture,
        WindowsAndMessaging::{HTCAPTION, PostMessageW, WM_NCLBUTTONDOWN},
    },
};

pub(super) const INSPECTOR_WIDTH: f64 = 352.;

#[derive(Default)]
pub(super) struct Chrome {
    pub width: f64,
    pub height: f64,
    pub(super) compact_title: bool,
    pub(super) narrow_inspector_requested: bool,
    pub(super) restart_dismissed: bool,
    pub(super) fullscreen: bool,
    pub(super) pending_fullscreen: Option<bool>,
}

impl Chrome {
    pub(super) fn resize(&mut self, width: f64, height: f64, minimum: bool) {
        // At minimum size the release enters compact mode when commands
        // leave the primary bar. A gradual resize with only More visible
        // keeps the normal filename space. Growing exits compact mode.
        let had_primary = TitleLayout::available(self.width - TitleLayout::RESERVED)
            >= TitleLayout::MORE + TitleLayout::ICON_ONLY;
        self.compact_title = minimum && (self.compact_title || self.width == 0. || had_primary);
        self.width = width;
        self.height = height;
    }

    pub fn crop_height(&self) -> f64 {
        // Exclude the 48 DIP title bar, as in HomeRoot.ActualHeight.
        ((self.height - 48.) * 0.45).clamp(160., 240.)
    }

    pub fn wide(&self) -> bool {
        self.width >= 920.
    }
    // The saved preference alone should never cover the image on startup.
    // An explicit request survives resizing and visiting another page.
    pub fn set_inspector(&mut self, prefs: &mut Preferences, show: bool) {
        self.narrow_inspector_requested = show;
        prefs.inspector = show;
    }
    pub fn fullscreen(&self) -> bool {
        self.fullscreen
    }

    pub(super) fn target_fullscreen(&self) -> bool {
        self.pending_fullscreen.unwrap_or(self.fullscreen)
    }
}

pub(super) fn icon(glyph: &'static str, label: &'static str, id: &'static str) -> Button {
    Button::new()
        .style(ButtonStyle::Subtle)
        .width(32.)
        .height(32.)
        .padding(0.)
        .content(
            FontIcon::new()
                .font_size(
                    if matches!(
                        id,
                        "PreviousImageButton"
                            | "NextImageButton"
                            | "CloseInspectorButton"
                            | "SettingsBackButton"
                    ) {
                        12.
                    } else {
                        16.
                    },
                )
                .glyph(glyph),
        )
        .automation_name(label)
        .automation_id(id)
}

// The WinUI TitleBar reserves both caption insets. Within its content,
// MainWindow keeps up to 35% for the filename plus two 12 DIP gaps.
#[derive(Clone, Copy, PartialEq)]
struct TitleLayout {
    content: f64,
    inset: f64,
    labels: bool,
    widths: [f64; 5],
    visible: usize,
}

impl TitleLayout {
    // WinUI reserves a 4 DIP inset when the 48 DIP overflow button fits
    // without encroaching on the minimum filename and drag region.
    const INSET: f64 = 4.;
    const BUTTON: f64 = 48.;
    const MORE: f64 = Self::BUTTON + Self::INSET;
    const SEPARATOR: f64 = 6.;
    const RESERVED: f64 = 278.;
    const ICON_ONLY: f64 = 68.;

    fn available(content: f64) -> f64 {
        (content - (content * 0.35).min(360.) - 24.).max(Self::BUTTON)
    }

    fn new(width: f64, compact: bool, labels: [&str; 5]) -> Self {
        let content = (width - Self::RESERVED - if compact { 17. } else { 0. }).max(Self::MORE);
        let available = Self::available(content);
        let show_labels = width >= 640.;
        let widths = labels.map(|label| {
            if !show_labels {
                return Self::ICON_ONLY;
            }
            // Reserve a full 12 DIP em for CJK and a conservative advance
            // for Latin/Cyrillic. The button includes icon, padding and gap.
            let text: f64 = label
                .chars()
                .map(|ch| if ch >= '\u{2e80}' { 12. } else { 8. })
                .sum();
            48. + text.max(24.)
        });
        let mut used = Self::MORE;
        let mut visible = 0;
        for (i, w) in widths.iter().enumerate() {
            used += w;
            if i == 3 {
                used += Self::SEPARATOR;
            }
            if used > available {
                break;
            }
            visible += 1;
        }
        Self {
            content,
            inset: (available - Self::BUTTON).min(Self::INSET),
            labels: show_labels,
            widths,
            visible,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
struct TitleCommand {
    id: &'static str,
    label: &'static str,
    name: &'static str,
    glyph: &'static str,
    tip: &'static str,
    action: Action,
    active: bool,
    enabled: bool,
}
impl TitleCommand {
    fn help(self, keys: crate::settings::Shortcuts) -> String {
        let index = match self.action {
            Action::Inspector => 3,
            Action::Analysis => 6,
            Action::Crop if !self.active => 7,
            Action::File(actions::Command::Export) => 8,
            _ => return self.tip.into(),
        };
        shortcuts::hint(keys, index, self.tip)
    }
}

#[derive(PartialEq, Eq, Debug, Clone, Copy)]
pub(super) struct CommandState {
    labels: bool,
    active: bool,
    loaded: bool,
    crop: bool,
    hdr: bool,
    exporting: bool,
}

// Conservative advances for the 14 DIP title. Reserve the final digits and
// extension before shortening the stem. Keep the actual file name for UIA.
fn title_advance(ch: char) -> f64 {
    match ch {
        'i' | 'l' | ' ' | '.' => 4.,
        'W' | 'M' | 'w' | 'm' | '\u{2e80}'.. => 14.,
        'A'..='Z' => 10.,
        _ => 8.5,
    }
}

pub(super) fn filename_width(name: &str) -> f64 {
    name.chars().map(title_advance).sum()
}

fn fit_filename(name: &str, width: f64) -> String {
    if filename_width(name) <= width {
        return name.into();
    }
    let mut remaining = width - 16.;
    let mut tail = name.len();
    for (i, ch) in name.char_indices().rev() {
        if remaining < title_advance(ch) || remaining < width * 0.36 {
            break;
        }
        remaining -= title_advance(ch);
        tail = i;
    }
    let mut head = 0;
    for ch in name[..tail].chars() {
        remaining -= title_advance(ch);
        if remaining < 0. {
            break;
        }
        head += ch.len_utf8();
    }
    format!("{}…{}", &name[..head], &name[tail..])
}

pub(super) struct Status {
    file: PathBuf,
    kind: &'static str,
    key: Option<crate::renderer::StatusKey>,
    text: String,
    tooltip: String,
}

impl Viewer {
    pub(super) fn request_fullscreen(
        &mut self,
        ctx: &ComponentContext<Self>,
        fullscreen: bool,
    ) -> Result<(), String> {
        // WinUI reserves a physical pixel for the extended title bar when
        // sizing the XAML island. Let Reactor detach/restore the bar before
        // SetPresenter resizes the window, including on exit from fullscreen.
        if self.chrome.pending_fullscreen.is_none() && !ctx.run_window(|_| Message::ApplyFullscreen)
        {
            return Err(tr!(ToolbarFullScreen).into());
        }
        self.chrome.pending_fullscreen = Some(fullscreen);
        Ok(())
    }

    pub(super) fn apply_fullscreen(&mut self, ctx: &ComponentContext<Self>) -> Result<(), String> {
        let Some(fullscreen) = self.chrome.pending_fullscreen.take() else {
            return Ok(());
        };
        if fullscreen == self.chrome.fullscreen()
            || (fullscreen && (self.page != Page::Image || self.current.is_none()))
        {
            return Ok(());
        }
        presenter::set_fullscreen(self.window, fullscreen)
            .map_err(|e| format!("{} · {e}", tr!(ToolbarFullScreen)))?;
        self.chrome.fullscreen = fullscreen;
        self.library.open = false;
        if !fullscreen {
            self.clean_view = false;
        }
        if self.crop.is_some() && matches!(self.magnification, Zoom::Pixels(_)) {
            self.finish_zoom();
            self.magnification = Zoom::Relative(self.zoom());
        }
        self.navigation.immersive = fullscreen;
        self.navigation.hover = false;
        self.navigation.focused = false;
        self.navigation.set_top(if fullscreen { 0. } else { 48. });
        self.navigation.show(ctx);
        if self.strip_visible() {
            let preview = self.renderer.as_ref().and_then(Renderer::thumbnail);
            self.strip.select(self.strip.album.clone(), preview, true);
            self.load_strip(ctx);
        } else {
            self.strip.hide();
        }
        _ = self.canvas.request_focus();
        Ok(())
    }

    pub(super) fn inspector_visible(&self) -> bool {
        self.page == Page::Image
            && self.crop.is_none()
            && !self.chrome.fullscreen()
            && self.controls.prefs.inspector
            && (self.chrome.wide() || self.chrome.narrow_inspector_requested)
    }

    fn title_commands(&self) -> ([TitleCommand; 5], TitleLayout) {
        let loaded = self.current.is_some();
        let cropping = self.crop.is_some();
        let export = if cropping {
            tr!(ExportWhole)
        } else if loaded && self.hdr {
            tr!(ToolbarSingleLayerSaveAs)
        } else {
            tr!(ExportImage)
        };
        let commands = [
            TitleCommand {
                id: "OpenImageButton",
                label: tr!(ViewerCommandOpen),
                name: tr!(ToolbarOpenImage),
                glyph: "\u{e8e5}",
                tip: tr!(OpenShortcut),
                action: Action::Open,
                active: false,
                enabled: true,
            },
            TitleCommand {
                id: "TopCropButton",
                name: if cropping {
                    tr!(ExitCrop)
                } else {
                    tr!(TopToolbarCrop)
                },
                label: if cropping {
                    tr!(ExitCrop)
                } else {
                    tr!(ViewerCommandCrop)
                },
                glyph: "\u{e7a8}",
                tip: if cropping {
                    tr!(ExitCropShortcut)
                } else {
                    tr!(ViewerCommandCrop)
                },
                action: Action::Crop,
                active: false,
                enabled: loaded,
            },
            TitleCommand {
                id: "SingleLayerHdrSaveAsButton",
                label: if cropping {
                    export
                } else {
                    tr!(ViewerCommandExport)
                },
                name: export,
                glyph: "\u{e74e}",
                tip: export,
                action: Action::File(actions::Command::Export),
                active: false,
                enabled: loaded,
            },
            TitleCommand {
                id: "TopInspectorToggleButton",
                label: tr!(ViewerSidebar),
                name: tr!(TopToolbarToggleInspector),
                glyph: if self.inspector_visible() {
                    "\u{e89f}"
                } else {
                    "\u{e8a0}"
                },
                tip: if self.inspector_visible() {
                    tr!(InspectorToggleHide)
                } else {
                    tr!(InspectorToggleShow)
                },
                action: Action::Inspector,
                active: self.inspector_visible(),
                enabled: !cropping && !self.file_actions.exporting(),
            },
            TitleCommand {
                id: "ViewerToolsButton",
                label: tr!(ViewerCommandAnalysis),
                name: tr!(ToolbarViewerTools),
                glyph: "\u{e9d9}",
                tip: tr!(ToolbarViewerToolsToolTip),
                action: Action::Analysis,
                active: false,
                enabled: !cropping && !self.file_actions.exporting(),
            },
        ];
        let layout = TitleLayout::new(
            self.chrome.width,
            self.chrome.compact_title,
            commands.map(|cmd| cmd.label),
        );
        (commands, layout)
    }

    pub(super) fn queue_commands(&mut self, ctx: &ComponentContext<Self>) {
        if self.overflow.is_none() {
            return;
        }
        let state = if self.page == Page::Image && !self.chrome.target_fullscreen() {
            Some(CommandState {
                labels: self.chrome.width >= 640.,
                active: self.inspector_visible(),
                loaded: self.current.is_some(),
                crop: self.crop.is_some(),
                hdr: self.hdr,
                exporting: self.file_actions.exporting(),
            })
        } else {
            None
        };
        if self.command_state != state {
            self.command_state = state;
            _ = ctx.run_window(|_| Message::SyncCommands);
        }
    }

    pub(super) fn sync_commands(&mut self, ctx: &ComponentContext<Self>) {
        let Some(bar) = &self.overflow else {
            return;
        };
        let Some(state) = self.command_state else {
            self.native_commands = false;
            self.focus_inspector_command = false;
            return;
        };
        if !bar.has_root() {
            return;
        }
        let (commands, _) = self.title_commands();
        let restore = if std::mem::take(&mut self.focus_inspector_command) {
            Some("TopInspectorToggleButton")
        } else {
            bar.focused_id().and_then(|id| {
                commands
                    .iter()
                    .find(|c| id == c.id && c.enabled)
                    .map(|c| c.id)
            })
        };
        let group = commands.iter().map(|cmd| {
            let action = cmd.action;
            let sender = ctx.completion();
            crate::overflow::Button {
                id: cmd.id,
                name: cmd.name,
                label: cmd.label,
                glyph: cmd.glyph,
                help: cmd.help(self.controls.prefs.shortcuts),
                checked: matches!(action, Action::Inspector).then_some(cmd.active),
                enabled: cmd.enabled,
                click: Box::new(move || {
                    _ = sender.clone().complete(Message::Action(action));
                }),
            }
        });
        // Leave the ordinary secondary commands in place until the native
        // primary group is ready, including on systems without XamlReader.
        let installed = bar.set_primary(group, state.labels);
        if installed.is_err() && self.native_commands {
            _ = bar.set_primary([], state.labels);
        }
        self.native_commands = installed.is_ok();
        if let Some(id) = restore
            && !bar.focus_command(id)
        {
            _ = self.canvas.request_focus();
        }
    }

    pub(super) fn title_bar(&self, ctx: &ViewContext<Self>) -> View {
        // Detach the custom non-client area, keeping the canvas in its row.
        if self.chrome.target_fullscreen() {
            return Grid::new().height(0.).into();
        }
        let loaded = self.current.is_some();
        let (commands, layout) = self.title_commands();
        let commands = component::<TitleCommands>(
            "title-commands",
            CommandInput {
                loaded,
                can_compare: self.crop.is_none() && !self.file_actions.exporting(),
                comparing: self.comparing(),
                locked: self.view_locked(),
                keys: self.controls.prefs.shortcuts,
                commands,
                layout,
                native: self.native_commands && self.command_state.is_some(),
                inspector_toggle: self.inspector_toggle.clone(),
                action: ctx.callback(Message::Action),
            },
        );
        let filename = self
            .current
            .as_ref()
            .and_then(|k| k.path.file_name())
            .map(|n| n.to_string_lossy())
            .unwrap_or_else(|| tr!(RustTitle).into());
        let window = self.window;
        // WinUI's TitleBar content presenter reserves extra space on the
        // right. Overlay the caption in the same row, outside that presenter,
        // between the maximum command width and the system caption buttons.
        let command_limit =
            TitleLayout::MORE + TitleLayout::SEPARATOR + layout.widths.iter().sum::<f64>();
        let left = 26. + TitleLayout::available(layout.content).min(command_limit);
        let right = 164.;
        let name = TextBlock::new()
            .text(fit_filename(
                &filename,
                self.chrome.width - left - right - 4.,
            ))
            .automation_name(&*filename)
            .automation_id("ViewerFileName")
            .vertical_alignment(VerticalAlignment::Center)
            .text_alignment(TextAlignment::Center)
            .text_trimming(TextTrimming::CharacterEllipsis)
            .tooltip(&*filename);
        let name = Border::new()
            .margin(Thickness::new(left, 0., right, 0.))
            .background(Color::argb(0, 0, 0, 0))
            // The filename is a non-interactive title-bar area. Forward a
            // left press to the native caption handler so the window can be
            // moved even when the automatic drag-region calculation treats
            // the custom title content as a hit-test surface.
            .on_pointer_pressed(RoutedCallback::new(move |p: PointerEventInfo| {
                if p.is_left_button_pressed {
                    unsafe {
                        let _ = ReleaseCapture();
                        _ = PostMessageW(
                            Some(HWND(window as *mut _)),
                            WM_NCLBUTTONDOWN,
                            WPARAM(HTCAPTION as usize),
                            LPARAM(0),
                        );
                    }
                }
                false
            }))
            .content(name);
        let bar = TitleBar::new()
            .automation_id("AppTitleBar")
            .automation_name(&*filename)
            .preferred_height(WindowTitleBarHeight::Tall)
            .height(48.)
            .content(
                Grid::new()
                    // The native CommandBar handles its own leading inset.
                    // Only the fallback row needs the host padding offset.
                    .margin(Thickness::new(
                        if self.native_commands { 0. } else { -2. },
                        0.,
                        0.,
                        0.,
                    ))
                    .width(layout.content)
                    .columns([GridLength::Auto, GridLength::STAR])
                    .children([self.shortcut_scope(FocusKind::Tabs, commands).into()]),
            );
        Grid::new().height(48.).children((bar, name)).into()
    }

    fn cached_status(&self) -> Option<std::cell::Ref<'_, Status>> {
        let file = &self.current.as_ref()?.path;
        // Match ImageWorkspaceViewModel.HdrKind (the descriptor enum name).
        let kind = if self.has_gain {
            "GainMap"
        } else if self.hdr {
            "SingleLayerHdr"
        } else {
            "StandardDynamicRange"
        };
        let key = self.renderer.as_ref().map(|r| r.status_key(self.zoom()));
        let mut cache = self.status_cache.borrow_mut();
        if cache.as_ref().is_none_or(|s| {
            s.file != *file || s.kind != kind || (self.zoom_motion.is_none() && s.key != key)
        }) {
            let name = file.file_name()?.to_string_lossy();
            let text = self
                .renderer
                .as_ref()
                .map(|r| r.render_status(self.zoom()))
                .unwrap_or_else(|| tr!(WorkspaceWaiting).into());
            let tooltip = format!("{name}\n{kind}\n{text}");
            *cache = Some(Status {
                file: file.clone(),
                kind,
                key,
                text,
                tooltip,
            });
        }
        drop(cache);
        Some(std::cell::Ref::map(self.status_cache.borrow(), |s| {
            s.as_ref().unwrap()
        }))
    }

    fn status_tooltip(&self) -> Option<String> {
        self.cached_status().map(|s| s.tooltip.clone())
    }

    pub(super) fn diagnostic_status(&self) -> String {
        self.cached_status()
            .map_or_else(|| tr!(WorkspaceWaiting).into(), |s| s.text.clone())
    }

    pub(super) fn toolbar(&self, ctx: &ViewContext<Self>) -> View {
        let left = component::<NavigationButtons>(
            "navigation",
            NavigationInput {
                keys: self.controls.prefs.shortcuts,
                count: self.strip.album.paths.len(),
                index: self.strip.album.index,
                arrows: self.chrome.width >= 480.,
                enabled: self.can_toggle_strip(),
                checked: self.controls.prefs.filmstrip,
                available: self.navigation.available,
                action: ctx.callback(Message::Action),
                toggle: ctx.callback(|v| Message::Action(Action::Filmstrip(v))),
            },
        );
        let middle = TextBlock::new()
            .grid_column(1)
            .automation_id("ImageStatusText")
            .margin(Thickness::xy(12., 0.))
            .font_size(12.)
            .opacity(0.8)
            .vertical_alignment(VerticalAlignment::Center)
            .text_trimming(TextTrimming::CharacterEllipsis);
        let middle = if self.chrome.width >= 640.
            && let Some(tip) = self.status_tooltip()
        {
            middle.text(&self.status).tooltip(tip)
        } else {
            middle.into()
        };
        let level = self.panels.toolbar_level();
        Border::new()
            .opacity(level)
            .translation(0., 18. * (1. - level))
            .is_hit_test_visible(self.toolbar_visible())
            .on_pointer_entered(ctx.callback(|_: PointerEventInfo| Message::ChromeHover(true)))
            .on_pointer_exited(ctx.callback(|_: PointerEventInfo| Message::ChromeHover(false)))
            .on_got_focus(ctx.callback(|e: FocusEventInfo| {
                Message::ChromeFocus(matches!(
                    e.state,
                    ElementFocusState::Keyboard | ElementFocusState::Programmatic
                ))
            }))
            .on_lost_focus(ctx.callback(|_: FocusEventInfo| Message::ChromeFocus(false)))
            .grid_row(if self.chrome.fullscreen() { 0 } else { 2 })
            .grid_column_span(2)
            .vertical_alignment(VerticalAlignment::Bottom)
            .min_height(44.)
            .background(if self.chrome.fullscreen() {
                Brush::from(ThemeBrush::SolidBackground)
            } else {
                self.layer_fill().into()
            })
            .border_brush(self.ink(if self.light() { 0x0f } else { 0x15 }))
            .border_thickness(Thickness::new(0., 1., 0., 0.))
            .padding(Thickness::xy(12., 4.))
            .content(
                Grid::new()
                    .vertical_alignment(VerticalAlignment::Center)
                    .columns([GridLength::Auto, GridLength::STAR, GridLength::Auto])
                    .children((left, middle, self.zoom_controls(ctx))),
            )
            .into()
    }
}

fn click(action: &Callback<Action>, value: Action) -> Callback<()> {
    let send = action.clone();
    Callback::new(move |()| send.call(value))
}

struct TitleCommands;
#[derive(Clone, PartialEq)]
struct CommandInput {
    loaded: bool,
    can_compare: bool,
    comparing: bool,
    locked: bool,
    keys: crate::settings::Shortcuts,
    commands: [TitleCommand; 5],
    layout: TitleLayout,
    native: bool,
    inspector_toggle: ElementRef<ToggleButton>,
    action: Callback<Action>,
}
impl Component for TitleCommands {
    type Input = CommandInput;
    type Message = ();
    fn create(_: &Self::Input, _: &ComponentContext<Self>) -> Self {
        Self
    }
    fn view(&self, input: &Self::Input, _: &mut ViewContext<Self>) -> View {
        let CommandInput {
            loaded,
            commands,
            layout,
            ..
        } = *input;
        let mut primary: Vec<View> = Vec::new();
        let mut overflow = Vec::new();
        let item = |id: &'static str,
                    label: &'static str,
                    name: &'static str,
                    glyph: &'static str,
                    action: Action,
                    enabled| {
            let button = AppBarButton::new()
                .automation_id(id)
                .automation_name(name)
                .label(label)
                .icon(Icon::font(glyph))
                .is_enabled(enabled)
                .on_click(click(&input.action, action));
            if let Some(cmd) = commands.iter().find(|cmd| cmd.id == id) {
                let tip = cmd.help(input.keys);
                keyed(id, button.automation_help_text(tip.clone()).tooltip(tip))
            } else {
                keyed(id, button)
            }
        };
        for (i, cmd) in commands.iter().copied().enumerate() {
            if input.native {
                break;
            }
            if i >= layout.visible {
                overflow.push(item(
                    cmd.id,
                    cmd.label,
                    cmd.name,
                    cmd.glyph,
                    cmd.action,
                    cmd.enabled,
                ));
                continue;
            }
            if i == 3 {
                primary.push(
                    Border::new()
                        .width(1.)
                        .margin(Thickness::xy((TitleLayout::SEPARATOR - 1.) / 2., 0.))
                        .height(32.)
                        .background(ThemeBrush::CardStroke)
                        .into(),
                );
            }
            let mut content = vec![View::from(FontIcon::new().glyph(cmd.glyph).font_size(16.))];
            if layout.labels {
                content.push(TextBlock::new().text(cmd.label).font_size(12.).into());
            }
            let content = StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(8.)
                .children(content);
            let inset = Thickness::xy(2., 6.);
            if matches!(cmd.action, Action::Inspector) {
                let action = input.action.clone();
                primary.push(
                    ToggleButton::new()
                        .element_ref(&input.inspector_toggle)
                        .width(layout.widths[i] - 4.)
                        .min_width(32.)
                        .height(TitleLayout::BUTTON - 12.)
                        .margin(inset)
                        .content(content.margin(Thickness::xy(-8., 0.)))
                        .automation_id(cmd.id)
                        .automation_name(cmd.name)
                        .is_enabled(cmd.enabled)
                        .is_checked(cmd.active)
                        .on_is_checked_changed(Callback::new(move |v: Option<bool>| {
                            if v.is_some_and(|v| v != cmd.active) {
                                action.call(Action::Inspector);
                            }
                        }))
                        .tooltip(cmd.help(input.keys)),
                );
                continue;
            }
            primary.push(
                Button::new()
                    .style(ButtonStyle::Subtle)
                    .width(layout.widths[i] - 4.)
                    .height(TitleLayout::BUTTON - 12.)
                    .margin(inset)
                    .padding(0.)
                    .content(content)
                    .automation_id(cmd.id)
                    .automation_name(cmd.name)
                    .is_enabled(cmd.enabled)
                    .on_click(click(&input.action, cmd.action))
                    .tooltip(cmd.help(input.keys)),
            );
        }
        // As in the release, crop mode disables Info and Analysis only.
        // Keep Batch, Reload, Settings and About in the secondary group.
        if !overflow.is_empty() {
            overflow.push(keyed("before-batch", AppBarSeparator::new()));
        }
        let compare = if input.comparing {
            tr!(ExitComparePhotos)
        } else {
            tr!(ComparePhotos)
        };
        let lock = if input.locked {
            tr!(UnlockView)
        } else {
            tr!(LockView)
        };
        let tool =
            |id: &'static str, title: &'static str, index, glyph: &'static str, action, enabled| {
                let text = shortcuts::hint(input.keys, index, title);
                keyed(
                    id,
                    AppBarButton::new()
                        .automation_id(id)
                        .automation_name(title)
                        .label(text.clone())
                        .icon(Icon::font(glyph))
                        .is_enabled(enabled)
                        .on_click(click(&input.action, action))
                        .tooltip(text),
                )
            };
        overflow.extend([
            item(
                "BatchExportButton",
                tr!(BatchWorkspace),
                tr!(BatchWorkspace),
                "\u{e8b7}",
                Action::Batch,
                true,
            ),
            item(
                "OrganizeButton",
                tr!(LibraryTitle),
                tr!(LibraryTitle),
                "\u{e8f1}",
                Action::Library,
                input.can_compare,
            ),
            item(
                "CleanViewButton",
                tr!(CleanView),
                tr!(CleanView),
                "\u{e740}",
                Action::Clean,
                loaded && input.can_compare,
            ),
            item(
                "ReloadImageButton",
                tr!(ToolbarReloadImage),
                tr!(ToolbarReloadImage),
                "\u{e72c}",
                Action::Reload,
                loaded,
            ),
            tool(
                "ComparePhotosButton",
                compare,
                0,
                "\u{e8a9}",
                Action::ComparePhotos,
                loaded && input.can_compare,
            ),
            tool(
                "LockViewButton",
                lock,
                1,
                if input.locked { "\u{e785}" } else { "\u{e72e}" },
                Action::LockView,
                loaded && input.can_compare && !input.comparing,
            ),
            keyed("before-settings", AppBarSeparator::new()),
            item(
                "SettingsNavigationItem",
                tr!(NavSettings),
                tr!(NavSettings),
                "\u{e713}",
                Action::Page(Page::Settings),
                true,
            ),
            item(
                "AboutNavigationItem",
                tr!(NavAbout),
                tr!(NavAbout),
                "\u{e946}",
                Action::Page(Page::About),
                true,
            ),
        ]);
        // Keep the same CommandBar mounted when the XamlRoot becomes
        // available. Changing its position would discard PrimaryCommands.
        let fallback = StackPanel::new()
            .orientation(Orientation::Horizontal)
            .children(primary);
        let bar = CommandBar::new()
            .automation_id("ViewerCommandBar")
            .max_width(if input.native {
                TitleLayout::available(layout.content)
            } else {
                TitleLayout::BUTTON
            })
            .height(TitleLayout::BUTTON)
            .horizontal_alignment(HorizontalAlignment::Left)
            .keyed_secondary_commands(overflow);
        StackPanel::new()
            .orientation(Orientation::Horizontal)
            .margin(Thickness::new(
                if input.native { 0. } else { layout.inset },
                0.,
                0.,
                0.,
            ))
            .children((fallback, bar))
            .vertical_alignment(VerticalAlignment::Center)
            .into()
    }
}

struct NavigationButtons;
#[derive(Clone, PartialEq)]
struct NavigationInput {
    keys: crate::settings::Shortcuts,
    count: usize,
    index: usize,
    arrows: bool,
    enabled: bool,
    checked: bool,
    available: [bool; 2],
    action: Callback<Action>,
    toggle: Callback<Option<bool>>,
}
impl Component for NavigationButtons {
    type Input = NavigationInput;
    type Message = ();
    fn create(_: &Self::Input, _: &ComponentContext<Self>) -> Self {
        Self
    }
    fn view(&self, input: &Self::Input, _: &mut ViewContext<Self>) -> View {
        let n = input.count;
        let position = if n == 0 {
            "0 / 0".into()
        } else {
            format!("{} / {n}", input.index + 1)
        };
        let arrows = input.arrows;
        let mut tools = vec![
            ToggleButton::new()
                .automation_id("FilmstripToggleButton")
                .automation_name(shortcuts::hint(input.keys, 2, tr!(ViewerFilmstripToggle)))
                .width(32.)
                .min_width(32.)
                .height(32.)
                .content(
                    FontIcon::new()
                        .margin(Thickness::xy(-8., 0.))
                        .glyph("\u{e7aa}")
                        .font_size(16.),
                )
                .is_enabled(input.enabled)
                .is_checked(input.checked)
                .on_is_checked_changed(input.toggle.clone())
                .tooltip(shortcuts::hint(input.keys, 2, tr!(ViewerFilmstripToggle))),
        ];
        if arrows {
            tools.push(
                icon("\u{e76b}", tr!(PrevShortcut), "PreviousImageButton")
                    .is_enabled(input.available[0])
                    .on_click(click(&input.action, Action::Step(-1)))
                    .tooltip(tr!(PrevShortcut)),
            );
        }
        tools.push(
            TextBlock::new()
                .text(position)
                .automation_id("FolderPositionText")
                .min_width(40.)
                .font_size(12.)
                .text_alignment(TextAlignment::Center)
                .vertical_alignment(VerticalAlignment::Center)
                .into(),
        );
        if arrows {
            tools.push(
                icon("\u{e76c}", tr!(NextShortcut), "NextImageButton")
                    .is_enabled(input.available[1])
                    .on_click(click(&input.action, Action::Step(1)))
                    .tooltip(tr!(NextShortcut)),
            );
        }
        StackPanel::new()
            .orientation(Orientation::Horizontal)
            .spacing(4.)
            .children(tools)
            .into()
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fullscreen_title_changes_before_the_presenter_and_recovers_on_failure() {
        let mut chrome = Chrome::default();
        for current in [false, true] {
            chrome.fullscreen = current;
            chrome.pending_fullscreen = Some(!current);
            assert_eq!(chrome.target_fullscreen(), !current);
            assert_eq!(chrome.fullscreen(), current);
            // Until SetPresenter succeeds, dropping the request restores the title.
            chrome.pending_fullscreen = None;
            assert_eq!(chrome.target_fullscreen(), current);
        }
    }

    #[test]
    fn filmstrip_button_requires_neighbours_even_when_the_preference_is_on() {
        let mut viewer = Viewer::default();
        viewer.controls.prefs.filmstrip = true;
        let key = Key::read(std::env::current_exe().unwrap()).unwrap();
        viewer.strip.album.paths = [key.path.clone()].into();
        viewer.current = Some(key.clone());
        assert!(!viewer.can_toggle_strip());
        assert!(!viewer.strip_visible());
        viewer.strip.album.paths = [key.path, "next.png".into()].into();
        assert!(viewer.can_toggle_strip());
        assert!(viewer.strip_visible());
        viewer.controls.prefs.filmstrip = false;
        assert!(viewer.can_toggle_strip());
        assert!(!viewer.strip_visible());
    }

    #[test]
    fn status_tip_tracks_the_current_file_and_clears_after_deletion() {
        let mut viewer = Viewer::default();
        let mut key = Key::read(std::env::current_exe().unwrap()).unwrap();
        for (name, hdr, gain, kind) in [
            ("照片 {1}.png", false, false, "StandardDynamicRange"),
            ("frame.jxl", true, false, "SingleLayerHdr"),
            ("gain.jpg", true, true, "GainMap"),
        ] {
            key.path.set_file_name(name);
            viewer.current = Some(key.clone());
            viewer.hdr = hdr;
            viewer.has_gain = gain;
            assert_eq!(
                viewer.status_tooltip().unwrap(),
                format!("{name}\n{kind}\n{}", tr!(WorkspaceWaiting))
            );
        }
        viewer.current = None;
        assert!(viewer.status_tooltip().is_none());
    }

    #[test]
    fn inspector_request_survives_resize_and_settings_but_not_restart() {
        let mut viewer = Viewer::default();
        viewer.chrome.width = 919.;
        assert!(viewer.controls.prefs.inspector);
        assert!(!viewer.inspector_visible());
        viewer
            .chrome
            .set_inspector(&mut viewer.controls.prefs, true);
        assert!(viewer.inspector_visible());
        viewer.page = Page::Settings;
        assert!(!viewer.inspector_visible());
        viewer.page = Page::Image;
        assert!(viewer.inspector_visible());
        viewer
            .chrome
            .set_inspector(&mut viewer.controls.prefs, false);
        viewer.chrome.width = 920.;
        assert!(!viewer.controls.prefs.inspector);
        assert!(!viewer.inspector_visible());
        viewer
            .chrome
            .set_inspector(&mut viewer.controls.prefs, true);
        viewer.chrome.width = 419.;
        assert!(viewer.inspector_visible());
        viewer.controls.prefs.inspector = false;
        assert!(!viewer.inspector_visible());
        viewer.controls.prefs.inspector = true;
        viewer.chrome = Chrome::default();
        assert!(!viewer.inspector_visible());
    }

    #[test]
    fn overflow_keeps_its_full_width_before_adding_the_left_inset() {
        let labels = ["打开", "裁剪", "导出", "侧栏", "分析"];
        for (width, inset) in [(405., 0.), (455., 4.), (515., 4.), (1305., 4.)] {
            let layout = TitleLayout::new(width, width == 405., labels);
            assert_eq!(layout.inset, inset);
            let used = TitleLayout::BUTTON
                + layout.inset
                + layout.widths[..layout.visible].iter().sum::<f64>()
                + if layout.visible > 3 {
                    TitleLayout::SEPARATOR
                } else {
                    0.
                };
            assert!(used + 24. <= layout.content);
        }
        let partial = TitleLayout::new(410., true, labels);
        assert!((partial.inset - 2.75).abs() < 1e-6);
    }

    #[test]
    fn long_caption_retains_both_ends_and_the_extension() {
        let name = "20261224_海边的日落_第09次调色_修改版.png";
        let small = fit_filename(name, 136.);
        assert!(small.starts_with("2026"));
        assert!(small.contains('…'));
        assert!(small.ends_with("修改版.png"));
        assert_eq!(fit_filename(name, 900.), name);
    }

    #[test]
    fn title_recovers_filename_space_after_leaving_minimum_width() {
        let mut chrome = Chrome::default();
        chrome.resize(1305., 800., false);
        chrome.resize(405., 450., true);
        assert!(chrome.compact_title);
        chrome.resize(405., 520., true);
        assert!(chrome.compact_title);
        chrome.resize(406., 520., false);
        assert!(!chrome.compact_title);
        chrome.resize(405., 520., true);
        assert!(!chrome.compact_title);
        chrome.resize(615., 520., false);
        chrome.resize(405., 520., true);
        assert!(chrome.compact_title);
    }

    #[test]
    fn title_bar_reserves_the_menu_and_filename_at_every_width() {
        let chinese = ["打开", "裁剪", "导出", "信息", "分析"];
        for (width, expected) in [
            (405, 0),
            (445, 0),
            (515, 1),
            (615, 2),
            (665, 2),
            (775, 3),
            (945, 4),
            (965, 5),
        ] {
            let layout = TitleLayout::new(width as f64, width == 405, chinese);
            assert_eq!(layout.visible, expected, "client width {width}");
        }
        for labels in [
            chinese,
            [
                "Öffnen",
                "Zuschneiden",
                "Exportieren",
                "Seitenleiste",
                "Analysieren",
            ],
        ] {
            for width in 405..=1700 {
                let layout = TitleLayout::new(width as f64, width == 405, labels);
                let used = TitleLayout::MORE
                    + layout.widths[..layout.visible].iter().sum::<f64>()
                    + if layout.visible > 3 {
                        TitleLayout::SEPARATOR
                    } else {
                        0.
                    };
                assert!(used + 24. + 32. <= layout.content);
                assert_eq!(layout.labels, width >= 640);
            }
        }
    }
}
