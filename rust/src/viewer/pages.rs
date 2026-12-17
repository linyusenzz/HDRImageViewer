//! Auxiliary pages keep the current swap chain and image alive.
use super::*;
use crate::settings::{MAX_RADIUS, THEMES};

#[derive(Clone, Copy, Default, PartialEq)]
pub enum Page {
    #[default]
    Image,
    Settings,
    About,
}

#[derive(Clone, Copy)]
pub enum Change {
    Theme(Option<usize>),
    Wheel(Option<usize>),
    Pinch(bool),
    Inspector(bool),
    Filmstrip(bool),
    Gamut(Option<usize>),
    Preload(bool),
    Radius(Option<f64>),
    SkipCloud(bool),
}

impl Viewer {
    pub(super) fn light(&self) -> bool {
        match self.controls.prefs.theme {
            WindowTheme::Light => true,
            WindowTheme::Dark => false,
            WindowTheme::System => self.scheme == ColorScheme::Light,
        }
    }
    pub(super) fn panel_color(&self) -> Color {
        if self.light() {
            Color::argb(253, 247, 247, 247)
        } else {
            Color::argb(253, 41, 43, 46)
        }
    }
    pub(super) fn ink(&self, alpha: u8) -> Color {
        let v = if self.light() { 0 } else { 255 };
        Color::argb(alpha, v, v, v)
    }
    pub(super) fn go_to(&mut self, ctx: &ComponentContext<Self>, page: Page) -> Result<(), String> {
        if self.chrome.fullscreen() || self.file_actions.modal() || self.page == page {
            return Ok(());
        }
        self.page = page;
        self.contacts = Default::default();
        self.chrome.overlay = false;
        self.navigation.reset_wheel();
        if page == Page::Image {
            if let Some(key) = &self.current
                && !self.loading
            {
                self.schedule_neighbours(ctx, key.path.clone());
            }
            self.draw()?;
            _ = self.canvas.request_focus();
        } else {
            self.strip.stop();
            self.queue.clear();
            if !self.loading {
                self.cancel_worker();
            }
        }
        Ok(())
    }

    pub(super) fn change_preference(&mut self, change: Change) -> Result<(), String> {
        let mut p = self.controls.prefs;
        match change {
            Change::Theme(Some(i)) if i < THEMES.len() => p.theme = THEMES[i],
            Change::Wheel(Some(i)) => p.wheel_zoom = i == 1,
            Change::Pinch(v) => p.pinch = v,
            Change::Inspector(v) => p.inspector = v,
            Change::Filmstrip(v) => p.filmstrip = v,
            Change::Gamut(Some(i)) => p.clip = i == 1,
            Change::Preload(v) => p.loading.preload = v,
            Change::Radius(Some(v)) if v.is_finite() => {
                p.loading.radius = v.round().clamp(1., MAX_RADIUS as f64) as usize
            }
            Change::SkipCloud(v) => p.loading.skip_cloud = v,
            _ => return Ok(()),
        }
        if p == self.controls.prefs {
            return Ok(());
        }
        if p.loading.skip_cloud != self.controls.prefs.loading.skip_cloud || !p.filmstrip {
            self.strip.hide();
        }
        if !p.loading.preload {
            self.cache = Cache::default()
        }
        if p.theme != self.controls.prefs.theme {
            self.batch.theme(p.theme);
        }
        self.controls.prefs = p;
        p.save().map_err(|e| format!("保存设置失败。{e}"))
    }

    pub(super) fn page_title(&self, ctx: &ViewContext<Self>) -> TitleBar {
        TitleBar::new()
            .preferred_height(WindowTitleBarHeight::Tall)
            .height(48.)
            .content(
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(12.)
                    .vertical_alignment(VerticalAlignment::Center)
                    .children((
                        chrome::icon("\u{e72b}", "返回", "SettingsBackButton")
                            .on_click(ctx.callback(|()| Message::Action(Action::Page(Page::Image))))
                            .tooltip("返回 (Esc)"),
                        TextBlock::new()
                            .text("HDR 图片查看器")
                            .font_size(12.)
                            .vertical_alignment(VerticalAlignment::Center),
                    )),
            )
    }

    pub(super) fn page_view(&self, ctx: &ViewContext<Self>) -> View {
        let wide = self.chrome.width >= 720.;
        let padding = if wide { 32. } else { 16. };
        let mut groups = vec![View::from(
            TextBlock::new()
                .text(if self.page == Page::About {
                    "关于"
                } else {
                    "设置"
                })
                .font_size(28.)
                .font_weight(FontWeight::SEMI_BOLD),
        )];
        if self.page == Page::About {
            groups.push(StackPanel::new().spacing(12.).max_width(720.).horizontal_alignment(HorizontalAlignment::Left)
                .children((
                    TextBlock::new().text("HDR 图片查看器").font_size(20.).font_weight(FontWeight::SEMI_BOLD),
                    TextBlock::new().text(concat!("Rust 预览版 ",env!("CARGO_PKG_VERSION")," · Windows x64")).opacity(0.75),
                    TextBlock::new().text("基于 Windows Reactor、WinUI 3 和 Direct3D 11，支持增益图与单层 HDR 图片的独立解码和显示映射。").text_wrapping(TextWrapping::Wrap),
                    HyperlinkButton::new().automation_id("WeiboProfileLink").content("微博主页").navigate_uri("https://weibo.com/u/6864619718").expect("valid built-in URI"),
                    inspector::caption("本产品包含 Adobe 授权的 Gain Map 技术。"),
                )).into());
        } else {
            let card = |glyph: &'static str,
                        title: &'static str,
                        description: &'static str,
                        control: View| {
                let mut children = vec![
                    View::from(
                        FontIcon::new()
                            .glyph(glyph)
                            .font_size(20.)
                            .width(24.)
                            .vertical_alignment(VerticalAlignment::Center),
                    ),
                    StackPanel::new()
                        .grid_column(1)
                        .spacing(3.)
                        .margin(Thickness::xy(14., 0.))
                        .vertical_alignment(VerticalAlignment::Center)
                        .children((
                            TextBlock::new()
                                .text(title)
                                .text_wrapping(TextWrapping::Wrap),
                            inspector::caption(description),
                        ))
                        .into(),
                ];
                let holder = Border::new()
                    .vertical_alignment(VerticalAlignment::Center)
                    .content(control);
                children.push(
                    if wide {
                        holder.grid_column(2)
                    } else {
                        holder
                            .grid_row(1)
                            .grid_column(1)
                            .margin(Thickness::new(14., 10., 0., 0.))
                    }
                    .into(),
                );
                View::from(
                    Border::new()
                        .min_height(72.)
                        .padding(Thickness::xy(16., 12.))
                        .corner_radius(5.)
                        .border_brush(Color::argb(22, 0, 0, 0))
                        .border_thickness(1.)
                        .background(if self.light() {
                            Color::argb(200, 255, 255, 255)
                        } else {
                            Color::argb(12, 255, 255, 255)
                        })
                        .content(
                            Grid::new()
                                .columns([GridLength::Auto, GridLength::STAR, GridLength::Auto])
                                .rows([GridLength::Auto, GridLength::Auto])
                                .children(children),
                        ),
                )
            };
            let section = |title: &'static str, mut items: Vec<View>| {
                items.insert(
                    0,
                    TextBlock::new()
                        .text(title)
                        .font_weight(FontWeight::SEMI_BOLD)
                        .margin(Thickness::new(0., 0., 0., 4.))
                        .into(),
                );
                View::from(StackPanel::new().spacing(8.).children(items))
            };
            let select = |id: &'static str,
                          label: &'static str,
                          items: &[&'static str],
                          i: usize,
                          change: fn(Option<usize>) -> Change| {
                View::from(
                    ComboBox::new()
                        .width(180.)
                        .automation_id(id)
                        .automation_name(label)
                        .items_source(items.iter().copied())
                        .selected_index(i)
                        .on_selection_changed(
                            ctx.callback(move |v| Message::Preference(change(v))),
                        ),
                )
            };
            let toggle = |id: &'static str, label: &'static str, on, change: fn(bool) -> Change| {
                View::from(
                    ToggleSwitch::new()
                        .automation_id(id)
                        .automation_name(label)
                        .is_on(on)
                        .off_content("关闭")
                        .on_content("开启")
                        .on_toggled(ctx.callback(move |v| Message::Preference(change(v)))),
                )
            };
            let p = self.controls.prefs;
            groups.push(section(
                "个性化",
                vec![card(
                    "\u{e790}",
                    "主题",
                    "选择应用使用的颜色主题。",
                    select(
                        "ThemeSelector",
                        "主题",
                        &["跟随系统", "亮色", "暗色"],
                        THEMES
                            .iter()
                            .position(|&t| t == p.theme)
                            .unwrap_or_default(),
                        Change::Theme,
                    ),
                )],
            ));
            groups.push(section(
                "交互",
                vec![
                    card(
                        "\u{e962}",
                        "鼠标滚轮",
                        "选择滚轮的看图操作。按住 Ctrl 时始终缩放。",
                        select(
                            "MouseWheelBehaviorSelector",
                            "鼠标滚轮",
                            &["前后切图", "放大缩小"],
                            p.wheel_zoom as usize,
                            Change::Wheel,
                        ),
                    ),
                    card(
                        "\u{eda4}",
                        "触控缩放",
                        "在图片上用两根手指捏合或张开以缩放。",
                        toggle("TouchpadGesturesToggle", "触控缩放", p.pinch, Change::Pinch),
                    ),
                ],
            ));
            groups.push(section(
                "查看",
                vec![
                    card(
                        "\u{e946}",
                        "右侧信息栏",
                        "查看文件信息、HDR 显示控制和分析工具。",
                        toggle(
                            "ShowInspectorPanelToggle",
                            "右侧信息栏",
                            p.inspector,
                            Change::Inspector,
                        ),
                    ),
                    card(
                        "\u{e8b9}",
                        "底部胶片条",
                        "在图片下方显示同一目录的缩略图。",
                        toggle(
                            "ShowFilmstripToggle",
                            "底部胶片条",
                            p.filmstrip,
                            Change::Filmstrip,
                        ),
                    ),
                    card(
                        "\u{e2b1}",
                        "色彩管理策略",
                        "选择图片颜色与显示器色域的匹配方式。",
                        select(
                            "ColorGamutMappingModeSelector",
                            "色彩管理策略",
                            &["色彩管理映射", "色域硬切"],
                            p.clip as usize,
                            Change::Gamut,
                        ),
                    ),
                ],
            ));
            groups.push(section(
                "性能",
                vec![
                    card(
                        "\u{e945}",
                        "预加载相邻图片",
                        "提前加载相邻图片，减少切换等待。",
                        toggle(
                            "PreloadAdjacentImagesToggle",
                            "预加载相邻图片",
                            p.loading.preload,
                            Change::Preload,
                        ),
                    ),
                    card(
                        "\u{e8f1}",
                        "预加载范围",
                        "每个方向最多 1 至 12 张，合计使用不超过 256 MiB 的纹理缓存。",
                        NumberBox::new()
                            .width(160.)
                            .automation_name("预加载范围")
                            .automation_id("AdjacentPreloadRadiusBox")
                            .minimum(1.)
                            .maximum(MAX_RADIUS as f64)
                            .small_change(1.)
                            .value(p.loading.radius as f64)
                            .spin_button_placement_mode(NumberBoxSpinButtonPlacementMode::Inline)
                            .is_enabled(p.loading.preload)
                            .on_value_changed(
                                ctx.callback(|v| Message::Preference(Change::Radius(v))),
                            )
                            .into(),
                    ),
                    card(
                        "\u{e753}",
                        "避免下载云端文件",
                        "开启后，预加载和胶片栏会跳过尚未下载的云端文件。手动打开时仍会按需下载。",
                        toggle(
                            "SkipCloudPlaceholdersToggle",
                            "避免下载云端文件",
                            p.loading.skip_cloud,
                            Change::SkipCloud,
                        ),
                    ),
                ],
            ));
            groups.push(section(
                "系统",
                vec![card(
                    "\u{e713}",
                    "默认应用",
                    "在 Windows 设置中选择默认图片查看器。",
                    HyperlinkButton::new()
                        .automation_id("OpenDefaultAppsSettingsButton")
                        .content("打开默认应用设置")
                        .navigate_uri("ms-settings:defaultapps")
                        .expect("valid built-in URI")
                        .into(),
                )],
            ));
        }
        if let Some(e) = self.error.as_ref() {
            groups.push(inspector::caption(e).into());
        }
        Border::new()
            .background(if self.light() {
                Color::argb(255, 243, 243, 243)
            } else {
                Color::argb(255, 32, 32, 32)
            })
            .content(
                ScrollViewer::new()
                    .automation_id("SettingsScrollViewer")
                    .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
                    .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
                    .content(
                        StackPanel::new()
                            .margin(Thickness::new(padding, 12., padding, 32.))
                            .spacing(24.)
                            .children(groups),
                    ),
            )
            .into()
    }
}
