//! Auxiliary pages keep the current swap chain and image alive.
use super::*;
use crate::settings::{MAX_RADIUS, THEMES, Writer};

fn settings_error(error: &std::io::Error) -> String {
    format!("{} · {error}", tr!(SettingsFailed))
}

fn queue_save(
    writer: &mut Writer,
    ctx: &ComponentContext<Viewer>,
    prefs: Preferences,
) -> std::io::Result<()> {
    let completion = ctx.completion();
    writer.save(prefs, move |error| {
        _ = completion.complete(Message::SettingsError(settings_error(error)));
    })
}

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
    DismissRestart(crate::i18n::Language),
    Wheel(Option<usize>),
    Pinch(bool),
    Inspector(bool),
    Filmstrip(bool),
    Gamut(Option<usize>),
    Preload(bool),
    Radius(Option<f64>),
    RadiusPage(isize),
    SkipCloud(bool),
    OpenDefaultApps,
}

fn open_default_apps_settings() {
    use windows::{
        Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
        core::{PCWSTR, w},
    };
    unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            w!("ms-settings:defaultapps"),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

fn format_about_version(packaged: Option<(&str, [u16; 4])>, fallback_display: &str) -> String {
    match packaged {
        Some((name, [major, minor, build, _])) if name.ends_with(".RustPreview") => {
            format!("Rust Preview {major}.{minor}.{build} · Windows x64")
        }
        Some((_, [major, minor, build, revision])) => {
            format!("{major}.{minor}.{build}.{revision} · Windows x64")
        }
        None => format!("{fallback_display} · Windows x64"),
    }
}

fn packaged_identity() -> Option<(String, [u16; 4])> {
    let id = windows::ApplicationModel::Package::Current()
        .ok()?
        .Id()
        .ok()?;
    let name = id.Name().ok()?.to_string_lossy();
    let v = id.Version().ok()?;
    Some((name, [v.Major, v.Minor, v.Build, v.Revision]))
}

fn about_version() -> &'static str {
    static VERSION: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    VERSION.get_or_init(|| {
        let packaged = packaged_identity();
        format_about_version(
            packaged.as_ref().map(|(name, ver)| (name.as_str(), *ver)),
            env!("HDR_VIEWER_DISPLAY_VERSION"),
        )
    })
}

#[derive(Default)]
struct SettingSwitch {
    element: ElementRef<ToggleSwitch>,
    // Reactor can replace the pointer handlers between Pressed and Released.
    pressed: Rc<Cell<Option<u32>>>,
}

impl SettingSwitch {
    fn label_press(&self) -> RoutedCallback<PointerEventInfo> {
        let pressed = self.pressed.clone();
        RoutedCallback::new(move |p: PointerEventInfo| {
            if !p.is_left_button_pressed {
                return false;
            }
            pressed.set(Some(p.pointer_id));
            true
        })
    }

    fn label_release(
        &self,
        toggle: impl Fn() -> bool + 'static,
    ) -> RoutedCallback<PointerEventInfo> {
        let pressed = self.pressed.clone();
        RoutedCallback::new(move |p: PointerEventInfo| {
            if pressed.get() != Some(p.pointer_id) {
                return false;
            }
            pressed.set(None);
            toggle()
        })
    }
}

#[derive(Default)]
pub(super) struct Switches {
    pinch: SettingSwitch,
    inspector: SettingSwitch,
    filmstrip: SettingSwitch,
    preload: SettingSwitch,
    cloud: SettingSwitch,
}

impl Viewer {
    pub(super) fn light(&self) -> bool {
        match self.controls.prefs.theme {
            WindowTheme::Light => true,
            WindowTheme::Dark => false,
            WindowTheme::System => self.scheme == ColorScheme::Light,
        }
    }
    // WinUI's LayerFillColorDefault and LayerOnMicaBaseAltFillColorDefault
    // are not exposed by Reactor. Use these only over window material.
    // Panels over a photo need an opaque theme background.
    pub(super) fn layer_fill(&self) -> Color {
        if self.light() {
            Color::argb(0x80, 255, 255, 255)
        } else {
            Color::argb(0x4c, 58, 58, 58)
        }
    }

    pub(super) fn inspector_fill(&self) -> Color {
        if self.light() {
            Color::argb(0xb3, 255, 255, 255)
        } else {
            Color::argb(0x73, 58, 58, 58)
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
        // Complete a pending zoom before hiding the canvas. Returning
        // only needs a draw for pixel-affecting changes in Settings.
        if self.zoom_motion.is_some() {
            self.finish_zoom();
            self.draw()?;
        }
        self.page = page;
        if page != Page::Settings {
            self.key_editor = Default::default();
            self.settings_switches = Switches::default();
            self.reset_restart_action();
        }
        self.contacts = Default::default();
        self.navigation.reset_wheel();
        if page == Page::Image {
            if let Some(key) = &self.current
                && !self.loading
            {
                self.schedule_neighbours(ctx, key.path.clone());
            }
            if self
                .renderer
                .as_ref()
                .is_some_and(|r| r.controls.prefs.clip != self.controls.prefs.clip)
            {
                self.draw()?;
            }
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

    pub(super) fn save_preferences(
        &mut self,
        ctx: &ComponentContext<Self>,
        prefs: Preferences,
    ) -> Result<(), String> {
        queue_save(&mut self.settings_writer, ctx, prefs).map_err(|e| settings_error(&e))
    }

    pub(super) fn change_preference(
        &mut self,
        ctx: &ComponentContext<Self>,
        change: Change,
    ) -> Result<(), String> {
        self.change_preference_with(change, |writer, prefs| queue_save(writer, ctx, prefs))
    }

    fn change_preference_with(
        &mut self,
        change: Change,
        save: impl FnOnce(&mut Writer, Preferences) -> std::io::Result<()>,
    ) -> Result<(), String> {
        let mut p = self.controls.prefs;
        match change {
            Change::Theme(Some(i)) if i < THEMES.len() => p.theme = THEMES[i],
            Change::Language(Some(i)) => {
                if let Some(lang) = crate::i18n::Language::choice(i) {
                    p.language = lang;
                }
            }
            Change::DismissRestart(language) => {
                if language == p.language {
                    self.chrome.restart_dismissed = true;
                    self.reset_restart_action();
                }
                return Ok(());
            }
            Change::Wheel(Some(i)) => p.wheel_zoom = i == 1,
            Change::Pinch(v) => p.pinch = v,
            Change::Inspector(v) => p.inspector = v,
            Change::Filmstrip(v) => p.filmstrip = v,
            Change::Gamut(Some(i)) => p.clip = i == 1,
            Change::Preload(v) => p.loading.preload = v,
            Change::Radius(Some(v)) if v.is_finite() => {
                p.loading.radius = v.round_ties_even().clamp(1., MAX_RADIUS as f64) as usize
            }
            Change::RadiusPage(delta) => {
                p.loading.radius = p
                    .loading
                    .radius
                    .saturating_add_signed(delta)
                    .clamp(1, MAX_RADIUS)
            }
            Change::SkipCloud(v) => p.loading.skip_cloud = v,
            Change::OpenDefaultApps => {
                open_default_apps_settings();
                return Ok(());
            }
            _ => return Ok(()),
        }
        if p == self.controls.prefs {
            return Ok(());
        }
        // Only apply accepted changes. The writer reports filesystem errors
        // asynchronously and restart waits for a successful flush.
        save(&mut self.settings_writer, p).map_err(|e| settings_error(&e))?;
        if p.language != self.controls.prefs.language {
            self.chrome.restart_dismissed = false;
            self.reset_restart_action();
        }
        if p.loading.skip_cloud != self.controls.prefs.loading.skip_cloud
            || (self.controls.prefs.filmstrip && !p.filmstrip)
        {
            self.strip.hide();
        }
        if self.controls.prefs.loading.preload && !p.loading.preload {
            self.cache = Cache::default()
        }
        if p.theme != self.controls.prefs.theme {
            self.batch.theme(p.theme);
        }
        self.controls.prefs = p;
        self.error = None;
        Ok(())
    }

    pub(super) fn page_title(&self, ctx: &ViewContext<Self>) -> TitleBar {
        TitleBar::new()
            .automation_id("AppTitleBar")
            .automation_name(tr!(AppTitle))
            .title(tr!(AppTitle))
            .is_back_button_visible(true)
            .is_back_button_enabled(true)
            .preferred_height(WindowTitleBarHeight::Tall)
            .height(48.)
            .on_back_requested(ctx.callback(|()| Message::Action(Action::Page(Page::Image))))
    }

    pub(super) fn page_view(&self, ctx: &ViewContext<Self>) -> View {
        let wide = self.chrome.width >= 720.;
        // SettingsCard places controls beside the description before the
        // page itself switches to the wider 32 DIP margins.
        let inline = self.chrome.width >= 508.;
        let padding = if self.page == Page::About {
            Thickness::xy(24., 16.)
        } else if wide {
            Thickness::new(32., 12., 32., 32.)
        } else {
            Thickness::new(16., 12., 16., 24.)
        };
        let mut groups = vec![View::from(
            TextBlock::new()
                .text(if self.page == Page::About {
                    tr!(AboutPageTitle_Text)
                } else {
                    tr!(SettingsPageTitle_Text)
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
                            .text(tr!(AboutAppName_Text))
                            .font_size(20.)
                            .font_weight(FontWeight::SEMI_BOLD),
                        TextBlock::new()
                            .text(tr!(AboutVersionFormat, about_version()))
                            .text_wrapping(TextWrapping::WrapWholeWords)
                            .opacity(0.75),
                        TextBlock::new()
                            .text(tr!(AboutDescription_Text))
                            .text_wrapping(TextWrapping::WrapWholeWords),
                        HyperlinkButton::new()
                            .automation_id("WeiboProfileLink")
                            .content(tr!(AboutWeiboLink_Content))
                            .navigate_uri("https://weibo.com/u/6864619718")
                            .expect("valid built-in URI"),
                        TextBlock::new()
                            .text(tr!(AboutAdobeNotice_Text))
                            .text_wrapping(TextWrapping::WrapWholeWords)
                            .opacity(0.75),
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
                            .foreground(ThemeBrush::PrimaryText)
                            .font_size(20.)
                            .width(24.)
                            .glyph(glyph)
                            .vertical_alignment(VerticalAlignment::Center),
                    ),
                    StackPanel::new()
                        .grid_column(1)
                        .margin(Thickness::new(18., 0., if inline { 24. } else { 18. }, 0.))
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
                    if inline {
                        holder
                            .grid_column(2)
                            .horizontal_alignment(HorizontalAlignment::Right)
                    } else {
                        holder
                            .grid_row(1)
                            .grid_column(1)
                            .horizontal_alignment(HorizontalAlignment::Left)
                            .margin(Thickness::new(18., 8., 0., 0.))
                    }
                    .into(),
                );
                View::from(
                    Border::new()
                        .min_height(72.)
                        .padding(Thickness::xy(16., 12.))
                        .corner_radius(5.)
                        .border_brush(ThemeBrush::CardStroke)
                        .border_thickness(1.)
                        .background(ThemeBrush::CardBackground)
                        .content(
                            Grid::new()
                                .columns([GridLength::Auto, GridLength::STAR, GridLength::Auto])
                                .rows([GridLength::Auto, GridLength::Auto])
                                .vertical_alignment(VerticalAlignment::Center)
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
                        .min_width(160.)
                        .max_width(240.)
                        .horizontal_alignment(HorizontalAlignment::Right)
                        .automation_id(id)
                        .automation_name(label)
                        .items_source(items.iter().copied())
                        .selected_index(i)
                        .on_selection_changed(
                            ctx.callback(move |v| Message::Preference(change(v))),
                        ),
                )
            };
            let toggle = |state: &SettingSwitch,
                          id: &'static str,
                          label: &'static str,
                          on: bool,
                          change: fn(bool) -> Change| {
                // SettingsCard shows the state before the switch. Keep the
                // native control as the only tab stop and toggle provider.
                let exited = state.pressed.clone();
                let canceled = state.pressed.clone();
                let lost = state.pressed.clone();
                let focus = state.element.clone();
                let switch = ToggleSwitch::new()
                    .min_width(0.)
                    .width(40.)
                    .automation_id(id)
                    .automation_name(label)
                    .element_ref(&state.element)
                    .is_on(on)
                    .off_content("")
                    .on_content("")
                    .on_toggled(ctx.callback(move |v| Message::Preference(change(v))));
                let sender = ctx.sender();
                let state = Border::new()
                    .is_tab_stop(false)
                    .allow_focus_on_interaction(false)
                    .background(Color::argb(0, 0, 0, 0))
                    .padding(Thickness::new(0., 0., 12., 0.))
                    .on_pointer_pressed(state.label_press())
                    .on_pointer_exited(move |_: PointerEventInfo| exited.set(None))
                    .on_pointer_canceled(move || canceled.set(None))
                    .on_pointer_capture_lost(move || lost.set(None))
                    .on_pointer_released(state.label_release(move || {
                        _ = focus.request_focus();
                        sender.send(Message::Preference(change(!on)))
                    }))
                    .content(
                        TextBlock::new()
                            .automation_id(format!("{id}State"))
                            .text(if on {
                                tr!(SettingsToggleOn)
                            } else {
                                tr!(SettingsToggleOff)
                            })
                            .vertical_alignment(VerticalAlignment::Center),
                    );
                View::from(
                    StackPanel::new()
                        .orientation(Orientation::Horizontal)
                        .margin(Thickness::xy(0., -2.))
                        .children((state, switch)),
                )
            };
            let p = self.controls.prefs;
            let mut personalization = vec![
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
            ];
            if p.language != crate::i18n::preference() && !self.chrome.restart_dismissed {
                personalization.push(
                    InfoBar::new()
                        .automation_id("LanguageRestartInfoBar")
                        .is_open(true)
                        .is_closable(true)
                        .on_closed(ctx.callback(move |()| {
                            Message::Preference(Change::DismissRestart(p.language))
                        }))
                        .message(tr!(SettingsLanguageRestartTip_Text))
                        .into(),
                );
                if !self.restart_action_attached {
                    personalization.push(
                        Button::new()
                            .automation_id("RestartNowButton")
                            .content(tr!(SettingsRestartNow_Content))
                            .on_click(ctx.callback(|()| Message::Restart))
                            .into(),
                    );
                }
            }
            groups.push(section(
                tr!(SettingsInterfaceExpander_Header),
                personalization,
            ));
            groups.push(section(
                tr!(SettingsInteractionExpander_Header),
                vec![
                    card(
                        "\u{e962}",
                        tr!(SettingsMouseWheelBehaviorSelector_Header),
                        tr!(WheelHint),
                        select(
                            "MouseWheelBehaviorSelector",
                            tr!(SettingsMouseWheelBehaviorSelector_Header),
                            &[tr!(SettingsMouseWheelNavigate), tr!(SettingsMouseWheelZoom)],
                            p.wheel_zoom as usize,
                            Change::Wheel,
                        ),
                    ),
                    card(
                        "\u{e7c9}",
                        tr!(SettingsTouchpadGesturesToggle_Header),
                        tr!(SettingsTouchDescription),
                        toggle(
                            &self.settings_switches.pinch,
                            "TouchpadGesturesToggle",
                            tr!(SettingsTouchpadGesturesToggle_Header),
                            p.pinch,
                            Change::Pinch,
                        ),
                    ),
                ],
            ));
            groups.push(self.key_settings(ctx));
            groups.push(section(
                tr!(SettingsDisplayExpander_Header),
                vec![
                    card(
                        "\u{e946}",
                        tr!(SettingsShowInspectorPanelToggle_Header),
                        tr!(SettingsInspectorDescription),
                        toggle(
                            &self.settings_switches.inspector,
                            "ShowInspectorPanelToggle",
                            tr!(SettingsShowInspectorPanelToggle_Header),
                            p.inspector,
                            Change::Inspector,
                        ),
                    ),
                    card(
                        "\u{e7aa}",
                        tr!(SettingsShowFilmstripToggle_Header),
                        tr!(SettingsFilmstripDescription),
                        toggle(
                            &self.settings_switches.filmstrip,
                            "ShowFilmstripToggle",
                            tr!(SettingsShowFilmstripToggle_Header),
                            p.filmstrip,
                            Change::Filmstrip,
                        ),
                    ),
                    card(
                        "\u{e790}",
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
            let sender = ctx.sender();
            groups.push(section(
                tr!(SettingsPerformanceExpander_Header),
                vec![
                    card(
                        "\u{e945}",
                        tr!(SettingsPreloadAdjacentImagesToggle_Header),
                        tr!(SettingsPreloadDescription),
                        toggle(
                            &self.settings_switches.preload,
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
                        // Reactor does not expose NumberBox.LargeChange.
                        Border::new()
                            .on_preview_key_down(RoutedCallback::new(move |key: KeyEventInfo| {
                                let delta = match (key.key, key.modifiers) {
                                    (VirtualKey::PAGE_UP, InputModifiers::NONE) => 2,
                                    (VirtualKey::PAGE_DOWN, InputModifiers::NONE) => -2,
                                    _ => return false,
                                };
                                sender.send(Message::Preference(Change::RadiusPage(delta)))
                            }))
                            .content(
                                NumberBox::new()
                                    .width(160.)
                                    .automation_name(tr!(SettingsAdjacentPreloadRadiusBox_Header))
                                    .automation_id("AdjacentPreloadRadiusBox")
                                    .minimum(1.)
                                    .maximum(MAX_RADIUS as f64)
                                    .small_change(1.)
                                    .value(p.loading.radius as f64)
                                    .spin_button_placement_mode(
                                        NumberBoxSpinButtonPlacementMode::Inline,
                                    )
                                    .is_enabled(p.loading.preload)
                                    .on_value_changed(
                                        ctx.callback(|v| Message::Preference(Change::Radius(v))),
                                    ),
                            )
                            .into(),
                    ),
                    card(
                        "\u{e753}",
                        tr!(SettingsSkipCloudPlaceholdersToggle_Header),
                        tr!(SettingsSkipCloudPlaceholdersDescription),
                        toggle(
                            &self.settings_switches.cloud,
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
                    "\u{e8a7}",
                    tr!(SettingsDefaultAppsText_Text),
                    tr!(SettingsDefaultAppsDescription),
                    Button::new()
                        .automation_id("OpenDefaultAppsSettingsButton")
                        .automation_name(tr!(
                            SettingsOpenDefaultAppsButton_AutomationProperties_Name
                        ))
                        .content(
                            StackPanel::new()
                                .orientation(Orientation::Horizontal)
                                .spacing(8.)
                                .children((
                                    TextBlock::new().text(tr!(SettingsDefaultAppsText_Text)),
                                    FontIcon::new().font_size(12.).glyph("\u{e8a7}"),
                                )),
                        )
                        .on_click(ctx.callback(|()| Message::Preference(Change::OpenDefaultApps)))
                        .into(),
                )],
            ));
        }
        if let Some(e) = self.error.as_ref() {
            groups.push(inspector::caption(e).into());
        }
        let mut scroller = ScrollViewer::new()
            .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
            .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
            .content(
                StackPanel::new()
                    .margin(padding)
                    .spacing(if self.page == Page::About { 16. } else { 24. })
                    .children(groups),
            );
        if self.page == Page::Settings {
            scroller = scroller.automation_id("SettingsScrollViewer");
        }
        self.panels
            .page
            .apply(Border::new().content(scroller), 24.)
            .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_press_survives_handler_replacement_only_for_the_matching_switch_and_pointer() {
        let switches = Switches::default();
        let up = PointerEventInfo {
            pointer_id: 17,
            ..Default::default()
        };
        let down = PointerEventInfo {
            is_left_button_pressed: true,
            ..up
        };
        assert!(!switches.pinch.label_press().call(up));
        assert!(switches.pinch.label_press().call(down));
        // The old handler has been dropped. Recreate both handlers as page_view does.
        assert!(!switches.cloud.label_release(|| unreachable!()).call(up));
        let release = switches.pinch.label_release(|| true);
        assert!(!release.call(PointerEventInfo {
            pointer_id: 18,
            ..up
        }));
        assert!(release.call(up));
        assert!(!release.call(up));
        assert!(switches.pinch.label_press().call(down));
        switches.pinch.pressed.set(None); // exit, cancel or lost capture
        assert!(!release.call(up));
    }

    #[test]
    fn radius_matches_number_box_rounding_and_page_steps() {
        let mut viewer = Viewer::default();
        for (change, expected) in [
            (Change::Radius(Some(2.5)), 2),
            (Change::Radius(Some(3.5)), 4),
            (Change::Radius(Some(f64::NAN)), 4),
            (Change::RadiusPage(2), 6),
            (Change::Radius(Some(12.6)), 12),
            (Change::RadiusPage(2), 12),
            (Change::Radius(Some(1.5)), 2),
            (Change::RadiusPage(-2), 1),
        ] {
            viewer
                .change_preference_with(change, |_, _| Ok(()))
                .unwrap();
            assert_eq!(viewer.controls.prefs.loading.radius, expected);
        }
    }

    #[test]
    fn failed_save_preserves_preload_and_cache() {
        let mut viewer = Viewer::default();
        let key = Key::read(std::env::current_exe().unwrap()).unwrap();
        viewer.cache.remember_size(&key, cache::BUDGET + 1);
        let result = viewer.change_preference_with(Change::Preload(false), |_, _| {
            Err(std::io::ErrorKind::PermissionDenied.into())
        });
        assert!(result.is_err());
        assert!(viewer.controls.prefs.loading.preload);
        assert!(!viewer.cache.fits(&key, &[]));
        viewer
            .change_preference_with(Change::Preload(false), |_, _| Ok(()))
            .unwrap();
        assert!(!viewer.controls.prefs.loading.preload);
        assert!(viewer.cache.fits(&key, &[]));
    }

    #[test]
    fn dismiss_restart_applies_only_to_the_last_saved_language() {
        let mut viewer = Viewer::default();
        viewer
            .change_preference_with(Change::Language(Some(1)), |_, _| Ok(()))
            .unwrap();
        let first = viewer.controls.prefs.language;
        viewer
            .change_preference_with(Change::DismissRestart(first), |_, _| unreachable!())
            .unwrap();
        assert!(viewer.chrome.restart_dismissed);
        viewer
            .change_preference_with(Change::Language(Some(2)), |_, _| Ok(()))
            .unwrap();
        viewer
            .change_preference_with(Change::DismissRestart(first), |_, _| unreachable!())
            .unwrap();
        assert!(!viewer.chrome.restart_dismissed);
    }

    #[test]
    fn about_version_formats_packaged_and_unpackaged_preview_and_release() {
        assert_eq!(
            format_about_version(
                Some(("LinYuSen.HDRImageViewer.RustPreview", [0, 1, 0, 0])),
                "Rust Preview 0.1.0",
            ),
            "Rust Preview 0.1.0 · Windows x64"
        );
        assert_eq!(
            format_about_version(
                Some(("LinYuSen.HDRImageViewer", [1, 0, 50, 0])),
                "Rust Preview 0.1.0",
            ),
            "1.0.50.0 · Windows x64"
        );
        assert_eq!(
            format_about_version(None, "Rust Preview 0.1.0"),
            "Rust Preview 0.1.0 · Windows x64"
        );
        assert_eq!(
            format_about_version(None, "1.0.50.0"),
            "1.0.50.0 · Windows x64"
        );
    }
}
