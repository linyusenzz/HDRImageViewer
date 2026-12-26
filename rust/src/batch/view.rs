use super::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_SHIFT};

fn caption(text: impl AsRef<str>) -> TextBlock {
    TextBlock::new()
        .text(text)
        .font_size(12.)
        .opacity(0.72)
        .text_wrapping(TextWrapping::Wrap)
}
fn strong(text: impl AsRef<str>) -> TextBlock {
    TextBlock::new()
        .text(text)
        .font_weight(FontWeight::SEMI_BOLD)
}
fn heading(text: &'static str) -> TextBlock {
    strong(text).font_size(20.)
}

impl Batch {
    fn toolbar(&self, ctx: &ViewContext<Self>) -> Grid {
        let tab = |id: &'static str, label: &'static str, analysis: bool| {
            Button::new()
                .automation_id(id)
                .automation_name(label)
                .style(if self.queue.analyzing == analysis {
                    ButtonStyle::Accent
                } else {
                    ButtonStyle::Subtle
                })
                .is_enabled(!self.busy())
                .content(label)
                .on_click(ctx.callback(move |()| Message::Mode(analysis)))
        };
        Grid::new()
            .grid_row(1)
            .margin(Thickness::new(24., 8., 24., 8.))
            .column_spacing(12.)
            .columns([GridLength::Auto, GridLength::STAR])
            .children((
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(4.)
                    .children((
                        tab("BatchExportMode", tr!(BatchExportTitle), false),
                        tab("BatchAnalysisMode", tr!(BatchAnalysis), true),
                    )),
                CheckBox::new()
                    .grid_column(1)
                    .automation_id("BatchLocalOnly")
                    .automation_name(tr!(BatchLocalOnly))
                    .is_checked(self.local_only)
                    .horizontal_alignment(HorizontalAlignment::Right)
                    .is_enabled(!self.busy())
                    .content(
                        TextBlock::new()
                            .text(tr!(BatchLocalOnly))
                            .text_wrapping(TextWrapping::Wrap),
                    )
                    .on_is_checked_changed(ctx.callback(Message::LocalOnly))
                    .tooltip(tr!(BatchOnlineWarning)),
            ))
    }

    fn light(&self) -> bool {
        self.theme == WindowTheme::Light
            || self.theme == WindowTheme::System && self.scheme == ColorScheme::Light
    }
    fn ink(&self, alpha: u8) -> Color {
        let v = if self.light() { 0 } else { 255 };
        Color::argb(alpha, v, v, v)
    }
    fn queue_header(&self, ctx: &ViewContext<Self>) -> Grid {
        let count = self.queue.items.len();
        let hint = if count == 0 {
            tr!(BatchExportFileCountNone).to_owned()
        } else {
            tr!(BatchExportFileCountFormat, count)
        };
        let icon = |glyph: &'static str, id: &'static str, name: &'static str| {
            Button::new()
                .width(32.)
                .padding(0.)
                .height(32.)
                .content(FontIcon::new().glyph(glyph).font_size(14.))
                .automation_name(name)
                .automation_id(id)
        };
        let actions = StackPanel::new()
            .orientation(Orientation::Horizontal)
            .grid_column(1)
            .spacing(8.)
            .vertical_alignment(VerticalAlignment::Center)
            .children((
                Button::new()
                    .automation_id("AddFilesButton")
                    .automation_name(tr!(BatchExportAddToolTip))
                    .is_enabled(!self.busy())
                    .content(
                        StackPanel::new()
                            .orientation(Orientation::Horizontal)
                            .spacing(8.)
                            .children((
                                FontIcon::new()
                                    .glyph("\u{e710}")
                                    .font_size(12.)
                                    .vertical_alignment(VerticalAlignment::Center),
                                TextBlock::new().text(tr!(BatchExportAdd_Text)),
                            )),
                    )
                    .on_click(ctx.callback(|()| Message::Add))
                    .tooltip(tr!(BatchExportAddToolTip)),
                icon("\u{e8b7}", "AddFolderButton", tr!(BatchAddFolder))
                    .is_enabled(!self.busy())
                    .on_click(ctx.callback(|()| Message::AddFolder))
                    .tooltip(tr!(BatchAddFolder)),
                icon("\u{e74d}", "RemoveButton", tr!(BatchExportRemoveToolTip))
                    .is_enabled(!self.busy() && !self.selected.is_empty())
                    .on_click(ctx.callback(|()| Message::Remove))
                    .tooltip(tr!(RemoveShortcut)),
                icon("\u{e894}", "ClearButton", tr!(BatchExportClearToolTip))
                    .is_enabled(!self.busy() && count > 0)
                    .on_click(ctx.callback(|()| Message::Clear))
                    .tooltip(tr!(BatchExportClearToolTip)),
            ));
        Grid::new()
            .columns([GridLength::STAR, GridLength::Auto])
            .children((
                StackPanel::new().spacing(4.).children((
                    heading(if self.queue.analyzing {
                        tr!(AnalysisSourceScope)
                    } else {
                        tr!(BatchExportPendingImages_Text)
                    })
                    .text_trimming(TextTrimming::CharacterEllipsis),
                    caption(hint).automation_id("FileCountText"),
                )),
                actions,
            ))
    }

    fn analysis_cells(&self, index: Option<usize>) -> Grid {
        let item = index.map(|i| &self.queue.items[i]);
        let file = if let Some(item) = item {
            let name = item
                .source
                .file_name()
                .unwrap_or_default()
                .to_string_lossy();
            let detail = if item.state == queue::State::Failed {
                format!("{} · {}", item.state.label(), item.detail)
            } else {
                item.detail.clone()
            };
            StackPanel::new()
                .vertical_alignment(VerticalAlignment::Center)
                .spacing(4.)
                .children((
                    strong(name).text_trimming(TextTrimming::CharacterEllipsis),
                    TextBlock::new()
                        .text(detail)
                        .font_size(12.)
                        .opacity(0.72)
                        .text_trimming(TextTrimming::CharacterEllipsis),
                ))
        } else {
            StackPanel::new().children((caption(tr!(BatchSourceFile)),))
        };
        let values = match item {
            None => [
                format!("{} (nits)", tr!(BatchMean)),
                format!("{} (nits)", tr!(BatchPeak)),
                "P99 (nits)".into(),
                "≥ 1000 nits".into(),
            ],
            Some(row) => row.measurement.map_or_else(
                || std::array::from_fn(|_| "—".to_owned()),
                |m| {
                    let share = if m.highlights > 0 && m.percent() < 0.01 {
                        "< 0.01%".into()
                    } else {
                        format!("{:.2}%", m.percent())
                    };
                    [
                        format!("{:.2}", m.mean),
                        format!("{:.2}", m.peak),
                        format!("{:.2}", m.p99),
                        share,
                    ]
                },
            ),
        };
        let cell = |i: usize| {
            TextBlock::new()
                .grid_column((i + 1) as i32)
                .text(&values[i])
                .font_size(if item.is_none() { 12. } else { 14. })
                .opacity(if item.is_none() { 0.72 } else { 1. })
                .vertical_alignment(VerticalAlignment::Center)
                .text_alignment(TextAlignment::Right)
                .text_trimming(TextTrimming::CharacterEllipsis)
                .width(98.)
                .tooltip(&values[i])
        };
        Grid::new()
            .columns([
                GridLength::STAR,
                GridLength::Auto,
                GridLength::Auto,
                GridLength::Auto,
                GridLength::Auto,
            ])
            .margin(Thickness::xy(12., 0.))
            .children((file, cell(0), cell(1), cell(2), cell(3)))
    }

    fn export_cells(&self, item: &queue::Item, name: &str) -> Grid {
        let label = item.state.label();
        let detail = if item.state == queue::State::Completed {
            std::path::Path::new(&item.detail)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(&item.detail)
        } else {
            &item.detail
        };
        let mut state = TextBlock::new()
            .text(label)
            .font_size(12.)
            .grid_column(2)
            .vertical_alignment(VerticalAlignment::Center);
        if item.state == queue::State::Failed {
            state = state.foreground(if self.light() {
                Color::argb(255, 168, 0, 0)
            } else {
                Color::argb(255, 255, 145, 150)
            });
        }
        Grid::new()
            .columns([GridLength::Auto, GridLength::STAR, GridLength::Auto])
            .margin(Thickness::xy(9., 0.))
            .children((
                Border::new()
                    .width(40.)
                    .height(44.)
                    .corner_radius(4.)
                    .background(self.ink(12))
                    .content(
                        FontIcon::new()
                            .glyph("\u{eb9f}")
                            .font_size(20.)
                            .opacity(0.72),
                    ),
                StackPanel::new()
                    .grid_column(1)
                    .margin(Thickness::xy(12., 0.))
                    .spacing(4.)
                    .vertical_alignment(VerticalAlignment::Center)
                    .children((
                        strong(name).text_trimming(TextTrimming::CharacterEllipsis),
                        TextBlock::new()
                            .text(detail)
                            .font_size(12.)
                            .opacity(0.72)
                            .text_trimming(TextTrimming::CharacterEllipsis),
                    )),
                state,
            ))
    }

    fn row(&self, index: usize, ctx: &ViewContext<Self>) -> View {
        let item = &self.queue.items[index];
        let name = item
            .source
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        let selected = self.selected.contains(&index);
        let mut label = item.state.label().to_owned();
        if self.queue.analyzing
            && let Some(m) = item.measurement
        {
            label += &format!(
                " · {} {:.2} nits · {} {:.2} nits · P99 {:.2} nits · ≥ 1000 nits {:.4}%",
                tr!(BatchMean),
                m.mean,
                tr!(BatchPeak),
                m.peak,
                m.p99,
                m.percent()
            );
        }
        Button::new()
            .style(ButtonStyle::Subtle)
            .height(ROW)
            .padding(0.)
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .horizontal_content_alignment(HorizontalAlignment::Stretch)
            .automation_id(format!("QueueItem{}", index + 1))
            .automation_name(format!(
                "{}{}{name} · {label}",
                if selected { tr!(Selected) } else { "" },
                if selected { " " } else { "" }
            ))
            .content(
                Border::new()
                    .height(ROW - 4.)
                    .corner_radius(4.)
                    .background(self.ink(if selected { 24 } else { 0 }))
                    .border_thickness(Thickness::new(3., 0., 0., 0.))
                    .border_brush(if selected {
                        Brush::from(ThemeBrush::Accent)
                    } else {
                        self.ink(0).into()
                    })
                    .content(if self.queue.analyzing {
                        self.analysis_cells(Some(index))
                    } else {
                        self.export_cells(item, &name)
                    }),
            )
            .on_click(ctx.callback(move |()| {
                // Read the modifiers on the event thread before queueing the selection.
                let (ctrl, shift) = unsafe {
                    (
                        GetKeyState(i32::from(VK_CONTROL.0)) < 0,
                        GetKeyState(i32::from(VK_SHIFT.0)) < 0,
                    )
                };
                Message::Select(index, ctrl, shift)
            }))
            .tooltip(format!("{}\n{}", item.source.display(), item.detail))
    }

    fn list(&self, ctx: &ViewContext<Self>) -> View {
        let count = self.queue.items.len();
        if count == 0 {
            return StackPanel::new()
                .grid_row(1)
                .automation_id("QueueEmptyState")
                .horizontal_alignment(HorizontalAlignment::Center)
                .vertical_alignment(VerticalAlignment::Center)
                .spacing(12.)
                .is_hit_test_visible(false)
                .children((
                    FontIcon::new()
                        .glyph("\u{eb9f}")
                        .font_size(40.)
                        .opacity(0.5),
                    strong(tr!(BatchExportEmptyTitle_Text))
                        .horizontal_alignment(HorizontalAlignment::Center),
                    caption(tr!(BatchExportEmptySubtitle_Text)),
                ))
                .into();
        }
        // A fixed-height viewport plus overscan keeps large folders cheap to
        // reconcile even while two encoders are reporting changes.
        let first = ((self.metrics.vertical_offset / ROW) as usize)
            .saturating_sub(4)
            .min(count);
        let last = (((self.metrics.vertical_offset + self.metrics.viewport_height.max(540.)) / ROW)
            as usize
            + 5)
        .min(count);
        let mut rows = Vec::with_capacity(last - first + 2);
        rows.push(keyed("before", Border::new().height(first as f64 * ROW)));
        for i in first..last {
            rows.push(keyed(i, self.row(i, ctx)));
        }
        rows.push(keyed(
            "after",
            Border::new().height((count - last) as f64 * ROW),
        ));
        let list = ScrollView::new()
            .element_ref(&self.scroll)
            .automation_id("QueueList")
            .automation_name(tr!(BatchExportQueueList))
            .content_orientation(ScrollingContentOrientation::Vertical)
            .vertical_scroll_bar_visibility(ScrollingScrollBarVisibility::Auto)
            .horizontal_scroll_bar_visibility(ScrollingScrollBarVisibility::Hidden)
            .content(StackPanel::new().keyed_children(rows));
        let sender = ctx.sender();
        Border::new()
            .grid_row(1)
            .on_preview_key_down(RoutedCallback::new(move |key: KeyEventInfo| {
                match (key.key, key.modifiers) {
                    (VirtualKey(0x2e), InputModifiers::NONE) if !key.status.was_down => {
                        sender.send(Message::Remove)
                    }
                    (VirtualKey(0x41), InputModifiers::CONTROL) => sender.send(Message::SelectAll),
                    (VirtualKey::UP, InputModifiers::NONE) => sender.send(Message::Step(-1, false)),
                    (VirtualKey::UP, InputModifiers::SHIFT) => sender.send(Message::Step(-1, true)),
                    (VirtualKey::DOWN, InputModifiers::NONE) => {
                        sender.send(Message::Step(1, false))
                    }
                    (VirtualKey::DOWN, InputModifiers::SHIFT) => {
                        sender.send(Message::Step(1, true))
                    }
                    _ => false,
                }
            }))
            .content(list)
            .into()
    }

    fn settings(&self, ctx: &ViewContext<Self>) -> Border {
        let path = self
            .directory
            .as_deref()
            .map(|p| p.to_string_lossy())
            .unwrap_or(tr!(BatchExportSelectFolder_Text).into());
        let folder_text = self
            .directory
            .as_deref()
            .and_then(|p| p.file_name())
            .map(|leaf| leaf.to_string_lossy());
        let note = match FORMATS[self.format].1 {
            Some(ExportFormat::Gain(..)) => tr!(BatchGainHint),
            Some(ExportFormat::Pq(Codec::Avif | Codec::Heic)) => tr!(BatchPq10),
            Some(ExportFormat::Pq(_)) => tr!(BatchFormatNotePq),
            Some(ExportFormat::Hlg(..)) => tr!(BatchHlg),
            Some(ExportFormat::Jxr | ExportFormat::Exr | ExportFormat::FloatTiff) => {
                tr!(BatchFormatNoteFloat)
            }
            Some(_) => tr!(BatchFormatNoteSdr),
            None => tr!(BatchFormatNoteOriginal),
        };
        let selector = ComboBox::new()
            .automation_id("FormatSelector")
            .automation_name(format!(
                "{} · {}",
                tr!(BatchExportFormat_Header),
                FORMATS[self.format].0
            ))
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .is_enabled(!self.busy())
            .items_source(FORMATS.iter().map(|item| item.0))
            .selected_index(self.format)
            .on_selection_changed(ctx.callback(Message::Format));
        let folder = Button::new()
            .automation_id("FolderButton")
            .automation_name(tr!(OutputFolder))
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .horizontal_content_alignment(HorizontalAlignment::Stretch)
            .padding(12.)
            .is_enabled(!self.busy())
            .content(
                Grid::new()
                    .columns([GridLength::Auto, GridLength::STAR])
                    .children((
                        FontIcon::new().glyph("\u{e8b7}").font_size(16.),
                        TextBlock::new()
                            .grid_column(1)
                            .automation_id("FolderText")
                            .text(folder_text.as_deref().unwrap_or(&path))
                            .margin(Thickness::new(8., 0., 0., 0.))
                            .text_trimming(TextTrimming::CharacterEllipsis),
                    )),
            )
            .on_click(ctx.callback(|()| Message::Folder))
            .tooltip(&*path);
        let panel: Vec<View> = vec![
            heading(tr!(BatchExportSettings_Text)).into(),
            StackPanel::new()
                .spacing(8.)
                .children((
                    TextBlock::new().text(tr!(BatchExportFormat_Header)),
                    selector,
                ))
                .into(),
            caption(note).automation_id("FormatNoteText").into(),
            StackPanel::new()
                .spacing(8.)
                .children((strong(tr!(BatchExportSaveTo_Text)), folder))
                .into(),
            StackPanel::new()
                .spacing(8.)
                .children((
                    strong(tr!(BatchExportNaming_Text)),
                    TextBlock::new()
                        .text(tr!(BatchExportPatternExample_Text))
                        .font_family("Consolas")
                        .opacity(0.72),
                    caption(tr!(BatchExportNamingTip_Text)),
                ))
                .into(),
            Button::new()
                .style(ButtonStyle::Subtle)
                .padding(0.)
                .content(
                    TextBlock::new()
                        .text(tr!(BatchExportHelpButton_Content))
                        .foreground(ThemeBrush::AccentText),
                )
                .automation_id("BatchExportHelpButton")
                .automation_name(tr!(BatchExportHelpButton_Content))
                .horizontal_alignment(HorizontalAlignment::Left)
                .flyout_with(Flyout::rich(
                    TextBlock::new()
                        .text(tr!(BatchHelp))
                        .text_wrapping(TextWrapping::Wrap)
                        .max_width(280.),
                )),
        ];
        Border::new()
            .width(300.)
            .grid_column(1)
            .padding(24.)
            .background(self.ink(8))
            .border_thickness(Thickness::new(1., 0., 0., 0.))
            .border_brush(self.ink(28))
            .content(
                ScrollViewer::new()
                    .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
                    .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
                    .content(StackPanel::new().spacing(24.).children(panel)),
            )
    }

    fn footer(&self, ctx: &ViewContext<Self>) -> Border {
        let total = self.queue.items.len();
        let counts = &self.queue.counts;
        let analyze = self.queue.analyzing;
        let summary = if self.scan.is_some() {
            format!(
                "{} · {}",
                tr!(Adding),
                self.scan_totals.summary(self.scan_added)
            )
        } else if self.saving {
            tr!(AnalysisReportWorking).into()
        } else if let Some(error) = &self.notice {
            error.clone()
        } else if total == 0 {
            tr!(BatchExportReady).into()
        } else {
            let mut progress = if analyze {
                tr!(BatchAnalyzed, counts.completed, total)
            } else {
                tr!(BatchExportProgressFormat, counts.completed, total)
            };
            if counts.failed > 0 {
                progress += &tr!(BatchExportFailedSuffix, counts.failed);
            }
            if counts.canceled > 0 {
                progress += &tr!(BatchExportCanceledSuffix, counts.canceled);
            }
            progress
        };
        let mut buttons = Vec::<View>::new();
        let mut rows = Vec::<View>::new();
        if self.scan_totals.skipped(self.scan_added) > 0 && self.run.is_none() {
            let reasons = self.scan_totals.reasons(self.scan_added);
            rows.push(
                caption(&reasons)
                    .automation_id("BatchScanSkipped")
                    .tooltip(format!(
                        "{}\n{}",
                        self.scan_totals.summary(self.scan_added),
                        tr!(BatchOnlineWarning)
                    )),
            );
        }
        if self.busy() {
            let canceling = self
                .run
                .as_ref()
                .is_some_and(|run| run.cancel.load(Ordering::Acquire));
            buttons.push(
                Button::new()
                    .automation_id("CancelButton")
                    .is_enabled(!canceling)
                    .content(if canceling {
                        tr!(Canceling)
                    } else {
                        tr!(CropCancel)
                    })
                    .on_click(ctx.callback(|()| Message::Cancel))
                    .into(),
            );
            rows.push(
                ProgressBar::new()
                    .automation_id("QueueProgress")
                    .automation_name(if self.scan.is_some() {
                        tr!(Adding)
                    } else if analyze {
                        tr!(BatchAnalysis)
                    } else {
                        tr!(ExportProgress)
                    })
                    .is_indeterminate(self.scan.is_some() || self.saving)
                    .minimum(0.)
                    .maximum(total.max(1) as f64)
                    .value(counts.finished() as f64)
                    .into(),
            );
        } else {
            rows.push(Border::new().height(0.).into());
            if analyze {
                for (id, label, kind) in [
                    ("SaveBatchCsv", "CSV", report::Kind::Csv),
                    ("SaveBatchHtml", "HTML", report::Kind::Html),
                ] {
                    let name = tr!(BatchSaveAs, label);
                    buttons.push(
                        Button::new()
                            .automation_id(id)
                            .automation_name(&name)
                            .content(
                                StackPanel::new()
                                    .orientation(Orientation::Horizontal)
                                    .spacing(6.)
                                    .children((
                                        FontIcon::new().glyph("\u{e74e}").font_size(12.),
                                        TextBlock::new().text(label),
                                    )),
                            )
                            .is_enabled(counts.completed > 0)
                            .on_click(ctx.callback(move |()| Message::Save(kind)))
                            .tooltip(name),
                    );
                }
            }
            if counts.retryable() {
                buttons.push(
                    Button::new()
                        .automation_id("RetryButton")
                        .content(tr!(BatchExportRetry_Content))
                        .is_enabled(analyze || self.directory.is_some())
                        .on_click(ctx.callback(|()| Message::Retry))
                        .into(),
                );
            }
            let repeat = analyze && total > 0 && !counts.retryable() && counts.pending == 0;
            buttons.push(
                Button::new()
                    .style(ButtonStyle::Accent)
                    .automation_id("StartButton")
                    .min_width(112.)
                    .content(if repeat {
                        tr!(BatchReanalyze)
                    } else if analyze {
                        tr!(BatchAnalyze)
                    } else {
                        tr!(BatchExportStart_Content)
                    })
                    .on_click(ctx.callback(|()| Message::Start))
                    .is_enabled(
                        (analyze || self.directory.is_some()) && (counts.pending > 0 || repeat),
                    )
                    .into(),
            );
        }
        rows.push(
            Grid::new()
                .columns([GridLength::STAR, GridLength::Auto])
                .children((
                    TextBlock::new()
                        .automation_id("SummaryText")
                        .opacity(0.76)
                        .text(&summary)
                        .vertical_alignment(VerticalAlignment::Center)
                        .text_trimming(TextTrimming::CharacterEllipsis)
                        .tooltip(&summary),
                    StackPanel::new()
                        .orientation(Orientation::Horizontal)
                        .grid_column(1)
                        .spacing(8.)
                        .children(buttons),
                ))
                .into(),
        );
        Border::new()
            .grid_row(3)
            .padding(Thickness::xy(24., 16.))
            .border_thickness(Thickness::new(0., 1., 0., 0.))
            .border_brush(self.ink(28))
            .content(StackPanel::new().spacing(12.).children(rows))
    }

    pub(super) fn window(&self, ctx: &mut ViewContext<Self>) -> View {
        ctx.window_visuals(self.visuals.clone().theme(self.theme));
        ctx.on_color_scheme(ctx.callback(Message::Scheme));
        ctx.window_title(tr!(BatchWorkspace));
        let mut head = vec![View::from(self.queue_header(ctx))];
        if self.queue.analyzing {
            head.push(caption(tr!(BatchPercentile)).into());
            head.push(
                self.analysis_cells(None)
                    .automation_id("BatchAnalysisHeaders")
                    .into(),
            );
        }
        let list = Grid::new()
            .margin(Thickness::new(24., 12., 24., 12.))
            .rows([GridLength::Auto, GridLength::STAR])
            .children((
                StackPanel::new()
                    .spacing(8.)
                    .children(head)
                    .margin(Thickness::new(0., 0., 0., 12.)),
                self.list(ctx),
            ));
        let mut columns = vec![View::from(list)];
        if !self.queue.analyzing {
            columns.push(self.settings(ctx).into());
        }
        let content = Grid::new()
            .grid_row(2)
            .columns([GridLength::STAR, GridLength::Auto])
            .children(columns);
        let mut body = Border::new().background(self.ink(0));
        if !self.busy() {
            body = body
                .drop_policy(DragDropPolicy::new().storage_items(
                    DragDropAction::new(DragDropOperation::Copy).caption(tr!(DropToAdd)),
                ))
                .on_drop(ctx.callback(|data| {
                    Message::Drop(match data {
                        DroppedData::StorageItems(items) => {
                            items.into_iter().map(|i| PathBuf::from(i.path)).collect()
                        }
                        _ => Vec::new(),
                    })
                }));
        }
        body.content(
            Grid::new()
                .rows([
                    GridLength::Auto,
                    GridLength::Auto,
                    GridLength::STAR,
                    GridLength::Auto,
                ])
                .children((
                    TitleBar::new()
                        .title(tr!(BatchWorkspace))
                        .automation_id("BatchTitleBar"),
                    self.toolbar(ctx),
                    content,
                    self.footer(ctx),
                )),
        )
        .into()
    }
}
