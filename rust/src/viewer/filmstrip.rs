use super::*;
use crate::renderer::thumbnail::Preview;
use std::{collections::BTreeMap, ops::Range, time::Instant};

const RADIUS: usize = 36;
const DEFAULT_WIDTH: f64 = 88.;
pub(super) const HEIGHT: f64 = 80.;

pub enum Update {
    Metrics(ScrollViewMetrics),
    Recenter,
    Jump(PathBuf),
    Ready(Vec<(usize, Option<Preview>, bool)>),
}

#[derive(Default)]
pub(super) struct Strip {
    pub album: files::Album,
    scroll: ElementRef<ScrollView>,
    _observer: Option<ElementObservation>,
    metrics: ScrollViewMetrics,
    previews: BTreeMap<usize, Option<Preview>>,
    cloud: BTreeMap<usize, bool>,
    job: Option<ComponentTask>,
    follow: bool,
    widths: Widths,
    settle: Option<ComponentTimer>,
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

fn tile_colors(light: bool, selected: bool) -> (Color, Color) {
    match (light, selected) {
        (true, true) => (Color::argb(46, 0, 103, 192), Color::argb(255, 0, 103, 192)),
        (true, false) => (Color::argb(140, 255, 255, 255), Color::argb(24, 0, 0, 0)),
        (false, true) => (
            Color::argb(42, 94, 205, 255),
            Color::argb(255, 103, 205, 255),
        ),
        (false, false) => (
            Color::argb(18, 255, 255, 255),
            Color::argb(24, 255, 255, 255),
        ),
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
        let observer = scroll.observe_view(move |metrics| {
            _ = sender.send(Message::Strip(Update::Metrics(metrics)));
        });
        Self {
            scroll,
            _observer: Some(observer),
            ..Self::default()
        }
    }
    pub fn stop(&mut self) {
        if let Some(job) = self.job.take() {
            job.cancel();
        }
    }
    pub fn hide(&mut self) {
        self.stop();
        self.settle = None;
        self.previews.clear();
        self.cloud.clear();
        self.metrics = ScrollViewMetrics::default();
    }

    pub fn select(&mut self, album: files::Album, preview: Option<Preview>, enabled: bool) {
        self.stop();
        if !Arc::ptr_eq(&album.paths, &self.album.paths) {
            self.previews.clear();
            self.cloud.clear();
            self.widths.reset(album.paths.len());
        }
        self.album = album;
        if !enabled || self.album.paths.len() < 2 {
            self.hide();
            return;
        }
        if let Some(preview) = preview {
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
        focus.saturating_sub(RADIUS)..(focus + RADIUS + 1).min(self.album.paths.len())
    }
    fn trim(&mut self) {
        let range = self.range(self.focus());
        self.previews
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
        let m = self.metrics;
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
    pub fn ready(&mut self, previews: Vec<(usize, Option<Preview>, bool)>) {
        self.job = None;
        for (index, preview, cloud) in previews {
            self.cloud.insert(index, cloud);
            if let std::collections::btree_map::Entry::Vacant(e) = self.previews.entry(index) {
                if preview.is_some() {
                    self.widths.record(index, width(preview.as_ref()));
                }
                e.insert(preview);
            }
        }
        self.trim();
    }

    pub fn load(&mut self, ctx: &ComponentContext<Viewer>, skip_cloud: bool) {
        if self.job.is_some() || self.album.paths.len() < 2 {
            return;
        }
        let focus = self.focus();
        let mut indices: Vec<_> = self
            .range(focus)
            .filter(|i| !self.previews.contains_key(i))
            .collect();
        indices.sort_by_key(|i| i.abs_diff(focus));
        if !self.previews.contains_key(&self.album.index) && !indices.contains(&self.album.index) {
            indices.push(self.album.index);
        }
        if indices.is_empty() {
            return;
        }
        let paths = self.album.paths.clone();
        // Only one background batch at a time. Keep the first paint and
        // adjacent full-resolution uploads ahead of cold thumbnail decodes.
        self.job = Some(ctx.spawn_background(move |cancel| {
            let start = Instant::now();
            let mut batch = Vec::new();
            for index in indices.into_iter().take(4) {
                if cancel.is_cancelled() {
                    break;
                }
                let path = &paths[index];
                let cloud = !files::can_read_background(path);
                batch.push((index, Preview::load(path, skip_cloud), cloud));
                if start.elapsed().as_millis() >= 25 {
                    break;
                }
            }
            Message::Strip(Update::Ready(batch))
        }));
    }

    pub fn view(
        &self,
        ctx: &ViewContext<Viewer>,
        entrance: super::panels::Entrance,
        light: bool,
    ) -> View {
        let count = self.album.paths.len();
        let total = self.left(count);
        let m = self.metrics;
        let x = m.horizontal_offset;
        let first = self.at(x).saturating_sub(3);
        let last = (self.at(x + m.viewport_width.max(1.)) + 4).min(count);
        let mut items = Vec::with_capacity(last - first + 2);
        items.push(keyed("before", Border::new().width(self.left(first))));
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
        for index in first..last {
            let path = &self.album.paths[index];
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let selected = index == self.album.index;
            let state = self.previews.get(&index);
            let preview = state.and_then(Option::as_ref);
            let is_cloud = self.cloud.get(&index).copied().unwrap_or(false);
            let has_load_error = state.is_some() && preview.is_none() && !is_cloud;
            let size = self.left(index + 1) - self.left(index);
            let mut layers = vec![match preview {
                Some(preview) => View::from(
                    Image::new()
                        .source_data(EncodedImage::new(preview.bmp.clone()))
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
            let (bg, border) = tile_colors(light, selected);
            let target = path.clone();
            let tile = Button::new()
                .style(ButtonStyle::Subtle)
                .width(size)
                .height(64.)
                .padding(0.)
                .automation_id(format!("FilmstripItem{}", index + 1))
                .automation_name(format!("{} / {count}  {name}", index + 1))
                .on_click(ctx.callback(move |()| Message::Strip(Update::Jump(target.clone()))))
                .content(
                    Border::new()
                        .width(size - 8.)
                        .height(56.)
                        .corner_radius(7.)
                        .background(bg)
                        .border_thickness(if selected { 2. } else { 1. })
                        .border_brush(border)
                        .content(Grid::new().children(layers)),
                )
                .tooltip(tile_tooltip(&name, has_load_error, is_cloud));
            items.push(keyed(index, tile));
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

#[cfg(test)]
mod tests {
    use super::*;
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
        let (light_bg, light_border) = tile_colors(true, false);
        let (dark_bg, dark_border) = tile_colors(false, false);
        assert_ne!(light_bg, dark_bg);
        assert_ne!(light_border, dark_border);

        let mut strip = Strip::default();
        strip.album.paths = vec![
            PathBuf::from(r"C:\Dir\X0001.png"),
            PathBuf::from(r"C:\Dir\X0002.png"),
        ]
        .into();
        strip.widths.reset(2);
        strip.ready(vec![(1, None, true)]);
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
