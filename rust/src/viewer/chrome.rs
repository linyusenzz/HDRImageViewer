//! The window title, photo toolbar and immersive mode share the same
//! breakpoints as the desktop viewer. Coordinates are in DIPs here.
use super::*;
use windows::Win32::{Foundation::HWND, Graphics::Gdi::*, UI::WindowsAndMessaging::*};

pub(super) const INSPECTOR_WIDTH: f64 = 352.;

#[derive(Default)]
pub(super) struct Chrome {
    pub width: f64,
    pub overlay: bool,
    pub(super) restored: Option<(WINDOWPLACEMENT, isize)>,
}

impl Chrome {
    pub fn wide(&self) -> bool {
        self.width >= 920.
    }
    pub fn fullscreen(&self) -> bool {
        self.restored.is_some()
    }

    // Use the HWND supplied by the running Reactor window on its UI thread.
    // Keep WINDOWPLACEMENT rather than restoring to the current monitor's
    // work area so a maximized or secondary-monitor window survives F11.
    pub fn toggle(&mut self, window: isize) -> windows::core::Result<()> {
        let hwnd = HWND(window as *mut _);
        unsafe {
            if let Some((placement, style)) = &self.restored {
                SetWindowLongPtrW(hwnd, GWL_STYLE, *style);
                SetWindowPlacement(hwnd, placement)?;
                SetWindowPos(
                    hwnd,
                    None,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOZORDER | SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                )?;
                self.restored = None;
                return Ok(());
            }
            let mut placement = WINDOWPLACEMENT {
                length: size_of::<WINDOWPLACEMENT>() as u32,
                ..Default::default()
            };
            GetWindowPlacement(hwnd, &mut placement)?;
            let mut monitor = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            GetMonitorInfoW(
                MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST),
                &mut monitor,
            )
            .ok()?;
            let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
            let rect = monitor.rcMonitor;
            SetWindowLongPtrW(hwnd, GWL_STYLE, style & !(WS_OVERLAPPEDWINDOW.0 as isize));
            if let Err(error) = SetWindowPos(
                hwnd,
                None,
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            ) {
                SetWindowLongPtrW(hwnd, GWL_STYLE, style);
                return Err(error);
            }
            self.restored = Some((placement, style));
            Ok(())
        }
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
                .font_size(if matches!(id, "PreviousImageButton" | "NextImageButton") {
                    12.
                } else {
                    16.
                })
                .glyph(glyph),
        )
        .automation_name(label)
        .automation_id(id)
}

impl Viewer {
    pub(super) fn inspector_visible(&self) -> bool {
        self.page == Page::Image
            && self.current.is_some()
            && self.crop.is_none()
            && !self.chrome.fullscreen()
            && if self.chrome.wide() {
                self.controls.prefs.inspector
            } else {
                self.chrome.overlay
            }
    }

    pub(super) fn title_bar(&self, ctx: &ViewContext<Self>) -> TitleBar {
        let wide = self.chrome.width >= 640.;
        let action = |a| ctx.callback(move |()| Message::Action(a));
        let command = |glyph: &'static str,
                       label: &'static str,
                       id: &'static str,
                       tip: &'static str,
                       command: Action,
                       active| {
            let mut content = vec![View::from(FontIcon::new().glyph(glyph).font_size(16.))];
            if wide {
                content.push(TextBlock::new().text(label).font_size(12.).into());
            }
            Button::new()
                .style(if active {
                    ButtonStyle::Accent
                } else {
                    ButtonStyle::Subtle
                })
                .height(36.)
                .padding(Thickness::xy(9., 0.))
                .content(
                    StackPanel::new()
                        .orientation(Orientation::Horizontal)
                        .spacing(8.)
                        .children(content),
                )
                .automation_id(id)
                .automation_name(tip)
                .on_click(action(command))
        };
        let loaded = self.current.is_some();
        let cropping = self.crop.is_some();
        let mut primary = Vec::new();
        let mut overflow = Vec::new();
        // The native TitleBar reserves space on both sides of the content
        // for the caption buttons. Retain Open, Info and the overflow menu at
        // minimum width. Crop mode always exposes an exit and save button.
        let compact = self.chrome.width < 565. || (wide && self.chrome.width < 735.);
        if !compact || !cropping {
            primary.push(
                command(
                    "\u{e8e5}",
                    "打开",
                    "OpenImageButton",
                    "打开图片 (Ctrl+O)",
                    Action::Open,
                    false,
                )
                .is_enabled(!cropping)
                .tooltip("打开图片 (Ctrl+O)"),
            );
        }
        if !compact || cropping {
            primary.push(
                command(
                    "\u{e7a8}",
                    if cropping { "退出裁剪" } else { "裁剪" },
                    "TopCropButton",
                    "裁剪",
                    Action::Crop,
                    cropping,
                )
                .is_enabled(loaded)
                .tooltip(if cropping {
                    "退出裁剪 (Esc)"
                } else {
                    "裁剪"
                }),
            );
            primary.push(
                command(
                    "\u{e74e}",
                    "导出",
                    "SingleLayerHdrSaveAsButton",
                    "另存为 (Ctrl+S)",
                    Action::File(actions::Command::Save),
                    false,
                )
                .is_enabled(loaded)
                .tooltip("另存为 (Ctrl+S)"),
            );
        } else if loaded {
            overflow.extend([
                MenuItem::item("crop", "裁剪"),
                MenuItem::item("save", "另存为 (Ctrl+S)"),
            ]);
        }
        if !cropping {
            overflow.push(MenuItem::item("batch", "批量导出"));
        }
        if !compact {
            primary.push(
                Border::new()
                    .width(1.)
                    .height(22.)
                    .margin(Thickness::xy(3., 0.))
                    .background(self.ink(42))
                    .into(),
            );
        }
        if !compact || !cropping {
            primary.push(
                command(
                    "\u{e946}",
                    "信息",
                    "TopInspectorToggleButton",
                    "切换详情栏 (I)",
                    Action::Inspector,
                    self.inspector_visible(),
                )
                .is_enabled(loaded && !cropping)
                .tooltip("切换详情栏 (I)"),
            );
        }
        if !compact {
            primary.push(
                command(
                    "\u{e9d9}",
                    "分析",
                    "ViewerToolsButton",
                    "亮度分析",
                    Action::Analysis,
                    false,
                )
                .is_enabled(loaded && !cropping)
                .tooltip("亮度分析与 HDR 对比"),
            );
        } else if loaded {
            overflow.push(MenuItem::item("analysis", "亮度分析"));
        }
        if loaded {
            overflow.extend([
                MenuItem::item("reload", "刷新 (F5)"),
                MenuItem::item("filmstrip", "胶片栏 (B)"),
                MenuItem::item("mode", "切换显示模式 (G)"),
                MenuItem::item("fullscreen", "全屏 (F11)"),
                MenuItem::separator("before-settings"),
            ]);
        }
        overflow.extend([
            MenuItem::item("settings", "设置"),
            MenuItem::item("about", "关于"),
        ]);
        if !compact || !cropping {
            primary.push(
                icon("\u{e712}", "更多选项", "ViewerMoreButton")
                    .is_enabled(!cropping)
                    .menu(Menu::new(
                        overflow,
                        ctx.callback(|key: windows_reactor::Key| {
                            Message::Action(match key.as_str().unwrap_or_default() {
                                "batch" => Action::Batch,
                                "settings" => Action::Page(Page::Settings),
                                "about" => Action::Page(Page::About),
                                "crop" => Action::Crop,
                                "save" => Action::File(actions::Command::Save),
                                "analysis" => Action::Analysis,
                                "filmstrip" => Action::Filmstrip,
                                "mode" => Action::GainMode,
                                "fullscreen" => Action::Fullscreen,
                                _ => Action::Reload,
                            })
                        }),
                    )),
            );
        }
        let commands = StackPanel::new()
            .orientation(Orientation::Horizontal)
            .spacing(3.)
            .automation_id("ViewerCommandBar")
            .children(primary);
        let filename = self
            .current
            .as_ref()
            .and_then(|k| k.path.file_name())
            .map(|n| n.to_string_lossy())
            .unwrap_or_else(|| TITLE.into());
        let name = TextBlock::new()
            .grid_column(1)
            .text(&filename)
            .automation_id("ViewerFileName")
            .vertical_alignment(VerticalAlignment::Center)
            .text_alignment(TextAlignment::Center)
            .text_trimming(TextTrimming::CharacterEllipsis)
            .tooltip(&*filename);
        let full = self.chrome.fullscreen();
        TitleBar::new()
            .preferred_height(if full {
                WindowTitleBarHeight::Collapsed
            } else {
                WindowTitleBarHeight::Tall
            })
            .height(if full { 0. } else { 48. })
            .content(
                Grid::new()
                    .width((self.chrome.width - 296.).max(122.))
                    .columns([GridLength::Auto, GridLength::STAR])
                    .children((commands.vertical_alignment(VerticalAlignment::Center), name)),
            )
    }

    pub(super) fn toolbar(&self, ctx: &ViewContext<Self>) -> View {
        let action = |a| ctx.callback(move |()| Message::Action(a));
        let n = self.strip.album.paths.len();
        let position = if n == 0 {
            "0 / 0".into()
        } else {
            format!("{} / {n}", self.strip.album.index + 1)
        };
        let arrows = self.chrome.width >= 480.;
        let mut tools = vec![
            icon("\u{e7aa}", "胶片栏 (B)", "FilmstripToggleButton")
                .style(if self.controls.prefs.filmstrip {
                    ButtonStyle::Accent
                } else {
                    ButtonStyle::Subtle
                })
                .on_click(action(Action::Filmstrip))
                .tooltip("胶片栏 (B)"),
        ];
        if arrows {
            tools.push(
                icon("\u{e76b}", "上一张 (←)", "PreviousImageButton")
                    .is_enabled(self.navigation.available[0])
                    .on_click(action(Action::Step(-1)))
                    .tooltip("上一张 (←)"),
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
                icon("\u{e76c}", "下一张 (→)", "NextImageButton")
                    .is_enabled(self.navigation.available[1])
                    .on_click(action(Action::Step(1)))
                    .tooltip("下一张 (→)"),
            );
        }
        let left = StackPanel::new()
            .orientation(Orientation::Horizontal)
            .spacing(4.)
            .children(tools);
        let middle = TextBlock::new()
            .grid_column(1)
            .automation_id("ImageStatusText")
            .text(if self.chrome.width >= 640. {
                self.status.as_str()
            } else {
                ""
            })
            .margin(Thickness::xy(12., 0.))
            .font_size(12.)
            .opacity(0.8)
            .vertical_alignment(VerticalAlignment::Center)
            .text_trimming(TextTrimming::CharacterEllipsis);
        Border::new()
            .on_pointer_entered(ctx.callback(|_: PointerEventInfo| Message::ChromeHover(true)))
            .on_pointer_exited(ctx.callback(|_: PointerEventInfo| Message::ChromeHover(false)))
            .on_got_focus(ctx.callback(|e: FocusEventInfo| {
                Message::ChromeFocus(e.state == ElementFocusState::Keyboard)
            }))
            .on_lost_focus(ctx.callback(|_: FocusEventInfo| Message::ChromeFocus(false)))
            .grid_row(if self.chrome.fullscreen() { 0 } else { 2 })
            .grid_column_span(2)
            .vertical_alignment(VerticalAlignment::Bottom)
            .min_height(44.)
            .background(if self.chrome.fullscreen() {
                self.panel_color()
            } else {
                self.ink(12)
            })
            .border_brush(self.ink(25))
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
