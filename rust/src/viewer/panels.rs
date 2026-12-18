//! Keep floating controls mounted until their exit has finished. The target
//! visibility still governs shortcuts, hit testing and the saved preference.
use super::*;
use std::time::{Duration, Instant};

const FRAME: Duration = Duration::from_millis(8);

#[derive(Clone, Copy)]
struct Slide {
    from: f64,
    entering: bool,
    start: Instant,
    duration: Duration,
}

impl Slide {
    fn new(from: f64, entering: bool, full_ms: f64, now: Instant) -> Self {
        let distance = if entering { 1. - from } else { from };
        let ms = if entering { full_ms } else { 0.8 * full_ms };
        Self {
            from,
            entering,
            start: now,
            duration: Duration::from_secs_f64((ms * distance).clamp(40., ms) / 1000.),
        }
    }

    fn level(self, now: Instant) -> f64 {
        let t = (now.duration_since(self.start).as_secs_f64() / self.duration.as_secs_f64())
            .clamp(0., 1.);
        if self.entering {
            1. - (1. - self.from) * (1. - t).powi(3)
        } else {
            self.from * (1. - t.powi(3))
        }
    }
}

#[derive(Default)]
pub(super) struct Panels {
    inspector: Option<Slide>,
    toolbar: Option<Slide>,
    tick: Option<ComponentTimer>,
}

#[derive(PartialEq, Clone, Copy)]
pub(super) struct Layout {
    viewing: bool,
    wide: bool,
    inspector: bool,
    toolbar: bool,
    fullscreen: bool,
}

impl Layout {
    fn can_animate(self, next: Self) -> bool {
        self.viewing && next.viewing && self.wide == next.wide
    }
}

fn advance(slide: &mut Option<Slide>, before: bool, after: bool, full_ms: f64, now: Instant) {
    if before != after {
        // Both the opacity and offset follow this one sampled value. A reversal
        // replaces the old destination, including when its tick is already queued.
        let from = slide.map_or(if before { 1. } else { 0. }, |s| s.level(now));
        *slide = Some(Slide::new(from, after, full_ms, now));
    } else if slide.is_some_and(|s| now.duration_since(s.start) >= s.duration) {
        *slide = None;
    }
}

impl Panels {
    pub(super) fn inspector_moving(&self) -> bool {
        self.inspector.is_some()
    }

    pub(super) fn inspector_level(&self) -> f64 {
        self.inspector.map_or(1., |s| s.level(Instant::now()))
    }

    pub(super) fn toolbar_level(&self) -> f64 {
        self.toolbar.map_or(1., |s| s.level(Instant::now()))
    }

    fn moving(&self) -> bool {
        self.inspector.is_some() || self.toolbar.is_some()
    }

    fn sync(&mut self, old: Layout, new: Layout, animate: bool, now: Instant) {
        if !animate || !old.can_animate(new) {
            *self = Self::default();
            return;
        }
        advance(&mut self.inspector, old.inspector, new.inspector, 180., now);
        if new.fullscreen {
            advance(&mut self.toolbar, old.toolbar, new.toolbar, 160., now);
        } else {
            self.toolbar = None;
        }
    }
}

impl Viewer {
    pub(super) fn inspector_mounted(&self) -> bool {
        self.inspector_visible() || self.panels.inspector_moving()
    }

    pub(super) fn toolbar_visible(&self) -> bool {
        !self.chrome.fullscreen() || self.navigation.visible
    }

    pub(super) fn toolbar_mounted(&self) -> bool {
        self.toolbar_visible() || self.panels.toolbar.is_some()
    }

    pub(super) fn panel_layout(&self) -> Layout {
        Layout {
            viewing: self.page == Page::Image && self.crop.is_none() && !self.opening_at_launch,
            wide: self.chrome.wide(),
            inspector: self.inspector_visible(),
            toolbar: self.toolbar_visible(),
            fullscreen: self.chrome.fullscreen(),
        }
    }

    pub(super) fn sync_panels(&mut self, old: Layout, ctx: &ComponentContext<Self>) {
        let new = self.panel_layout();
        if new == old && !self.panels.moving() {
            return;
        }
        let animate = self.animations_enabled();
        self.panels.sync(old, new, animate, Instant::now());
        if self.panels.moving() && self.panels.tick.is_none() {
            self.panels.tick = Some(ctx.set_timeout(FRAME, Message::PanelFrame));
        }
    }

    pub(super) fn panel_tick(&mut self) {
        self.panels.tick = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDE: Layout = Layout {
        viewing: true,
        wide: true,
        inspector: true,
        toolbar: true,
        fullscreen: false,
    };
    const HIDDEN: Layout = Layout {
        inspector: false,
        ..WIDE
    };

    #[test]
    fn column_stays_until_the_last_exit_frame_and_reopens_from_its_current_pose() {
        let mut v = Viewer::default();
        v.chrome.width = 1030.;
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        v.chrome.set_inspector(&mut v.controls.prefs, false);
        let old = v.panel_layout();
        assert!(old == HIDDEN);
        v.panels.sync(WIDE, old, true, t);
        assert!(!v.inspector_visible() && v.inspector_mounted());
        let slide = v.panels.inspector.unwrap();
        assert_eq!(slide.duration, Duration::from_millis(144));
        assert_eq!(slide.level(ms(72)), 0.875);
        v.chrome.set_inspector(&mut v.controls.prefs, true);
        v.panels.sync(old, v.panel_layout(), true, ms(72));
        let back = v.panels.inspector.unwrap();
        assert_eq!(back.level(ms(72)), 0.875);
        assert_eq!(back.duration, Duration::from_millis(40));
        assert_eq!(back.level(ms(92)), 0.984375);
        // A stale exit callback cannot unmount the inspector after reversal.
        v.panels.sync(WIDE, WIDE, true, ms(144));
        assert!(!v.panels.moving() && v.inspector_mounted());
        v.chrome.set_inspector(&mut v.controls.prefs, false);
        v.panels.sync(WIDE, HIDDEN, true, ms(150));
        v.panels.sync(HIDDEN, HIDDEN, true, ms(293));
        assert!(v.inspector_mounted());
        v.panels.sync(HIDDEN, HIDDEN, true, ms(294));
        assert!(!v.inspector_mounted());
    }

    #[test]
    fn startup_breakpoint_crop_and_reduced_motion_skip_the_slide() {
        let mut panels = Panels::default();
        let start = Instant::now();
        for disabled in [
            Layout {
                viewing: false,
                ..HIDDEN
            },
            Layout {
                wide: false,
                ..HIDDEN
            },
        ] {
            panels.sync(disabled, WIDE, true, start);
            assert!(!panels.moving());
            panels.sync(HIDDEN, WIDE, true, start);
            panels.sync(WIDE, WIDE, true, start + Duration::from_millis(90));
            let slide = panels.inspector.unwrap();
            assert_eq!(slide.start, start);
            assert_eq!(slide.level(start + Duration::from_millis(90)), 0.875);
            panels.sync(WIDE, disabled, true, start + Duration::from_millis(95));
            assert!(!panels.moving());
        }
        panels.sync(HIDDEN, WIDE, false, start);
        assert!(!panels.moving());
        panels.sync(WIDE, HIDDEN, true, start);
        panels.sync(HIDDEN, HIDDEN, false, start + Duration::from_millis(50));
        assert!(!panels.moving());
    }

    #[test]
    fn immersive_toolbar_uses_its_own_duration_and_leaves_no_offset_on_restore() {
        let mut panels = Panels::default();
        let start = Instant::now();
        let shown = Layout {
            fullscreen: true,
            ..HIDDEN
        };
        let idle = Layout {
            toolbar: false,
            ..shown
        };
        panels.sync(shown, idle, true, start);
        assert_eq!(panels.toolbar.unwrap().duration, Duration::from_millis(128));
        panels.sync(idle, idle, true, start + Duration::from_millis(128));
        assert!(!panels.moving());
        panels.sync(idle, shown, true, start + Duration::from_millis(185));
        assert_eq!(panels.toolbar.unwrap().duration, Duration::from_millis(160));
        panels.sync(shown, WIDE, true, start + Duration::from_millis(195));
        assert!(panels.toolbar.is_none());
        assert_eq!(panels.toolbar_level(), 1.);
        assert!(panels.inspector_moving());
    }
}
