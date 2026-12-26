mod diagram;
mod region;
mod report;
use super::*;
use crate::i18n::count;
use crate::renderer::analysis::gamut::{self, Layers, PRIMARIES, THRESHOLDS};
use crate::renderer::analysis::{
    Accumulator, BANDS, HIGHLIGHTS, Measurement, Pending, Reduction, Snapshot,
};
use inspector::caption;
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Tools {
    pub heatmap: bool,
    pub split: Option<f32>,
    hidden_split: Option<f32>,
    divider_drag: Rc<Cell<Option<u32>>>,
    pub dirty: bool,
    active: bool,
    opening: bool,
    full: bool,
    need_gamut: bool,
    gpu_failed: bool,
    report_path: Option<PathBuf>,
    immediate: bool,
    poll_delay: u64,
    zebra: bool,
    threshold: Option<f32>,
    area: Option<[u32; 4]>,
    selecting: bool,
    rect_drag: Option<region::Drag>,
    marker: Option<[u32; 2]>,
    marker_timer: Option<ComponentTimer>,
    compare_requested: bool,
    comparing: bool,
    base: Option<Box<gamut::Distribution>>,
    pair: Option<Box<GamutPair>>,
    pending: Option<Pending>,
    partial: Option<Box<Accumulator>>,
    readback: Option<((f64, f64), Pending)>,
    snapshot: Option<Box<Snapshot>>,
    timer: Option<ComponentTimer>,
    job: Option<ComponentTask>,
    last: Option<Instant>,
    pointer: Rc<Cell<Option<(f64, f64)>>>,
    probe_timer: Option<ComponentTimer>,
    probe: Probe,
    empty_histogram: Option<Arc<[u8]>>,
    empty_gamut: Option<Arc<[u8]>>,
    empty_job: Option<ComponentTask>,
    plot_job: Option<ComponentTask>,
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
    sdr: Arc<gamut::Distribution>,
    hdr: Arc<gamut::Distribution>,
    bitmap: Option<Arc<[u8]>>,
}

pub enum Update {
    Scope(bool),
    Jump,
    ClearMarker,
    Report,
    ReportPicked(u64, Result<Option<PathBuf>, String>),
    WriteReport,
    Zebra(bool),
    Threshold(Option<f64>),
    SelectArea(bool),
    AreaStart(u32, (f64, f64)),
    AreaMove(u32, (f64, f64)),
    AreaEnd(u32, (f64, f64)),
    AreaCancel,
    ClearArea,
    ReportSaved(Result<PathBuf, String>),
    ResetAssist,
    Overlay(bool),
    Continue(u64, Box<Accumulator>),
    Density(u64, Box<gamut::Distribution>),
    Refresh,
    Layers(Layers),
    Capture(u64),
    Poll(u64),
    Done(u64, Option<Box<Snapshot>>),
    OverlayPlot(u64, Arc<[u8]>),
    EmptyPlots(Arc<[u8]>, Arc<[u8]>),
    Probe,
    Heat(bool),
    Compare(bool),
    Position(f32),
}

impl Tools {
    pub(super) fn highlight(&self) -> Option<f32> {
        (self.heatmap && self.zebra).then_some(self.threshold.unwrap_or(1000.))
    }
    fn analyzing(&self) -> bool {
        self.timer.is_some()
            || self.job.is_some()
            || self.pair.as_ref().is_some_and(|pair| pair.bitmap.is_none())
    }

    fn set_layers(&mut self, layers: Layers, ctx: &ComponentContext<Viewer>) {
        if layers == self.layers {
            return;
        }
        if layers.light != self.layers.light {
            self.empty_histogram.take();
        }
        if layers.light != self.layers.light || layers.outlines != self.layers.outlines {
            self.empty_gamut.take();
            if let Some(job) = self.empty_job.take() {
                job.cancel();
            }
        }
        if layers.filter != self.layers.filter {
            self.clear_probe();
        }
        self.layers = layers;
        self.redraw_plots(ctx);
    }

    fn prepare_axes(&mut self, ctx: &ComponentContext<Viewer>) {
        if self.empty_gamut.is_none() && self.empty_job.is_none() {
            let layers = self.layers;
            let histogram = self.empty_histogram.clone();
            self.empty_job = Some(ctx.spawn_background(move |_| {
                let histogram = histogram
                    .unwrap_or_else(|| crate::renderer::analysis::empty_histogram(layers.light));
                Message::Tools(Update::EmptyPlots(histogram, layers.empty_plot()))
            }));
        }
    }

    fn redraw_plots(&mut self, ctx: &ComponentContext<Viewer>) {
        if let Some(job) = self.plot_job.take() {
            job.cancel();
        }
        if self.report_path.is_some()
            && self
                .snapshot
                .as_ref()
                .is_some_and(|s| s.distribution.is_none())
        {
            return;
        }
        let v = self.version;
        let layers = self.layers;
        if let Some(pair) = &self.pair {
            let (sdr, hdr) = (pair.sdr.clone(), pair.hdr.clone());
            self.plot_job = Some(ctx.spawn_background(move |_| {
                Message::Tools(Update::OverlayPlot(v, sdr.plot(layers, Some(&hdr))))
            }));
        } else if let Some(snapshot) = &self.snapshot
            && snapshot.layers() != layers
        {
            // Share the immutable frame and bins so probes stay available
            // while a theme or filter change rerasterizes the diagrams.
            let mut updated = snapshot.clone();
            self.plot_job = Some(ctx.spawn_background(move |_| {
                updated.set_layers(layers);
                Message::Tools(Update::Done(v, Some(updated)))
            }));
        }
    }
    pub(super) fn view_changed(&mut self) {
        if self.full && !self.comparing {
            // Panning changes the probe under the pointer, but not the original.
            self.clear_probe();
        } else {
            self.dirty = true;
        }
    }
    pub(super) fn new_image(&mut self) {
        self.dirty = true;
        self.marker = None;
        self.marker_timer = None;
        self.area = None;
        self.selecting = false;
        self.rect_drag = None;
        self.clear_probe();
    }
    pub(super) fn clear(&mut self) {
        self.report_path = None;
        self.version = self.version.wrapping_add(1);
        self.timer = None;
        if let Some(job) = self.job.take() {
            job.cancel();
        }
        if let Some(job) = self.plot_job.take() {
            job.cancel();
        }
        self.pending = None;
        self.partial = None;
        self.base = None;
        self.pair = None;
        self.snapshot = None;
        self.error = None;
        self.clear_probe();
    }
    pub(super) fn clear_probe(&mut self) {
        self.pointer.take();
        self.readback = None;
        self.last = None;
        self.probe_timer = None;
        self.probe = Probe::Idle;
    }
    fn allows_snapshot_cache(split: Option<f32>, has_samples: bool) -> bool {
        split.is_none() && has_samples
    }
    fn sample_pixel(
        &mut self,
        renderer: &Renderer,
        zoom: f32,
        scale: (f32, f32),
        ctx: &ComponentContext<Viewer>,
    ) {
        let Some(point) = self.pointer.get() else {
            return;
        };
        let retry = |delay| Some(ctx.set_timeout(delay, Message::Tools(Update::Probe)));
        let poll = Duration::from_millis(12);
        // An exact CPU frame supersedes any pending single-pixel copy, except
        // during split comparison where the cached snapshot is unsplit Adaptive HDR.
        let cached = !self.full
            && Self::allows_snapshot_cache(
                self.split,
                self.snapshot.as_deref().is_some_and(Snapshot::has_samples),
            );
        if cached {
            self.readback = None;
        }
        if self.readback.is_none() {
            if let Some(last) = self.last
                && let Some(delay) = Duration::from_millis(32).checked_sub(last.elapsed())
            {
                self.probe_timer = retry(delay);
                return;
            }
            self.last = Some(Instant::now());
        }
        let sample = if cached {
            self.snapshot
                .as_deref()
                .and_then(|snapshot| snapshot.sample_at(point, scale))
        } else if let Some((_, request)) = &self.readback {
            match renderer.poll_analysis(request) {
                Ok(None) => {
                    self.probe_timer = retry(poll);
                    return;
                }
                Ok(Some(frame)) => frame.pixel(),
                Err(_) => None,
            }
        } else {
            match renderer.capture_pixel(zoom, point, scale) {
                Ok(Some(request)) => {
                    self.readback = Some((point, request));
                    self.probe_timer = retry(poll);
                    return;
                }
                _ => None,
            }
        };
        // A fast mouse may move between every submission and poll. Publish
        // this result, then sample the latest point from this same scene.
        if self.readback.take().is_some_and(|(p, _)| p != point) {
            self.probe_timer = retry(poll);
        } else {
            self.pointer.take();
        }
        self.probe = match sample {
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
    pub fn sampler(
        &self,
        visible: bool,
        ctx: &ViewContext<Viewer>,
    ) -> Option<impl Fn(f64, f64) + use<>> {
        if !visible || !self.active || self.comparing {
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

fn percentage(pixels: u32, total: u32) -> String {
    if total == 0 {
        return "—".into();
    }
    let value = 100. * f64::from(pixels) / f64::from(total);
    if value > 0. && value < 0.01 {
        "<0.01%".into()
    } else {
        format!("{value:.2}%")
    }
}

const PERCENTILES: [&str; 4] = ["P90", "P95", "P99", "P99.9"];
fn gamut_shares(c: gamut::Counts) -> String {
    let [srgb, p3, bt] = c.inside.map(|n| percentage(n, c.physical));
    format!("sRGB  {srgb}    P3  {p3}    BT.2020  {bt}")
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
        let show_axes = self.tab != 0 && self.inspector_mounted();
        let t = &mut self.tools;
        let mut start = None;
        if !active || self.tab != 1 {
            t.selecting = false;
            t.rect_drag = None;
        }
        t.set_layers(Layers { light, ..t.layers }, ctx);
        if show_axes && self.tab == 2 {
            t.prepare_axes(ctx);
            if !t.need_gamut {
                t.dirty = true;
                t.immediate = t.active;
            }
        } else if show_axes && t.empty_histogram.is_none() {
            t.empty_histogram = Some(crate::renderer::analysis::empty_histogram(light));
        }
        // A document without a gain map clears the request even when the
        // gamut tab is hidden. Switching tabs alone must keep it.
        if !self.has_gain || self.current.is_none() {
            t.compare_requested = false;
        }
        let comparing = active && self.tab == 2 && t.compare_requested;
        if comparing != t.comparing {
            t.dirty = true;
            t.comparing = comparing;
        }
        if (!active || t.dirty) && t.report_path.is_some() {
            self.file_actions.notify(ctx, tr!(AnalysisReportStopped));
        }
        if !active {
            if t.active {
                t.clear();
                if let Some(r) = &self.renderer {
                    r.release_analysis();
                }
            }
        } else if !t.active || t.dirty {
            // Let the inspector take its width before the first readback.
            // Further layout notifications during opening restart this short
            // wait. Once submitted, keep coalescing continuous pan and zoom.
            if !t.active {
                t.opening = true;
            }
            // A pan can invalidate the frame before its queued pointer event.
            // Preserve only an unconsumed position for this document.
            let point = t.pointer.take();
            let last = t.last;
            t.clear();
            t.need_gamut = self.tab == 2;
            if t.active && !t.comparing && point.is_some() {
                t.last = last;
                t.pointer.set(point);
                t.probe_timer =
                    Some(ctx.set_timeout(Duration::from_millis(1), Message::Tools(Update::Probe)));
            }
            if t.immediate {
                start = Some(t.version);
            } else {
                t.timer = Some(ctx.set_timeout(
                    Duration::from_millis(if t.opening { 32 } else { 160 }),
                    Message::Tools(Update::Capture(t.version)),
                ));
            }
        }
        t.active = active;
        t.dirty = false;
        t.immediate = false;
        if let Some(v) = start
            && let Err(error) = self.update_analysis(ctx, Update::Capture(v))
        {
            self.tools.error = Some(error);
        }
    }
    pub(super) fn update_analysis(
        &mut self,
        ctx: &ComponentContext<Self>,
        update: Update,
    ) -> Result<(), String> {
        let zoom = self.zoom();
        let t = &mut self.tools;
        match update {
            Update::Scope(full) if full != t.full && !t.comparing => {
                t.full = full;
                t.area = None;
                t.selecting = false;
                t.rect_drag = None;
                t.dirty = true;
                t.immediate = true;
            }
            Update::SelectArea(enabled) => {
                t.selecting = enabled;
                t.rect_drag = None;
            }
            Update::ClearArea => {
                t.selecting = false;
                t.rect_drag = None;
                t.area = None;
                t.dirty = true;
                t.immediate = true;
            }
            Update::AreaStart(id, point) if t.selecting => {
                t.rect_drag = Some(region::Drag::new(id, point))
            }
            Update::AreaMove(id, point) if t.selecting => {
                if let Some(drag) = &mut t.rect_drag {
                    drag.update(id, point);
                }
            }
            Update::AreaCancel => t.rect_drag = None,
            Update::AreaEnd(id, point) if t.selecting => {
                if let Some(mut drag) = t.rect_drag.take()
                    && drag.update(id, point)
                    && let Some(renderer) = &self.renderer
                    && let (Some(size), Some(layout)) =
                        (renderer.image_size(), renderer.image_layout(zoom))
                    && let Some(area) = drag.area(self.viewport, size, layout)
                {
                    t.area = Some(area);
                    t.full = true;
                    t.selecting = false;
                    t.dirty = true;
                    t.immediate = true;
                }
            }
            Update::Jump => {
                let Some(s) = t.snapshot.as_ref().filter(|s| s.count > 0) else {
                    return Ok(());
                };
                let [x, y] = s.peak_view;
                let Some(r) = &mut self.renderer else {
                    return Ok(());
                };
                let (Some((width, height)), Some((fit, _))) = (r.image_size(), r.scales()) else {
                    return Ok(());
                };
                self.zoom_motion = None;
                let scale = (zoom * fit).max(2.);
                self.magnification = if scale <= 8. {
                    Zoom::Pixels(scale)
                } else {
                    Zoom::Relative(zoom)
                };
                if let Some([w, h, _, _]) = r.image_layout(scale / fit) {
                    r.set_pan((
                        (0.5 - (x as f32 + 0.5) / width as f32) * w,
                        (0.5 - (y as f32 + 0.5) / height as f32) * h,
                    ));
                }
                t.marker = Some([x, y]);
                t.marker_timer = Some(
                    ctx.set_timeout(Duration::from_secs(4), Message::Tools(Update::ClearMarker)),
                );
                if !self.chrome.wide() {
                    self.chrome.narrow_inspector_requested = false;
                }
                _ = self.canvas.request_focus();
                self.draw()?;
            }
            Update::ClearMarker => {
                t.marker = None;
                t.marker_timer = None;
            }
            Update::Report
                if !self.file_actions.busy()
                    && !self.file_actions.modal()
                    && t.report_path.is_none() =>
            {
                let (Some(key), Some(_)) = (&self.current, &t.snapshot) else {
                    return Ok(());
                };
                let path = key.path.clone();
                let v = t.version;
                self.file_actions.busy = ctx.run_window(move |window| {
                    let result =
                        files::actions::choose_analysis_report(window.as_raw() as isize, &path)
                            .map_err(|e| tr!(StatusSaveAsFailedFormat, path.display(), e));
                    Message::Tools(Update::ReportPicked(v, result))
                });
            }
            Update::ReportPicked(v, result) => {
                self.file_actions.busy = false;
                let Some(path) = result? else { return Ok(()) };
                if t.version != v || !t.active || t.snapshot.is_none() {
                    self.file_actions.notify(ctx, tr!(AnalysisReportStopped));
                    return Ok(());
                }
                t.report_path = Some(path);
                if t.snapshot
                    .as_ref()
                    .is_some_and(|s| s.distribution.is_none())
                {
                    // Preserve the luminance results; reduce only the missing density.
                    t.need_gamut = true;
                    if let Some(job) = t.plot_job.take() {
                        job.cancel();
                    }
                    t.version = t.version.wrapping_add(1);
                    let v = t.version;
                    return self.update_analysis(ctx, Update::Capture(v));
                }
                return self.update_analysis(ctx, Update::WriteReport);
            }
            Update::WriteReport => {
                let (Some(path), Some(key), Some(snapshot)) =
                    (t.report_path.take(), &self.current, &t.snapshot)
                else {
                    return Ok(());
                };
                let snapshot = snapshot.clone();
                let source = key.path.clone();
                let full = t.full;
                self.file_actions.busy = true;
                ctx.spawn_background(move |_| {
                    let result = report::write(&source, &path, full, &snapshot)
                        .map_err(|e| tr!(StatusSaveAsFailedFormat, path.display(), e))
                        .map(|()| path);
                    Message::Tools(Update::ReportSaved(result))
                });
            }
            Update::ReportSaved(result) => {
                self.file_actions.busy = false;
                let path = result?;
                self.file_actions
                    .notify(ctx, &tr!(AnalysisHtmlSaved, path.display()));
            }
            Update::ResetAssist => {
                self.moves.split.take();
                t.divider_drag.take();
                t.heatmap = false;
                t.zebra = false;
                t.split = None;
                t.hidden_split = None;
                self.draw()?;
            }
            Update::Compare(true) | Update::Heat(true) | Update::Zebra(true) | Update::Refresh
                if self.current.is_none() => {}
            Update::Zebra(v) if (t.heatmap && t.zebra) != v => {
                t.heatmap = v;
                t.zebra = v;
                self.draw_preserving_analysis()?;
            }
            Update::Threshold(Some(n)) if n.is_finite() => {
                t.threshold = Some(n.clamp(0.01, 10000.) as f32);
                if t.highlight().is_some() {
                    self.draw_preserving_analysis()?;
                }
            }
            Update::Heat(v) if (t.heatmap && !t.zebra) != v => {
                t.heatmap = v;
                t.zebra = false;
                self.draw_preserving_analysis()?;
            }
            Update::Compare(v) if v != t.split.is_some() => {
                self.moves.split.take();
                t.divider_drag.take();
                if v {
                    t.split = Some(t.hidden_split.take().unwrap_or(0.5));
                } else {
                    t.hidden_split = t.split.take();
                }
                self.draw()?;
            }
            Update::Position(v) => {
                // A slider or double-tap reset supersedes an unpresented drag.
                self.moves.split.take();
                if t.split.is_some_and(|s| (s - v).abs() > 0.0001) {
                    t.split = Some(v.clamp(0., 1.));
                    t.readback = None;
                    self.draw_preserving_analysis()?;
                }
            }
            Update::Overlay(enabled) => {
                t.immediate = true;
                t.compare_requested = enabled && self.current.is_some() && self.has_gain
            }
            Update::Layers(layers) if layers.filter < THRESHOLDS.len() => t.set_layers(layers, ctx),
            Update::Refresh => {
                t.immediate = true;
                t.error = None;
                t.dirty = true;
            }
            Update::Capture(v) if t.version == v => {
                t.timer = None;
                t.opening = false;
                let Some(r) = self.renderer.as_ref() else {
                    return Ok(());
                };
                let mode = t.comparing.then_some(if t.base.is_none() {
                    Mode::Sdr
                } else {
                    Mode::Alternate
                });
                let capture = r.capture_area(
                    zoom,
                    mode,
                    t.full && !t.comparing,
                    if t.gpu_failed {
                        Reduction::Cpu
                    } else if t.comparing || t.report_path.is_some() {
                        Reduction::GamutOnly
                    } else if t.need_gamut {
                        Reduction::WithGamut
                    } else {
                        Reduction::Histogram
                    },
                    t.partial.as_deref(),
                    t.area,
                );
                match capture {
                    Ok(pending) => {
                        t.pending = Some(pending);
                        // Map(DO_NOT_WAIT) can finish immediately, especially
                        // for the final small tile. Back off only when busy.
                        t.poll_delay = 1;
                        return self.update_analysis(ctx, Update::Poll(v));
                    }
                    Err(e) => {
                        t.partial = None;
                        t.pending = None;
                        if t.report_path.take().is_some() {
                            t.need_gamut = false;
                            return Err(format!("{} · {e}", tr!(AnalysisError)));
                        }
                        t.error = Some(format!("{} {e}", tr!(PreviewError)));
                    }
                }
            }
            Update::Poll(v) if t.version == v => {
                t.timer = None;
                let (Some(r), Some(request)) = (&self.renderer, &t.pending) else {
                    return Ok(());
                };
                match r.poll_reusing(request, t.partial.as_deref_mut()) {
                    Ok(None) => {
                        t.timer = Some(ctx.set_timeout(
                            Duration::from_millis(t.poll_delay),
                            Message::Tools(Update::Poll(v)),
                        ));
                        t.poll_delay = (t.poll_delay * 2).min(8);
                    }
                    Ok(Some(frame)) => {
                        t.pending = None;
                        let layers = t.layers;
                        let comparing = t.comparing;
                        let supplement = if t.report_path.is_some() {
                            t.snapshot.clone()
                        } else {
                            None
                        };
                        let need_gamut = t.need_gamut;
                        let partial = t.partial.take();
                        t.job = Some(ctx.spawn_background(move |cancel| {
                            Message::Tools(
                                match frame.advance_scope(
                                    partial,
                                    layers,
                                    comparing || supplement.is_some(),
                                    need_gamut,
                                    || cancel.is_cancelled(),
                                ) {
                                    Some(Measurement::More(next)) => Update::Continue(v, next),
                                    Some(Measurement::Density(d)) => {
                                        if let Some(mut s) = supplement {
                                            s.attach_gamut(*d);
                                            Update::Done(v, Some(s))
                                        } else {
                                            Update::Density(v, d)
                                        }
                                    }
                                    Some(Measurement::Complete(s)) => Update::Done(v, Some(s)),
                                    None => Update::Done(v, None),
                                },
                            )
                        }));
                    }
                    Err(_) if request.reduced() && !t.gpu_failed => {
                        t.pending = None;
                        t.gpu_failed = true;
                        return self.update_analysis(ctx, Update::Capture(v));
                    }
                    Err(e) => {
                        t.partial = None;
                        t.pending = None;
                        if t.report_path.take().is_some() {
                            t.need_gamut = false;
                            return Err(format!("{} · {e}", tr!(AnalysisError)));
                        }
                        t.error = Some(format!("{} · {e}", tr!(AnalysisError)));
                    }
                }
            }
            Update::Continue(v, totals) if v == t.version => {
                t.job = None;
                t.partial = Some(totals);
                return self.update_analysis(ctx, Update::Capture(v));
            }
            Update::Density(v, density) if v == t.version && t.comparing => {
                t.job = None;
                // Two sequential captures share the same version. The first
                // readback is released before allocating the second one.
                if let Some(sdr) = t.base.take() {
                    t.pair = Some(Box::new(GamutPair {
                        sdr: sdr.into(),
                        hdr: density.into(),
                        bitmap: None,
                    }));
                    t.redraw_plots(ctx);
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
                t.plot_job = None;
                t.snapshot = snapshot;
                if t.snapshot.is_some() {
                    t.redraw_plots(ctx);
                    if t.report_path.is_some()
                        && t.plot_job.is_none()
                        && t.snapshot
                            .as_ref()
                            .is_some_and(|s| s.distribution.is_some())
                    {
                        return self.update_analysis(ctx, Update::WriteReport);
                    }
                    if t.pointer.get().is_some() {
                        return self.update_analysis(ctx, Update::Probe);
                    }
                }
            }
            Update::OverlayPlot(v, bitmap) if v == t.version => {
                t.plot_job = None;
                if let Some(pair) = &mut t.pair {
                    pair.bitmap = Some(bitmap);
                }
            }
            Update::EmptyPlots(histogram, gamut) => {
                t.empty_job = None;
                t.empty_histogram = Some(histogram);
                t.empty_gamut = Some(gamut);
            }
            Update::Probe => {
                t.probe_timer = None;
                if !t.active || t.comparing || t.pointer.get().is_none() {
                    return Ok(());
                }
                let Some(renderer) = &self.renderer else {
                    return Ok(());
                };
                t.sample_pixel(renderer, zoom, self.viewport_scale, ctx);
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn peak_marker(&self) -> Option<View> {
        let [x, y] = self.tools.marker?;
        let r = self.renderer.as_ref()?;
        let (width, height) = r.image_size()?;
        let [w, h, left, top] = r.image_layout(self.zoom())?;
        let u = left + w * (x as f32 + 0.5) / width as f32;
        let v = top + h * (y as f32 + 0.5) / height as f32;
        if !(0.0..=1.0).contains(&u) || !(0.0..=1.0).contains(&v) {
            return None;
        }
        let dx = f64::from(u) * self.viewport.0;
        let dy = f64::from(v) * self.viewport.1;
        Some(
            Border::new()
                .automation_id("PeakPixelMarker")
                .is_hit_test_visible(false)
                .horizontal_alignment(HorizontalAlignment::Left)
                .vertical_alignment(VerticalAlignment::Top)
                .margin(Thickness::new(dx - 12., dy - 12., 0., 0.))
                .width(24.)
                .height(24.)
                .corner_radius(12.)
                .border_thickness(2.)
                .border_brush(Color::argb(255, 0, 0, 0))
                .content(
                    Border::new()
                        .corner_radius(10.)
                        .border_thickness(2.)
                        .border_brush(Color::argb(255, 255, 255, 255)),
                )
                .into(),
        )
    }

    pub(super) fn divider(&self, ctx: &ViewContext<Self>, position: f32) -> View {
        let Some(rect) = self
            .renderer
            .as_ref()
            .and_then(|r| r.comparison_rect(self.zoom()))
        else {
            return Grid::new().into();
        };
        let (width, height) = self.viewport;
        let left = width * f64::from(rect.left);
        let right = width * f64::from(rect.right);
        let top = height * f64::from(rect.top);
        let bottom_margin = height * (1. - f64::from(rect.bottom));
        let center = width * f64::from(rect.divider(position));
        let marker_left = center - 16.;
        let moves = self.moves.clone();
        let sender = ctx.sender();
        let arrow = |glyph: &'static str| {
            FontIcon::new()
                .foreground(Color::argb(255, 255, 255, 255))
                .glyph(glyph)
                .font_size(10.)
        };
        let pressed = self.tools.divider_drag.clone();
        let moving = pressed.clone();
        let released = pressed.clone();
        let lost = pressed.clone();
        let canceled = pressed.clone();
        let marker = Border::new()
            .width(32.)
            .horizontal_alignment(HorizontalAlignment::Left)
            .background(Color::argb(1, 0, 0, 0))
            .capture_pointer_on_press(true)
            .margin(Thickness::new(marker_left, top, 0., bottom_margin))
            .automation_id("ComparisonDivider")
            .automation_name(tr!(AnalysisComparisonSlider))
            .on_double_tapped(ctx.callback(|()| Message::Tools(Update::Position(0.5))))
            // The pointer object can change across WinUI events for one
            // contact. Track its stable ID after CapturePointer succeeds.
            .on_pointer_pressed(RoutedCallback::new(move |p: PointerEventInfo| {
                if p.is_left_button_pressed && p.capture_succeeded == Some(true) {
                    pressed.set(Some(p.pointer_id));
                    return true;
                }
                false
            }))
            .on_pointer_released(RoutedCallback::new(move |p: PointerEventInfo| {
                if released.get() == Some(p.pointer_id) {
                    released.take();
                    return true;
                }
                false
            }))
            .on_pointer_capture_lost(move || {
                lost.take();
            })
            .on_pointer_canceled(move || {
                canceled.take();
            })
            .on_pointer_moved(move |p: PointerEventInfo| {
                if moving.get() == Some(p.pointer_id) && p.is_left_button_pressed {
                    // The canvas starts at the window's left edge. A rapid drag
                    // can deliver another move before the handle is laid out.
                    let x = p.window_x - left;
                    let fraction = (x / (right - left).max(1.)).clamp(0., 1.);
                    if moves.split.replace(Some(fraction as f32)).is_none()
                        && !moves.observing.get()
                    {
                        _ = sender.send(Message::RequestFrame);
                    }
                }
            })
            .content(
                Grid::new().children((
                    Border::new()
                        .width(3.)
                        .horizontal_alignment(HorizontalAlignment::Center)
                        .background(Color::argb(102, 0, 0, 0)),
                    Border::new()
                        .width(1.)
                        .horizontal_alignment(HorizontalAlignment::Center)
                        .background(Color::argb(230, 255, 255, 255)),
                    Border::new()
                        .height(32.)
                        .vertical_alignment(VerticalAlignment::Center)
                        .corner_radius(16.)
                        .border_thickness(1.)
                        .border_brush(Color::argb(217, 255, 255, 255))
                        .background(Color::argb(240, 32, 33, 36))
                        .content(
                            StackPanel::new()
                                .orientation(Orientation::Horizontal)
                                .horizontal_alignment(HorizontalAlignment::Center)
                                .spacing(4.)
                                .children((arrow("\u{e76b}"), arrow("\u{e76c}"))),
                        ),
                )),
            );
        let badge = |x: f64, label: &'static str| {
            Border::new()
                .horizontal_alignment(HorizontalAlignment::Left)
                .vertical_alignment(VerticalAlignment::Top)
                .margin(Thickness::new(x, top + 12., 0., 0.))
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
        let mut items = vec![marker.tooltip(tr!(ComparisonDividerToolTip))];
        if center - left >= 64. {
            items.push(badge(center - 56., "SDR").into());
        }
        if right - center >= 64. {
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
                .is_enabled(self.current.is_some() && self.has_gain && !self.tools.analyzing())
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
            self.shortcut_scope(
                FocusKind::Adjust,
                ComboBox::new()
                    .automation_id("GamutDarkFilter")
                    .is_enabled(!self.tools.analyzing())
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
                    })),
            )
            .into(),
        );
        items.push(
            CheckBox::new()
                .automation_id("GamutNonPhysicalToggle")
                .horizontal_alignment(HorizontalAlignment::Stretch)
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

    fn comparison_legend(&self, ctx: &ViewContext<Self>) -> View {
        let layers = self.tools.layers;
        let [sdr, hdr, overlap] = layers.colors();
        let label = |[r, g, b]: [u8; 3], name: &'static str, spacing| {
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(spacing)
                .vertical_alignment(VerticalAlignment::Center)
                .children((
                    Ellipse::new()
                        .width(8.)
                        .height(8.)
                        .fill(Color::argb(255, r, g, b)),
                    TextBlock::new()
                        .text(name)
                        .font_size(12.)
                        .text_wrapping(TextWrapping::Wrap),
                ))
        };
        let source = |i: usize, id: &'static str, name: &'static str, color| {
            let (description, tip) = if i == 0 {
                ("SDR Base", "SDR Base")
            } else {
                ("HDR Alternate Image", "HDR · Alternate Image")
            };
            ToggleButton::new()
                .grid_column(i as i32)
                .min_width(0.)
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .automation_id(id)
                .automation_name(description)
                .is_checked(layers.sources[i])
                .content(label(color, name, 8.))
                .on_is_checked_changed(ctx.callback(move |v: Option<bool>| {
                    let mut changed = layers;
                    changed.sources[i] = v.unwrap_or(false);
                    Message::Tools(Update::Layers(changed))
                }))
                .tooltip(tip)
        };
        Grid::new()
            .automation_id("GamutComparisonLegend")
            .columns([GridLength::STAR, GridLength::STAR, GridLength::Auto])
            .column_spacing(8.)
            .children((
                source(0, "GamutSdrLayerToggle", "SDR", sdr),
                source(1, "GamutAlternateLayerToggle", "HDR", hdr),
                label(overlap, tr!(GamutComparisonOverlap_Text), 4.).grid_column(2),
            ))
            .into()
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
        if self.tools.report_path.is_some() {
            return tr!(AnalysisReportWorking);
        }
        if self.tools.full && !self.tools.comparing && self.tools.analyzing() {
            return tr!(AnalysisWorking);
        }
        status_message(
            self.tab,
            self.current.is_some(),
            self.tools.analyzing(),
            self.tools.error.as_deref(),
        )
    }

    fn gamut_view(&self, ctx: &ViewContext<Self>, items: &mut Vec<View>) {
        let t = &self.tools;
        let layers = t.layers;
        let (bitmap, summary) = if t.comparing {
            t.pair
                .as_ref()
                .filter(|pair| pair.bitmap.is_some())
                .map(|pair| {
                    let sdr = classification(pair.sdr.counts(layers.filter));
                    let hdr = classification(pair.hdr.counts(layers.filter));
                    (pair.bitmap.clone(), format!("SDR: {sdr}\nHDR: {hdr}"))
                })
        } else {
            t.snapshot.as_ref().and_then(|snapshot| {
                Some((
                    Some(snapshot.gamut.clone()),
                    classification(snapshot.distribution.as_ref()?.counts(layers.filter)),
                ))
            })
        }
        .unwrap_or_else(|| (t.empty_gamut.clone(), self.analysis_status().into()));
        // Keep the marker next to the data it describes and the controls
        // below the plot at stable indices when the layer is toggled.
        let mut plot = vec![self.xy_plot(bitmap, t.comparing)];
        if layers.non_physical {
            plot.push(
                Grid::new()
                    .columns([GridLength::Auto, GridLength::STAR])
                    .column_spacing(8.)
                    .children((
                        FontIcon::new()
                            .glyph("\u{e711}")
                            .font_size(12.)
                            .foreground(ThemeBrush::SystemCritical),
                        caption(tr!(GamutNonPhysicalSample)).grid_column(1),
                    ))
                    .into(),
            );
        }
        items.push(StackPanel::new().spacing(4.).children(plot).into());
        // Show the legend as soon as comparison is selected, including while
        // the two captures are in flight. Inserting it only after readback
        // would replace the following positional controls and their flyouts.
        if t.comparing {
            items.push(self.comparison_legend(ctx));
        }
        self.gamut_boundaries(ctx, items);
        items.push(caption(summary).automation_id("GamutSummaryText").into());
        let shares = if let Some(pair) = &t.pair {
            Some(format!(
                "SDR  {}\nHDR  {}",
                gamut_shares(pair.sdr.counts(layers.filter)),
                gamut_shares(pair.hdr.counts(layers.filter))
            ))
        } else {
            t.snapshot
                .as_ref()
                .and_then(|s| s.distribution.as_ref())
                .map(|d| gamut_shares(d.counts(layers.filter)))
        };
        if let Some(text) = shares {
            items.push(
                StackPanel::new()
                    .spacing(4.)
                    .children((
                        TextBlock::new()
                            .text(tr!(AnalysisGamutShare))
                            .font_weight(FontWeight::SEMI_BOLD)
                            .text_wrapping(TextWrapping::Wrap),
                        caption(text).opacity(1.).automation_id("GamutPixelShares"),
                        caption(tr!(AnalysisGamutHelp)),
                    ))
                    .into(),
            );
        }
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
            // The first background plot initializes the CIE diagram. Avoid
            // starting it (or blocking on its OnceLock) from a pointer event.
            if (t.empty_gamut.is_some() || t.snapshot.is_some()) && !gamut::physical(point) {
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
                    self.selectable_text(
                        TextBlock::new()
                            .text(note)
                            .text_wrapping(TextWrapping::Wrap)
                            .automation_id("ChromaticitySampleText"),
                    ),
                    caption(membership).automation_id("ChromaticityGamutText"),
                ))
                .into(),
        );
    }

    pub(super) fn analysis_panel(&self, ctx: &ViewContext<Self>) -> Vec<View> {
        let t = &self.tools;
        let gamut = self.tab == 2;
        if self.current.is_none() {
            return vec![
                StackPanel::new()
                    .margin(Thickness::xy(8., 24.))
                    .spacing(16.)
                    .children((
                        TextBlock::new()
                            .automation_id(if gamut {
                                "GamutSummaryText"
                            } else {
                                "HistogramEmptyText"
                            })
                            .text(tr!(AnalysisPrompt))
                            .text_wrapping(TextWrapping::Wrap)
                            .text_alignment(TextAlignment::Center)
                            .horizontal_alignment(HorizontalAlignment::Center),
                        Button::new()
                            .automation_id("AnalysisOpenButton")
                            .horizontal_alignment(HorizontalAlignment::Center)
                            .content(tr!(ToolbarOpenImage))
                            .on_click(ctx.callback(|()| Message::Action(Action::Open))),
                    ))
                    .into(),
            ];
        }
        let title = if gamut {
            tr!(GamutDistributionTitle_Text)
        } else {
            tr!(HistogramTitle_Text)
        };
        let subtitle = if !t.comparing && t.area.is_some() {
            tr!(AnalysisArea)
        } else if t.full && !t.comparing {
            tr!(AnalysisSourceScope)
        } else if !gamut {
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
                    .is_enabled(!t.analyzing())
                    .on_click(ctx.callback(|()| Message::Tools(Update::Refresh)))
                    .tooltip(if gamut {
                        tr!(GamutRefreshToolTip)
                    } else {
                        tr!(HistogramRefreshToolTip)
                    }),
                )),
        )];
        let scope_label = if !t.comparing && t.area.is_some() {
            tr!(AnalysisSourceScope)
        } else {
            tr!(AnalysisOriginal)
        };
        items.push(
            CheckBox::new()
                .automation_id("FullResolutionAnalysis")
                .automation_name(scope_label)
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .content(
                    TextBlock::new()
                        .text(scope_label)
                        .text_wrapping(TextWrapping::Wrap),
                )
                .is_checked(t.full && !t.comparing)
                .is_enabled(!t.comparing && t.report_path.is_none())
                .on_is_checked_changed(
                    ctx.callback(|v: Option<bool>| {
                        Message::Tools(Update::Scope(v.unwrap_or(false)))
                    }),
                )
                .tooltip(tr!(AnalysisSourceHelp)),
        );
        if !t.comparing
            && let Some(area) = t.area
        {
            items.push(
                caption(region::label(area))
                    .automation_id("AnalysisAreaText")
                    .into(),
            );
        }
        if gamut {
            self.gamut_options(ctx, &mut items);
            self.gamut_view(ctx, &mut items);
            items.push(self.gamut_about());
            return items;
        }
        self.histogram_view(t.snapshot.as_deref(), &mut items);
        let summary = t
            .snapshot
            .as_ref()
            .map(|s| {
                if t.full {
                    tr!(AnalysisSourcePixels, count(s.count))
                } else {
                    tr!(AnalysisPixelCountFormat, count(s.count))
                }
            })
            .unwrap_or_else(|| self.analysis_status().into());
        items.push(caption(summary).automation_id("AnalysisSummary").into());
        self.region_controls(ctx, &mut items);
        if t.report_path.is_some() {
            items.push(
                caption(tr!(AnalysisReportWorking))
                    .automation_id("AnalysisReportStatus")
                    .into(),
            );
        }
        let histogram = StackPanel::new().spacing(12.).children(items);
        let valid = t.snapshot.as_ref().filter(|s| s.count > 0);
        let rows = HIGHLIGHTS
            .into_iter()
            .enumerate()
            .map(|(index, nits)| {
                let share =
                    valid.map_or_else(|| "—".into(), |s| percentage(s.highlights[index], s.count));
                View::from(
                    caption(format!("≥{nits} nits   {share}"))
                        .opacity(1.)
                        .grid_row((index / 2) as i32)
                        .grid_column((index % 2) as i32),
                )
            })
            .collect::<Vec<_>>();
        let mut jump = tr!(AnalysisPeakJump).to_string();
        if let Some(s) = valid {
            let [x, y] = s.peak_pixel;
            jump.push_str(&format!("  ({x}, {y})"));
        }
        let highlights = StackPanel::new().spacing(8.).children((
            TextBlock::new()
                .text(tr!(AnalysisHighlightShare))
                .font_weight(FontWeight::SEMI_BOLD),
            Grid::new()
                .automation_id("AnalysisHighlights")
                .columns([GridLength::STAR; 2])
                .rows([GridLength::Auto; 2])
                .column_spacing(6.)
                .row_spacing(4.)
                .children(rows),
            Button::new()
                .automation_id("FindPeakPixelButton")
                .automation_name(jump.clone())
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .is_enabled(valid.is_some())
                .content(
                    TextBlock::new()
                        .text(jump)
                        .text_wrapping(TextWrapping::Wrap),
                )
                .on_click(ctx.callback(|()| Message::Tools(Update::Jump))),
            Button::new()
                .automation_id("ExportAnalysisReportButton")
                .automation_name(tr!(AnalysisSaveHtml))
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .is_enabled(
                    valid.is_some()
                        && t.report_path.is_none()
                        && !self.file_actions.busy()
                        && !self.file_actions.modal(),
                )
                .content(
                    TextBlock::new()
                        .text(tr!(AnalysisSaveHtml))
                        .text_wrapping(TextWrapping::Wrap),
                )
                .on_click(ctx.callback(|()| Message::Tools(Update::Report))),
        ));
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
                t.heatmap && !t.zebra,
                Update::Heat,
            )
            .content(tr!(AnalysisLuminanceHeatmap))
            .is_enabled(t.heatmap || (self.current.is_some() && t.split.is_none()))
            .into(),
        );
        items.push(
            toggle(
                "HighlightZebraToggle",
                tr!(AnalysisZebra),
                t.highlight().is_some(),
                Update::Zebra,
            )
            .content(
                TextBlock::new()
                    .text(tr!(AnalysisZebra))
                    .text_wrapping(TextWrapping::Wrap),
            )
            .is_enabled(t.highlight().is_some() || t.split.is_none())
            .into(),
        );
        if let Some(nits) = t.highlight() {
            let field = NumberBox::new()
                .automation_id("HighlightThresholdBox")
                .automation_name(tr!(AnalysisThreshold))
                .header(tr!(AnalysisThreshold))
                .minimum(0.01)
                .maximum(10000.)
                .small_change(50.)
                .value(f64::from(nits))
                .spin_button_placement_mode(NumberBoxSpinButtonPlacementMode::Inline)
                .on_value_changed(ctx.callback(|n| Message::Tools(Update::Threshold(n))));
            items.push(self.shortcut_scope(FocusKind::Text, field).into());
        }
        let heatmap_unavailable = self
            .renderer
            .as_ref()
            .is_some_and(Renderer::heatmap_unavailable);
        if let Some(notice) = heatmap_notice(t.heatmap, t.split.is_some(), heatmap_unavailable) {
            items.push(
                caption(notice)
                    .automation_id("LuminanceHeatmapSuspendedText")
                    .into(),
            );
        } else if t.heatmap && !t.zebra {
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
                                    .width(13.)
                                    .height(13.)
                                    .corner_radius(2.)
                                    .vertical_alignment(VerticalAlignment::Center)
                                    .background(Color::argb(255, r, g, b)),
                                caption(label).opacity(1.),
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
            let position = Grid::new()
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
                        .automation_name(tr!(AnalysisCenterComparison_Content))
                        .on_click(ctx.callback(|()| Message::Tools(Update::Position(0.5))))
                        .tooltip(tr!(AnalysisCenterComparisonToolTip)),
                ));
            let slider = self.shortcut_scope(
                FocusKind::Adjust,
                Slider::new()
                    .automation_id("ComparisonSlider")
                    .automation_name(tr!(AnalysisComparisonSlider))
                    .minimum(0.)
                    .maximum(100.)
                    .value((v * 100.) as f64)
                    .step_frequency(1.)
                    .on_value_changed(
                        ctx.callback(|v: f64| Message::Tools(Update::Position(v as f32 / 100.))),
                    ),
            );
            let controls = StackPanel::new().spacing(4.).children((position, slider));
            items.push(
                self.panels
                    .comparison
                    .apply(
                        Border::new()
                            .automation_id("ComparisonControls")
                            .content(controls),
                        8.,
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
                    self.selectable_text(
                        caption(sample).automation_id("PixelSampleText").opacity(1.),
                    )
                    .padding(12.)
                    .background(ThemeBrush::CardBackground)
                    .corner_radius(4.),
                ))
                .into(),
            highlights.into(),
            self.waveform_view(t.snapshot.as_deref()),
            self.histogram_about(),
        ]
    }
}

fn status_message(tab: usize, loaded: bool, analyzing: bool, error: Option<&str>) -> &str {
    if tab == 2 && !loaded {
        return tr!(AnalysisNotReady);
    }
    error.unwrap_or_else(|| {
        if !loaded {
            tr!(AnalysisNotReady)
        } else if analyzing {
            tr!(AnalysisAnalyzingPreview)
        } else if tab == 2 {
            tr!(GamutSummaryText_Text)
        } else {
            tr!(AnalysisSummary_Text)
        }
    })
}

fn heatmap_notice(heatmap: bool, split: bool, unavailable: bool) -> Option<&'static str> {
    if !heatmap {
        None
    } else if split {
        Some(tr!(AnalysisLuminanceHeatmapSplit))
    } else if unavailable {
        Some(tr!(AnalysisLuminanceHeatmapUnavailable))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_comparison_bypasses_cached_snapshot_sampling() {
        assert!(Tools::allows_snapshot_cache(None, true));
        assert!(!Tools::allows_snapshot_cache(None, false));
        assert!(!Tools::allows_snapshot_cache(Some(0.5), true));
        assert!(!Tools::allows_snapshot_cache(Some(0.0), true));
    }

    #[test]
    fn heatmap_notice_handles_split_and_unavailable_states() {
        assert_eq!(heatmap_notice(false, false, false), None);
        assert_eq!(heatmap_notice(false, true, true), None);
        assert_eq!(heatmap_notice(true, false, false), None);
        assert_eq!(
            heatmap_notice(true, true, true),
            Some(tr!(AnalysisLuminanceHeatmapSplit))
        );
        assert_eq!(
            heatmap_notice(true, false, true),
            Some(tr!(AnalysisLuminanceHeatmapUnavailable))
        );
    }

    #[test]
    fn analysis_status_distinguishes_empty_analyzing_idle_and_error() {
        assert_eq!(status_message(1, false, false, None), tr!(AnalysisNotReady));
        assert_eq!(status_message(2, false, false, None), tr!(AnalysisNotReady));
        assert_eq!(status_message(1, false, false, Some("err")), "err");
        assert_eq!(
            status_message(2, false, false, Some("err")),
            tr!(AnalysisNotReady)
        );
        assert_eq!(
            status_message(1, true, true, None),
            tr!(AnalysisAnalyzingPreview)
        );
        assert_eq!(
            status_message(1, true, false, None),
            tr!(AnalysisSummary_Text)
        );
        assert_eq!(
            status_message(2, true, false, None),
            tr!(GamutSummaryText_Text)
        );
    }
}
