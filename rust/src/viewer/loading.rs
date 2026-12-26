//! Short-lived SDR overlay. The full image remains the only source for
//! rendering, analysis, clipboard operations and exports.
use super::*;
use crate::renderer::thumbnail::{self, Preview};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum Pace {
    #[default]
    Single,
    Repeat,
    Scrub,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Scan {
    Done,
    Now,
    Later,
}

impl Scan {
    fn after_near(radius: usize, defer_far: bool) -> Self {
        if radius <= 1 {
            Self::Done
        } else if defer_far {
            Self::Later
        } else {
            Self::Now
        }
    }
}

impl Pace {
    pub(super) fn for_step(steps: i32, gap: Option<Duration>) -> Self {
        match gap {
            _ if matches!(steps, 0 | i32::MIN | i32::MAX) => Self::Single,
            Some(dt) if dt < Duration::from_millis(45) => Self::Scrub,
            Some(dt) if dt < Duration::from_millis(105) => Self::Repeat,
            _ => Self::Single,
        }
    }

    // Delay both lookups when skipping over frames. On a steady local
    // traversal, the next upload can use nearly a full keystroke interval.
    pub(super) fn pause_near(self, jump: bool, fixed: bool) -> bool {
        jump || self == Self::Scrub || (self == Self::Repeat && !fixed)
    }

    fn preview_wait(self) -> Duration {
        Duration::from_millis(if self == Self::Single { 55 } else { 110 })
    }
}

impl Viewer {
    // A cached step often overtakes a decode several images ahead. Keep
    // that job if it is still in front of us in the same neighbourhood.
    pub(super) fn ahead_of_hit(&self, hit: &Key, worker: &Key) -> bool {
        let loading = self.controls.prefs.loading;
        let step = self.direction.signum();
        let album = &self.strip.album;
        if !loading.preload
            || self.retry == 0
            || self.retry != step
            || self.is_reference_key(worker)
            || !album
                .target(step)
                .is_some_and(|p| files::index::same_path(p, &hit.path))
        {
            return false;
        }
        (2..=loading.radius.min(crate::settings::MAX_RADIUS)).any(|offset| {
            album
                .index
                .checked_add_signed(step as isize * offset as isize)
                .and_then(|index| album.paths.get(index))
                .is_some_and(|p| files::index::same_path(p, &worker.path))
        })
    }

    // Only uncached rapid scrubbing waits. Bound the whole coalescing
    // interval so repeated keys cannot keep resetting a fresh timer.
    pub(super) fn defer_miss(&mut self, key: &Key, now: Instant) -> bool {
        if self.pace != Pace::Scrub
            || self.worker.as_ref().is_some_and(|(k, _)| k == key)
            || (!self.reload && (self.cache.contains(key) || self.is_reference_key(key)))
        {
            self.scrub_since = None;
            return false;
        }
        let since = *self.scrub_since.get_or_insert(now);
        if now.saturating_duration_since(since) >= Duration::from_millis(150) {
            self.scrub_since = None;
            return false;
        }
        true
    }

    // Published album indices stay available even while waiting to open
    // remote files. Dropping the timer on navigation cancels the scan.
    pub(super) fn pause_scan(
        &mut self,
        ctx: &ComponentContext<Self>,
        near: Option<Vec<Key>>,
        jump_from: Option<PathBuf>,
    ) {
        if let Some(key) = &self.current {
            self.settle_jump = Some(ctx.set_timeout(
                Duration::from_millis(145),
                Message::ResumePreload(key.clone(), near, jump_from),
            ));
        }
    }

    pub(super) fn scan_neighbours(
        &mut self,
        ctx: &ComponentContext<Self>,
        near: Option<Vec<Key>>,
        jump_from: Option<PathBuf>,
        defer_far: bool,
    ) {
        let album = self.strip.album.clone();
        let direction = self.direction;
        let loading = self.controls.prefs.loading;
        self.checking_neighbours = true;
        self.neighbours = Some(ctx.spawn_background(move |cancel| {
            let cancelled = || cancel.is_cancelled();
            if let Some(near) = near {
                let mut all = cache::neighbour_range(&album, direction, loading, 2, cancelled);
                all.extend(near);
                Message::Neighbours(all, jump_from, Scan::Done)
            } else {
                let first = crate::settings::Loading {
                    radius: 1,
                    ..loading
                };
                let keys = cache::neighbours(&album, direction, first, cancelled);
                let more = Scan::after_near(loading.radius, defer_far);
                Message::Neighbours(keys, jump_from, more)
            }
        }));
    }
}

#[derive(Default)]
pub(super) struct Opening {
    delay: Option<ComponentTimer>,
    job: Option<ComponentTask>,
    frame: Option<Preview>,
}

pub enum Update {
    Begin,
    Ready(Option<Preview>),
}

impl Opening {
    pub fn clear(&mut self) {
        if let Some(job) = self.job.take() {
            job.cancel();
        }
        self.delay = None;
        self.frame = None;
    }
    pub fn schedule(&mut self, ctx: &ComponentContext<Viewer>, pace: Pace) {
        // Avoid a flash on quick loads and requests merged while scrolling.
        self.delay = Some(ctx.set_timeout(pace.preview_wait(), Message::Opening(Update::Begin)));
    }
}

impl Viewer {
    fn preview_allowed(&self) -> bool {
        self.page == Page::Image
            && self.loading
            && self.loading_path().is_some()
            && self.pending.is_none()
            && self.steps == 0
            && !self.comparing()
            && !self.view_locked()
            && self.crop.is_none()
            && !self.tools.heatmap
            && self.tools.split.is_none()
            && !(self.inspector_mounted() && self.tab != 0)
            && self
                .current
                .as_ref()
                .is_none_or(|old| self.requested.as_ref() != Some(old))
    }

    fn loading_path(&self) -> Option<&PathBuf> {
        self.requested
            .as_ref()
            .map(|k| &k.path)
            .or_else(|| self.first_worker.as_ref().map(|(p, _)| p))
    }

    pub(super) fn update_opening(&mut self, ctx: &ComponentContext<Self>, update: Update) {
        if !self.preview_allowed() {
            self.opening.clear();
            return;
        }
        match update {
            Update::Begin => {
                self.opening.delay = None;
                let Some(path) = self.loading_path().cloned() else {
                    return;
                };
                let expected = self.requested.clone();
                self.opening.frame = expected.as_ref().and_then(|key| self.strip.lookup(key));
                // Reuse the filmstrip immediately. Don't run an additional
                // image decode just to upgrade an already available preview.
                if self.opening.frame.is_some() {
                    return;
                }
                self.opening.job = Some(ctx.spawn_background(move |cancel| {
                    let load = || {
                        if cancel.is_cancelled() || !files::can_read_background(&path) {
                            return None;
                        }
                        let key = Key::read(path.clone()).ok()?;
                        if !key.on_fixed_disk() || expected.is_some_and(|k| k != key) {
                            return None;
                        }
                        let _worker = crate::decode::wic_worker();
                        let preview = thumbnail::opening(&path, &|| cancel.is_cancelled())?;
                        (!cancel.is_cancelled() && Key::read(path).ok()? == key).then_some(preview)
                    };
                    Message::Opening(Update::Ready(load()))
                }));
            }
            Update::Ready(preview) => {
                if self.opening.job.take().is_some() {
                    self.opening.frame = preview;
                }
            }
        }
    }

    pub(super) fn opening_overlay(&self) -> Option<View> {
        let preview = self.opening.frame.as_ref()?;
        if !self.preview_allowed() {
            return None;
        }
        let name = self.loading_path()?.file_name()?.to_string_lossy();
        Some(
            Border::new()
                .automation_id("OpeningPreview")
                .is_hit_test_visible(false)
                .background(if self.light() {
                    Color::argb(255, 247, 247, 247)
                } else {
                    Color::argb(255, 32, 32, 32)
                })
                .content(
                    Image::new()
                        .automation_name(tr!(PreviewFile, name))
                        .stretch(Stretch::Uniform)
                        .source_data(EncodedImage::new(preview.bmp.clone())),
                )
                .into(),
        )
    }
}

#[test]
fn local_repeat_uses_the_full_interval_and_remote_scans_wait_for_idle() {
    let at = |gap| Pace::for_step(1, Some(Duration::from_millis(gap)));
    assert_eq!(at(16), Pace::Scrub);
    assert!(at(16).pause_near(false, true));
    assert_eq!(at(80), Pace::Repeat);
    assert!(!at(80).pause_near(false, true));
    assert!(at(80).pause_near(false, false));
    assert!(at(80).preview_wait() > Duration::from_millis(80));
    assert_eq!(at(150), Pace::Single);
    assert!(!at(150).pause_near(false, false));
    assert!(at(150).pause_near(true, true));
    assert_eq!(Scan::after_near(5, true), Scan::Later);
    assert_eq!(Scan::after_near(5, false), Scan::Now);
    assert_eq!(Scan::after_near(1, true), Scan::Done);
    for jump in [0, i32::MIN, i32::MAX] {
        assert_eq!(Pace::for_step(jump, Some(Duration::ZERO)), Pace::Single);
    }
}

#[test]
fn continuous_scrubbing_bounds_misses_but_never_delays_a_valid_hit() {
    use crate::decode::{Image, Pixels};
    let key = Key::read(std::env::current_exe().unwrap()).unwrap();
    let mut viewer = Viewer {
        pace: Pace::Scrub,
        ..Viewer::default()
    };
    let start = Instant::now();
    for i in 0..10 {
        assert!(viewer.defer_miss(&key, start + Duration::from_millis(16 * i)));
    }
    assert!(!viewer.defer_miss(&key, start + Duration::from_millis(160)));
    assert!(viewer.scrub_since.is_none());
    let renderer = Renderer::new(1, 1).unwrap();
    let image = Image {
        width: 1,
        height: 1,
        has_alpha: false,
        pixels: Pixels::Rgba8(vec![255; 4]),
    };
    let texture = renderer.finish(renderer.uploader().prepare(&image).unwrap());
    viewer.cache.insert(key.clone(), texture);
    let mut changed = key.clone();
    changed.length += 1;
    assert!(viewer.defer_miss(&changed, start));
    assert!(!viewer.defer_miss(&key, start));
    assert!(viewer.scrub_since.is_none());
    viewer.pace = Pace::Repeat;
    assert!(!viewer.defer_miss(&changed, start));
    assert!(viewer.cache.contains(&key));
}

#[test]
fn step_preserves_only_an_in_range_prefetch_in_the_direction_of_travel() {
    let template = Key::read(std::env::current_exe().unwrap()).unwrap();
    let key = |i: usize| {
        let mut key = template.clone();
        key.path = PathBuf::from(format!("{i}.heic"));
        key
    };
    let mut viewer = Viewer {
        direction: 2,
        retry: 1,
        ..Viewer::default()
    };
    viewer.controls.prefs.loading.preload = true;
    viewer.controls.prefs.loading.radius = 3;
    viewer.strip.album = files::Album {
        index: 3,
        paths: (0..8).map(|i| key(i).path).collect(),
    };
    assert!(viewer.ahead_of_hit(&key(4), &key(6)));
    assert!(!viewer.ahead_of_hit(&key(4), &key(7)));
    assert!(!viewer.ahead_of_hit(&key(4), &key(2)));
    assert!(!viewer.ahead_of_hit(&key(2), &key(6)));
    viewer.direction = -2;
    viewer.retry = -1;
    assert!(viewer.ahead_of_hit(&key(2), &key(1)));
    viewer.controls.prefs.loading.preload = false;
    assert!(!viewer.ahead_of_hit(&key(2), &key(1)));
}

#[test]
fn opening_preview_is_hidden_for_obsolete_destinations_and_analysis() {
    let key = Key::read(std::env::current_exe().unwrap()).unwrap();
    let mut viewer = Viewer {
        loading: true,
        requested: Some(key.clone()),
        ..Viewer::default()
    };
    assert!(viewer.preview_allowed());
    viewer.steps = -1;
    assert!(!viewer.preview_allowed());
    viewer.steps = 0;
    viewer.pending = Some(key.path.clone());
    assert!(!viewer.preview_allowed());
    viewer.pending = None;
    viewer.lock_view = true;
    assert!(!viewer.preview_allowed());
    viewer.lock_view = false;
    viewer.tools.heatmap = true;
    assert!(!viewer.preview_allowed());
    viewer.tools.heatmap = false;
    viewer.tools.split = Some(0.5);
    assert!(!viewer.preview_allowed());
    viewer.tools.split = None;
    viewer.current = Some(key);
    assert!(!viewer.preview_allowed());
    viewer.current = None;
    viewer.loading = false;
    assert!(!viewer.preview_allowed());
}
