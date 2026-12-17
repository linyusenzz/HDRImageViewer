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

// Like the release inspector, use a fixed label column for metadata and
// keep short placeholder values next to their labels.
fn field(label: &'static str, value: &str) -> View {
    Grid::new()
        .columns([GridLength::Auto, GridLength::STAR])
        .children((
            TextBlock::new()
                .text(label)
                .width(84.)
                .margin(Thickness::new(0., 0., 12., 0.))
                .text_wrapping(TextWrapping::Wrap)
                .opacity(0.8),
            TextBlock::new()
                .text(value)
                .grid_column(1)
                .text_wrapping(TextWrapping::Wrap)
                .is_text_selection_enabled(true),
        ))
        .into()
}

impl Viewer {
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
                chrome::icon(
                    "\u{e711}",
                    tr!(ViewerCloseInspector),
                    "CloseInspectorButton",
                )
                .grid_column(1)
                .vertical_alignment(VerticalAlignment::Center)
                .on_click(ctx.callback(|()| Message::Action(Action::Inspector)))
                .tooltip(tr!(HideShortcut)),
            ));
        let items = if self.tab == 0 {
            self.details(ctx)
        } else {
            self.analysis_panel(ctx)
        };
        let scroll = ScrollViewer::new()
            .grid_row(1)
            .margin(Thickness::new(0., 16., 0., 0.))
            .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
            .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
            .content(
                StackPanel::new()
                    .margin(Thickness::new(0., 0., 8., 4.))
                    .spacing(12.)
                    .children(items),
            );
        Border::new()
            .grid_column(usize::from(self.chrome.wide()) as _)
            .grid_row_span(2)
            .horizontal_alignment(HorizontalAlignment::Right)
            .width(if self.chrome.wide() {
                chrome::INSPECTOR_WIDTH - 20.
            } else {
                324.
            })
            .margin(Thickness::new(8., 8., 12., 8.))
            .padding(16.)
            .background(self.panel_color())
            .corner_radius(8.)
            .border_brush(self.ink(32))
            .border_thickness(1.)
            .content(
                Grid::new()
                    .rows([GridLength::Auto, GridLength::STAR])
                    .children((header, scroll)),
            )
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
        let (gamut, curve) = if loaded {
            self.signal
        } else {
            (tr!(WorkspaceUnknown), tr!(WorkspaceUnknown))
        };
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
                        Color::argb(255, 0, 91, 146)
                    } else {
                        Color::argb(255, 145, 231, 255)
                    }),
            ));
        let group = |label: &'static str, id: &'static str, expanded, children: Vec<View>| {
            View::from(
                Expander::new()
                    .header(label)
                    .automation_id(id)
                    .automation_name(label)
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .horizontal_content_alignment(if loaded {
                        HorizontalAlignment::Stretch
                    } else {
                        HorizontalAlignment::Center
                    })
                    .is_expanded(expanded)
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
                true,
                vec![
                    TextBlock::new()
                        .text(&filename)
                        .margin(Thickness::new(0., 0., 0., 4.))
                        .font_size(20.)
                        .font_weight(FontWeight::SEMI_BOLD)
                        .text_trimming(TextTrimming::CharacterEllipsis)
                        .tooltip(path.map(|p| p.to_string_lossy()).unwrap_or_default()),
                    field(tr!(InspectorLabelFormat_Text), format),
                    field(tr!(InspectorLabelDecoder_Text), decoder),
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
                .content(
                    caption(self.exif.as_deref().unwrap_or(if loaded {
                        tr!(ReadingExif)
                    } else {
                        tr!(WorkspaceNoImage)
                    }))
                    .is_text_selection_enabled(true),
                )
                .into(),
            group(
                tr!(InspectorSectionHdrInfoHeader),
                "HdrInfoExpander",
                true,
                {
                    let mut fields = vec![
                        field(tr!(InspectorLabelType_Text), kind),
                        field(tr!(InspectorLabelCurve_Text), curve),
                        field(tr!(InspectorLabelColor_Text), gamut),
                    ];
                    if loaded {
                        fields.push(caption(&self.info).is_text_selection_enabled(true).into());
                    }
                    fields
                },
            ),
        ];
        if let Some(clip) = &self.live.clip {
            let mut info = vec![
                caption(clip.source_label())
                    .is_text_selection_enabled(true)
                    .into(),
            ];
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
            details.push(group(tr!(Photo), "CompanionVideoExpander", true, info));
        }
        let mut items = Vec::new();
        if self.hdr || !loaded {
            items.push(
                ComboBox::new()
                    .automation_id("DisplayModeSelector")
                    .automation_name(format!(
                        "{} · {}",
                        tr!(InspectorSectionDisplayMode_Header),
                        mode.label()
                    ))
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .items_source(
                        Mode::ALL
                            .into_iter()
                            .take(if self.has_gain { 4 } else { 3 })
                            .map(|choice| {
                                if !loaded && choice == Mode::Adaptive {
                                    tr!(HdrPreviewModeAdaptive)
                                } else {
                                    choice.label()
                                }
                            }),
                    )
                    .selected_index(mode as usize)
                    .on_selection_changed(ctx.callback(|i| Message::Action(Action::Mode(i))))
                    .into(),
            );
            if mode == Mode::Adaptive {
                let selector = ComboBox::new();
                let selector = if loaded {
                    selector.header(tr!(PeakSource))
                } else {
                    selector
                };
                items.push(
                    selector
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
                        )
                        .into(),
                );
                if c.headroom == Headroom::Manual {
                    items.push(
                        StackPanel::new()
                            .spacing(4.)
                            .children((
                                row(
                                    tr!(InspectorTargetHeadroom),
                                    format!("{:.0} {}", c.target(), tr!(Nits)),
                                ),
                                Slider::new()
                                    .minimum(100.)
                                    .maximum(4000.)
                                    .step_frequency(10.)
                                    .value(c.target() as f64)
                                    .automation_name(tr!(TargetNits))
                                    .on_value_changed(ctx.callback(|v: f64| {
                                        Message::Action(Action::Target(Some(v as f32)))
                                    })),
                                Button::new()
                                    .content(tr!(InspectorResetToPeak))
                                    .automation_name(tr!(InspectorResetToPeak))
                                    .on_click(
                                        ctx.callback(|()| Message::Action(Action::Target(None))),
                                    ),
                            ))
                            .into(),
                    );
                }
                if c.headroom == Headroom::Abl {
                    items.push(caption(tr!(AblHelp)).into());
                }
            }
            if loaded && mode.uses_white() {
                let reference = c.reference(self.apple);
                let nits = c.white_nits.unwrap_or(reference);
                items.push(
                    StackPanel::new()
                        .spacing(4.)
                        .children((
                            row(tr!(White), format!("{nits:.0} {}", tr!(Nits))),
                            ToggleSwitch::new()
                                .automation_name(tr!(InspectorCustomWhiteNits))
                                .is_on(c.white_nits.is_some())
                                .off_content(tr!(SdrWhiteAuto))
                                .on_content(tr!(Override))
                                .on_toggled(ctx.callback(move |on: bool| {
                                    Message::Action(Action::White(
                                        on.then_some(reference.clamp(80., 600.)),
                                    ))
                                })),
                        ))
                        .into(),
                );
                if c.white_nits.is_some() {
                    items.push(
                        Slider::new()
                            .minimum(80.)
                            .maximum(600.)
                            .step_frequency(1.)
                            .value(nits as f64)
                            .automation_name(tr!(WhiteNits))
                            .on_value_changed(
                                ctx.callback(|v: f64| {
                                    Message::Action(Action::White(Some(v as f32)))
                                }),
                            )
                            .into(),
                    );
                }
            }
        }
        if self.hdr {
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
        if !items.is_empty() {
            details.push(group(
                tr!(InspectorSectionDisplayMode_Header),
                "DisplayModeExpander",
                true,
                std::mem::take(&mut items),
            ));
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
            true,
            items,
        ));
        details
    }
}
