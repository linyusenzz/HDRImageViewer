use super::*;
use crate::renderer::thumbnail::Preview;
use std::{
    collections::{BTreeMap, VecDeque},
    ops::Range,
    sync::Mutex,
    time::Instant,
};

const RADIUS: usize = 36;
const OVERSCAN: usize = 3;
const MAX_RECENT: usize = 256;
const MAX_PIXELS_BYTES: usize = 16 * 1024 * 1024;
const DEFAULT_WIDTH: f64 = 88.;
pub(super) const HEIGHT: f64 = 80.;

pub enum Update {
    Metrics(ScrollViewMetrics),
    Recenter,
    Jump(PathBuf),
    Ready(Vec<Loaded>),
    Idle,
}

/// Cached BMPs are shared with tiles, never serialized to disk. Cache hits
/// always use a newly read file identity, not just a path or album offset.
#[derive(Default)]
struct Recent {
    entries: VecDeque<(Key, Preview)>,
    bytes: usize,
}

impl Recent {
    fn get(&mut self, key: &Key) -> Option<Preview> {
        let pos = self.entries.iter().position(|(k, _)| k == key)?;
        let entry = self.entries.remove(pos)?;
        self.entries.push_front(entry);
        Some(self.entries[0].1.clone())
    }
    fn remember(&mut self, key: Key, preview: &Preview) {
        if preview.bmp.len() > MAX_PIXELS_BYTES {
            return;
        }
        if let Some(pos) = self
            .entries
            .iter()
            .position(|(k, _)| files::index::same_path(&k.path, &key.path))
        {
            let (_, old) = self.entries.remove(pos).unwrap();
            self.bytes -= old.bmp.len();
        }
        self.bytes += preview.bmp.len();
        self.entries.push_front((key, preview.clone()));
        while self.entries.len() > MAX_RECENT || self.bytes > MAX_PIXELS_BYTES {
            let (_, old) = self.entries.pop_back().unwrap();
            self.bytes -= old.bmp.len();
        }
    }
}

pub struct Loaded {
    index: usize,
    preview: Option<Preview>,
    cloud: bool,
    temporary: bool,
}

impl Loaded {
    fn read(
        index: usize,
        path: &std::path::Path,
        fast: bool,
        skip_cloud: bool,
        recent: &Mutex<Recent>,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Self {
        let cloud = !files::can_read_background(path);
        let mut result = Self {
            index,
            preview: None,
            cloud,
            temporary: false,
        };
        if skip_cloud && cloud {
            result.preview = crate::renderer::thumbnail::cached(path).ok();
            return result;
        }
        let key = Key::read(path.to_owned()).ok();
        if let Some(key) = &key
            && let Some(preview) = recent.lock().unwrap_or_else(|e| e.into_inner()).get(key)
        {
            result.preview = Some(preview);
            return result;
        }
        if fast {
            // Probe only existing Shell thumbnails. Never force Shell
            // extraction or cache its colour/rotation as our final result.
            result.temporary = true;
            if key.as_ref().is_some_and(Key::on_fixed_disk) && !cancelled() {
                result.preview = crate::renderer::thumbnail::cached(path).ok();
            }
        } else {
            result.preview = Preview::load(path, skip_cloud, cloud, cancelled);
            if cancelled() {
                result.preview = None;
            } else if result.preview.is_none() {
                // A decoder failure can fall back to the current Shell
                // bitmap, but it must never enter the versioned cache.
                result.preview = crate::renderer::thumbnail::cached(path).ok();
            } else if let (Some(key), Some(preview)) = (key, &result.preview) {
                if !Key::read(path.to_owned()).is_ok_and(|after| after == key) {
                    result.preview = None;
                    return result;
                }
                recent
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remember(key, preview);
            }
        }
        result
    }
}

#[derive(Default)]
pub(super) struct Strip {
    pub album: files::Album,
    scroll: ElementRef<ScrollView>,
    _observer: Option<ElementObservation>,
    metrics: ScrollViewMetrics,
    filter: Rc<Cell<Option<Visible>>>,
    latest: Rc<Cell<Option<ScrollViewMetrics>>>,
    previews: BTreeMap<usize, Option<Preview>>,
    provisional: BTreeMap<usize, Option<Preview>>,
    recent: Arc<Mutex<Recent>>,
    cloud: BTreeMap<usize, bool>,
    job: Option<ComponentTask>,
    follow: bool,
    widths: Widths,
    settle: Option<ComponentTimer>,
    idle: Option<ComponentTimer>,
}

// Moving within both edge tiles changes only the native scroll offset.
// Keep the exact offset for wheel input and selection following.
#[derive(Clone, Copy)]
struct Visible {
    metrics: ScrollViewMetrics,
    min: f64,
    max: f64,
    follow: bool,
}
impl Visible {
    fn contains(self, m: ScrollViewMetrics) -> bool {
        let x = m.horizontal_offset;
        self.metrics.viewport_width == m.viewport_width
            && self.metrics.extent_width == m.extent_width
            && (!self.follow || self.metrics.horizontal_offset == x)
            && x >= self.min
            && x < self.max
    }
}

fn tile_tooltip(name: &str, has_load_error: bool, is_cloud: bool) -> String {
    let base = if has_load_error {
        tr!(FilmstripThumbnailLoadErrorFormat, name)
    } else {
        name.to_owned()
    };
    if is_cloud {
        tr!(FilmstripCloudPlaceholderFormat, base)
    } else {
        base
    }
}

fn tile_border(selected: bool) -> ThemeBrush {
    if selected {
        ThemeBrush::Accent
    } else {
        ThemeBrush::CardStroke
    }
}

fn width(preview: Option<&Preview>) -> f64 {
    preview.map_or(DEFAULT_WIDTH, |preview| {
        (46. * preview.aspect).clamp(20., 184.) + 18.
    })
}

// Store width deltas in a Fenwick tree. Bitmap eviction must not change
// the positions of later thumbnails while the user is scrolling.
#[derive(Default)]
struct Widths(Vec<f64>);
impl Widths {
    fn reset(&mut self, count: usize) {
        self.0 = vec![0.; count + 1];
    }
    fn left(&self, mut index: usize) -> f64 {
        let mut offset = index as f64 * DEFAULT_WIDTH;
        while index > 0 && index < self.0.len() {
            offset += self.0[index];
            index &= index - 1;
        }
        offset
    }
    fn record(&mut self, index: usize, new: f64) {
        let difference = new - (self.left(index + 1) - self.left(index));
        if difference.abs() < 0.5 {
            return;
        }
        let mut i = index + 1;
        while i < self.0.len() {
            self.0[i] += difference;
            i += i & i.wrapping_neg();
        }
    }
}

impl Strip {
    pub fn new(ctx: &ComponentContext<Viewer>) -> Self {
        let scroll = ElementRef::new();
        let sender = ctx.sender();
        let filter: Rc<Cell<Option<Visible>>> = Rc::default();
        let latest = Rc::default();
        let visible = filter.clone();
        let offset: Rc<Cell<Option<ScrollViewMetrics>>> = Rc::clone(&latest);
        let observer = scroll.observe_view(move |metrics| {
            offset.set(Some(metrics));
            if visible.get().is_some_and(|range| range.contains(metrics)) {
                return;
            }
            visible.set(None);
            _ = sender.send(Message::Strip(Update::Metrics(metrics)));
        });
        Self {
            scroll,
            filter,
            latest,
            _observer: Some(observer),
            ..Self::default()
        }
    }
    pub fn stop(&mut self) {
        self.idle = None;
        if let Some(job) = self.job.take() {
            job.cancel();
        }
    }
    pub fn hide(&mut self) {
        self.stop();
        self.settle = None;
        self.previews.clear();
        self.provisional.clear();
        self.cloud.clear();
        self.latest.take();
        self.filter.take();
        self.metrics = ScrollViewMetrics::default();
    }

    pub fn estimate_width(&mut self, width: f64) {
        if self.metrics.viewport_width <= 0. {
            self.metrics.viewport_width = (width - 32.).max(1.);
        }
    }

    pub fn select(&mut self, album: files::Album, preview: Option<Preview>, enabled: bool) {
        self.stop();
        if !Arc::ptr_eq(&album.paths, &self.album.paths) {
            self.previews.clear();
            self.provisional.clear();
            self.cloud.clear();
            self.widths.reset(album.paths.len());
        }
        self.album = album;
        if let Some(m) = self.latest.get() {
            self.metrics = m;
        }
        if !enabled || self.album.paths.len() < 2 {
            self.hide();
            return;
        }
        if let Some(preview) = preview {
            self.provisional.remove(&self.album.index);
            self.widths.record(self.album.index, width(Some(&preview)));
            self.previews.insert(self.album.index, Some(preview));
            self.cloud.insert(self.album.index, false);
        }
        self.follow = true;
        self.center();
        self.trim();
    }

    pub fn seed(&mut self, path: &std::path::Path, preview: &Preview) {
        let i = self.album.index;
        let radius = crate::settings::MAX_RADIUS;
        for index in i.saturating_sub(radius)..=(i + radius) {
            if self
                .album
                .paths
                .get(index)
                .is_some_and(|p| crate::files::index::same_path(p, path))
            {
                self.widths.record(index, width(Some(preview)));
                self.provisional.remove(&index);
                self.previews.insert(index, Some(preview.clone()));
                self.cloud.insert(index, false);
                break;
            }
        }
    }

    fn left(&self, index: usize) -> f64 {
        self.widths.left(index)
    }
    fn at(&self, x: f64) -> usize {
        let (mut lo, mut hi) = (0, self.album.paths.len().saturating_sub(1));
        while lo < hi {
            let mid = (lo + hi) / 2;
            if self.left(mid + 1) <= x {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo
    }
    fn focus(&self) -> usize {
        if self.metrics.viewport_width <= 0. || (self.follow && !self.on_screen()) {
            return self.album.index;
        }
        let x = self.metrics.horizontal_offset;
        (self.at(x) + self.at(x + self.metrics.viewport_width)) / 2
    }
    fn range(&self, focus: usize) -> Range<usize> {
        let mut first = focus.saturating_sub(RADIUS);
        let mut last = (focus + RADIUS + 1).min(self.album.paths.len());
        // A wall of portraits can fit more than 73 thumbnails on wide
        // monitors. Keep the entire realized range eligible in that case.
        if self.metrics.viewport_width > 0. && (!self.follow || self.on_screen()) {
            let x = self.metrics.horizontal_offset;
            first = first.min(self.at(x).saturating_sub(OVERSCAN));
            last = last.max(
                (self.at(x + self.metrics.viewport_width) + OVERSCAN + 1)
                    .min(self.album.paths.len()),
            );
        }
        first..last
    }
    fn trim(&mut self) {
        let range = self.range(self.focus());
        self.previews
            .retain(|&index, _| range.contains(&index) || index == self.album.index);
        self.provisional
            .retain(|&index, _| range.contains(&index) || index == self.album.index);
        self.cloud
            .retain(|&index, _| range.contains(&index) || index == self.album.index);
    }

    fn on_screen(&self) -> bool {
        let x = self.metrics.horizontal_offset;
        let i = self.album.index;
        self.left(i) >= x - 1.5 && self.left(i + 1) <= x + self.metrics.viewport_width + 1.5
    }
    pub fn settle(&mut self, ctx: &ComponentContext<Viewer>) {
        if self.follow && !self.on_screen() {
            self.settle = Some(ctx.set_timeout(
                std::time::Duration::from_millis(70),
                Message::Strip(Update::Recenter),
            ));
        }
    }
    pub fn center(&mut self) {
        if !self.follow || self.album.paths.len() < 2 {
            return;
        }
        let m = self.metrics;
        if m.viewport_width <= 0. {
            return;
        }
        let left = self.left(self.album.index);
        let right = self.left(self.album.index + 1);
        if !self.on_screen() {
            let target = ((left + right - m.viewport_width) / 2.).max(0.);
            let _ = self.scroll.request_scroll_to(target, 0., false, |_| {});
        }
    }
    pub fn wheel(&mut self, delta: i32) {
        self.follow = false;
        self.settle = None;
        let m = self.latest.get().unwrap_or(self.metrics);
        let target = (m.horizontal_offset - f64::from(delta))
            .clamp(0., (m.extent_width - m.viewport_width).max(0.));
        let _ = self.scroll.request_scroll_to(target, 0., true, |_| {});
    }
    pub fn moved(&mut self, metrics: ScrollViewMetrics) {
        if metrics == self.metrics {
            return;
        }
        // Native touchpad and touch scrolling can bypass wheel(). Only
        // release the selection after it is visible and widths are stable.
        if self.follow
            && self.on_screen()
            && self.metrics.extent_width == metrics.extent_width
            && self.metrics.viewport_width == metrics.viewport_width
            && (self.metrics.horizontal_offset - metrics.horizontal_offset).abs() > 1.5
        {
            self.follow = false;
            self.settle = None;
        }
        self.metrics = metrics;
        self.trim();
    }
    pub fn remember(&self, key: &Key, preview: &Preview) {
        self.recent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remember(key.clone(), preview);
    }
    pub fn lookup(&self, key: &Key) -> Option<Preview> {
        self.recent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
    }
    pub fn ready(&mut self, previews: Vec<Loaded>) {
        self.job = None;
        for Loaded {
            index,
            preview,
            cloud,
            temporary,
        } in previews
        {
            if let std::collections::btree_map::Entry::Vacant(e) = self.previews.entry(index) {
                self.cloud.insert(index, cloud);
                if temporary {
                    self.provisional.insert(index, preview);
                    continue;
                }
                self.provisional.remove(&index);
                if preview.is_some() {
                    self.widths.record(index, width(preview.as_ref()));
                }
                e.insert(preview);
            }
        }
        self.trim();
    }

    pub fn wait_for_idle(&mut self, ctx: &ComponentContext<Viewer>) {
        self.idle = Some(ctx.set_timeout(
            std::time::Duration::from_millis(160),
            Message::Strip(Update::Idle),
        ));
    }
    pub fn idle(&mut self) {
        self.idle = None;
    }

    fn wanted(&self, idle: bool, blocked: impl Fn(usize) -> bool) -> (bool, Vec<usize>) {
        let focus = self.focus();
        let w = self.metrics.viewport_width.max(1.);
        let left = if self.follow && !self.on_screen() {
            ((self.left(focus) + self.left(focus + 1) - w) / 2.).max(0.)
        } else {
            self.metrics.horizontal_offset
        };
        let (a, b) = (self.at(left), self.at(left + w));
        let visible = a..=b;
        let near = a.saturating_sub(OVERSCAN)..=(b + OVERSCAN);
        let mut candidates: Vec<_> = self
            .range(focus)
            .filter(|i| !self.previews.contains_key(i) && (idle || near.contains(i)))
            .collect();
        candidates.sort_by_key(|i| (!visible.contains(i), i.abs_diff(focus)));
        let quick: Vec<_> = candidates
            .iter()
            .copied()
            .filter(|i| near.contains(i) && !self.provisional.contains_key(i))
            .collect();
        if !quick.is_empty() {
            return (true, quick);
        }
        candidates.retain(|&i| !blocked(i));
        (false, candidates)
    }

    pub fn load(
        &mut self,
        ctx: &ComponentContext<Viewer>,
        skip_cloud: bool,
        pending: &[Key],
        worker: Option<&Key>,
        settling: bool,
    ) {
        if self.job.is_some() || self.album.paths.len() < 2 {
            return;
        }
        let paths = &self.album.paths;
        let idle = self.idle.is_none() && worker.is_none() && !settling;
        let (fast, indices) = self.wanted(idle, |i| {
            settling
                || worker
                    .into_iter()
                    .chain(pending)
                    .any(|key| files::index::same_path(&paths[i], &key.path))
        });
        if indices.is_empty() {
            return;
        }
        let paths = self.album.paths.clone();
        let recent = self.recent.clone();
        // Resolve every visible cache entry before starting any slow decode.
        // Re-evaluate the viewport after each bounded batch.
        self.job = Some(ctx.spawn_background(move |cancel| {
            crate::decode::on_imaging_worker(move || {
                let start = Instant::now();
                let mut batch = Vec::new();
                for index in indices.into_iter().take(if fast { 16 } else { 4 }) {
                    if cancel.is_cancelled() {
                        break;
                    }
                    let path = &paths[index];
                    batch.push(Loaded::read(
                        index,
                        path,
                        fast,
                        skip_cloud,
                        &recent,
                        &|| cancel.is_cancelled(),
                    ));
                    if start.elapsed().as_millis() >= 25 {
                        break;
                    }
                }
                Message::Strip(Update::Ready(batch))
            })
        }));
    }

    pub fn view(
        &self,
        ctx: &ViewContext<Viewer>,
        entrance: super::panels::Entrance,
        light: bool,
        library: &super::library::Library,
    ) -> View {
        let count = self.album.paths.len();
        let total = self.left(count);
        let m = self.latest.get().unwrap_or(self.metrics);
        let x = m.horizontal_offset;
        let w = m.viewport_width.max(1.);
        let (a, b) = (self.at(x), self.at(x + w));
        self.filter.set(Some(Visible {
            metrics: m,
            min: self.left(a).max(self.left(b) - w),
            max: self.left(a + 1).min(if b + 1 == count {
                f64::INFINITY
            } else {
                self.left(b + 1) - w
            }),
            follow: self.follow && self.on_screen(),
        }));
        let first = a.saturating_sub(OVERSCAN);
        let last = (b + OVERSCAN + 1).min(count);
        let mut items = Vec::with_capacity(last - first + 2);
        items.push(keyed("before", Border::new().width(self.left(first))));
        let jump = ctx.callback(|path| Message::Strip(Update::Jump(path)));
        for index in first..last {
            let state = self.previews.get(&index);
            let preview = state
                .or_else(|| self.provisional.get(&index))
                .and_then(Option::as_ref);
            let is_cloud = self.cloud.get(&index).copied().unwrap_or(false);
            items.push(
                component::<Thumbnail>(
                    index,
                    Tile {
                        path: self.album.paths[index].clone(),
                        mark: library.mark(&self.album.paths[index]),
                        count,
                        index,
                        light,
                        selected: index == self.album.index,
                        preview: preview.map(|p| Bitmap(p.bmp.clone())),
                        is_cloud,
                        has_load_error: state.is_some() && preview.is_none() && !is_cloud,
                        size: self.left(index + 1) - self.left(index),
                        jump: jump.clone(),
                    },
                )
                .keyed(),
            );
        }
        items.push(keyed(
            "after",
            Border::new().width((total - self.left(last)).max(0.)),
        ));
        let strip = ScrollView::new()
            .element_ref(&self.scroll)
            .automation_id("ImageFilmstrip")
            .automation_name(tr!(Strip))
            .height(64.)
            .margin(Thickness::xy(16., 8.))
            .max_width(total.max(1.))
            .horizontal_alignment(HorizontalAlignment::Center)
            .content_orientation(ScrollingContentOrientation::Horizontal)
            .horizontal_scroll_bar_visibility(ScrollingScrollBarVisibility::Hidden)
            .vertical_scroll_bar_visibility(ScrollingScrollBarVisibility::Hidden)
            .content(
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .keyed_children(items),
            );
        entrance
            .apply(Border::new().grid_row(1).content(strip), 12.)
            .into()
    }
}

#[derive(Clone)]
struct Bitmap(Arc<[u8]>);
impl PartialEq for Bitmap {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

#[derive(Clone, PartialEq)]
struct Tile {
    path: PathBuf,
    mark: super::library::Mark,
    count: usize,
    index: usize,
    light: bool,
    selected: bool,
    preview: Option<Bitmap>,
    is_cloud: bool,
    has_load_error: bool,
    size: f64,
    jump: Callback<PathBuf>,
}

struct Thumbnail;
impl Component for Thumbnail {
    type Input = Tile;
    type Message = ();
    fn create(_: &Self::Input, _: &ComponentContext<Self>) -> Self {
        Self
    }
    fn view(&self, input: &Tile, _: &mut ViewContext<Self>) -> View {
        let Tile {
            ref path,
            count,
            index,
            light,
            selected,
            ref preview,
            is_cloud,
            has_load_error,
            size,
            ..
        } = *input;
        let badge_bg = if light {
            Color::argb(235, 243, 243, 243)
        } else {
            Color::argb(235, 32, 32, 32)
        };
        let badge_border = if light {
            Color::argb(30, 0, 0, 0)
        } else {
            Color::argb(40, 255, 255, 255)
        };
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let mut layers = vec![match preview {
            Some(preview) => View::from(
                Image::new()
                    .source_data(EncodedImage::new(preview.0.clone()))
                    .stretch(Stretch::Uniform)
                    .width(size - 18.)
                    .height(46.)
                    .automation_name(tr!(PreviewFile, name)),
            ),
            None => View::from(FontIcon::new().font_size(16.).opacity(0.65).glyph(
                if has_load_error {
                    "\u{e783}"
                } else {
                    "\u{eb9f}"
                },
            )),
        }];
        if input.mark != Default::default() {
            layers.push(
                Border::new()
                    .horizontal_alignment(HorizontalAlignment::Left)
                    .vertical_alignment(VerticalAlignment::Top)
                    .corner_radius(4.)
                    .padding(2.)
                    .background(badge_bg)
                    .is_hit_test_visible(false)
                    .content(TextBlock::new().font_size(10.).text(input.mark.badge()))
                    .into(),
            );
        }
        if is_cloud {
            layers.push(
                Border::new()
                    .horizontal_alignment(HorizontalAlignment::Right)
                    .vertical_alignment(VerticalAlignment::Bottom)
                    .margin(Thickness::new(0., 0., 4., 4.))
                    .padding(3.)
                    .corner_radius(10.)
                    .background(badge_bg)
                    .border_brush(badge_border)
                    .border_thickness(1.)
                    .is_hit_test_visible(false)
                    .content(FontIcon::new().font_size(10.).glyph("\u{e753}"))
                    .into(),
            );
        }
        let target = path.clone();
        let jump = input.jump.clone();
        Button::new()
            .style(ButtonStyle::Subtle)
            .width(size)
            .height(64.)
            .padding(0.)
            .automation_id(format!("FilmstripItem{}", index + 1))
            .automation_name(format!("{} / {count}  {name}", index + 1))
            .on_click(move || jump.call(target.clone()))
            .content(
                Border::new()
                    .width(size - 8.)
                    .height(56.)
                    .corner_radius(7.)
                    .background(ThemeBrush::CardBackground)
                    .border_thickness(if selected { 2. } else { 1. })
                    .border_brush(tile_border(selected))
                    .content(Grid::new().children(layers)),
            )
            .tooltip(tile_tooltip(&name, has_load_error, is_cloud))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_cache_survives_hiding_and_album_changes_but_rejects_replaced_files() {
        let mut strip = Strip::default();
        let path = std::env::temp_dir().join(format!("hdr-strip-{}.jpg", std::process::id()));
        std::fs::write(&path, [1]).unwrap();
        let key = Key::read(path.clone()).unwrap();
        let preview = Preview {
            aspect: 1.,
            bmp: Arc::from([1, 2, 3, 4]),
        };
        strip.remember(&key, &preview);
        strip.hide();
        strip.select(files::Album::default(), None, false);
        let item = Loaded::read(0, &path, true, true, &strip.recent, &|| false);
        assert!(!item.temporary);
        assert!(Arc::ptr_eq(&item.preview.unwrap().bmp, &preview.bmp));
        std::fs::write(&path, [1, 2]).unwrap();
        assert!(strip.lookup(&Key::read(path.clone()).unwrap()).is_none());
        std::fs::remove_file(path).unwrap();
        for i in 0..(MAX_RECENT + 3) {
            let mut next = key.clone();
            next.path = PathBuf::from(format!("{i}.jpg"));
            strip.remember(&next, &preview);
        }
        let cache = strip.recent.lock().unwrap();
        assert_eq!(cache.entries.len(), MAX_RECENT);
        assert_eq!(cache.bytes, MAX_RECENT * 4);
        assert!(cache.entries.iter().all(|(k, _)| k != &key));
        drop(cache);
        // Larger BMPs hit the byte ceiling before the item ceiling.
        let large = Preview {
            aspect: 2.,
            bmp: vec![0; 88 * 1024].into(),
        };
        for i in 0..MAX_RECENT {
            let mut next = key.clone();
            next.path = PathBuf::from(format!("{i}.jpg"));
            strip.remember(&next, &large);
        }
        let cache = strip.recent.lock().unwrap();
        assert_eq!(cache.entries.len(), MAX_PIXELS_BYTES / large.bmp.len());
        assert_eq!(cache.bytes, cache.entries.len() * large.bmp.len());
    }

    #[test]
    #[ignore = "requires local images in HDR_VIEWER_BENCH_INPUT"]
    fn filmstrip_revisit_cost() -> Result<(), String> {
        let input =
            std::env::var_os("HDR_VIEWER_BENCH_INPUT").ok_or("Set HDR_VIEWER_BENCH_INPUT")?;
        let paths: Vec<_> = std::env::split_paths(&input)
            .filter(|p| !p.as_os_str().is_empty())
            .collect();
        assert!(!paths.is_empty());
        let _worker = crate::decode::wic_worker();
        for path in paths {
            let mut cold = Vec::new();
            let mut warm = Vec::new();
            for run in 0..6 {
                let mut strip = Strip::default();
                let start = Instant::now();
                let first = Loaded::read(0, &path, false, true, &strip.recent, &|| false)
                    .preview
                    .ok_or_else(|| format!("No thumbnail for {}", path.display()))?;
                let elapsed = start.elapsed();
                strip.hide();
                let start = Instant::now();
                let again = Loaded::read(0, &path, true, true, &strip.recent, &|| false)
                    .preview
                    .ok_or_else(|| format!("Not cached: {}", path.display()))?;
                let lookup = start.elapsed();
                assert!(Arc::ptr_eq(&first.bmp, &again.bmp));
                if run > 0 {
                    cold.push(elapsed);
                    warm.push(lookup);
                }
            }
            cold.sort_unstable();
            warm.sort_unstable();
            println!(
                "{} median of 5, fresh decode {:.3} ms, validated hit after hide {:.3} ms",
                path.display(),
                cold[2].as_secs_f64() * 1000.,
                warm[2].as_secs_f64() * 1000.
            );
        }
        Ok(())
    }

    #[test]
    fn shell_placeholders_never_replace_an_uploaded_preview() {
        let mut strip = Strip::default();
        strip.album.paths = vec!["a.jpg".into(), "b.jpg".into()].into();
        strip.widths.reset(2);
        let preview = Preview {
            aspect: 1.,
            bmp: Arc::from([1]),
        };
        strip.ready(vec![Loaded {
            index: 1,
            preview: Some(preview.clone()),
            cloud: false,
            temporary: true,
        }]);
        assert!(strip.provisional.contains_key(&1));
        assert!(!strip.previews.contains_key(&1));
        strip.seed(std::path::Path::new("b.jpg"), &preview);
        strip.ready(vec![Loaded {
            index: 1,
            preview: None,
            cloud: true,
            temporary: true,
        }]);
        assert!(!strip.provisional.contains_key(&1));
        assert!(strip.previews[&1].is_some());
        assert!(!strip.cloud[&1]);
    }

    #[test]
    fn visible_and_inflight_work_precedes_idle_overscan() {
        let mut strip = Strip::default();
        strip.album.paths = vec![PathBuf::new(); 300].into();
        strip.widths.reset(300);
        strip.metrics.horizontal_offset = 50. * DEFAULT_WIDTH;
        strip.metrics.viewport_width = 4.5 * DEFAULT_WIDTH;
        let (fast, visible) = strip.wanted(false, |_| false);
        assert!(fast);
        assert_eq!(&visible[..5], &[52, 51, 53, 50, 54]);
        for &index in &visible {
            strip.provisional.insert(index, None);
        }
        let (fast, missing) = strip.wanted(false, |i| i == 52);
        assert!(!fast);
        assert!(!missing.contains(&52));
        assert_eq!(missing.len(), visible.len() - 1);
        let (_, far) = strip.wanted(true, |_| false);
        assert_eq!(far.len(), 2 * RADIUS + 1);
        strip.metrics.viewport_width = 120. * DEFAULT_WIDTH;
        let (_, wide) = strip.wanted(false, |_| false);
        assert!(wide.contains(&170));
        assert!(wide.contains(&60));
    }
    #[test]
    fn scroll_filter_preserves_edges_follow_and_resize() {
        let mut metrics = ScrollViewMetrics {
            horizontal_offset: 120.,
            viewport_width: 800.,
            extent_width: 5000.,
            ..Default::default()
        };
        let mut visible = Visible {
            metrics,
            min: 100.,
            max: 160.,
            follow: false,
        };
        metrics.horizontal_offset = 160.;
        assert!(!visible.contains(metrics));
        metrics.horizontal_offset = 100.;
        assert!(visible.contains(metrics));
        visible.follow = true;
        assert!(!visible.contains(metrics));
        visible.follow = false;
        metrics.viewport_width += 1.;
        assert!(!visible.contains(metrics));
    }

    #[test]
    fn offsets_survive_eviction_and_end_jump() {
        let mut strip = Strip::default();
        let count = 10_000;
        strip.album.paths = vec![PathBuf::new(); count].into();
        strip.widths.reset(count);
        strip.album.index = count - 1;
        strip.follow = true;
        strip.metrics.viewport_width = 820.;
        strip.metrics.horizontal_offset = strip.left(count) - 820.;
        assert!(strip.on_screen());
        for i in 0..count {
            strip.widths.record(i, if i % 2 == 0 { 110. } else { 70. });
            strip.previews.insert(i, None);
        }
        assert!(!strip.on_screen());
        assert_eq!(strip.focus(), count - 1);
        strip.trim();
        assert_eq!(strip.previews.len(), RADIUS + 1);
        assert_eq!(strip.left(count), 900_000.);
        assert_eq!(strip.at(109.9), 0);
        assert_eq!(strip.at(110.), 1);
        assert_eq!(strip.at(strip.left(count)), count - 1);
        strip.metrics.horizontal_offset = strip.left(count) - 820.;
        assert!(strip.on_screen());
        let mut metrics = strip.metrics;
        metrics.horizontal_offset = 0.;
        strip.moved(metrics);
        assert!(!strip.follow);
        assert_eq!(strip.previews.len(), 1);
        assert_eq!(strip.left(count), 900_000.);
    }

    #[test]
    fn filmstrip_cloud_placeholder_error_tooltip_and_case_insensitive_seed() {
        assert_eq!(tile_tooltip("photo.heic", false, false), "photo.heic");
        assert_eq!(
            tile_tooltip("photo.heic", true, false),
            tr!(FilmstripThumbnailLoadErrorFormat, "photo.heic")
        );
        assert_eq!(
            tile_tooltip("photo.heic", false, true),
            tr!(FilmstripCloudPlaceholderFormat, "photo.heic")
        );
        assert_eq!(tile_border(true), ThemeBrush::Accent);
        assert_eq!(tile_border(false), ThemeBrush::CardStroke);

        let mut strip = Strip::default();
        strip.album.paths = vec![
            PathBuf::from(r"C:\Dir\X0001.png"),
            PathBuf::from(r"C:\Dir\X0002.png"),
        ]
        .into();
        strip.widths.reset(2);
        strip.ready(vec![Loaded {
            index: 1,
            preview: None,
            cloud: true,
            temporary: false,
        }]);
        assert_eq!(strip.cloud.get(&1), Some(&true));
        let dummy = Preview {
            aspect: 1.5,
            bmp: std::sync::Arc::from(Vec::<u8>::new()),
        };
        strip.seed(std::path::Path::new(r"C:\Dir\x0002.png"), &dummy);
        assert!(strip.previews.get(&1).and_then(Option::as_ref).is_some());
        assert_eq!(strip.cloud.get(&1), Some(&false));
    }
}
