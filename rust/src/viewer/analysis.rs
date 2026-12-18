mod diagram;
use super::*;
use crate::i18n::count;
use crate::renderer::analysis::gamut::{self, Layers, PRIMARIES, THRESHOLDS};
use crate::renderer::analysis::{BANDS, Pending, Snapshot};
use inspector::caption;
use std::{
    cell::{Cell, OnceCell},
    rc::Rc,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Tools {
    pub heatmap: bool,
    pub split: Option<f32>,
    pub dirty: bool,
    active: bool,
    compare_requested: bool,
    comparing: bool,
    base: Option<Box<gamut::Distribution>>,
    pair: Option<Box<GamutPair>>,
    pending: Option<Pending>,
    snapshot: Option<Box<Snapshot>>,
    timer: Option<ComponentTimer>,
    job: Option<ComponentTask>,
    last: Option<Instant>,
    pointer: Rc<Cell<Option<(f64, f64)>>>,
    probe_timer: Option<ComponentTimer>,
    probe: Probe,
    empty_histogram: OnceCell<Arc<[u8]>>,
    empty_gamut: OnceCell<Arc<[u8]>>,
    layers: Layers,
    error: Option<String>,
    version: u64,
}
#[derive(Default)]
enum Probe {
    #[default]
    Idle,
    Outside,
    Pixel {
        text: String,
        point: Option<([f32; 2], f32)>,
    },
}
impl Probe {
    fn point(&self) -> Option<([f32; 2], f32)> {
        match self {
            Self::Pixel { point, .. } => *point,
            _ => None,
        }
    }
}

struct GamutPair {
    sdr: Box<gamut::Distribution>,
    hdr: Box<gamut::Distribution>,
    bitmap: Arc<[u8]>,
}

pub enum Update {
    ResetAssist,
    Overlay(bool),
    Density(u64, Box<gamut::Distribution>),
    Refresh,
    Layers(Layers),
    Capture(u64),
    Poll(u64),
    Done(u64, Option<Box<Snapshot>>),
    Probe,
    Heat(bool),
    Compare(bool),
    Position(f32),
}

impl Tools {
    fn set_layers(&mut self, layers: Layers) {
        if layers == self.layers {
            return;
        }
        if layers.light != self.layers.light {
            self.empty_histogram.take();
        }
        if layers.light != self.layers.light || layers.outlines != self.layers.outlines {
            self.empty_gamut.take();
        }
        if layers.filter != self.layers.filter {
            self.clear_probe();
        }
        if let Some(pair) = &mut self.pair {
            pair.bitmap = pair.sdr.plot(layers, Some(&pair.hdr));
        }
        if let Some(s) = &mut self.snapshot {
            s.set_layers(layers);
        }
        self.layers = layers;
    }
    pub(super) fn clear(&mut self) {
        self.version = self.version.wrapping_add(1);
        self.timer = None;
        if let Some(job) = self.job.take() {
            job.cancel();
        }
        self.pending = None;
        self.base = None;
        self.pair = None;
        self.snapshot = None;
        self.error = None;
        self.clear_probe();
    }
    fn clear_probe(&mut self) {
        self.pointer.take();
        self.last = None;
        self.probe_timer = None;
        self.probe = Probe::Idle;
    }
    pub fn sampler(
        &self,
        visible: bool,
        ctx: &ViewContext<Viewer>,
    ) -> Option<impl Fn(f64, f64) + use<>> {
        if !visible || self.snapshot.is_none() {
            return None;
        }
        let pointer = self.pointer.clone();
        let sender = ctx.sender();
        Some(move |x, y| {
            // Keep the last point even if the mouse stops between updates.
            if pointer.replace(Some((x, y))).is_none() {
                _ = sender.send(Message::Tools(Update::Probe));
            }
        })
    }
}

fn classification(c: gamut::Counts) -> String {
    let pct = 100. * f64::from(c.non_physical) / f64::from((c.non_physical + c.physical).max(1));
    let mut summary = tr!(
        GamutClassifiedCounts,
        count(c.physical),
        count(c.non_physical),
        format_args!("{pct:.2}%"),
        count(c.dark),
        count(c.invalid)
    );
    if c.outside > 0 {
        summary.push_str(&format!(
            "\n{}",
            tr!(GamutNonPhysicalOffPlot, count(c.outside))
        ));
    }
    summary
}
impl Viewer {
    pub(super) fn sync_analysis(&mut self, ctx: &ComponentContext<Self>) {
        let active =
            self.analysis_visible() && !self.renderer.as_ref().is_some_and(Renderer::has_fit_frame);
        let light = self.light();
        let t = &mut self.tools;
        t.set_layers(Layers { light, ..t.layers });
        let comparing = active && self.tab == 2 && self.has_gain && t.compare_requested;
        if comparing != t.comparing {
            t.dirty = true;
            t.comparing = comparing;
        }
        if !active {
            if t.active {
                t.clear();
            }
        } else if !t.active || t.dirty {
            t.clear();
            t.timer = Some(ctx.set_timeout(
                Duration::from_millis(160),
                Message::Tools(Update::Capture(t.version)),
            ));
        }
        t.active = active;
        t.dirty = false;
    }
    pub(super) fn update_analysis(
        &mut self,
        ctx: &ComponentContext<Self>,
        update: Update,
    ) -> Result<(), String> {
        let zoom = self.zoom();
        let t = &mut self.tools;
        match update {
            Update::ResetAssist => {
                t.heatmap = false;
                t.split = None;
                self.draw()?;
            }
            Update::Heat(v) if t.heatmap != v => {
                t.heatmap = v;
                self.draw()?;
            }
            Update::Compare(true) if self.current.is_none() => {
                t.error = Some(tr!(AnalysisSdrNotSupported).into());
            }
            Update::Compare(v) if v != t.split.is_some() => {
                t.split = v.then_some(0.5);
                self.draw()?;
            }
            Update::Position(v) if t.split.is_some_and(|s| (s - v).abs() > 0.0001) => {
                t.split = Some(v.clamp(0., 1.));
                self.draw()?;
            }
            Update::Overlay(enabled) => t.compare_requested = enabled && self.has_gain,
            Update::Layers(layers) if layers.filter < THRESHOLDS.len() => t.set_layers(layers),
            Update::Refresh => {
                t.error = None;
                t.dirty = true;
            }
            Update::Capture(v) if t.version == v => {
                let Some(r) = self.renderer.as_ref() else {
                    return Ok(());
                };
                let mode = t.comparing.then_some(if t.base.is_none() {
                    Mode::Sdr
                } else {
                    Mode::Alternate
                });
                match r.capture(zoom, mode) {
                    Ok(pending) => {
                        t.pending = Some(pending);
                        t.timer = Some(ctx.set_timeout(
                            Duration::from_millis(8),
                            Message::Tools(Update::Poll(v)),
                        ));
                    }
                    Err(e) => t.error = Some(format!("{} {e}", tr!(PreviewError))),
                }
            }
            Update::Poll(v) if t.version == v => {
                let (Some(r), Some(request)) = (&self.renderer, &t.pending) else {
                    return Ok(());
                };
                match r.poll_analysis(request) {
                    Ok(None) => {
                        t.timer = Some(ctx.set_timeout(
                            Duration::from_millis(8),
                            Message::Tools(Update::Poll(v)),
                        ));
                    }
                    Ok(Some(frame)) => {
                        t.pending = None;
                        let layers = t.layers;
                        let comparing = t.comparing;
                        t.job = Some(ctx.spawn_background(move |cancel| {
                            if comparing {
                                return Message::Tools(
                                    match frame.distribution(|| cancel.is_cancelled()) {
                                        Some(d) => Update::Density(v, Box::new(d)),
                                        None => Update::Done(v, None),
                                    },
                                );
                            }
                            Message::Tools(Update::Done(
                                v,
                                frame
                                    .measure(layers, || cancel.is_cancelled())
                                    .map(Box::new),
                            ))
                        }));
                    }
                    Err(e) => {
                        t.pending = None;
                        t.error = Some(format!("{} · {e}", tr!(AnalysisError)));
                    }
                }
            }
            Update::Density(v, density) if v == t.version && t.comparing => {
                t.job = None;
                // Two sequential captures share the same version. The first
                // readback is released before allocating the second one.
                if let Some(sdr) = t.base.take() {
                    let bitmap = sdr.plot(t.layers, Some(&density));
                    t.pair = Some(Box::new(GamutPair {
                        sdr,
                        hdr: density,
                        bitmap,
                    }));
                } else {
                    t.base = Some(density);
                    t.timer =
                        Some(ctx.set_timeout(
                            Duration::from_millis(1),
                            Message::Tools(Update::Capture(v)),
                        ));
                }
            }
            Update::Done(v, snapshot) if v == t.version => {
                t.job = None;
                t.snapshot = snapshot;
                if let Some(s) = &mut t.snapshot {
                    s.set_layers(t.layers);
                }
            }
            Update::Probe => {
                t.probe_timer = None;
                let Some((x, y)) = t.pointer.get() else {
                    return Ok(());
                };
                if let Some(last) = t.last
                    && let Some(delay) = Duration::from_millis(32).checked_sub(last.elapsed())
                {
                    t.probe_timer = Some(ctx.set_timeout(delay, Message::Tools(Update::Probe)));
                    return Ok(());
                }
                t.pointer.take();
                let Some(snapshot) = &t.snapshot else {
                    return Ok(());
                };
                t.last = Some(Instant::now());
                t.probe = match snapshot.sample_at((x, y), self.viewport_scale) {
                    None => Probe::Outside,
                    Some(([px, py], [r, g, b], lum)) => Probe::Pixel {
                        point: gamut::chromaticity([r, g, b]).map(|p| (p, lum)),
                        text: tr!(
                            PixelSampleFormat,
                            px,
                            py,
                            format_args!("{lum:.2}"),
                            format_args!("{r:.3}"),
                            format_args!("{g:.3}"),
                            format_args!("{b:.3}")
                        ),
                    },
                };
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn divider(&self, ctx: &ViewContext<Self>, position: f32) -> View {
        let width = self.viewport.0.max(1.);
        let sender = ctx.sender();
        let center = (width * position as f64).clamp(0., width);
        let marker = Border::new()
            .width(32.)
            .horizontal_alignment(HorizontalAlignment::Left)
            .background(Color::argb(1, 0, 0, 0))
            .capture_pointer_on_press(true)
            .margin(Thickness::new(center - 16., 0., 0., 0.))
            .automation_id("ComparisonDivider")
            .automation_name(tr!(AnalysisComparisonSlider))
            .on_pointer_moved(move |p: PointerEventInfo| {
                if p.is_left_button_pressed {
                    _ = sender.send(Message::Tools(Update::Position(
                        (p.window_x / width) as f32,
                    )));
                }
            })
            .content(
                Grid::new().children((
                    Border::new()
                        .width(2.)
                        .background(Color::argb(228, 255, 255, 255)),
                    Border::new()
                        .width(26.)
                        .height(36.)
                        .corner_radius(9.)
                        .background(Color::argb(205, 38, 38, 40))
                        .content(
                            FontIcon::new()
                                .foreground(Color::argb(255, 255, 255, 255))
                                .glyph("\u{e7f2}")
                                .font_size(14.),
                        ),
                )),
            );
        let badge = |x: f64, label: &'static str| {
            Border::new()
                .horizontal_alignment(HorizontalAlignment::Left)
                .vertical_alignment(VerticalAlignment::Top)
                .margin(Thickness::new(x, 12., 0., 0.))
                .background(Color::argb(204, 32, 33, 36))
                .padding(Thickness::xy(8., 4.))
                .corner_radius(4.)
                .is_hit_test_visible(false)
                .content(
                    TextBlock::new()
                        .foreground(Color::argb(255, 255, 255, 255))
                        .text(label)
                        .font_size(12.),
                )
        };
        let mut items = vec![View::from(marker)];
        if center >= 60. {
            items.push(badge(center - 57., "SDR").into());
        }
        if center <= width - 60. {
            items.push(badge(center + 16., "HDR").into());
        }
        Grid::new().children(items).into()
    }

    fn gamut_options(&self, ctx: &ViewContext<Self>, items: &mut Vec<View>) {
        let layers = self.tools.layers;
        let choices = [
            tr!(GamutDarkFilterOff_Content),
            "0.01 nit",
            "0.1 nit",
            "1 nit",
        ];
        items.push(
            CheckBox::new()
                .automation_id("GamutComparisonToggle")
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .automation_name(tr!(GamutComparisonLabel_Text))
                .is_enabled(self.has_gain)
                .is_checked(self.tools.comparing)
                .content(
                    TextBlock::new()
                        .text(tr!(GamutComparisonLabel_Text))
                        .text_wrapping(TextWrapping::Wrap),
                )
                .on_is_checked_changed(ctx.callback(|v: Option<bool>| {
                    Message::Tools(Update::Overlay(v.unwrap_or(false)))
                }))
                .tooltip(tr!(GamutComparisonHelp)),
        );
        items.push(
            ComboBox::new()
                .automation_id("GamutDarkFilter")
                .header(tr!(GamutDarkFilter_Header))
                .automation_name(format!(
                    "{} · {}",
                    tr!(GamutDarkFilter_Header),
                    choices[layers.filter]
                ))
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .items_source(choices)
                .selected_index(layers.filter)
                .on_selection_changed(ctx.callback(move |i: Option<usize>| {
                    Message::Tools(Update::Layers(Layers {
                        filter: i.unwrap_or(layers.filter),
                        ..layers
                    }))
                }))
                .into(),
        );
        items.push(
            CheckBox::new()
                .automation_id("GamutNonPhysicalToggle")
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .automation_name(tr!(GamutNonPhysicalLabel_Text))
                .content(
                    Grid::new()
                        .columns([GridLength::Auto, GridLength::STAR])
                        .column_spacing(8.)
                        .children((
                            FontIcon::new()
                                .glyph("\u{e711}")
                                .font_size(12.)
                                .foreground(ThemeBrush::SystemCritical),
                            TextBlock::new()
                                .grid_column(1)
                                .text(tr!(GamutNonPhysicalLabel_Text))
                                .text_wrapping(TextWrapping::Wrap),
                        )),
                )
                .is_checked(layers.non_physical)
                .on_is_checked_changed(ctx.callback(move |v: Option<bool>| {
                    Message::Tools(Update::Layers(Layers {
                        non_physical: v.unwrap_or(false),
                        ..layers
                    }))
                }))
                .into(),
        );
    }

    fn comparison_view(&self, ctx: &ViewContext<Self>, pair: &GamutPair, items: &mut Vec<View>) {
        let layers = self.tools.layers;
        items.push(self.xy_plot(pair.bitmap.clone(), true));
        let [sdr, hdr, overlap] = layers.colors();
        let label = |[r, g, b]: [u8; 3], name: &'static str| {
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(5.)
                .vertical_alignment(VerticalAlignment::Center)
                .children((
                    Ellipse::new()
                        .width(9.)
                        .height(9.)
                        .fill(Color::argb(255, r, g, b)),
                    TextBlock::new()
                        .text(name)
                        .font_size(12.)
                        .text_wrapping(TextWrapping::Wrap),
                ))
        };
        let source = |i: usize, id: &'static str, name: &'static str, color| {
            ToggleButton::new()
                .grid_column(i as i32)
                .min_width(0.)
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .automation_id(id)
                .automation_name(name)
                .is_checked(layers.sources[i])
                .content(label(color, name))
                .on_is_checked_changed(ctx.callback(move |v: Option<bool>| {
                    let mut changed = layers;
                    changed.sources[i] = v.unwrap_or(false);
                    Message::Tools(Update::Layers(changed))
                }))
        };
        items.push(
            Grid::new()
                .columns([GridLength::STAR; 3])
                .column_spacing(6.)
                .children((
                    source(0, "GamutSdrLayerToggle", "SDR", sdr),
                    source(1, "GamutAlternateLayerToggle", "HDR", hdr),
                    label(overlap, tr!(GamutComparisonOverlap_Text)).grid_column(2),
                ))
                .into(),
        );
        self.gamut_boundaries(ctx, items);
        let sdr = pair.sdr.counts(layers.filter);
        let hdr = pair.hdr.counts(layers.filter);
        let summary = format!("SDR: {}\nHDR: {}", classification(sdr), classification(hdr));
        items.push(caption(summary).automation_id("GamutSummaryText").into());
    }
    fn gamut_boundaries(&self, ctx: &ViewContext<Self>, items: &mut Vec<View>) {
        let layers = self.tools.layers;
        let mut toggles = Vec::new();
        for (i, (id, label, tip)) in [
            ("SrgbBoundaryToggle", "sRGB", tr!(GamutShowSrgbBoundary)),
            ("P3BoundaryToggle", "P3", tr!(GamutShowDisplayP3Boundary)),
            ("Bt2020BoundaryToggle", "2020", tr!(GamutShowBt2020Boundary)),
        ]
        .into_iter()
        .enumerate()
        {
            toggles.push(
                CheckBox::new()
                    .grid_column(i as i32)
                    .min_width(0.)
                    .automation_id(id)
                    .automation_name(tip)
                    .content(label)
                    .is_checked(layers.outlines[i])
                    .on_is_checked_changed(ctx.callback(move |v: Option<bool>| {
                        let mut updated = layers;
                        updated.outlines[i] = v.unwrap_or(false);
                        Message::Tools(Update::Layers(updated))
                    }))
                    .tooltip(tip),
            );
        }
        items.push(
            Grid::new()
                .columns([GridLength::STAR; 3])
                .column_spacing(8.)
                .children(toggles)
                .into(),
        );
    }
    fn analysis_status(&self) -> &str {
        if self.tab == 2 && self.current.is_none() {
            return tr!(AnalysisNotReady);
        }
        self.tools.error.as_deref().unwrap_or_else(|| {
            if self.current.is_none() {
                tr!(AnalysisNotReady)
            } else {
                tr!(AnalysisAnalyzingPreview)
            }
        })
    }

    fn gamut_view(&self, ctx: &ViewContext<Self>, items: &mut Vec<View>) {
        let t = &self.tools;
        let layers = t.layers;
        let (bitmap, summary) = if let Some(snapshot) = &t.snapshot {
            (
                snapshot.gamut.clone(),
                classification(snapshot.distribution.counts(layers.filter)),
            )
        } else {
            (
                t.empty_gamut.get_or_init(|| layers.empty_plot()).clone(),
                self.analysis_status().into(),
            )
        };
        items.push(self.xy_plot(bitmap, false));
        self.gamut_boundaries(ctx, items);
        items.push(caption(summary).automation_id("GamutSummaryText").into());
        if t.comparing {
            return;
        }
        let mut membership = tr!(ChromaticityGamutText_Text).to_string();
        let note = if let Some((point @ [x, y], lum)) = t.probe.point() {
            let gates = PRIMARIES.map(|p| {
                if gamut::contains(point, &p) {
                    tr!(GamutInside)
                } else {
                    tr!(GamutOutside)
                }
            });
            membership = format!("sRGB {} · P3 {} · BT.2020 {}", gates[0], gates[1], gates[2]);
            if !gamut::physical(point) {
                membership = format!("{}\n{membership}", tr!(GamutNonPhysicalSample));
            }
            if lum < THRESHOLDS[layers.filter] {
                membership.push_str(&format!("\n{}", tr!(GamutDarkSample)));
            }
            if !gamut::in_plot(point) {
                membership.push_str(&format!(" · {}", tr!(GamutOutOfRange)));
            }
            format!("x {x:.4}    y {y:.4}")
        } else {
            match &t.probe {
                Probe::Idle => tr!(ChromaticitySampleText_Text),
                Probe::Outside => tr!(GamutPointerNotValidArea),
                Probe::Pixel { .. } => tr!(GamutBlackOrInvalid),
            }
            .to_string()
        };
        items.push(Border::new().height(1.).background(self.ink(25)).into());
        items.push(
            StackPanel::new()
                .spacing(8.)
                .children((
                    TextBlock::new()
                        .text(tr!(GamutRecentSampleTitle_Text))
                        .font_weight(FontWeight::SEMI_BOLD),
                    TextBlock::new()
                        .text(note)
                        .text_wrapping(TextWrapping::Wrap)
                        .is_text_selection_enabled(true)
                        .automation_id("ChromaticitySampleText"),
                    caption(membership).automation_id("ChromaticityGamutText"),
                ))
                .into(),
        );
    }

    pub(super) fn analysis_panel(&self, ctx: &ViewContext<Self>) -> Vec<View> {
        let t = &self.tools;
        let gamut = self.tab == 2;
        let title = if gamut {
            tr!(GamutDistributionTitle_Text)
        } else {
            tr!(HistogramTitle_Text)
        };
        let subtitle = if !gamut {
            tr!(HistogramSubtitle_Text)
        } else if t.comparing {
            tr!(GamutComparisonSubtitle)
        } else {
            tr!(GamutDistributionSubtitle_Text)
        };
        let mut items = vec![View::from(
            Grid::new()
                .columns([GridLength::STAR, GridLength::Auto])
                .children((
                    StackPanel::new()
                        .spacing(4.)
                        .vertical_alignment(VerticalAlignment::Center)
                        .children((
                            TextBlock::new()
                                .text(title)
                                .font_weight(FontWeight::SEMI_BOLD)
                                .text_wrapping(TextWrapping::Wrap),
                            caption(subtitle).automation_id(if gamut {
                                "GamutSubtitleText"
                            } else {
                                "HistogramSubtitleText"
                            }),
                        )),
                    chrome::icon(
                        "\u{e72c}",
                        if gamut {
                            tr!(GamutRefreshAnalysis)
                        } else {
                            tr!(HistogramRefresh)
                        },
                        if gamut {
                            "RefreshGamutButton"
                        } else {
                            "RefreshAnalysisButton"
                        },
                    )
                    .grid_column(1)
                    .on_click(ctx.callback(|()| Message::Tools(Update::Refresh)))
                    .tooltip(if gamut {
                        tr!(GamutRefreshToolTip)
                    } else {
                        tr!(HistogramRefreshToolTip)
                    }),
                )),
        )];
        if gamut {
            self.gamut_options(ctx, &mut items);
            if let Some(pair) = &t.pair {
                self.comparison_view(ctx, pair, &mut items);
            } else {
                self.gamut_view(ctx, &mut items);
            }
            items.push(self.gamut_about());
            return items;
        }
        self.histogram_view(t.snapshot.as_deref(), &mut items);
        let summary = t
            .snapshot
            .as_ref()
            .map(|s| tr!(AnalysisPixelCountFormat, count(s.count)))
            .unwrap_or_else(|| self.analysis_status().into());
        items.push(caption(summary).automation_id("AnalysisSummary").into());
        let histogram = StackPanel::new().spacing(12.).children(items);
        let mut items = Vec::new();
        items.push(
            Grid::new()
                .columns([GridLength::STAR, GridLength::Auto])
                .children((
                    TextBlock::new()
                        .text(tr!(AnalysisScreenAssist_Text))
                        .font_weight(FontWeight::SEMI_BOLD)
                        .vertical_alignment(VerticalAlignment::Center),
                    chrome::icon(
                        "\u{e777}",
                        tr!(AnalysisCloseAssist),
                        "ResetViewerToolsButton",
                    )
                    .grid_column(1)
                    .is_enabled(t.heatmap || t.split.is_some())
                    .on_click(ctx.callback(|()| Message::Tools(Update::ResetAssist)))
                    .tooltip(tr!(AnalysisCloseAssistToolTip)),
                ))
                .into(),
        );
        let toggle =
            |id: &'static str, label: &'static str, value: bool, change: fn(bool) -> Update| {
                ToggleButton::new()
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .min_height(36.)
                    .automation_id(id)
                    .automation_name(label)
                    .is_checked(value)
                    .on_is_checked_changed(ctx.callback(move |v: Option<bool>| {
                        Message::Tools(change(v.unwrap_or(false)))
                    }))
            };
        items.push(
            toggle(
                "LuminanceHeatmapToggle",
                tr!(AnalysisLuminanceHeatmap),
                t.heatmap,
                Update::Heat,
            )
            .content(tr!(AnalysisLuminanceHeatmap))
            .is_enabled(t.heatmap || (self.current.is_some() && t.split.is_none()))
            .into(),
        );
        if t.heatmap && t.split.is_some() {
            items.push(
                caption(tr!(AnalysisLuminanceHeatmapSplit))
                    .automation_id("LuminanceHeatmapSuspendedText")
                    .into(),
            );
        } else if t.heatmap {
            let entries = BANDS
                .iter()
                .enumerate()
                .map(|(i, &(lo, [r, g, b]))| {
                    let label = if let Some((hi, _)) = BANDS.get(i + 1) {
                        format!("{}–<{}", count(lo.into()), count((*hi).into()))
                    } else {
                        format!("≥{}", count(lo.into()))
                    };
                    View::from(
                        StackPanel::new()
                            .grid_column((i / 4) as _)
                            .grid_row((i % 4) as _)
                            .orientation(Orientation::Horizontal)
                            .spacing(6.)
                            .margin(2.)
                            .children((
                                Border::new()
                                    .width(14.)
                                    .height(14.)
                                    .corner_radius(3.)
                                    .background(Color::argb(255, r, g, b)),
                                caption(label),
                            )),
                    )
                })
                .collect::<Vec<_>>();
            items.push(
                caption(tr!(AnalysisLuminanceHeatmapScale))
                    .automation_id("LuminanceHeatmapLegendTitle")
                    .into(),
            );
            items.push(
                Grid::new()
                    .columns([GridLength::STAR; 2])
                    .rows([GridLength::Auto; 4])
                    .children(entries)
                    .into(),
            );
        }
        items.push(
            toggle(
                "ComparisonToggle",
                tr!(AnalysisSplitScreen),
                t.split.is_some(),
                Update::Compare,
            )
            .content(
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(8.)
                    .children((
                        FontIcon::new().glyph("\u{e745}").font_size(14.),
                        TextBlock::new().text(tr!(AnalysisSplitScreenText_Text)),
                    )),
            )
            .tooltip(tr!(AnalysisSplitScreenToolTip)),
        );
        if let Some(v) = t.split {
            items.push(
                Grid::new()
                    .columns([GridLength::STAR, GridLength::Auto])
                    .children((
                        caption(format!(
                            "SDR {:.0}% · HDR {:.0}%",
                            v * 100.,
                            100. - v * 100.
                        ))
                        .automation_id("ComparisonPositionText")
                        .vertical_alignment(VerticalAlignment::Center),
                        Button::new()
                            .style(ButtonStyle::Subtle)
                            .grid_column(1)
                            .content(tr!(AnalysisCenterComparison_Content))
                            .automation_id("CenterComparisonButton")
                            .on_click(ctx.callback(|()| Message::Tools(Update::Position(0.5)))),
                    ))
                    .into(),
            );
            items.push(
                Slider::new()
                    .automation_id("ComparisonSlider")
                    .automation_name(tr!(AnalysisComparisonSlider))
                    .minimum(0.)
                    .maximum(100.)
                    .value((v * 100.) as f64)
                    .step_frequency(1.)
                    .on_value_changed(
                        ctx.callback(|v: f64| Message::Tools(Update::Position(v as f32 / 100.))),
                    )
                    .into(),
            );
        }
        let sample = match &t.probe {
            Probe::Pixel { text, .. } => text.as_str(),
            Probe::Outside => tr!(PixelSampleOutOfBounds),
            Probe::Idle if t.snapshot.is_some() => tr!(PixelSampleInstruction),
            Probe::Idle => tr!(PixelSampleText_Text),
        };
        vec![
            histogram.into(),
            Border::new().height(1.).background(self.ink(20)).into(),
            StackPanel::new().spacing(12.).children(items).into(),
            StackPanel::new()
                .spacing(8.)
                .children((
                    TextBlock::new()
                        .text(tr!(AnalysisPixelSamplingTitle_Text))
                        .font_weight(FontWeight::SEMI_BOLD),
                    Border::new()
                        .padding(12.)
                        .background(ThemeBrush::CardBackground)
                        .corner_radius(4.)
                        .content(
                            caption(sample)
                                .automation_id("PixelSampleText")
                                .opacity(1.)
                                .is_text_selection_enabled(true),
                        ),
                ))
                .into(),
            self.histogram_about(),
        ]
    }
}
