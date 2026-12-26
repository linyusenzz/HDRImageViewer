//! A pins the current source. B follows normal file selection and remains the
//! subject of the inspector, file commands and export. Locking is per-window.
use super::*;
use crate::renderer::CompareView;
use std::time::Duration;
mod controls;
mod probe;
pub(super) use controls::{PEEK_KEY, Update, peek_key};

pub(super) struct Comparison {
    reference: Key,
    tools: controls::PairTools,
    exif_open: bool,
    exif: Option<String>,
    job: Option<ComponentTask>,
}

impl Drop for Comparison {
    fn drop(&mut self) {
        if let Some(job) = self.job.take() {
            job.cancel();
        }
    }
}

fn compare_step(album: &files::Album, path: &std::path::Path) -> Option<i32> {
    if !album
        .target(0)
        .is_some_and(|p| files::index::same_path(p, path))
    {
        return None;
    }
    match album.available() {
        [_, true] => Some(1),
        [true, false] => Some(-1),
        _ => None,
    }
}

fn metadata(key: &Key) -> String {
    // A can outlive an edit or deletion in another program. In that case
    // don't associate the replacement's EXIF with the original pixels.
    let valid = || Key::read(key.path.clone()).ok().as_ref() == Some(key);
    if !valid() {
        return tr!(FileChanged).into();
    }
    let text = files::exif(&key.path).ok().filter(|s| !s.is_empty());
    if !valid() {
        return tr!(FileChanged).into();
    }
    text.unwrap_or_else(|| tr!(ExifNoMetadata).into())
}

// The inspector's EXIF summary omits missing fields. Match its localized
// labels instead of line numbers so an absent lens never shifts exposure
// against a timestamp. Keep loading/error messages and unknown formats intact.
fn exif_rows<'a>(a: &'a str, b: &'a str) -> Vec<[&'a str; 2]> {
    let mut rows = Vec::new();
    for label in [
        tr!(ExifCamera),
        tr!(ExifLens),
        tr!(ExifDateTaken),
        tr!(ExifExposure),
        tr!(ExifDimensions),
        tr!(ExifOrientation),
        tr!(ExifFileSize),
        tr!(ExifDateModified),
    ] {
        let field = |s: &'a str| {
            s.lines()
                .find(|line| line.split_once(": ").is_some_and(|(name, _)| name == label))
                .unwrap_or("—")
        };
        let row = [field(a), field(b)];
        if row != ["—"; 2] {
            rows.push(row);
        }
    }
    if [a, b]
        .iter()
        .enumerate()
        .any(|(i, text)| rows.iter().filter(|row| row[i] != "—").count() != text.lines().count())
    {
        return vec![[a, b]];
    }
    rows
}

impl Viewer {
    pub(super) fn can_pan(&self) -> bool {
        let zoom = self.zoom();
        zoom > 1.
            || self
                .renderer
                .as_ref()
                .is_some_and(|r| r.reference_can_pan(zoom))
    }

    pub(super) fn drag_delta(&self, dx: f64, dy: f64, on_left: bool) -> (f32, f32) {
        let side = self.pair_view() == Some(CompareView::Side);
        let x = if side { 2. } else { 1. };
        let delta = (
            (x * dx / self.viewport.0) as f32,
            (dy / self.viewport.1) as f32,
        );
        if side
            && on_left
            && let Some(r) = &self.renderer
            && let Some(scales) = r.scales()
        {
            return r.reference_delta(delta, self.magnification.scale(scales), false);
        }
        delta
    }

    // Use the pane where the gesture began, even when a finger crosses the
    // divider. Map via source fractions when A and B have different sizes.
    pub(super) fn pair_zoom(
        &mut self,
        next: Zoom,
        from: (f64, f64),
        to: (f64, f64),
        left: bool,
    ) -> Result<(), String> {
        if self.peeking() {
            return Ok(());
        }
        self.locked_anchor = None;
        let side = self.pair_view() == Some(CompareView::Side);
        let Some(r) = &mut self.renderer else {
            return Ok(());
        };
        let Some(scales) = r.scales() else {
            return Ok(());
        };
        let before = self.magnification.scale(scales);
        let after = next.scale(scales);
        let width = if side {
            self.viewport.0 / 2.
        } else {
            self.viewport.0
        };
        let point = |p: (f64, f64), scale: f32, manual: bool| {
            let offset = if !side || left { 0.5 } else { 1.5 };
            let xy = (
                (p.0 / width - offset) as f32,
                (p.1 / self.viewport.1 - 0.5) as f32,
            );
            if side && left {
                r.reference_delta(xy, scale, manual)
            } else {
                xy
            }
        };
        let a = point(from, before, false);
        let b = point(
            to,
            after,
            matches!(next, Zoom::Pixels(_) | Zoom::Relative(_)),
        );
        let ratio = after / before;
        r.scale_pan(ratio);
        r.pan_by(b.0 - a.0 * ratio, b.1 - a.1 * ratio);
        self.magnification = next;
        self.draw()
    }

    pub(super) fn comparing(&self) -> bool {
        self.comparison.is_some()
    }

    pub(super) fn is_reference_key(&self, key: &Key) -> bool {
        self.comparison
            .as_ref()
            .is_some_and(|p| &p.reference == key)
    }

    pub(super) fn view_locked(&self) -> bool {
        self.lock_view
    }

    pub(super) fn toggle_view_lock(&mut self, ctx: &ComponentContext<Self>) {
        if self.current.is_none() || self.crop.is_some() || self.comparing() {
            return;
        }
        self.locked_anchor = None;
        self.lock_view = !self.lock_view;
        self.file_actions.notify(
            ctx,
            if self.lock_view {
                tr!(ViewLocked)
            } else {
                tr!(ViewUnlocked)
            },
        );
        _ = self.canvas.request_focus();
    }

    fn view_anchor(&mut self) -> Option<(f32, f32)> {
        self.finish_zoom();
        let r = self.renderer.as_ref()?;
        Some(r.view_anchor(self.magnification.scale(r.scales()?)))
    }

    pub(super) fn switch_anchor(&mut self) -> Option<(f32, f32)> {
        if self.current.is_none() || self.crop.is_some() || !(self.lock_view || self.comparing()) {
            self.locked_anchor = None;
            return None;
        }
        // Retain the intended centre even when a small intermediate image
        // clamps both axes to zero. A new zoom or pan takes ownership again.
        if self.locked_anchor.is_none() {
            self.locked_anchor = self.view_anchor();
        }
        self.locked_anchor
    }

    pub(super) fn restore_view_anchor(&mut self, anchor: (f32, f32)) {
        if let Some(r) = &mut self.renderer
            && let Some(scales) = r.scales()
        {
            r.restore_anchor(anchor, self.magnification.scale(scales));
        }
    }

    pub(super) fn toggle_comparison(&mut self, ctx: &ComponentContext<Self>) -> Result<(), String> {
        if self.comparing() {
            return self.exit_comparison();
        }
        if self.loading
            || self.crop.is_some()
            || self.file_actions.busy()
            || self.file_actions.modal()
        {
            return Ok(());
        }
        let Some(reference) = self.current.clone() else {
            return Ok(());
        };
        self.stop_live()?;
        self.error = None;
        self.tab = 0;
        if self.tools.heatmap || self.tools.split.is_some() {
            self.update_analysis(ctx, analysis::Update::ResetAssist)?;
        }
        let Some(anchor) = self.view_anchor() else {
            return Ok(());
        };
        let step = compare_step(&self.strip.album, &reference.path);
        let renderer = self.renderer.as_mut().unwrap();
        if renderer.has_fit_frame() {
            return Err(tr!(FileChanged).into());
        }
        renderer.compare_photos(true);
        self.comparison = Some(Comparison {
            reference,
            tools: Default::default(),
            exif_open: false,
            exif: self.exif.clone(),
            job: None,
        });
        self.restore_view_anchor(anchor);
        self.draw()?;
        _ = self.canvas.request_focus();
        self.file_actions.notify(ctx, tr!(CompareHint));
        if let Some(step) = step {
            return self.handle(Message::Action(Action::Step(step)), ctx);
        }
        Ok(())
    }

    pub(super) fn exit_comparison(&mut self) -> Result<(), String> {
        let anchor = self.view_anchor();
        self.moves.pair_divider.take();
        self.comparison = None;
        if !self.lock_view {
            self.locked_anchor = None;
        }
        if let Some(renderer) = &mut self.renderer {
            renderer.compare_photos(false);
        }
        if let Some(anchor) = anchor {
            self.restore_view_anchor(anchor);
        }
        if self.file_actions.notice.as_deref() == Some(tr!(CompareHint)) {
            self.file_actions.notice = None;
        }
        _ = self.canvas.request_focus();
        self.draw()
    }

    pub(super) fn comparison_exif_open(&self) -> bool {
        self.comparison.as_ref().is_some_and(|pair| pair.exif_open)
    }

    pub(super) fn set_comparison_exif(&mut self, ctx: &ComponentContext<Self>, enabled: bool) {
        let Some(pair) = &mut self.comparison else {
            return;
        };
        pair.exif_open = enabled;
        if enabled && pair.exif.is_none() && pair.job.is_none() {
            let key = pair.reference.clone();
            pair.job = Some(ctx.spawn_background(move |_| {
                let text = metadata(&key);
                Message::ReferenceExif(key, text)
            }));
        }
    }

    pub(super) fn reference_exif(&mut self, key: Key, text: String) {
        if let Some(pair) = &mut self.comparison
            && pair.reference == key
        {
            pair.job = None;
            pair.exif = Some(text);
        }
    }

    pub(super) fn comparison_panel_height(&self) -> f64 {
        (self.viewport.1 * 0.45).clamp(48., 240.)
    }

    fn paired_metadata(&self, reference: Option<&str>) -> ScrollViewer {
        let rows = exif_rows(
            reference.unwrap_or(tr!(ReadingExif)),
            self.exif.as_deref().unwrap_or(tr!(ReadingExif)),
        )
        .into_iter()
        .enumerate()
        .map(|(i, [a, b])| {
            let field = |id, text: &str| {
                let caption = inspector::caption(text).opacity(1.);
                self.selectable_text(if i == 0 {
                    caption.automation_id(id)
                } else {
                    caption
                })
            };
            View::from(
                Grid::new()
                    .columns([GridLength::STAR; 2])
                    .column_spacing(20.)
                    .children((
                        field("ReferenceExif", a),
                        field("CurrentExif", b).grid_column(1),
                    )),
            )
        })
        .collect::<Vec<_>>();
        ScrollViewer::new()
            .automation_id("CompareExifPanel")
            .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
            .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
            .max_height(self.comparison_panel_height())
            .content(StackPanel::new().margin(8.).spacing(4.).children(rows))
    }

    pub(super) fn comparison_overlay(&self, ctx: &ViewContext<Self>) -> Option<Grid> {
        let pair = self.comparison.as_ref()?;
        let mode = self.pair_view()?;
        if mode == CompareView::Reference {
            return Some(
                Grid::new()
                    .is_hit_test_visible(false)
                    .children((Border::new()
                        .automation_id("PairReference")
                        .vertical_alignment(VerticalAlignment::Top)
                        .horizontal_alignment(HorizontalAlignment::Center)
                        .margin(8.)
                        .padding(Thickness::xy(12., 6.))
                        .corner_radius(6.)
                        .background(self.panel_color())
                        .content(TextBlock::new().text(tr!(PairReference))),)),
            );
        }
        let current = self.current.as_ref()?;
        let name = |label: &str, id, key: &Key| {
            let name = key.path.file_name().unwrap_or_default().to_string_lossy();
            TextBlock::new()
                .text(format!("{label}  ·  {name}"))
                .automation_id(id)
                .font_weight(FontWeight::SEMI_BOLD)
                .font_size(13.)
                .max_lines(1)
                .text_trimming(TextTrimming::CharacterEllipsis)
                .vertical_alignment(VerticalAlignment::Center)
                .margin(Thickness::xy(8., 0.))
                .tooltip(key.path.to_string_lossy())
        };
        let buttons = StackPanel::new()
            .orientation(Orientation::Horizontal)
            .horizontal_alignment(HorizontalAlignment::Center)
            .spacing(4.)
            .children((
                self.pair_buttons(ctx, pair, mode),
                chrome::icon("\u{e8e5}", tr!(ToolbarOpenImage), "CompareOpenButton")
                    .on_click(ctx.callback(|()| Message::Action(Action::Open)))
                    .tooltip(tr!(CompareHint)),
                ToggleButton::new()
                    .automation_id("CompareExifToggle")
                    .automation_name(tr!(CompareExif))
                    .height(32.)
                    .min_width(52.)
                    .content("EXIF")
                    .is_checked(pair.exif_open)
                    .on_is_checked_changed(
                        ctx.callback(|v: Option<bool>| Message::CompareExif(v.unwrap_or(false))),
                    )
                    .tooltip(tr!(CompareExif)),
                chrome::icon("\u{e711}", tr!(ExitComparePhotos), "ExitCompareButton")
                    .on_click(ctx.callback(|()| Message::Action(Action::ComparePhotos)))
                    .tooltip(tr!(ExitComparePhotos)),
            ));
        let header = Grid::new()
            .columns([GridLength::STAR; 2])
            .column_spacing(20.)
            .children((
                name("A", "ReferencePhotoName", &pair.reference),
                Border::new()
                    .grid_column(1)
                    .content(name("B", "CurrentPhotoName", current)),
            ));
        let mut rows = vec![View::from(header)];
        if self.viewport.0 >= 650. {
            rows.push(
                Grid::new()
                    .columns([GridLength::STAR, GridLength::Auto, GridLength::STAR])
                    .children((
                        inspector::caption(tr!(PairPeek))
                            .margin(Thickness::xy(8., 0.))
                            .vertical_alignment(VerticalAlignment::Center),
                        buttons.grid_column(1),
                    ))
                    .into(),
            );
        } else {
            rows.push(buttons.tooltip(tr!(PairPeek)));
        }
        if pair.exif_open {
            rows.push(self.paired_metadata(pair.exif.as_deref()).into());
        }
        let mut info = Vec::<View>::new();
        if mode == CompareView::Difference {
            info.push(
                inspector::caption(tr!(PairLegend))
                    .opacity(1.)
                    .text_alignment(TextAlignment::Center)
                    .into(),
            );
        }
        if let Some(probe) = &pair.tools.probe {
            info.push(
                inspector::caption(probe.text.as_deref().unwrap_or(tr!(PairHover)))
                    .automation_id("PairReadout")
                    .opacity(1.)
                    .text_alignment(TextAlignment::Center)
                    .into(),
            );
        }
        let status = if info.is_empty() {
            View::from(Grid::new().is_hit_test_visible(false))
        } else {
            Border::new()
                .is_hit_test_visible(false)
                .vertical_alignment(VerticalAlignment::Bottom)
                .horizontal_alignment(HorizontalAlignment::Center)
                .background(self.panel_color())
                .corner_radius(6.)
                .margin(8.)
                .padding(Thickness::xy(12., 6.))
                .content(StackPanel::new().spacing(3.).children(info))
                .into()
        };
        Some(
            Grid::new().children((
                self.pair_separator(ctx, pair, mode),
                Border::new()
                    .automation_id("PhotoComparison")
                    .vertical_alignment(VerticalAlignment::Top)
                    .margin(8.)
                    .padding(4.)
                    .corner_radius(8.)
                    .background(self.panel_color())
                    .border_brush(ThemeBrush::CardStroke)
                    .border_thickness(1.)
                    .content(StackPanel::new().spacing(4.).children(rows)),
                status,
            )),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_on_reference_preserves_the_pointer_and_locked_switch_preserves_the_centre() {
        use crate::decode::{Image, Pixels};
        let image = |width: u32| Image {
            width,
            height: width,
            has_alpha: false,
            pixels: Pixels::Rgba8(vec![255; (width * width * 4) as usize]),
        };
        let key = Key::read(std::env::current_exe().unwrap()).unwrap();
        let mut r = Renderer::new(240, 120).unwrap();
        r.load(&image(240)).unwrap();
        r.compare_photos(true);
        r.load(&image(480)).unwrap();
        let mut viewer = Viewer {
            current: Some(key.clone()),
            viewport: (240., 120.),
            renderer: Some(r),
            comparison: Some(Comparison {
                reference: key,
                tools: Default::default(),
                exif_open: false,
                exif: None,
                job: None,
            }),
            ..Viewer::default()
        };
        let point = (90., 45.);
        viewer
            .pair_zoom(Zoom::Pixels(1.), point, point, true)
            .unwrap();
        assert_eq!(viewer.switch_anchor(), Some((-0.125, 0.0625)));
        assert_eq!(viewer.drag_delta(12., 6., true), (0.2, 0.1));
        assert_eq!(viewer.drag_delta(12., 6., false), (0.1, 0.05));
        viewer.exit_comparison().unwrap();
        assert_eq!(viewer.switch_anchor(), None);
        viewer.lock_view = true;
        let anchor = viewer.switch_anchor().unwrap();
        viewer.renderer.as_mut().unwrap().load(&image(60)).unwrap();
        viewer.restore_view_anchor(anchor);
        viewer.draw().unwrap();
        assert_eq!(viewer.renderer.as_ref().unwrap().pan(), (0., 0.));
        let anchor = viewer.switch_anchor().unwrap();
        assert_eq!(anchor, (-0.125, 0.0625));
        viewer.renderer.as_mut().unwrap().load(&image(720)).unwrap();
        viewer.restore_view_anchor(anchor);
        viewer.draw().unwrap();
        assert_eq!(viewer.view_anchor(), Some(anchor));
        assert_eq!(viewer.magnification, Zoom::Pixels(1.));
        assert_eq!(viewer.switch_anchor(), Some((-0.125, 0.0625)));
        viewer.set_zoom_target(false, Zoom::Fit, (0., 0.)).unwrap();
        assert_eq!(viewer.switch_anchor(), Some((0., 0.)));
    }

    #[test]
    fn pinned_reference_is_skipped_by_prefetch_but_a_new_file_revision_is_allowed() {
        let key = Key::read(std::env::current_exe().unwrap()).unwrap();
        let mut replacement = key.clone();
        replacement.length += 1;
        let mut viewer = Viewer {
            comparison: Some(Comparison {
                reference: key.clone(),
                tools: Default::default(),
                exif_open: false,
                exif: None,
                job: None,
            }),
            queue: vec![replacement.clone(), key],
            ..Viewer::default()
        };
        viewer.controls.prefs.loading.preload = true;
        assert!(viewer.next_prefetch_key().as_ref() == Some(&replacement));
        assert!(viewer.next_prefetch_key().is_none());
    }

    #[test]
    fn compare_exif_lines_align_even_if_one_photo_has_no_lens_tag() {
        let camera = format!("{}: S", tr!(ExifCamera));
        let lens = format!("{}: 80 mm", tr!(ExifLens));
        let exposure = format!("{}: 1/100 s", tr!(ExifExposure));
        let a = format!("{camera}\n{lens}\n{exposure}");
        let b = format!("{camera}\n{exposure}");
        let rows = exif_rows(&a, &b);
        assert_eq!(rows[1], [lens.as_str(), "—"]);
        assert_eq!(rows[2], [exposure.as_str(); 2]);
        assert_eq!(exif_rows(&a, "…"), vec![[a.as_str(), "…"]]);
    }

    #[test]
    fn compare_prefers_next_then_previous_and_does_not_use_stale_album() {
        let mut album = files::Album::default();
        let a = PathBuf::from("a.jpg");
        let b = PathBuf::from("b.jpg");
        assert_eq!(compare_step(&album, &a), None);
        album.paths = Arc::from([a.clone()]);
        assert_eq!(compare_step(&album, &a), None);
        album.paths = Arc::from([a.clone(), b.clone()]);
        assert_eq!(compare_step(&album, &a), Some(1));
        assert_eq!(compare_step(&album, &b), None);
        album.index = 1;
        assert_eq!(compare_step(&album, &b), Some(-1));
    }
}
