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
            TextBlock::new().text(name).opacity(0.8),
            TextBlock::new()
                .text(value)
                .grid_column(1)
                .font_weight(FontWeight::SEMI_BOLD),
        ))
}

impl Viewer {
    pub(super) fn inspector(&self, ctx: &ViewContext<Self>) -> View {
        let tabs = ["详情", "分析", "色域"];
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
                    .automation_name("详情与分析面板")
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
                chrome::icon("\u{e711}", "关闭信息面板", "CloseInspectorButton")
                    .grid_column(1)
                    .vertical_alignment(VerticalAlignment::Center)
                    .on_click(ctx.callback(|()| Message::Action(Action::Inspector)))
                    .tooltip("关闭信息面板 (I)"),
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
        let kind = if self.has_gain {
            "GainMap"
        } else if self.hdr {
            "SingleLayerHdr"
        } else {
            "SDR"
        };
        let file = self.current.as_ref().unwrap();
        let filename = file.path.file_name().unwrap_or_default().to_string_lossy();
        let summary = Grid::new()
            .columns([GridLength::STAR, GridLength::Auto])
            .min_height(46.)
            .children((
                TextBlock::new()
                    .vertical_alignment(VerticalAlignment::Bottom)
                    .text(&self.format)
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
                    .horizontal_content_alignment(HorizontalAlignment::Stretch)
                    .is_expanded(expanded)
                    .content(StackPanel::new().spacing(9.).children(children)),
            )
        };
        let mut details = vec![
            View::from(summary),
            group(
                "文件",
                "FileExpander",
                true,
                vec![
                    TextBlock::new()
                        .text(&filename)
                        .font_size(20.)
                        .font_weight(FontWeight::SEMI_BOLD)
                        .text_trimming(TextTrimming::CharacterEllipsis)
                        .tooltip(file.path.to_string_lossy()),
                    row("格式", self.format.clone()).into(),
                    row("解码", self.decoder.clone()).into(),
                ],
            ),
            Expander::new()
                .header("拍摄参数 (EXIF)")
                .automation_id("ExifExpander")
                .automation_name("拍摄参数 (EXIF)")
                .is_expanded(self.exif_open)
                .on_is_expanded_changed(ctx.callback(Message::ExifExpanded))
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .horizontal_content_alignment(HorizontalAlignment::Stretch)
                .content(
                    caption(self.exif.as_deref().unwrap_or("正在读取…"))
                        .is_text_selection_enabled(true),
                )
                .into(),
            group(
                "HDR 信息",
                "HdrInfoExpander",
                true,
                vec![
                    row("类型", kind.into()).into(),
                    caption(&self.info).is_text_selection_enabled(true).into(),
                    caption(&self.signal).into(),
                ],
            ),
        ];
        if let Some(clip) = &self.live.clip {
            details.push(group(
                "动态照片",
                "CompanionVideoExpander",
                true,
                vec![
                    caption(clip.summary())
                        .is_text_selection_enabled(true)
                        .into(),
                ],
            ));
        }
        let mut items = Vec::new();
        if self.hdr {
            items.push(
                ComboBox::new()
                    .automation_id("DisplayModeSelector")
                    .automation_name(format!("显示模式 · {}", mode.label()))
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .items_source(
                        Mode::ALL
                            .into_iter()
                            .take(if self.has_gain { 4 } else { 3 })
                            .map(Mode::label),
                    )
                    .selected_index(mode as usize)
                    .on_selection_changed(ctx.callback(|i| Message::Action(Action::Mode(i))))
                    .into(),
            );
            if mode == Mode::Adaptive {
                items.push(
                    ComboBox::new()
                        .header("峰值亮度来源")
                        .automation_name("峰值亮度来源")
                        .horizontal_alignment(HorizontalAlignment::Stretch)
                        .items_source(["跟随系统", "手动设置", "模拟全屏亮度限制 (ABL)"])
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
                                row("目标峰值", format!("{:.0} 尼特", c.target())),
                                Slider::new()
                                    .minimum(100.)
                                    .maximum(4000.)
                                    .step_frequency(10.)
                                    .value(c.target() as f64)
                                    .automation_name("目标峰值（尼特）")
                                    .on_value_changed(ctx.callback(|v: f64| {
                                        Message::Action(Action::Target(Some(v as f32)))
                                    })),
                                Button::new()
                                    .content("恢复屏幕峰值")
                                    .automation_name("恢复屏幕峰值")
                                    .on_click(
                                        ctx.callback(|()| Message::Action(Action::Target(None))),
                                    ),
                            ))
                            .into(),
                    );
                }
                if c.headroom == Headroom::Abl {
                    items.push(caption("按可见区域的平均亮度模拟持续发光限制。").into());
                }
            }
            if mode.uses_white() {
                let reference = c.reference(self.apple);
                let nits = c.white_nits.unwrap_or(reference);
                items.push(
                    StackPanel::new()
                        .spacing(4.)
                        .children((
                            row("参考白", format!("{nits:.0} 尼特")),
                            ToggleSwitch::new()
                                .automation_name("自定义参考白")
                                .is_on(c.white_nits.is_some())
                                .off_content("自动")
                                .on_content("自定义")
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
                            .automation_name("参考白（尼特）")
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
                "切换增益图模式"
            } else {
                "切换 HDR 模式"
            };
            items.push(
                Button::new()
                    .content("切换显示模式 (G)")
                    .automation_name(label)
                    .on_click(ctx.callback(|()| Message::Action(Action::GainMode)))
                    .into(),
            );
            details.push(group(
                "显示模式",
                "DisplayModeExpander",
                true,
                std::mem::take(&mut items),
            ));
        }
        items.push(
            ToggleSwitch::new()
                .header("色域映射")
                .automation_name("裁剪色域")
                .is_on(c.prefs.clip)
                .off_content("保留宽色域")
                .on_content("裁剪负值")
                .on_toggled(ctx.callback(|clip| Message::Action(Action::Clip(clip))))
                .into(),
        );
        let output = if !self.display_known {
            "未读取"
        } else if screen.hdr {
            "HDR 已开启"
        } else {
            "SDR"
        };
        let nits = |v: f32| {
            if v > 0. {
                format!("{:.0} 尼特", v * 80.)
            } else {
                "未报告".into()
            }
        };
        let mut facts = vec![
            View::from(row("当前屏幕", output.into())),
            row("SDR 白点", nits(screen.white)).into(),
        ];
        if screen.hdr {
            facts.push(row("峰值亮度", nits(screen.peak)).into());
            facts.push(row("全屏持续亮度", nits(screen.sustained)).into());
        }
        facts.push(
            Button::new()
                .style(ButtonStyle::Subtle)
                .content("重新检测屏幕")
                .automation_name("重新检测屏幕")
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
                .header("鼠标滚轮")
                .automation_name("滚轮缩放")
                .is_enabled(self.wheel.is_some())
                .is_on(c.prefs.wheel_zoom)
                .off_content("翻图")
                .on_content("缩放")
                .on_toggled(ctx.callback(|zoom| Message::Action(Action::WheelZoom(zoom))))
                .into(),
        );
        details.push(group("显示设置", "DisplaySettingsExpander", true, items));
        details
    }
}
