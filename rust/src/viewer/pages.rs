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
    Language(Option<usize>),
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
            self.restore.cancel();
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
            Change::Language(Some(i)) => {
                if let Some(lang) = crate::i18n::Language::choice(i) {
                    p.language = lang;
                }
            }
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
        p.save()
            .map_err(|e| format!("{} · {e}", tr!(SettingsFailed)))?;
        self.controls.prefs = p;
        self.error = None;
        Ok(())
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
                        chrome::icon("\u{e72b}", tr!(Back), "SettingsBackButton")
                            .on_click(ctx.callback(|()| Message::Action(Action::Page(Page::Image))))
                            .tooltip(tr!(BackShortcut)),
                        TextBlock::new()
                            .text(tr!(AppTitle))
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
                    tr!(NavAbout)
                } else {
                    tr!(NavSettings)
                })
                .font_size(28.)
                .font_weight(FontWeight::SEMI_BOLD),
        )];
        if self.page == Page::About {
            groups.push(
                StackPanel::new()
                    .spacing(12.)
                    .max_width(720.)
                    .horizontal_alignment(HorizontalAlignment::Left)
                    .children((
                        TextBlock::new()
                            .text(tr!(AppTitle))
                            .font_size(20.)
                            .font_weight(FontWeight::SEMI_BOLD),
                        TextBlock::new()
                            .text(format!(
                                "Rust Preview {} · Windows x64",
                                env!("CARGO_PKG_VERSION")
                            ))
                            .opacity(0.75),
                        TextBlock::new()
                            .text(tr!(AboutDescription_Text))
                            .text_wrapping(TextWrapping::Wrap),
                        HyperlinkButton::new()
                            .automation_id("WeiboProfileLink")
                            .content(tr!(AboutWeiboLink_Content))
                            .navigate_uri("https://weibo.com/u/6864619718")
                            .expect("valid built-in URI"),
                        inspector::caption(tr!(AboutAdobeNotice_Text)),
                    ))
                    .into(),
            );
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
                        .width(216.)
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
                        .off_content(tr!(SettingsToggleOff))
                        .on_content(tr!(SettingsToggleOn))
                        .on_toggled(ctx.callback(move |v| Message::Preference(change(v)))),
                )
            };
            let p = self.controls.prefs;
            groups.push(section(
                tr!(SettingsInterfaceExpander_Header),
                vec![
                    card(
                        "\u{e790}",
                        tr!(SettingsThemeSelector_Header),
                        tr!(SettingsThemeDescription),
                        select(
                            "ThemeSelector",
                            tr!(SettingsThemeSelector_Header),
                            &[
                                tr!(SettingsThemeSystem),
                                tr!(SettingsThemeLight),
                                tr!(SettingsThemeDark),
                            ],
                            THEMES
                                .iter()
                                .position(|&t| t == p.theme)
                                .unwrap_or_default(),
                            Change::Theme,
                        ),
                    ),
                    card(
                        "\u{e774}",
                        tr!(SettingsLanguageSelector_Header),
                        tr!(SettingsLanguageRestartTip_Text),
                        select(
                            "LanguageSelector",
                            tr!(SettingsLanguageSelector_Header),
                            &crate::i18n::Language::names().collect::<Vec<_>>(),
                            p.language.index(),
                            Change::Language,
                        ),
                    ),
                ],
            ));
            if p.language != crate::i18n::preference() {
                groups.push(
                    StackPanel::new()
                        .spacing(8.)
                        .automation_id("LanguageRestartInfoBar")
                        .children((
                            InfoBar::new()
                                .is_open(true)
                                .is_closable(false)
                                .message(tr!(SettingsLanguageRestartTip_Text)),
                            Button::new()
                                .style(ButtonStyle::Accent)
                                .automation_id("RestartNowButton")
                                .content(tr!(SettingsRestartNow_Content))
                                .on_click(ctx.callback(|()| Message::Restart)),
                        ))
                        .into(),
                );
            }
            groups.push(section(
                tr!(SettingsInteractionExpander_Header),
                vec![
                    card(
                        "\u{e962}",
                        tr!(SettingsMouseWheelBehaviorSelector_Header),
                        tr!(SettingsWheelDescription),
                        select(
                            "MouseWheelBehaviorSelector",
                            tr!(SettingsMouseWheelBehaviorSelector_Header),
                            &[tr!(SettingsMouseWheelNavigate), tr!(SettingsMouseWheelZoom)],
                            p.wheel_zoom as usize,
                            Change::Wheel,
                        ),
                    ),
                    card(
                        "\u{eda4}",
                        tr!(TouchLabel),
                        tr!(SettingsTouchDescription),
                        toggle(
                            "TouchpadGesturesToggle",
                            tr!(TouchLabel),
                            p.pinch,
                            Change::Pinch,
                        ),
                    ),
                ],
            ));
            groups.push(section(
                tr!(SettingsDisplayExpander_Header),
                vec![
                    card(
                        "\u{e946}",
                        tr!(SettingsShowInspectorPanelToggle_Header),
                        tr!(SettingsInspectorDescription),
                        toggle(
                            "ShowInspectorPanelToggle",
                            tr!(SettingsShowInspectorPanelToggle_Header),
                            p.inspector,
                            Change::Inspector,
                        ),
                    ),
                    card(
                        "\u{e8b9}",
                        tr!(SettingsShowFilmstripToggle_Header),
                        tr!(SettingsFilmstripDescription),
                        toggle(
                            "ShowFilmstripToggle",
                            tr!(SettingsShowFilmstripToggle_Header),
                            p.filmstrip,
                            Change::Filmstrip,
                        ),
                    ),
                    card(
                        "\u{e2b1}",
                        tr!(SettingsColorGamutMappingModeSelector_Header),
                        tr!(SettingsGamutDescription),
                        select(
                            "ColorGamutMappingModeSelector",
                            tr!(SettingsColorGamutMappingModeSelector_Header),
                            &[tr!(SettingsGamutManaged), tr!(SettingsGamutClip)],
                            p.clip as usize,
                            Change::Gamut,
                        ),
                    ),
                ],
            ));
            groups.push(section(
                tr!(SettingsPerformanceExpander_Header),
                vec![
                    card(
                        "\u{e945}",
                        tr!(SettingsPreloadAdjacentImagesToggle_Header),
                        tr!(SettingsPreloadDescription),
                        toggle(
                            "PreloadAdjacentImagesToggle",
                            tr!(SettingsPreloadAdjacentImagesToggle_Header),
                            p.loading.preload,
                            Change::Preload,
                        ),
                    ),
                    card(
                        "\u{e8f1}",
                        tr!(SettingsAdjacentPreloadRadiusBox_Header),
                        tr!(SettingsRadiusDescription),
                        NumberBox::new()
                            .width(160.)
                            .automation_name(tr!(SettingsAdjacentPreloadRadiusBox_Header))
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
                        tr!(SettingsSkipCloudPlaceholdersToggle_Header),
                        tr!(SettingsSkipCloudPlaceholdersDescription),
                        toggle(
                            "SkipCloudPlaceholdersToggle",
                            tr!(SettingsSkipCloudPlaceholdersToggle_Header),
                            p.loading.skip_cloud,
                            Change::SkipCloud,
                        ),
                    ),
                ],
            ));
            groups.push(section(
                tr!(SettingsSystemExpander_Header),
                vec![card(
                    "\u{e713}",
                    tr!(SettingsDefaultAppsText_Text),
                    tr!(SettingsDefaultAppsDescription),
                    HyperlinkButton::new()
                        .automation_id("OpenDefaultAppsSettingsButton")
                        .content(tr!(SettingsOpenDefaultAppsButton_AutomationProperties_Name))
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
