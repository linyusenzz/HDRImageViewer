use super::*;

fn caption(s: impl AsRef<str>) -> TextBlock {
    TextBlock::new()
        .text(s)
        .font_size(12.)
        .opacity(0.75)
        .text_wrapping(TextWrapping::Wrap)
}

fn row(name: &'static str, value: String) -> Grid {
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
        let c = self.controls;
        let screen = c.display;
        let mode = self.mode();
        let header = Grid::new()
            .columns([GridLength::STAR, GridLength::Auto])
            .children((
                TextBlock::new()
                    .text("显示与 HDR")
                    .font_size(19.)
                    .font_weight(FontWeight::SEMI_BOLD)
                    .vertical_alignment(VerticalAlignment::Center),
                Button::new()
                    .grid_column(1)
                    .style(ButtonStyle::Subtle)
                    .content(FontIcon::new().glyph("\u{e711}").font_size(14.))
                    .automation_name("关闭面板")
                    .on_click(ctx.callback(|()| Message::Action(Action::Inspector)))
                    .tooltip("关闭面板 (I)"),
            ));
        let mut items = vec![View::from(header)];
        if self.hdr {
            items.push(
                ComboBox::new()
                    .header("显示模式")
                    .automation_name("显示模式")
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
                .background(Color::argb(16, 255, 255, 255))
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
        items.push(caption(&self.info).into());
        ScrollViewer::new()
            .width(304.)
            .grid_column(1)
            .grid_row_span(2)
            .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
            .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
            .content(StackPanel::new().margin(20.).spacing(16.).children(items))
            .into()
    }
}
