//! Keep floating controls mounted until their exit has finished. The target
//! visibility still governs shortcuts, hit testing and the saved preference.
use super::*;
use std::time::{Duration, Instant};

const FRAME: Duration = Duration::from_millis(8);
const ENTRANCE: Duration = Duration::from_millis(200);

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

// VisibilityMotion.cs only animates newly shown content. Remove the outgoing
// controls at once so they cannot cover the next page or intercept its input.
#[derive(Default, Clone, Copy)]
pub(super) struct Entrance(Option<Instant>);

impl Entrance {
    fn sync(&mut self, visible: bool, entering: bool, now: Instant) {
        if visible && entering {
            self.0 = Some(now);
        } else if !visible
            || self
                .0
                .is_some_and(|start| now.duration_since(start) >= ENTRANCE)
        {
            self.0 = None;
        }
    }

    fn active(self) -> bool {
        self.0.is_some()
    }

    fn level(self, now: Instant) -> f64 {
        let Some(start) = self.0 else {
            return 1.;
        };
        // The cubic Bézier with control points (0,0) and (0,1) has x = u³.
        let elapsed = now.duration_since(start).min(ENTRANCE);
        let u = (elapsed.as_secs_f64() / ENTRANCE.as_secs_f64()).cbrt();
        u * u * (3. - 2. * u)
    }

    pub(super) fn apply(self, element: Border, distance: f64) -> Border {
        let level = self.level(Instant::now());
        element
            .opacity(level)
            .translation(0., distance * (1. - level))
    }
}

#[derive(Default)]
pub(super) struct Panels {
    inspector: Option<Slide>,
    pub(super) tab: Entrance,
    pub(super) filmstrip: Entrance,
    pub(super) crop: Entrance,
    pub(super) comparison: Entrance,
    pub(super) page: Entrance,
    toolbar: Option<Slide>,
    tick: Option<ComponentTimer>,
}

#[derive(PartialEq, Clone, Copy)]
pub(super) struct Layout {
    viewing: bool,
    page: super::Page,
    wide: bool,
    inspector: bool,
    tab: Option<usize>,
    filmstrip: bool,
    crop: bool,
    comparison: bool,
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
        self.inspector.is_some()
            || self.toolbar.is_some()
            || self.tab.active()
            || self.filmstrip.active()
            || self.crop.active()
            || self.comparison.active()
            || self.page.active()
    }

    fn sync(&mut self, old: Layout, new: Layout, animate: bool, now: Instant) {
        if !animate {
            *self = Self::default();
            return;
        }
        if new.page != super::Page::Image {
            let page_changed = old.page != new.page;
            let mut page = self.page;
            page.sync(true, page_changed, now);
            *self = Self {
                page,
                tick: self.tick.take(),
                ..Self::default()
            };
            return;
        }
        self.page = Entrance::default();
        if !old.can_animate(new) {
            *self = Self::default();
            return;
        }
        self.filmstrip.sync(new.filmstrip, !old.filmstrip, now);
        self.crop.sync(new.crop, !old.crop, now);
        if old.crop || new.crop {
            // Crop mode replaces the inspector and reserves its own layout.
            // Its entrance must never keep the outgoing inspector mounted.
            self.inspector = None;
            self.toolbar = None;
            self.tab = Entrance::default();
            self.comparison = Entrance::default();
            return;
        }
        advance(&mut self.inspector, old.inspector, new.inspector, 180., now);
        // Only animate a new selection inside an already visible inspector.
        // Opening the parent and loading a different image have their own lifetimes.
        let steady = self.inspector.is_none() && old.tab.is_some() && new.tab.is_some();
        self.tab.sync(steady, old.tab != new.tab, now);
        self.comparison.sync(
            steady && old.tab == Some(1) && new.tab == Some(1) && new.comparison,
            !old.comparison,
            now,
        );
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
        !self.chrome.fullscreen() || self.crop.is_some() || self.navigation.visible
    }

    pub(super) fn toolbar_mounted(&self) -> bool {
        self.toolbar_visible() || self.panels.toolbar.is_some()
    }

    pub(super) fn panel_layout(&self) -> Layout {
        let inspector = self.inspector_visible();
        Layout {
            viewing: self.page == Page::Image && !self.opening_at_launch,
            page: self.page,
            wide: self.chrome.wide(),
            inspector,
            tab: (inspector && !self.loading).then_some(self.tab),
            filmstrip: self.strip_visible(),
            crop: self.crop.is_some(),
            comparison: self.tools.split.is_some(),
            toolbar: self.toolbar_visible(),
            fullscreen: self.chrome.fullscreen(),
        }
    }

    pub(super) fn sync_panels(&mut self, old: Layout, ctx: &ComponentContext<Self>) {
        // The navigation timer can expire behind the crop overlay. On exit,
        // start a fresh idle interval before hiding the fullscreen controls.
        if old.crop && self.crop.is_none() && self.chrome.fullscreen() && self.current.is_some() {
            self.navigation.show(ctx);
        }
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
        page: super::Page::Image,
        wide: true,
        inspector: true,
        tab: Some(0),
        filmstrip: false,
        crop: false,
        comparison: false,
        toolbar: true,
        fullscreen: false,
    };
    const HIDDEN: Layout = Layout {
        inspector: false,
        tab: None,
        ..WIDE
    };

    #[test]
    fn crop_replaces_the_strip_without_replaying_the_inspector() {
        let filmstrip = Layout {
            filmstrip: true,
            ..WIDE
        };
        let crop = Layout {
            crop: true,
            ..HIDDEN
        };
        let mut panels = Panels::default();
        let start = Instant::now();
        let ms = |n| start + Duration::from_millis(n);
        panels.sync(WIDE, filmstrip, true, start);
        assert_eq!(panels.filmstrip.level(start), 0.);
        panels.sync(filmstrip, crop, true, ms(80));
        assert!(!panels.filmstrip.active() && !panels.inspector_moving());
        panels.sync(crop, crop, true, ms(100));
        assert!((panels.crop.level(ms(105)) - 0.5).abs() < 1e-12);
        panels.sync(crop, filmstrip, true, ms(130));
        assert!(!panels.crop.active() && !panels.inspector_moving());
        assert_eq!(panels.filmstrip.level(ms(130)), 0.);
        panels.sync(filmstrip, filmstrip, true, ms(330));
        assert!(!panels.moving());
        panels.sync(filmstrip, crop, false, ms(400));
        assert!(!panels.moving());
    }

    #[test]
    fn split_controls_only_enter_when_enabled_on_the_analysis_page() {
        let analysis = Layout {
            tab: Some(1),
            ..WIDE
        };
        let split = Layout {
            comparison: true,
            ..analysis
        };
        let mut panels = Panels::default();
        let t = Instant::now();
        panels.sync(analysis, split, true, t);
        assert_eq!(panels.comparison.level(t), 0.);
        assert!(!panels.tab.active());
        panels.sync(split, split, true, t + Duration::from_millis(25));
        assert_eq!(panels.comparison.0, Some(t));
        panels.sync(split, analysis, true, t + Duration::from_millis(70));
        assert!(!panels.moving());
        panels.sync(WIDE, split, true, t + Duration::from_millis(90));
        assert!(panels.tab.active() && !panels.comparison.active());
        panels.sync(split, split, false, t + Duration::from_millis(95));
        assert!(!panels.moving());
    }

    #[test]
    fn only_the_newest_tab_enters_and_refreshes_do_not_restart_it() {
        let mut panels = Panels::default();
        let start = Instant::now();
        let ms = |n| start + Duration::from_millis(n);
        let mut old = WIDE;
        for (at, tab) in [(0, 1), (60, 2), (110, 0)] {
            let new = Layout {
                tab: Some(tab),
                ..WIDE
            };
            panels.sync(old, new, true, ms(at));
            assert!(panels.moving() && !panels.inspector_moving());
            assert_eq!(panels.tab.level(ms(at)), 0.);
            panels.sync(new, new, true, ms(at + 25));
            // At t = 1/8 the Bézier parameter is 1/2 and so is the opacity.
            assert!((panels.tab.level(ms(at + 25)) - 0.5).abs() < 1e-12);
            old = new;
        }
        panels.sync(WIDE, WIDE, true, ms(309));
        assert_eq!(panels.tab.0, Some(ms(110)));
        panels.sync(WIDE, WIDE, true, ms(310));
        assert_eq!(panels.tab.level(ms(310)), 1.);
        assert!(!panels.moving());
    }

    #[test]
    fn opening_or_reversing_the_inspector_never_stacks_two_entrances() {
        let mut panels = Panels::default();
        let analysis = Layout {
            tab: Some(1),
            ..WIDE
        };
        let start = Instant::now();
        let ms = |n| start + Duration::from_millis(n);
        panels.sync(HIDDEN, analysis, true, start);
        assert!(panels.inspector_moving() && !panels.tab.active());
        panels.sync(analysis, WIDE, true, ms(50));
        assert!(panels.inspector_moving() && !panels.tab.active());
        panels.sync(WIDE, WIDE, true, ms(180));
        panels.sync(WIDE, analysis, true, ms(190));
        assert!(panels.tab.active());
        panels.sync(analysis, HIDDEN, true, ms(200));
        assert!(panels.inspector_moving() && !panels.tab.active());
        panels.sync(HIDDEN, WIDE, true, ms(240));
        assert!(panels.inspector_moving() && !panels.tab.active());
    }

    #[test]
    fn initial_layout_image_changes_and_reduced_motion_do_not_replay_the_tab() {
        let mut v = Viewer::default();
        v.chrome.width = 1000.;
        v.chrome.set_inspector(&mut v.controls.prefs, true);
        v.opening_at_launch = true;
        let opening = v.panel_layout();
        v.opening_at_launch = false;
        v.tab = 1;
        let analysis = v.panel_layout();
        let t = Instant::now();
        v.panels.sync(opening, analysis, true, t);
        assert!(!v.panels.moving());
        v.panels.sync(WIDE, analysis, true, t);
        v.loading = true;
        let loading = v.panel_layout();
        v.panels.sync(analysis, loading, true, t);
        assert!(!v.panels.moving());
        v.loading = false;
        v.panels.sync(loading, v.panel_layout(), true, t);
        assert!(!v.panels.moving());
        v.chrome.width = 900.;
        let overlay = v.panel_layout();
        v.panels.sync(WIDE, overlay, true, t);
        assert!(!v.panels.moving());
        v.panels.sync(WIDE, analysis, false, t);
        assert!(!v.panels.moving());
        v.panels.sync(WIDE, analysis, true, t);
        v.panels.sync(analysis, analysis, false, t);
        assert!(!v.panels.moving());
        assert_eq!(v.panels.tab.level(t), 1.);
    }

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
    fn fullscreen_crop_keeps_the_toolbar_at_rest_until_browsing_goes_idle() {
        let shown = Layout {
            fullscreen: true,
            ..HIDDEN
        };
        let idle = Layout {
            toolbar: false,
            ..shown
        };
        let crop = Layout {
            crop: true,
            ..shown
        };
        let mut panels = Panels::default();
        let start = Instant::now();
        panels.sync(shown, idle, true, start);
        assert!(panels.toolbar.is_some());
        panels.sync(idle, crop, true, start + Duration::from_millis(50));
        assert!(panels.toolbar.is_none());
        assert_eq!(panels.toolbar_level(), 1.);
        panels.sync(crop, shown, true, start + Duration::from_secs(3));
        assert!(panels.toolbar.is_none());
        panels.sync(shown, idle, true, start + Duration::from_secs(6));
        assert!(panels.toolbar.is_some());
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

    #[test]
    fn settings_and_about_pages_enter_with_motion_and_respect_reduced_motion() {
        let mut panels = Panels::default();
        let start = Instant::now();
        let settings = Layout {
            viewing: false,
            page: super::Page::Settings,
            ..WIDE
        };
        let about = Layout {
            viewing: false,
            page: super::Page::About,
            ..WIDE
        };
        panels.sync(WIDE, settings, true, start);
        assert!(panels.page.active() && panels.moving());
        assert_eq!(panels.page.level(start), 0.);
        panels.sync(settings, settings, true, start + Duration::from_millis(200));
        assert!(!panels.page.active());
        panels.sync(settings, about, true, start + Duration::from_millis(210));
        assert!(panels.page.active());
        panels.sync(about, about, false, start + Duration::from_millis(220));
        assert!(!panels.moving());
        panels.sync(WIDE, settings, false, start + Duration::from_millis(230));
        assert!(!panels.moving());
    }
}
