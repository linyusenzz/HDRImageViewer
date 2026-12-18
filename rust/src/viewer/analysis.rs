use super::*;
use crate::renderer::analysis::gamut::{self, Layers, PRIMARIES, THRESHOLDS};
use crate::renderer::analysis::{BANDS, Pending, Snapshot};
use inspector::{caption, row};
use std::{
    cell::Cell,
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
    last: Rc<Cell<Option<Instant>>>,
    probe: String,
    layers: Layers,
    point: Option<([f32; 2], f32)>,
    error: Option<String>,
    version: u64,
}
struct GamutPair {
    sdr: Box<gamut::Distribution>,
    hdr: Box<gamut::Distribution>,
    bitmap: Arc<[u8]>,
}

pub enum Update {
    Overlay(bool),
    Density(u64, Box<gamut::Distribution>),
    Refresh,
    Layers(Layers),
    Capture(u64),
    Poll(u64),
    Done(u64, Option<Box<Snapshot>>),
    Probe(f64, f64),
    Heat(bool),
    Compare(bool),
    Position(f32),
}

impl Tools {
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
        self.probe.clear();
        self.point = None;
    }
    pub fn sampler(
        &self,
        visible: bool,
        ctx: &ViewContext<Viewer>,
    ) -> Option<impl Fn(f64, f64) + use<>> {
        if !visible || self.snapshot.is_none() {
            return None;
        }
        let last = self.last.clone();
        let sender = ctx.sender();
        Some(move |x, y| {
            if last
                .get()
                .is_none_or(|t| t.elapsed() >= Duration::from_millis(32))
            {
                last.set(Some(Instant::now()));
                _ = sender.send(Message::Tools(Update::Probe(x, y)));
            }
        })
    }
}

fn classification(c: gamut::Counts) -> String {
    let pct = 100. * f64::from(c.non_physical) / f64::from((c.non_physical + c.physical).max(1));
    let mut summary = tr!(
        GamutClassifiedCounts,
        c.physical,
        c.non_physical,
        format_args!("{pct:.2}%"),
        c.dark,
        c.invalid
    );
    if c.outside > 0 {
        summary.push_str(&format!("\n{}", tr!(GamutNonPhysicalOffPlot, c.outside)));
    }
    summary
}
impl Viewer {
    pub(super) fn sync_analysis(&mut self, ctx: &ComponentContext<Self>) {
        let active =
            self.analysis_visible() && !self.renderer.as_ref().is_some_and(Renderer::has_fit_frame);
        let t = &mut self.tools;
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
            Update::Heat(v) if t.heatmap != v => {
                t.heatmap = v;
                self.draw()?;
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
            Update::Layers(layers) if layers.filter < THRESHOLDS.len() && layers != t.layers => {
                if let Some(pair) = &mut t.pair {
                    pair.bitmap = pair.sdr.plot(layers, Some(&pair.hdr));
                }
                t.layers = layers;
                if let Some(s) = &mut t.snapshot {
                    s.set_layers(layers);
                }
            }
            Update::Refresh => t.dirty = true,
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
            Update::Probe(x, y) => {
                t.point = None;
                t.probe = t
                    .snapshot
                    .as_ref()
                    .and_then(|s| s.sample(x / self.viewport.0, y / self.viewport.1))
                    .map(|([px, py], [r, g, b], lum)| {
                        t.point = gamut::chromaticity([r, g, b]).map(|p| (p, lum));
                        tr!(
                            SampleValues,
                            px,
                            py,
                            format_args!("{lum:.2}"),
                            format_args!("{r:.3}"),
                            format_args!("{g:.3}"),
                            format_args!("{b:.3}")
                        )
                    })
                    .unwrap_or_default();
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
                .into(),
        );
        items.push(caption(tr!(GamutDarkFilter_Header)).into());
        items.push(
            ComboBox::new()
                .automation_id("GamutDarkFilter")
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
                .automation_name(tr!(GamutNonPhysicalLabel_Text))
                .content(
                    TextBlock::new()
                        .text(tr!(GamutNonPhysicalLabel_Text))
                        .text_wrapping(TextWrapping::Wrap),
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
        items.push(
            Image::new()
                .source_data(EncodedImage::new(pair.bitmap.clone()))
                .stretch(Stretch::Uniform)
                .height(288.)
                .automation_name(tr!(GamutComparisonSubtitle))
                .automation_id("GamutOverlayImage")
                .into(),
        );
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
                    source(0, "GamutSdrLayerToggle", "SDR", gamut::SDR),
                    source(1, "GamutAlternateLayerToggle", "HDR", gamut::HDR),
                    label(gamut::OVERLAP, tr!(GamutComparisonOverlap_Text)).grid_column(2),
                ))
                .into(),
        );
        self.gamut_boundaries(ctx, items);
        let sdr = pair.sdr.counts(layers.filter);
        let hdr = pair.hdr.counts(layers.filter);
        let summary = tr!(GamutComparisonCounts, sdr.physical, hdr.physical);
        items.push(caption(summary).automation_id("GamutSummaryText").into());
        for (name, c) in [("SDR", sdr), ("HDR", hdr)] {
            items.push(caption(format!("{name} · {}", classification(c))).into());
        }
        items.push(caption(tr!(GamutComparisonHelp)).into());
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
            toggles.push(View::from(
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
                    })),
            ));
        }
        items.push(
            Grid::new()
                .columns([GridLength::STAR; 3])
                .children(toggles)
                .into(),
        );
    }
    fn gamut_view(&self, ctx: &ViewContext<Self>, snapshot: &Snapshot, items: &mut Vec<View>) {
        let t = &self.tools;
        let layers = t.layers;
        let mut display = vec![View::from(
            Image::new()
                .source_data(EncodedImage::new(snapshot.gamut.clone()))
                .stretch(Stretch::Uniform)
                .automation_name(tr!(GamutDiagramDescription)),
        )];
        let mut note = tr!(ChromaticitySampleText_Text).to_string();
        if let Some((point @ [x, y], lum)) = t.point {
            let gates = PRIMARIES.map(|p| {
                if gamut::contains(point, &p) {
                    tr!(GamutInside)
                } else {
                    tr!(GamutOutside)
                }
            });
            note = format!(
                "x {x:.4}   y {y:.4}   ·   {lum:.2} {}\nsRGB {} · P3 {} · BT.2020 {}",
                tr!(Nits),
                gates[0],
                gates[1],
                gates[2]
            );
            if gamut::in_plot(point) {
                // Position the sample over the diagram without re-encoding its bitmap.
                for (w, h) in [(13., 2.), (2., 13.)] {
                    display.push(
                        Border::new()
                            .width(w)
                            .height(h)
                            .horizontal_alignment(HorizontalAlignment::Left)
                            .vertical_alignment(VerticalAlignment::Top)
                            .margin(Thickness::new(
                                (x as f64 * 320. - w / 2.).clamp(0., 256. - w),
                                (288. - y as f64 * 320. - h / 2.).clamp(0., 288. - h),
                                0.,
                                0.,
                            ))
                            .background(Color::argb(255, 255, 243, 90))
                            .into(),
                    );
                }
            } else {
                note.push_str(&format!("\n{}", tr!(GamutOutOfRange)));
            }
            if lum < THRESHOLDS[layers.filter] {
                note.push_str(&format!("\n{}", tr!(GamutDarkSample)));
            } else if !gamut::physical(point) {
                note.push_str(&format!("\n{}", tr!(GamutNonPhysicalSample)));
            }
        } else if !t.probe.is_empty() {
            note = tr!(GamutNoValidColor).to_string();
        }
        items.push(
            Grid::new()
                .width(256.)
                .height(288.)
                .horizontal_alignment(HorizontalAlignment::Center)
                .automation_id("GamutPlotSurface")
                .children(display)
                .into(),
        );
        self.gamut_boundaries(ctx, items);
        let c = snapshot.distribution.counts(layers.filter);
        let summary = classification(c);
        items.push(caption(summary).automation_id("GamutSummaryText").into());
        items.push(caption(note).automation_id("ChromaticitySampleText").into());
        items.push(caption(tr!(GamutKey)).into());
        items.push(caption(tr!(GamutClassificationHelp_Text)).into());
    }

    pub(super) fn analysis_panel(&self, ctx: &ViewContext<Self>) -> Vec<View> {
        let t = &self.tools;
        let gamut = self.tab == 2;
        let title = if gamut {
            tr!(GamutDistributionTitle_Text)
        } else {
            tr!(HistogramTitle_Text)
        };
        let mut items = vec![View::from(
            Grid::new()
                .columns([GridLength::STAR, GridLength::Auto])
                .children((
                    TextBlock::new()
                        .text(title)
                        .font_weight(FontWeight::SEMI_BOLD)
                        .vertical_alignment(VerticalAlignment::Center),
                    chrome::icon("\u{e72c}", tr!(HistogramRefresh), "RefreshAnalysisButton")
                        .grid_column(1)
                        .on_click(ctx.callback(|()| Message::Tools(Update::Refresh)))
                        .tooltip(tr!(GamutRefreshToolTip)),
                )),
        )];
        if self.current.is_none() {
            if gamut {
                items.push(
                    caption(tr!(GamutSummaryText_Text))
                        .automation_id("GamutSummaryText")
                        .into(),
                );
                return items;
            } else {
                items.push(caption(tr!(HistogramSubtitle_Text)).into());
                items.push(
                    Border::new()
                        .height(126.)
                        .background(self.ink(12))
                        .corner_radius(7.)
                        .content(
                            caption(tr!(HistogramEmptyText_Text))
                                .automation_id("HistogramEmptyText")
                                .horizontal_alignment(HorizontalAlignment::Center)
                                .vertical_alignment(VerticalAlignment::Center),
                        )
                        .into(),
                );
                items.push(caption(tr!(HistogramWhiteText_Text)).into());
                items.push(row(tr!(HistogramAvgLuminance_Text), "—".into()).into());
                items.push(row(tr!(HistogramPeakLuminance_Text), "—".into()).into());
            }
        } else {
            if gamut {
                self.gamut_options(ctx, &mut items);
            }
            if let Some(pair) = &t.pair
                && gamut
            {
                self.comparison_view(ctx, pair, &mut items);
            } else if let Some(snapshot) = &t.snapshot {
                if gamut {
                    self.gamut_view(ctx, snapshot, &mut items);
                } else {
                    items.push(
                        Image::new()
                            .source_data(EncodedImage::new(snapshot.histogram.clone()))
                            .stretch(Stretch::Uniform)
                            .height(126.)
                            .automation_name(tr!(LumaChart))
                            .into(),
                    );
                    items.push(caption(tr!(LumaScale)).into());
                    items.push(
                        row(
                            tr!(HistogramAvgLuminance_Text),
                            format!("{:.2} {}", snapshot.mean, tr!(Nits)),
                        )
                        .into(),
                    );
                    items.push(
                        row(
                            tr!(HistogramPeakLuminance_Text),
                            format!("{:.2} {}", snapshot.peak, tr!(Nits)),
                        )
                        .into(),
                    );
                }
                items.push(
                    caption(tr!(AnalysisPixelCountFormat, snapshot.count))
                        .automation_id("AnalysisSummary")
                        .into(),
                );
            } else {
                items.push(
                    caption(t.error.as_deref().unwrap_or(tr!(AnalysisAnalyzingPreview))).into(),
                );
            }
            if gamut {
                items.push(
                    caption("CIE 2019 · CIE 1931 xy · 380–700 nm · 1 nm · CC BY-SA 4.0").into(),
                );
                return items;
            }
        }
        let toggle =
            |id: &'static str, label: &'static str, value: bool, change: fn(bool) -> Update| {
                ToggleButton::new()
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .min_height(36.)
                    .is_enabled(self.current.is_some())
                    .automation_id(id)
                    .automation_name(label)
                    .content(label)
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
            .into(),
        );
        if t.heatmap {
            let entries = BANDS
                .iter()
                .enumerate()
                .map(|(i, &(lo, [r, g, b]))| {
                    let label = if let Some((hi, _)) = BANDS.get(i + 1) {
                        format!("{lo}–{hi}")
                    } else {
                        format!("≥ {lo}")
                    };
                    View::from(
                        StackPanel::new()
                            .grid_column((i % 2) as _)
                            .grid_row((i / 2) as _)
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
            items.push(caption(tr!(HeatScale)).into());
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
                tr!(AnalysisSplitScreenText_Text),
                t.split.is_some(),
                Update::Compare,
            )
            .into(),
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
        items.push(
            TextBlock::new()
                .text(tr!(AnalysisPixelSamplingTitle_Text))
                .font_weight(FontWeight::SEMI_BOLD)
                .into(),
        );
        items.push(
            Border::new()
                .padding(12.)
                .background(self.ink(14))
                .corner_radius(4.)
                .content(
                    caption(if t.probe.is_empty() {
                        tr!(PixelSampleInstruction)
                    } else {
                        &t.probe
                    })
                    .automation_id("PixelSampleText")
                    .is_text_selection_enabled(true),
                )
                .into(),
        );
        if self.current.is_some() {
            items.push(caption(tr!(HistogramSubtitle_Text)).into());
        }
        items
    }
}
