use super::*;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use windows::{
    Win32::Globalization::{GetLocaleInfoEx, LOCALE_SDECIMAL},
    core::PCWSTR,
};

const MIN_SCALE: f32 = 0.01;
const MAX_SCALE: f32 = 8.;

// The release uses the regional number format, independently of the UI language.
fn decimal_separator() -> &'static str {
    static SEPARATOR: OnceLock<String> = OnceLock::new();
    SEPARATOR.get_or_init(|| {
        let mut buffer = [0u16; 16];
        // A null locale selects the user's defaults. The length includes the terminator.
        let len = unsafe { GetLocaleInfoEx(PCWSTR::null(), LOCALE_SDECIMAL, Some(&mut buffer)) };
        if len > 1 {
            String::from_utf16_lossy(&buffer[..len as usize - 1])
        } else {
            ".".into()
        }
    })
}

fn zoom_label(percentage: f64, separator: &str) -> String {
    // Match the 0.# format, including rounding a midpoint away from zero.
    let tenths = (percentage * 10.).round() as u64;
    let (whole, fraction) = (tenths / 10, tenths % 10);
    if fraction == 0 {
        format!("{whole}%")
    } else {
        format!("{whole}{separator}{fraction}%")
    }
}

/// Fit and fill follow the viewport. A specific percentage follows the
/// source pixels even if the window is resized or changes DPI.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Zoom {
    #[default]
    Fit,
    Fill,
    Pixels(f32),
    // In fullscreen crop mode the release preserves the ratio to Fit.
    // The new viewport can take the displayed percentage beyond slider limits.
    Relative(f32),
}

impl Zoom {
    pub fn scale(self, (fit, fill): (f32, f32)) -> f32 {
        match self {
            Self::Fit => fit,
            Self::Fill => fill,
            Self::Pixels(scale) => scale.clamp(MIN_SCALE, MAX_SCALE),
            Self::Relative(ratio) => fit * ratio,
        }
    }

    fn at_scale(scale: f32, fit: f32) -> Self {
        if (MIN_SCALE..=MAX_SCALE).contains(&scale) {
            Self::Pixels(scale)
        } else {
            Self::Relative(scale / fit)
        }
    }

    fn adjusted(self, scales: (f32, f32), factor: f32) -> Self {
        let before = self.scale(scales);
        // Allow the trip back from an automatic scale one gesture at a
        // time. A gesture in the other direction must preserve Fit/Fill.
        let next = (before * factor).clamp(MIN_SCALE.min(before), MAX_SCALE.max(before));
        if next == before {
            self
        } else {
            Self::at_scale(next, scales.0)
        }
    }
}

// Match Presentation/ViewerMotion.cs. Elapsed time, rather than a frame
// count, determines the position on displays with different refresh rates.
const ZOOM_DURATION: Duration = Duration::from_millis(140);
const FRAME_DELAY: Duration = Duration::from_millis(8);

#[derive(Clone, Copy, Debug, PartialEq)]
struct Pose {
    scale: f32,
    pan: (f32, f32),
}

impl Pose {
    fn anchored(self, scale: f32, point: (f32, f32)) -> Self {
        let ratio = scale / self.scale;
        let axis = |pan, anchor| pan * ratio + anchor * (1. - ratio);
        Self {
            scale,
            pan: (axis(self.pan.0, point.0), axis(self.pan.1, point.1)),
        }
    }
}

#[derive(Clone, Copy)]
struct Transition {
    start: Instant,
    from: Pose,
    to: Pose,
}

impl Transition {
    fn sample(self, now: Instant) -> Pose {
        let elapsed = now.saturating_duration_since(self.start);
        if elapsed >= ZOOM_DURATION {
            return self.to;
        }
        let remaining = 1. - elapsed.as_secs_f32() / ZOOM_DURATION.as_secs_f32();
        let t = 1. - remaining.powi(3);
        let lerp = |a: f32, b: f32| a + (b - a) * t;
        Pose {
            scale: lerp(self.from.scale, self.to.scale),
            pan: (
                lerp(self.from.pan.0, self.to.pan.0),
                lerp(self.from.pan.1, self.to.pan.1),
            ),
        }
    }

    fn retarget(&mut self, now: Instant, to: Pose) {
        if self.to != to {
            *self = Self {
                start: now,
                from: self.sample(now),
                to,
            };
        }
    }
}

pub(super) struct Motion {
    path: Transition,
    first_presentation: Instant,
    displayed: f32,
}

impl Viewer {
    fn scales(&self) -> (f32, f32) {
        self.renderer
            .as_ref()
            .and_then(Renderer::scales)
            .unwrap_or((1., 1.))
    }

    // Keep the destination in magnification so rapid input accumulates
    // against it. Rendering, analysis, panning and the slider see this frame.
    pub(super) fn zoom(&self) -> f32 {
        let scales = self.scales();
        self.zoom_motion.as_ref().map_or_else(
            || self.magnification.scale(scales),
            |motion| motion.displayed,
        ) / scales.0
    }

    pub(super) fn system_animations() -> bool {
        windows::UI::ViewManagement::UISettings::new()
            .and_then(|settings| settings.AnimationsEnabled())
            .unwrap_or(true)
    }

    pub(super) fn finish_zoom(&mut self) {
        if let Some(motion) = self.zoom_motion.take()
            && let Some(renderer) = &mut self.renderer
        {
            renderer.set_pan(motion.path.to.pan);
        }
    }

    // A pinch or drag takes over from the image actually under the fingers.
    pub(super) fn interrupt_zoom(&mut self) {
        if let Some(motion) = self.zoom_motion.take() {
            self.magnification = Zoom::at_scale(motion.displayed, self.scales().0);
        }
    }

    pub(super) fn zoom_frame(&mut self) -> Result<(), String> {
        let Some(mut motion) = self.zoom_motion.take() else {
            return Ok(());
        };
        let now = self.frame_now();
        let frame = if self.animations_enabled && self.page == Page::Image {
            motion.path.sample(now.max(motion.first_presentation))
        } else {
            motion.path.to
        };
        if let Some(renderer) = &mut self.renderer {
            renderer.set_pan(frame.pan);
        }
        if frame != motion.path.to {
            motion.displayed = frame.scale;
            self.zoom_motion = Some(motion);
        }
        self.draw()
    }

    pub(super) fn set_zoom_target(
        &mut self,
        animate: bool,
        next: Zoom,
        anchor: (f32, f32),
    ) -> Result<(), String> {
        self.locked_anchor = None;
        let scales = self.scales();
        let now = self.frame_now();
        let Some(renderer) = &self.renderer else {
            return Ok(());
        };
        let from = Pose {
            scale: self
                .zoom_motion
                .as_ref()
                .map_or_else(|| self.magnification.scale(scales), |m| m.displayed),
            pan: renderer.pan(),
        };
        let scale = next.scale(scales);
        let to = match next {
            Zoom::Fit | Zoom::Fill => Pose {
                scale,
                pan: (0., 0.),
            },
            Zoom::Pixels(_) | Zoom::Relative(_) => from.anchored(scale, anchor),
        };
        if animate && self.zoom_motion.as_ref().is_some_and(|m| m.path.to == to) {
            self.magnification = next;
            return Ok(());
        }
        // Intermediate scales of a compacted image would require another
        // decode. Keep its two exact cached views available even on a locked file.
        let immediate =
            renderer.has_fit_frame() || self.loading || self.live.active() || self.comparing();
        self.magnification = next;
        self.error = None;
        if animate && from != to && !immediate && self.animations_enabled {
            if let Some(motion) = &mut self.zoom_motion {
                // Never postpone the pending frame during a burst of wheel input.
                // Coalesce any inputs that arrived before the first
                // presentation at the same instant, without rewinding it.
                motion.path.retarget(now.max(motion.first_presentation), to);
                return Ok(());
            }
            // Submit the first visible step for the upcoming presentation
            // without waiting for a dispatcher timer to give input feedback.
            let path = Transition {
                start: now,
                from,
                to,
            };
            let first_presentation = now + FRAME_DELAY;
            let first = path.sample(first_presentation);
            self.renderer.as_mut().unwrap().set_pan(first.pan);
            self.zoom_motion = Some(Motion {
                path,
                first_presentation,
                displayed: first.scale,
            });
            return self.draw();
        }
        self.zoom_motion = None;
        self.renderer.as_mut().unwrap().set_pan(to.pan);
        self.draw()
    }

    pub(super) fn slide_zoom(&mut self, value: f32) -> Result<(), String> {
        if self.current.is_none() {
            return Ok(());
        }
        self.set_zoom_target(false, Zoom::Pixels(value), (0., 0.))
    }

    pub(super) fn change_zoom(&mut self, action: Action) -> Result<(), String> {
        if self.current.is_none() {
            return Ok(());
        }
        let next = match action {
            Action::Zoom(delta) => self
                .magnification
                .adjusted(self.scales(), 1.25f32.powi(delta)),
            Action::Scale(mode) => mode,
            _ => return Ok(()),
        };
        if matches!(action, Action::Zoom(_)) && next == self.magnification {
            return Ok(());
        }
        self.set_zoom_target(true, next, (0., 0.))
    }

    pub(super) fn wheel_zoom(&mut self, delta: i32, point: (f64, f64)) -> Result<(), String> {
        let next = self
            .magnification
            .adjusted(self.scales(), 1.06f32.powf(delta as f32 / 120.));
        if next == self.magnification {
            return Ok(());
        }
        if self.comparing() {
            return self.pair_zoom(next, point, point, point.0 < self.viewport.0 / 2.);
        }
        let anchor = (
            (point.0 / self.viewport.0) as f32 - 0.5,
            (point.1 / self.viewport.1) as f32 - 0.5,
        );
        self.set_zoom_target(true, next, anchor)
    }

    pub(super) fn zoom_around(
        &mut self,
        factor: f32,
        from: (f64, f64),
        to: (f64, f64),
        left: bool,
    ) -> Result<(), String> {
        let scales = self.scales();
        let before = self.magnification.scale(scales);
        let next = self.magnification.adjusted(scales, factor);
        // A pinch can still translate the image at either scale limit.
        if next == self.magnification && from == to {
            return Ok(());
        }
        if self.comparing() {
            return self.pair_zoom(next, from, to, left);
        }
        self.locked_anchor = None;
        self.magnification = next;
        let ratio = next.scale(scales) / before;
        if let Some(renderer) = &mut self.renderer {
            let anchor = |start: f64, end: f64, length: f64| {
                let old = (start / length) as f32 - 0.5;
                let new = (end / length) as f32 - 0.5;
                new - old * ratio
            };
            renderer.scale_pan(ratio);
            renderer.pan_by(
                anchor(from.0, to.0, self.viewport.0),
                anchor(from.1, to.1, self.viewport.1),
            );
        }
        self.draw()
    }

    pub(super) fn zoom_percent(&self) -> f64 {
        if let Some(motion) = &self.zoom_motion {
            return f64::from(motion.displayed * 100.);
        }
        let scale = self.magnification.scale(self.scales());
        if self.magnification == Zoom::Fit {
            self.renderer
                .as_ref()
                .and_then(Renderer::fit_scale)
                .unwrap_or(scale as f64)
                * 100.
        } else {
            (scale * 100.) as f64
        }
    }

    pub(super) fn zoom_controls(&self, ctx: &ViewContext<Self>) -> StackPanel {
        let percentage = self.zoom_percent();
        let loaded = self.current.is_some();
        let label = if !loaded {
            "—".into()
        } else {
            zoom_label(percentage, decimal_separator())
        };
        let choice = |key: &'static str, name: &'static str, mode| {
            if loaded && self.magnification == mode {
                MenuItem::item(key, format!("✓  {name}"))
            } else {
                MenuItem::item(key, name)
            }
        };
        let menu = Menu::new(
            [
                choice("fit", tr!(FitShortcut), Zoom::Fit),
                choice("actual", tr!(ActualShortcut), Zoom::Pixels(1.)),
                choice("fill", tr!(FillCanvas), Zoom::Fill),
                MenuItem::separator("sep"),
                choice("25", "25%", Zoom::Pixels(0.25)),
                choice("50", "50%", Zoom::Pixels(0.50)),
                choice("200", "200%", Zoom::Pixels(2.00)),
                choice("400", "400%", Zoom::Pixels(4.00)),
                choice("800", "800%", Zoom::Pixels(8.00)),
            ],
            ctx.callback(|key: windows_reactor::Key| {
                let mode = match key.as_str().unwrap_or_default() {
                    "fit" => Zoom::Fit,
                    "fill" => Zoom::Fill,
                    "actual" => Zoom::Pixels(1.),
                    value => Zoom::Pixels(value.parse::<f32>().unwrap_or(100.) / 100.),
                };
                Message::Action(Action::Scale(mode))
            }),
        );
        let button = |glyph, label, id, action, enabled| {
            chrome::icon(glyph, label, id)
                .is_enabled(loaded && enabled)
                .on_click(ctx.callback(move |()| Message::Action(action)))
                .tooltip(label)
        };
        let zoom_tip = if !loaded {
            tr!(ViewerZoom)
        } else {
            match self.magnification {
                Zoom::Fit => tr!(ZoomModeFit),
                Zoom::Fill => tr!(ZoomModeFill),
                Zoom::Pixels(_) | Zoom::Relative(_) => tr!(ViewerZoom),
            }
        };
        let show_mode = loaded
            && matches!(self.magnification, Zoom::Fit | Zoom::Fill)
            && self.chrome.width >= 560.;
        let mut readout = Vec::<View>::new();
        if show_mode {
            readout.push(
                TextBlock::new()
                    .automation_id("ZoomModeText")
                    .text(zoom_tip)
                    .font_size(12.)
                    .max_width(68.)
                    .text_trimming(TextTrimming::CharacterEllipsis)
                    .into(),
            );
        }
        readout.push(
            TextBlock::new()
                .automation_id("ZoomLevelText")
                .text(&label)
                .font_size(12.)
                .into(),
        );
        let mut tools = vec![
            button(
                "\u{e9a6}",
                tr!(FitCanvas),
                "ZoomFitButton",
                Action::Scale(Zoom::Fit),
                self.magnification != Zoom::Fit,
            ),
            DropDownButton::new()
                .is_enabled(loaded)
                .min_width(104.)
                .height(32.)
                .automation_name(format!("{zoom_tip}: {label}"))
                .automation_id("ZoomMenuButton")
                .content(
                    StackPanel::new()
                        .orientation(Orientation::Horizontal)
                        .spacing(6.)
                        .children(readout),
                )
                .menu(menu)
                .tooltip(zoom_tip),
        ];
        let width = self.chrome.width;
        if width >= 560. {
            tools.push(button(
                "\u{e71f}",
                tr!(ZoomOutShortcut),
                "ZoomOutButton",
                Action::Zoom(-1),
                percentage > 1.01,
            ));
        }
        if width >= 760. {
            tools.push(
                self.stepped_slider(
                    ctx,
                    Message::ZoomSliderStep,
                    Slider::new()
                        .is_enabled(loaded && (1.0..=800.).contains(&percentage))
                        .width(140.)
                        .minimum(1_f64.min(percentage))
                        .maximum(800_f64.max(percentage))
                        .step_frequency(1.)
                        .value(percentage)
                        .vertical_alignment(VerticalAlignment::Center)
                        .automation_id("ZoomSlider")
                        .automation_name(tr!(ZoomPercent))
                        .on_value_changed(
                            ctx.callback(|v: f64| Message::ZoomSlider(v as f32 / 100.)),
                        ),
                )
                .tooltip(tr!(ViewerZoom)),
            );
        }
        if width >= 560. {
            tools.push(button(
                "\u{e8a3}",
                tr!(ZoomInShortcut),
                "ZoomInButton",
                Action::Zoom(1),
                percentage < 799.99,
            ));
        }
        let (glyph, label) = if self.chrome.fullscreen() {
            ("\u{e73f}", tr!(ExitFullShortcut))
        } else {
            ("\u{e740}", tr!(FullscreenShortcut))
        };
        tools.push(button(
            glyph,
            label,
            "FullScreenButton",
            Action::Fullscreen,
            true,
        ));
        StackPanel::new()
            .spacing(4.)
            .grid_column(2)
            .orientation(Orientation::Horizontal)
            .children(tools)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_matches_release_curve_and_does_not_restart_for_the_same_target() {
        let start = Instant::now();
        let from = Pose {
            scale: 1.,
            pan: (0., 0.),
        };
        let to = from.anchored(4., (0., 0.));
        let mut motion = Transition { start, from, to };
        assert_eq!(motion.sample(start), from);
        assert_eq!(
            motion.sample(start + Duration::from_millis(70)).scale,
            3.625
        );
        motion.retarget(start + Duration::from_millis(100), to);
        assert_eq!(motion.sample(start + ZOOM_DURATION), to);
        assert_eq!(motion.sample(start + Duration::from_millis(800)), to);
        let first = motion.sample(start + FRAME_DELAY);
        motion.retarget(start + FRAME_DELAY, from);
        motion.retarget(start + FRAME_DELAY, to);
        assert_eq!(motion.from, first);
    }

    #[test]
    fn wheel_retargets_without_jumps_or_cursor_drift_and_reverses() {
        let start = Instant::now();
        let cursor = (0.23, -0.31);
        let from = Pose {
            scale: 1.,
            pan: (-0.02, 0.04),
        };
        let mut motion = Transition {
            start,
            from,
            to: from.anchored(2., cursor),
        };
        let mut previous = from;
        for n in 1..=16 {
            let at = start + Duration::from_millis(8 * n);
            let current = motion.sample(at);
            assert!(current.scale > previous.scale);
            motion.retarget(at, current.anchored(2. + n as f32 / 16., cursor));
            assert_eq!(motion.sample(at), current);
            let expected = from.anchored(current.scale, cursor);
            assert!((current.pan.0 - expected.pan.0).abs() < 1e-6);
            assert!((current.pan.1 - expected.pan.1).abs() < 1e-6);
            previous = current;
        }
        let reverse = start + Duration::from_millis(128);
        motion.retarget(reverse, from);
        assert_eq!(motion.sample(reverse), previous);
        assert!(motion.sample(reverse + Duration::from_millis(16)).scale < previous.scale);
        assert_eq!(motion.sample(reverse + ZOOM_DURATION), from);
    }

    #[test]
    fn fit_and_fill_outside_manual_limits_never_reverse_zoom() {
        for mode in [Zoom::Fit, Zoom::Fill] {
            let high = (60., 60.);
            let low = (0.005, 0.005);
            for factor in [1.25, 1.06, 1.01] {
                assert_eq!(mode.adjusted(high, factor), mode);
                assert_eq!(mode.adjusted(low, 1. / factor), mode);
                assert!(
                    (mode.adjusted(high, 1. / factor).scale(high) - 60. / factor).abs() < 0.00001
                );
                assert!((mode.adjusted(low, factor).scale(low) - 0.005 * factor).abs() < 0.00001);
            }
            assert_eq!(mode.adjusted(high, 1.), mode);
            assert_eq!(mode.adjusted(low, 1.), mode);
            let mut zoom = mode;
            for _ in 0..10 {
                let next = zoom.adjusted(high, 0.8);
                assert!((next.scale(high) - zoom.scale(high) * 0.8).abs() < 0.00001);
                zoom = next;
            }
            assert!(matches!(zoom, Zoom::Pixels(_)));
        }
        assert_eq!(Zoom::Fit.adjusted((1., 1.), 1.25), Zoom::Pixels(1.25));
        assert_eq!(Zoom::Pixels(7.).adjusted((1., 1.), 1.25), Zoom::Pixels(8.));
    }

    #[test]
    fn percentages_use_one_optional_regional_decimal_and_a_literal_percent() {
        assert_eq!(zoom_label(100., ","), "100%");
        assert_eq!(zoom_label(106.00001, "."), "106%");
        assert_eq!(zoom_label(12.25, "."), "12.3%");
        assert_eq!(zoom_label(12.25, ","), "12,3%");
        assert_eq!(zoom_label(99.95, ","), "100%");
        assert_eq!(zoom_label(0.75, "٫"), "0٫8%");
    }

    #[test]
    fn fit_and_fill_follow_resize_but_actual_size_is_physical() {
        let mut r = Renderer::new(200, 300).unwrap();
        r.load(&crate::decode::Image {
            width: 400,
            height: 100,
            has_alpha: true,
            pixels: crate::decode::Pixels::Rgba8(vec![255; 400 * 100 * 4]),
        })
        .unwrap();
        let scales = r.scales().unwrap();
        assert_eq!(Zoom::Fit.scale(scales), 0.5);
        assert_eq!(Zoom::Fill.scale(scales), 3.);
        assert_eq!(Zoom::Pixels(1.).scale(scales), 1.);
        r.resize(800, 400).unwrap();
        let scales = r.scales().unwrap();
        assert_eq!(Zoom::Fit.scale(scales), 2.);
        assert_eq!(Zoom::Fill.scale(scales), 4.);
        assert_eq!(Zoom::Pixels(1.).scale(scales), 1.);
        assert_eq!(Zoom::Pixels(0.).scale(scales), 0.01);
        assert_eq!(Zoom::Pixels(99.).scale(scales), 8.);
    }
}
