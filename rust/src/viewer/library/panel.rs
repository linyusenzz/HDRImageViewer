use super::*;
impl Viewer {
    pub(in crate::viewer) fn organizer(&self, ctx: &ViewContext<Self>) -> View {
        let lib = &self.library;
        let mark = self
            .current
            .as_ref()
            .map(|k| lib.mark(&k.path))
            .unwrap_or_default();
        let enabled = !self.loading && lib.job.is_none() && self.current.is_some() && lib.ready;
        let title = Grid::new()
            .columns([GridLength::STAR, GridLength::Auto])
            .children((
                TextBlock::new()
                    .text(tr!(LibraryTitle))
                    .font_size(18.)
                    .font_weight(FontWeight::SEMI_BOLD)
                    .vertical_alignment(VerticalAlignment::Center),
                chrome::icon("\u{e711}", tr!(LibClose), "LibraryClose")
                    .grid_column(1)
                    .on_click(ctx.callback(|()| Message::Library(Update::Close))),
            ));
        let mut children = vec![
            View::from(title),
            Button::new()
                .automation_id("LibraryFolder")
                .content(tr!(LibOpen))
                .is_enabled(lib.job.is_none())
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .on_click(ctx.callback(|()| Message::Library(Update::Open)))
                .into(),
            inspector::caption(tr!(LibLast))
                .text_wrapping(TextWrapping::Wrap)
                .into(),
        ];
        if self.current.is_some() {
            let stars = (0..=5u8)
                .map(|n| {
                    Button::new()
                        .grid_column(i32::from(n))
                        .padding(0.)
                        .height(34.)
                        .min_width(0.)
                        .horizontal_alignment(HorizontalAlignment::Stretch)
                        .style(if n > 0 && n <= mark.rating() {
                            ButtonStyle::Accent
                        } else {
                            ButtonStyle::Default
                        })
                        .content(if n == 0 {
                            "×"
                        } else if n <= mark.rating() {
                            "★"
                        } else {
                            "☆"
                        })
                        .automation_id(format!("PhotoRating{n}"))
                        .automation_name(format!("{} · {n}", tr!(LibStars)))
                        .is_enabled(enabled)
                        .on_click(ctx.callback(move |()| Message::Library(Update::Rating(n))))
                        .into()
                })
                .collect::<Vec<View>>();
            let flag = |id: &'static str, label: &'static str, checked: bool, fav: bool| {
                Button::new()
                    .grid_column(if fav { 0 } else { 1 })
                    .automation_id(id)
                    .automation_name(format!("{label} {}", if checked { "✓" } else { "" }))
                    .style(if checked {
                        ButtonStyle::Accent
                    } else {
                        ButtonStyle::Default
                    })
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .is_enabled(enabled)
                    .content(
                        TextBlock::new()
                            .text(label)
                            .text_wrapping(TextWrapping::Wrap),
                    )
                    .on_click(ctx.callback(move |()| {
                        Message::Library(if fav {
                            Update::Favorite
                        } else {
                            Update::Reject
                        })
                    }))
            };
            let combo = |id: &'static str,
                         title: &'static str,
                         values: Vec<String>,
                         index: usize,
                         change: fn(Option<usize>) -> Update| {
                self.shortcut_scope(
                    FocusKind::Adjust,
                    ComboBox::new()
                        .header(title)
                        .automation_id(id)
                        .automation_name(title)
                        .horizontal_alignment(HorizontalAlignment::Stretch)
                        .items_source(values)
                        .selected_index(index)
                        .is_enabled(enabled)
                        .on_selection_changed(ctx.callback(move |v| Message::Library(change(v)))),
                )
            };
            let mut filters = [
                tr!(LibAll),
                "HDR",
                "SDR",
                tr!(LibGain),
                tr!(LibFav),
                tr!(LibFlag),
            ]
            .map(str::to_owned)
            .to_vec();
            filters.extend((1..=5).map(|i| format!("≥ {i} ★")));
            children.extend([
                TextBlock::new()
                    .text(format!("{}    {}", tr!(LibStars), mark.badge()))
                    .automation_id("LibraryCurrentMark")
                    .font_weight(FontWeight::SEMI_BOLD)
                    .into(),
                Grid::new()
                    .columns([GridLength::STAR; 6])
                    .column_spacing(4.)
                    .children(stars)
                    .into(),
                Grid::new()
                    .columns([GridLength::STAR; 2])
                    .column_spacing(6.)
                    .children((
                        flag("PhotoFavorite", tr!(LibFav), mark.favorite(), true),
                        flag("PhotoReject", tr!(LibFlag), mark.rejected(), false),
                    ))
                    .into(),
                inspector::caption(tr!(LibNote))
                    .text_wrapping(TextWrapping::Wrap)
                    .into(),
                combo(
                    "LibrarySort",
                    tr!(LibSort),
                    [
                        tr!(LibDefault),
                        tr!(LibDate),
                        tr!(LibPixels),
                        tr!(LibSize),
                        tr!(LibStars),
                    ]
                    .map(str::to_owned)
                    .to_vec(),
                    lib.query.sort,
                    Update::Sort,
                )
                .into(),
                CheckBox::new()
                    .content(tr!(LibReverse))
                    .automation_id("LibraryReverse")
                    .is_enabled(enabled)
                    .is_checked(lib.query.reverse)
                    .on_is_checked_changed(ctx.callback(|v: Option<bool>| {
                        Message::Library(Update::Reverse(v.unwrap_or(false)))
                    }))
                    .into(),
                combo(
                    "LibraryFilter",
                    tr!(LibFilter),
                    filters,
                    lib.query.filter,
                    Update::Filter,
                )
                .into(),
                Grid::new()
                    .columns([GridLength::STAR; 2])
                    .column_spacing(8.)
                    .children((
                        Button::new()
                            .automation_id("LibraryReset")
                            .content(tr!(LibReset))
                            .horizontal_alignment(HorizontalAlignment::Stretch)
                            .is_enabled(enabled)
                            .on_click(ctx.callback(|()| Message::Library(Update::Reset))),
                        Button::new()
                            .grid_column(1)
                            .automation_id("LibraryApply")
                            .content(tr!(LibApply))
                            .horizontal_alignment(HorizontalAlignment::Stretch)
                            .is_enabled(enabled)
                            .style(ButtonStyle::Accent)
                            .on_click(ctx.callback(|()| Message::Library(Update::Apply))),
                    ))
                    .into(),
            ]);
        }
        if lib.job.is_some() {
            children.push(
                TextBlock::new()
                    .text(tr!(LibScan))
                    .text_wrapping(TextWrapping::Wrap)
                    .into(),
            );
            children.push(
                Button::new()
                    .automation_id("LibraryCancel")
                    .content(tr!(LibCancel))
                    .on_click(ctx.callback(|()| Message::Library(Update::Cancel)))
                    .into(),
            );
        } else if let Some(s) = &lib.status {
            children.push(
                TextBlock::new()
                    .automation_id("LibrarySummary")
                    .text(s.clone())
                    .text_wrapping(TextWrapping::Wrap)
                    .into(),
            );
        }
        let entered = lib.hover.clone();
        let exited = lib.hover.clone();
        Border::new()
            .automation_id("PhotoOrganizer")
            .on_pointer_entered(move |_: PointerEventInfo| entered.set(true))
            .on_pointer_exited(move |_: PointerEventInfo| exited.set(false))
            .vertical_alignment(VerticalAlignment::Top)
            .horizontal_alignment(HorizontalAlignment::Left)
            .width((self.viewport.0 - 24.).clamp(236., 320.))
            .max_height((self.viewport.1 - 24.).max(126.))
            .margin(12.)
            .corner_radius(10.)
            .background(self.panel_color())
            .border_thickness(1.)
            .border_brush(ThemeBrush::CardStroke)
            .content(
                ScrollViewer::new()
                    .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
                    .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
                    .content(StackPanel::new().margin(16.).spacing(9.).children(children)),
            )
            .into()
    }
}
