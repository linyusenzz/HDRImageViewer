use super::*;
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
    pending: Option<Pending>,
    snapshot: Option<Box<Snapshot>>,
    timer: Option<ComponentTimer>,
    job: Option<ComponentTask>,
    last: Rc<Cell<Option<Instant>>>,
    probe: String,
    error: Option<String>,
    version: u64,
}
pub enum Update {
    Refresh,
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
        self.snapshot = None;
        self.error = None;
        self.probe.clear();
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

impl Viewer {
    pub(super) fn sync_analysis(&mut self, ctx: &ComponentContext<Self>) {
        let active = self.inspector_visible() && self.tab != 0 && !self.loading;
        let t = &mut self.tools;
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
            Update::Refresh => t.dirty = true,
            Update::Capture(v) if t.version == v => {
                let Some(r) = self.renderer.as_ref() else {
                    return Ok(());
                };
                match r.capture(zoom) {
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
                        t.job = Some(ctx.spawn_background(move |cancel| {
                            Message::Tools(Update::Done(
                                v,
                                frame.measure(|| cancel.is_cancelled()).map(Box::new),
                            ))
                        }));
                    }
                    Err(e) => {
                        t.pending = None;
                        t.error = Some(format!("{} · {e}", tr!(AnalysisError)));
                    }
                }
            }
            Update::Done(v, snapshot) if v == t.version => {
                t.job = None;
                t.snapshot = snapshot;
            }
            Update::Probe(x, y) => {
                t.probe = t
                    .snapshot
                    .as_ref()
                    .and_then(|s| s.sample(x / self.viewport.0, y / self.viewport.1))
                    .map(|([px, py], [r, g, b], lum)| {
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

    pub(super) fn analysis_panel(&self, ctx: &ViewContext<Self>) -> Vec<View> {
        let t = &self.tools;
        let gamut = self.tab == 2;
        let title = if gamut {
            tr!(GamutDistributionTitle_Text)
        } else {
            tr!(ToolbarViewerTools)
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
        if let Some(snapshot) = &t.snapshot {
            let bitmap = if gamut {
                &snapshot.gamut
            } else {
                &snapshot.histogram
            };
            items.push(
                Image::new()
                    .source_data(EncodedImage::new(bitmap.clone()))
                    .stretch(Stretch::Uniform)
                    .height(if gamut { 288. } else { 126. })
                    .automation_name(if gamut {
                        tr!(GamutDiagramDescription)
                    } else {
                        tr!(LumaChart)
                    })
                    .into(),
            );
            if gamut {
                items.push(caption(tr!(GamutKey)).into());
                items.push(row(tr!(ValidChroma), snapshot.physical.to_string()).into());
            } else {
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
            items.push(caption(t.error.as_deref().unwrap_or(tr!(AnalysisAnalyzingPreview))).into());
        }
        if gamut {
            return items;
        }
        let toggle =
            |id: &'static str, label: &'static str, value: bool, change: fn(bool) -> Update| {
                ToggleButton::new()
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .min_height(36.)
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
        items.push(caption(tr!(HistogramSubtitle_Text)).into());
        items
    }
}
