use super::*;

pub(super) fn caption(s: impl AsRef<str>) -> TextBlock {
    TextBlock::new()
        .text(s)
        .font_size(12.)
        .opacity(0.75)
        .text_wrapping(TextWrapping::Wrap)
}

pub(super) fn row(name: &'static str, value: String) -> Grid {
    Grid::new()
        .columns([GridLength::STAR, GridLength::Auto])
        .children((
            TextBlock::new()
                .text(name)
                .text_wrapping(TextWrapping::Wrap)
                .opacity(0.8),
            TextBlock::new()
                .text(value)
                .max_width(172.)
                .text_wrapping(TextWrapping::Wrap)
                .grid_column(1)
                .font_weight(FontWeight::SEMI_BOLD),
        ))
}

fn format_video_hdr(format: &str, brands: &[String], signal: &str, hdr_signal: bool) -> String {
    let mut parts = Vec::new();
    if !format.is_empty() {
        parts.push(format.to_owned());
    }
    if !brands.is_empty() {
        parts.push(format!("compat {}", brands.join(", ")));
    }
    if !signal.is_empty() {
        parts.push(signal.to_owned());
    }
    parts.push(if hdr_signal {
        "HDR signal detected".to_owned()
    } else {
        "HDR signal not detected".to_owned()
    });
    parts.join(" · ")
}

fn white_restore_nits(saved: Option<f32>, reference: f32) -> f32 {
    saved.unwrap_or(reference).clamp(80., 600.)
}

fn mode_option_count(loaded: bool, hdr: bool, has_gain: bool) -> usize {
    if !loaded || has_gain {
        4
    } else if hdr {
        3
    } else {
        1
    }
}

fn exif_display(loaded: bool, exif: Option<&str>) -> &str {
    if loaded {
        exif.unwrap_or(tr!(ReadingExif))
    } else {
        tr!(ExifNoMetadata)
    }
}

impl Viewer {
    pub(super) fn inspector_width(&self) -> f64 {
        if self.chrome.wide() {
            chrome::INSPECTOR_WIDTH - 20.
        } else {
            (self.chrome.width - 32.).clamp(240., 324.)
        }
    }

    pub(super) fn selectable_text(&self, text: TextBlock) -> Border {
        self.shortcut_scope(FocusKind::Selectable, text.is_text_selection_enabled(true))
    }

    // Like the release inspector, use a fixed label column for metadata and
    // keep short placeholder values next to their labels.
    fn field(&self, label: &'static str, value: &str) -> View {
        Grid::new()
            .columns([GridLength::Auto, GridLength::STAR])
            .children((
                TextBlock::new()
                    .text(label)
                    .width(84.)
                    .margin(Thickness::new(0., 0., 12., 0.))
                    .text_wrapping(TextWrapping::Wrap)
                    .opacity(0.8),
                self.selectable_text(
                    TextBlock::new()
                        .text(value)
                        .text_wrapping(TextWrapping::Wrap),
                )
                .grid_column(1),
            ))
            .into()
    }

    pub(super) fn inspector(&self, ctx: &ViewContext<Self>) -> View {
        let tabs = [
            tr!(InspectorTabDetails_Text),
            tr!(InspectorTabAnalysis_Text),
            tr!(InspectorTabGamut_Text),
        ];
        let ids = [
            "InspectorDetailsTab",
            "InspectorAnalysisTab",
            "InspectorGamutTab",
        ];
        let selected = self.tab;
        let header = Grid::new()
            .columns([GridLength::STAR, GridLength::Auto])
            .children((
                self.shortcut_scope(
                    FocusKind::Tabs,
                    SelectorBar::new()
                        .automation_id("InspectorSectionSelector")
                        .automation_name(tr!(InspectorSectionSelectorName))
                        .items(
                            tabs.into_iter()
                                .enumerate()
                                .map(|(i, name)| {
                                    View::from(
                                        SelectorBarItem::new()
                                            .text(name)
                                            .is_selected(i == selected)
                                            .automation_id(ids[i]),
                                    )
                                })
                                .collect::<Vec<_>>(),
                        )
                        .on_selected_text_changed(ctx.callback(
                            move |name: Option<std::rc::Rc<str>>| {
                                Message::Action(Action::Tab(
                                    tabs.iter()
                                        .position(|&s| Some(s) == name.as_deref())
                                        .unwrap_or(selected),
                                ))
                            },
                        )),
                ),
                chrome::icon(
                    "\u{e711}",
                    tr!(ViewerCloseInspector),
                    "CloseInspectorButton",
                )
                .grid_column(1)
                .vertical_alignment(VerticalAlignment::Center)
                .on_click(ctx.callback(|()| Message::Action(Action::CloseInspector)))
                .tooltip(tr!(HideShortcut)),
            ));
        let items = if self.tab == 0 {
            self.details(ctx)
        } else {
            self.analysis_panel(ctx)
        };
        let mut scroll = ScrollViewer::new()
            .automation_id(match self.tab {
                1 => "ViewerToolsPanel",
                2 => "GamutToolsPanel",
                _ => "InspectorScroll",
            })
            .margin(Thickness::new(0., 16., 0., 0.))
            .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
            .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
            .content(
                StackPanel::new()
                    .margin(Thickness::new(0., 0., 8., 4.))
                    .spacing(if self.tab == 0 { 12. } else { 16. })
                    .children(items),
            );
        if self.tab == 0 {
            scroll = scroll.automation_name(tr!(InspectorDetailsHeader));
        }
        let body = self
            .panels
            .tab
            .apply(Border::new().grid_row(1).content(scroll), 12.);
        let level = self.panels.inspector_level();
        Border::new()
            .opacity(level)
            .translation(24. * (1. - level), 0.)
            .is_hit_test_visible(self.inspector_visible())
            .grid_column(usize::from(self.chrome.wide()) as _)
            .grid_column_span(if self.chrome.wide() { 1 } else { 2 })
            .grid_row_span(2)
            .horizontal_alignment(HorizontalAlignment::Right)
            .width(self.inspector_width())
            .margin(Thickness::new(8., 8., 12., 8.))
            .padding(16.)
            .background(self.inspector_fill())
            .corner_radius(8.)
            .border_brush(Color::argb(0x66, 117, 117, 117))
            .border_thickness(1.)
            .content(
                Grid::new()
                    .rows([GridLength::Auto, GridLength::STAR])
                    .children((header, body)),
            )
            .into()
    }

    fn diagnostics(&self, ctx: &ViewContext<Self>) -> View {
        let mut fields = Vec::new();
        if self.diagnostics_open {
            let none = tr!(WorkspaceNone);
            let still = self
                .current
                .as_ref()
                .and_then(|_| self.renderer.as_ref()?.still());
            let clip = self.current.as_ref().and(self.live.clip.as_ref());
            let video = clip.and_then(|v| v.video.as_ref());
            let value =
                |s: Option<String>| s.filter(|v| !v.is_empty()).unwrap_or_else(|| none.into());
            let support = if still.is_some() {
                format!("{} → {}", self.decoder, self.mode().label())
            } else {
                tr!(WorkspacePleaseSelectImage).into()
            };
            let signal = still
                .map(|t| format!("{} / {}", t.signal().0, t.curve()))
                .unwrap_or_else(|| tr!(WorkspaceGainMapNotProbed).into());
            let path = self
                .current
                .as_ref()
                .map(|key| key.path.to_string_lossy().into_owned())
                .unwrap_or_default();
            let video_hdr = match (clip, video) {
                (_, Some(v)) => format_video_hdr(
                    &v.format(),
                    v.compatible_brands(),
                    &v.signal(),
                    v.has_hdr_signal(),
                ),
                (Some(_), None) => tr!(WorkspaceCompanionVideoNoMetadata).into(),
                (None, None) => none.into(),
            };
            let video_status = self
                .current
                .as_ref()
                .and_then(|_| self.live.playback_diagnostics())
                .map(|mut text| {
                    if let Some(surface) = self.renderer.as_ref().and_then(Renderer::video_surface)
                    {
                        text.push_str(" · ");
                        text.push_str(surface);
                    }
                    text
                });
            for (label, text) in [
                (tr!(InspectorLabelPath_Text), path),
                (tr!(InspectorLabelSupport_Text), support),
                (tr!(InspectorLabelSignal_Text), signal),
                (
                    tr!(InspectorLabelLocation_Text),
                    value(still.map(Texture::location)),
                ),
                (
                    tr!(InspectorLabelMetadata_Text),
                    value(still.map(Texture::gain_parameters)),
                ),
                (
                    tr!(InspectorLabelContainer_Text),
                    value(still.map(Texture::container)),
                ),
                (
                    tr!(InspectorLabelLive_Text),
                    value(clip.map(|c| c.source_label())),
                ),
                (tr!(InspectorLabelVideoHdr_Text), video_hdr),
                (tr!(InspectorLabelVideo_Text), value(video_status)),
            ] {
                fields.push(self.field(label, &text));
            }
            let mut status = self
                .renderer
                .as_ref()
                .filter(|_| still.is_some())
                .map(|r| r.render_status(self.zoom()))
                .unwrap_or_else(|| tr!(WorkspaceWaiting).into());
            match self.drop_count {
                Some(0) => status = tr!(StatusDragDropNoSupportedFiles).into(),
                Some(n) if n > 1 && !self.loading && self.error.is_none() => {
                    status.push_str("; ");
                    status.push_str(&tr!(StatusDragDropLoadedCountFormat, n));
                }
                _ => {}
            }
            if let Some(export) = self.last_export_status.as_deref().filter(|s| !s.is_empty()) {
                if !status.is_empty() {
                    status.push('\n');
                }
                status.push_str(export);
            }
            fields.push(
                self.shortcut_scope(
                    FocusKind::Text,
                    // Reactor 0.101 TextBox does not expose FontFamily/FontSize/Foreground;
                    // native Consolas 12pt + TextFillColorSecondaryBrush are applied via
                    // overflow::style_render_status, keeping 0.75 opacity as fallback.
                    TextBox::new()
                        .automation_id("RenderStatusTextBox")
                        .automation_name(tr!(InspectorRenderStatus))
                        .is_read_only(true)
                        .accepts_return(true)
                        .min_height(120.)
                        .opacity(if self.render_status_fg_styled {
                            1.0
                        } else {
                            0.75
                        })
                        .text_wrapping(TextWrapping::Wrap)
                        .background(Color::argb(0, 0, 0, 0))
                        .text(status),
                )
                .into(),
            );
        }
        Expander::new()
            .header(tr!(InspectorSectionDiagnostic_Header))
            .automation_id("DiagnosticsExpander")
            .automation_name(tr!(InspectorSectionDiagnostic_Header))
            .is_expanded(self.diagnostics_open)
            .on_is_expanded_changed(ctx.callback(Message::DiagnosticsExpanded))
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .horizontal_content_alignment(HorizontalAlignment::Stretch)
            .content(StackPanel::new().spacing(8.).children(fields))
            .into()
    }

    fn details(&self, ctx: &ViewContext<Self>) -> Vec<View> {
        let c = self.controls;
        let screen = c.display;
        let mode = self.mode();
        let loaded = self.current.is_some();
        let kind = if !loaded {
            tr!(WorkspaceNone)
        } else if self.has_gain {
            "GainMap"
        } else if self.hdr {
            "SingleLayerHdr"
        } else {
            "SDR"
        };
        let path = self.current.as_ref().map(|file| &file.path);
        let filename = path
            .and_then(|p| p.file_name())
            .map(|s| s.to_string_lossy())
            .unwrap_or_else(|| tr!(WorkspaceNoImage).into());
        let format = if loaded {
            self.format.as_str()
        } else {
            tr!(WorkspaceNone)
        };
        let decoder = if loaded {
            self.decoder.as_str()
        } else {
            tr!(WorkspaceWaiting)
        };
        let still = self
            .current
            .as_ref()
            .and_then(|_| self.renderer.as_ref()?.still());
        let color = still
            .map(Texture::color_description)
            .unwrap_or_else(|| tr!(WorkspaceUnknown).into());
        let curve = still
            .map(Texture::curve)
            .unwrap_or_else(|| tr!(WorkspaceUnknown).into());
        let summary = Grid::new()
            .columns([GridLength::STAR, GridLength::Auto])
            .min_height(47.)
            .children((
                TextBlock::new()
                    .vertical_alignment(VerticalAlignment::Bottom)
                    .text(format)
                    .opacity(0.8)
                    .text_trimming(TextTrimming::CharacterEllipsis),
                TextBlock::new()
                    .text(kind)
                    .vertical_alignment(VerticalAlignment::Center)
                    .grid_column(1)
                    .foreground(if self.light() {
                        Color::argb(255, 0, 62, 146)
                    } else {
                        Color::argb(255, 145, 231, 255)
                    }),
            ));
        // The release hides the details panel when changing tabs. We rebuild
        // it, so restore each group's state by its stable, untranslated ID.
        let group = |label: &'static str, id: &'static str, children: Vec<View>| {
            View::from(
                Expander::new()
                    .header(label)
                    .automation_id(id)
                    .automation_name(label)
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .horizontal_content_alignment(
                        if matches!(
                            id,
                            "FileExpander" | "HdrInfoExpander" | "DisplayModeExpander"
                        ) {
                            HorizontalAlignment::Center
                        } else {
                            HorizontalAlignment::Stretch
                        },
                    )
                    .is_expanded(self.detail_expanded.get(id).copied().unwrap_or(true))
                    .on_is_expanded_changed(
                        ctx.callback(move |open| Message::DetailExpanded(id, open)),
                    )
                    .content(
                        StackPanel::new()
                            .spacing(if id == "DisplayModeExpander" { 12. } else { 8. })
                            .children(children),
                    ),
            )
        };
        let mut details = vec![
            View::from(summary),
            group(
                tr!(InspectorSectionFile_Header),
                "FileExpander",
                vec![
                    self.selectable_text(
                        TextBlock::new()
                            .text(&filename)
                            .font_size(20.)
                            .font_weight(FontWeight::SEMI_BOLD)
                            .text_wrapping(TextWrapping::WrapWholeWords),
                    )
                    .margin(Thickness::new(0., 0., 0., 4.))
                    .tooltip(path.map(|p| p.to_string_lossy()).unwrap_or_default()),
                    self.field(tr!(InspectorLabelFormat_Text), format),
                    self.field(tr!(InspectorLabelDecoder_Text), decoder),
                ],
            ),
            Expander::new()
                .header(tr!(InspectorSectionExifHeader))
                .automation_id("ExifExpander")
                .automation_name(tr!(InspectorSectionExifHeader))
                .is_expanded(self.exif_open)
                .on_is_expanded_changed(ctx.callback(Message::ExifExpanded))
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .horizontal_content_alignment(HorizontalAlignment::Stretch)
                .content(self.selectable_text(caption(exif_display(loaded, self.exif.as_deref()))))
                .into(),
            group(
                tr!(InspectorSectionHdrInfoHeader),
                "HdrInfoExpander",
                vec![
                    self.field(tr!(InspectorLabelType_Text), kind),
                    self.field(tr!(InspectorLabelCurve_Text), &curve),
                    self.field(tr!(InspectorLabelColor_Text), &color),
                ],
            ),
        ];
        if loaded && let Some(clip) = &self.live.clip {
            let mut info = vec![self.selectable_text(caption(clip.source_label())).into()];
            if let Some(v) = &clip.video {
                info.push(row(tr!(InspectorLabelVideo_Text), v.format()).into());
                let signal = v.signal();
                if !signal.is_empty() {
                    info.push(
                        row(tr!(InspectorLabelVideoHdr_Text), signal)
                            .automation_id("CompanionVideoSignal")
                            .into(),
                    );
                }
            }
            if let Some(path) = self.renderer.as_ref().and_then(Renderer::video_surface) {
                info.push(caption(path).automation_id("CompanionVideoOutput").into());
            }
            details.push(group(tr!(Photo), "CompanionVideoExpander", info));
        }
        let mut items = vec![View::from(
            self.shortcut_scope(
                FocusKind::Adjust,
                ComboBox::new()
                    .automation_id("HdrPreviewModeSelector")
                    .automation_name(format!(
                        "{} · {}",
                        tr!(InspectorHdrDisplayMode),
                        mode.label()
                    ))
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .items_source(
                        [
                            tr!(HdrPreviewModeSdr),
                            tr!(HdrPreviewModeAdaptive),
                            tr!(HdrPreviewModeAlternate),
                            tr!(HdrPreviewModeGainMap),
                        ]
                        .into_iter()
                        .take(mode_option_count(
                            loaded,
                            self.hdr,
                            self.has_gain,
                        )),
                    )
                    .selected_index(mode as usize)
                    .on_selection_changed(ctx.callback(|i| Message::Action(Action::Mode(i)))),
            ),
        )];
        if loaded && mode.uses_white() {
            let reference = c.reference(self.apple);
            let restore = white_restore_nits(c.white_saved, reference);
            let nits = c.white_nits.unwrap_or(reference);
            let value = if c.white_nits.is_some() {
                format!("{nits:.0} nits")
            } else {
                let prefix = if self.has_gain {
                    tr!(SdrWhiteAuto)
                } else {
                    tr!(SdrWhiteAbsolute)
                };
                format!("{prefix} {nits:.0} nits")
            };
            items.push(
                StackPanel::new()
                    .spacing(8.)
                    .children((
                        TextBlock::new()
                            .text(tr!(InspectorCustomWhiteNits))
                            .automation_id("SdrWhiteHeaderLabel")
                            .text_wrapping(TextWrapping::Wrap),
                        Grid::new()
                            .columns([GridLength::Auto, GridLength::STAR])
                            .children((
                                ToggleSwitch::new()
                                    .automation_id("SdrWhiteOverrideToggle")
                                    .automation_name(tr!(InspectorCustomWhiteNits))
                                    .min_width(0.)
                                    .is_on(c.white_nits.is_some())
                                    .on_toggled(ctx.callback(move |on: bool| {
                                        Message::Action(Action::White(on.then_some(restore)))
                                    }))
                                    .tooltip(tr!(InspectorCustomWhiteNitsToolTip)),
                                TextBlock::new()
                                    .grid_column(1)
                                    .automation_id("SdrWhiteValueText")
                                    .margin(Thickness::new(8., 0., 0., 0.))
                                    .text_alignment(TextAlignment::Right)
                                    .vertical_alignment(VerticalAlignment::Center)
                                    .opacity(0.7)
                                    .text_wrapping(TextWrapping::Wrap)
                                    .text(value),
                            )),
                    ))
                    .into(),
            );
            if c.white_nits.is_some() {
                items.push(
                    self.shortcut_scope(
                        FocusKind::Adjust,
                        Slider::new()
                            .automation_id("SdrWhiteSlider")
                            .minimum(80.)
                            .maximum(600.)
                            .step_frequency(1.)
                            .value(nits as f64)
                            .automation_name(tr!(InspectorCustomWhiteNits))
                            .on_value_changed(
                                ctx.callback(|v: f64| {
                                    Message::Action(Action::White(Some(v as f32)))
                                }),
                            ),
                    )
                    .into(),
                );
            }
        }
        if mode == Mode::Adaptive {
            items.push(
                self.shortcut_scope(
                    FocusKind::Adjust,
                    ComboBox::new()
                        .automation_id("HdrHeadroomModeSelector")
                        .automation_name(if loaded {
                            tr!(PeakSource)
                        } else {
                            tr!(InspectorHeadroomSource)
                        })
                        .horizontal_alignment(HorizontalAlignment::Stretch)
                        .items_source([
                            tr!(HdrHeadroomSystemAuto),
                            tr!(HdrHeadroomManualOverride),
                            tr!(HdrHeadroomAblSimulation),
                        ])
                        .selected_index(c.headroom as usize)
                        .on_selection_changed(
                            ctx.callback(|i| Message::Action(Action::Headroom(i))),
                        ),
                )
                .into(),
            );
            if c.headroom == Headroom::Manual {
                let stops = format!("{:.2}", c.manual_stops());
                items.push(
                    StackPanel::new()
                        .spacing(6.)
                        .children((
                            Grid::new()
                                .columns([GridLength::STAR, GridLength::Auto])
                                .children((
                                    self.stepped_slider(
                                        ctx,
                                        Message::PeakSliderStep,
                                        Slider::new()
                                            .automation_id("HdrGainSlider")
                                            .min_width(90.)
                                            .minimum(100.)
                                            .maximum(4000.)
                                            .step_frequency(10.)
                                            .value(c.target() as f64)
                                            .automation_name(tr!(InspectorTargetHeadroom))
                                            .on_value_changed(ctx.callback(|v: f64| {
                                                Message::Action(Action::Target(Some(v as f32)))
                                            })),
                                    ),
                                    Button::new()
                                        .grid_column(1)
                                        .margin(Thickness::new(8., 0., 0., 0.))
                                        .automation_id("ResetHdrGainToDisplayPeakButton")
                                        .content(tr!(InspectorReset_Content))
                                        .automation_name(tr!(InspectorResetToPeak))
                                        .on_click(
                                            ctx.callback(|()| {
                                                Message::Action(Action::Target(None))
                                            }),
                                        )
                                        .tooltip(tr!(InspectorResetToPeak)),
                                )),
                            TextBlock::new()
                                .automation_id("HdrGainValueText")
                                .text(tr!(
                                    HdrGainStopsFormat,
                                    format!("{:.0}", c.target()),
                                    stops.trim_end_matches('0').trim_end_matches('.')
                                ))
                                .text_alignment(TextAlignment::Right)
                                .opacity(0.7),
                        ))
                        .into(),
                );
            }
            if c.headroom == Headroom::Abl {
                items.push(caption(tr!(AblHelp)).into());
            }
        }
        details.push(group(
            tr!(InspectorSectionDisplayMode_Header),
            "DisplayModeExpander",
            std::mem::take(&mut items),
        ));
        details.push(self.diagnostics(ctx));
        if loaded && self.hdr {
            let label = if self.has_gain {
                tr!(ToggleGain)
            } else {
                tr!(ToggleHdr)
            };
            items.push(
                Button::new()
                    .content(tr!(ModeShortcut))
                    .automation_name(label)
                    .on_click(ctx.callback(|()| Message::Action(Action::GainMode)))
                    .into(),
            );
        }
        items.push(
            ToggleSwitch::new()
                .header(tr!(SettingsColorGamutMappingModeSelector_Header))
                .automation_name(tr!(GamutClip))
                .is_on(c.prefs.clip)
                .off_content(tr!(WideGamut))
                .on_content(tr!(ClipNegative))
                .on_toggled(ctx.callback(|clip| Message::Action(Action::Clip(clip))))
                .into(),
        );
        let output = if !self.display_known {
            tr!(WorkspaceGainMapNotProbed)
        } else if screen.hdr {
            tr!(HdrOn)
        } else {
            "SDR"
        };
        let nits = |v: f32| {
            if v > 0. {
                format!("{:.0} {}", v * 80., tr!(Nits))
            } else {
                tr!(UnknownDisplay).into()
            }
        };
        let mut facts = vec![
            View::from(row(tr!(Monitor), output.into())),
            row(tr!(SdrWhite), nits(screen.white)).into(),
        ];
        if screen.hdr {
            let mut peak = nits(screen.peak);
            if screen.edid_peak {
                peak.push_str(" (EDID)");
            }
            facts.push(row(tr!(HistogramPeakLuminance_Text), peak).into());
            facts.push(row(tr!(Sustained), nits(screen.sustained)).into());
        }
        facts.push(
            Button::new()
                .style(ButtonStyle::Subtle)
                .content(tr!(DetectDisplay))
                .automation_name(tr!(DetectDisplay))
                .on_click(ctx.callback(|()| Message::Action(Action::Refresh)))
                .into(),
        );
        items.push(
            Border::new()
                .corner_radius(8.)
                .background(self.ink(16))
                .padding(14.)
                .content(StackPanel::new().spacing(9.).children(facts))
                .into(),
        );
        items.push(
            ToggleSwitch::new()
                .header(tr!(SettingsMouseWheelBehaviorSelector_Header))
                .automation_name(tr!(WheelZoom))
                .is_enabled(self.wheel.is_some())
                .is_on(c.prefs.wheel_zoom)
                .off_content(tr!(TurnPage))
                .on_content(tr!(ViewerZoom))
                .on_toggled(ctx.callback(|zoom| Message::Action(Action::WheelZoom(zoom))))
                .into(),
        );
        details.push(group(
            tr!(DisplaySettings),
            "DisplaySettingsExpander",
            items,
        ));
        details
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_state_ignores_stale_exif_and_shows_no_metadata() {
        assert_eq!(
            exif_display(false, Some("Camera: stale")),
            tr!(ExifNoMetadata)
        );
        assert_eq!(exif_display(true, None), tr!(ReadingExif));
        assert_eq!(exif_display(true, Some("ISO 100")), "ISO 100");
    }

    #[test]
    fn mode_options_match_empty_sdr_hdr_and_gain_states() {
        assert_eq!(mode_option_count(false, false, false), 4);
        assert_eq!(mode_option_count(false, true, true), 4);
        assert_eq!(mode_option_count(true, false, false), 1);
        assert_eq!(mode_option_count(true, true, false), 3);
        assert_eq!(mode_option_count(true, true, true), 4);
    }

    #[test]
    fn white_override_restores_saved_value_before_reference() {
        assert_eq!(white_restore_nits(Some(350.), 203.), 350.);
        assert_eq!(white_restore_nits(None, 203.), 203.);
        assert_eq!(white_restore_nits(None, 40.), 80.);
        assert_eq!(white_restore_nits(Some(900.), 203.), 600.);
    }

    #[test]
    fn video_hdr_diagnostics_includes_brands_and_hdr_flag() {
        let brands = vec!["mp41".into(), "isom".into()];
        let hdr = format_video_hdr("qt · HEVC", &brands, "10 bit · BT.2020 · HLG", true);
        assert!(hdr.contains("qt · HEVC"));
        assert!(hdr.contains("compat mp41, isom"));
        assert!(hdr.contains("10 bit · BT.2020 · HLG"));
        assert!(hdr.contains("HDR signal detected"));

        let sdr = format_video_hdr("mp42 · H.264", &[], "", false);
        assert_eq!(sdr, "mp42 · H.264 · HDR signal not detected");
    }
}
