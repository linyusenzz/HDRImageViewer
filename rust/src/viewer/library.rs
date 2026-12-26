//! A filtered album is an explicit, reversible view of the current folder
//! or multi-selection. All costly metadata inspection runs off the UI thread.
mod panel;
mod store;
use super::*;
use crate::decode::facts::{self, Info};
use std::{collections::HashMap, path::Path};

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Mark(u8);
impl Mark {
    fn rating(self) -> u8 {
        self.0 & 7
    }
    fn favorite(self) -> bool {
        self.0 & 8 != 0
    }
    fn rejected(self) -> bool {
        self.0 & 16 != 0
    }
    fn rated(self, value: u8) -> Self {
        Self((self.0 & !7) | value.min(5))
    }
    pub fn badge(self) -> String {
        let mut s = String::new();
        if self.favorite() {
            s.push('♥');
        }
        if self.rating() > 0 {
            s.push_str(&format!("{}★", self.rating()));
        }
        if self.rejected() {
            s.push('⚑');
        }
        s
    }
}
fn identity(path: &Path) -> PathBuf {
    path.to_str()
        .map_or_else(|| path.to_owned(), |s| s.to_lowercase().into())
}
type Marks = HashMap<PathBuf, Mark>;
type Paths = Arc<[PathBuf]>;
#[derive(Clone, Copy, Default, Debug, PartialEq)]
struct Query {
    sort: usize,
    filter: usize,
    reverse: bool,
}
impl Query {
    fn matches(self, m: Mark, info: Option<Info>) -> bool {
        match self.filter {
            0 => true,
            1 => info.is_some_and(|i| i.hdr),
            2 => info.is_some_and(|i| !i.hdr),
            3 => info.is_some_and(|i| i.gain),
            4 => m.favorite(),
            5 => m.rejected(),
            6..=10 => usize::from(m.rating()) >= self.filter - 5,
            _ => false,
        }
    }
}
#[derive(Default, Clone)]
struct Cached {
    stamp: Option<Key>,
    info: Option<Info>,
    pixels: Option<u64>,
    taken: Option<String>,
}
type Index = HashMap<PathBuf, Cached>;
#[derive(Default)]
pub(super) struct Library {
    pub open: bool,
    pub hover: Rc<Cell<bool>>,
    marks: Arc<Marks>,
    ready: bool,
    writer: store::Writer,
    // None means the original selection has never been replaced.
    source: Option<Option<Paths>>,
    cache: Arc<std::sync::Mutex<Index>>,
    job: Option<ComponentTask>,
    query: Query,
    status: Option<String>,
}
pub struct Listing {
    paths: Paths,
    first_local: Option<PathBuf>,
    total: usize,
    unknown: usize,
}
pub enum Update {
    Loaded(Result<Marks, String>),
    Rating(u8),
    Favorite,
    Reject,
    Open,
    Picked(Result<Option<PathBuf>, String>),
    Folder(Result<PathBuf, String>),
    Sort(Option<usize>),
    Filter(Option<usize>),
    Reverse(bool),
    Apply,
    Reset,
    Cancel,
    Close,
    Done(Result<Listing, String>),
}

pub(super) fn folder_start(dir: &Path, stopped: impl Fn() -> bool) -> Result<PathBuf, String> {
    let paths = files::Catalog::folder(dir, &stopped)?;
    let resume = store::resume(dir);
    choose_start(&paths, resume.as_deref(), |path| {
        !stopped() && files::can_read_background(path)
    })
    .ok_or_else(|| tr!(LibEmpty).into())
}
fn choose_start(
    paths: &[PathBuf],
    last: Option<&Path>,
    check: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    last.and_then(|last| {
        paths
            .iter()
            .find(|p| files::index::same_path(p, last) && check(p))
    })
    .or_else(|| paths.iter().find(|p| check(p)))
    .cloned()
}
impl Library {
    pub fn init(ctx: &ComponentContext<Viewer>) -> Self {
        ctx.spawn_background(|_| {
            Message::Library(Update::Loaded(store::load().map_err(|e| e.to_string())))
        });
        Self::default()
    }
    pub fn mark(&self, path: &Path) -> Mark {
        self.marks.get(&identity(path)).copied().unwrap_or_default()
    }
    pub fn stop(&mut self) {
        if let Some(job) = self.job.take() {
            job.cancel();
            self.status = None;
        }
    }
    pub fn reset(&mut self) {
        self.stop();
        self.query = Query::default();
        self.status = None;
        self.source = None;
    }
    pub fn remove(&mut self, path: &Path) {
        if let Some(Some(paths)) = &mut self.source {
            *paths = paths
                .iter()
                .filter(|p| !files::index::same_path(path, p))
                .cloned()
                .collect();
        }
    }
    pub fn remember(&mut self, ctx: &ComponentContext<Viewer>, key: &Key, texture: &Texture) {
        let (w, h) = texture.dimensions();
        if let Ok(mut cache) = self.cache.try_lock() {
            if cache.len() >= 16_384 && !cache.contains_key(&key.path) {
                cache.clear();
            }
            let item = cache.entry(key.path.clone()).or_default();
            item.check(key);
            item.info = Some(Info::new(w, h, texture.is_hdr(), texture.has_gain()));
        }
        // Resume is best effort. Failure to save a bookmark must never
        // prevent the user from seeing the current image.
        let _ = self.save(ctx, &key.path, None);
    }
    fn save(
        &mut self,
        ctx: &ComponentContext<Viewer>,
        path: &Path,
        value: Option<Mark>,
    ) -> Result<(), String> {
        let done = ctx.completion();
        self.writer
            .save(path, value, move |e| {
                if value.is_some() {
                    let _ = done.complete(Message::SettingsError(format!(
                        "{} · {e}",
                        tr!(SettingsFailed)
                    )));
                }
            })
            .map_err(|e| e.to_string())
    }
}
impl Cached {
    fn check(&mut self, key: &Key) {
        if self.stamp.as_ref() != Some(key) {
            *self = Self {
                stamp: Some(key.clone()),
                ..Default::default()
            };
        }
    }
}
fn listing(
    paths: &[PathBuf],
    query: Query,
    marks: &Marks,
    cache: &std::sync::Mutex<Index>,
    cancel: &(impl Fn() -> bool + Sync),
) -> Result<Listing, String> {
    let mut rows = Vec::with_capacity(paths.len());
    let classify = matches!(query.filter, 1..=3);
    let mut unknown = 0;
    let _worker = (classify || query.sort == 2).then(crate::decode::wic_worker);
    for path in paths {
        if cancel() {
            return Err(tr!(ScanCancelled).into());
        }
        let mark = marks.get(&identity(path)).copied().unwrap_or_default();
        if !classify && !query.matches(mark, None) {
            continue;
        }
        let mut item = Cached::default();
        if (classify || matches!(query.sort, 1..=3))
            && let Ok(key) = Key::read(path.clone())
        {
            item = cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(path)
                .cloned()
                .unwrap_or_default();
            item.check(&key);
            if (classify || query.sort == 2 || query.sort == 1) && files::can_read_background(path)
            {
                let read = (classify && item.info.is_none())
                    || (query.sort == 2 && item.pixels.is_none() && item.info.is_none());
                if read && let Some(facts) = facts::inspect(path, classify, cancel) {
                    item.pixels = Some(facts.pixels);
                    if classify {
                        item.info = Some(facts);
                    }
                }
                if query.sort == 1 && item.taken.is_none() {
                    item.taken = Some(files::date_taken(path).unwrap_or_default());
                }
                if cancel() {
                    return Err(tr!(ScanCancelled).into());
                }
                if Key::read(path.clone()).ok().as_ref() == Some(&key) {
                    let mut data = cache.lock().unwrap_or_else(|e| e.into_inner());
                    if data.len() < 16_384 || data.contains_key(path) {
                        data.insert(path.clone(), item.clone());
                    }
                } else {
                    item = Cached::default();
                }
            }
        }
        if classify && item.info.is_none() {
            unknown += 1;
            continue;
        }
        if !query.matches(mark, item.info) {
            continue;
        }
        let value = match query.sort {
            1 => item.taken.and_then(|d| {
                d.chars()
                    .filter(|c| c.is_ascii_digit())
                    .collect::<String>()
                    .parse::<u64>()
                    .ok()
            }),
            2 => item.info.map(|i| i.pixels).or(item.pixels),
            3 => item.stamp.map(|k| k.length),
            4 => Some(u64::from(mark.rating())),
            _ => Some(rows.len() as u64),
        };
        if value.is_none() {
            unknown += 1;
        }
        rows.push((value, path));
    }
    // Keep equal values in directory order and unavailable metadata last.
    let descending = (query.sort != 0) ^ query.reverse;
    rows.sort_by(|(a, _), (b, _)| match (a, b) {
        (Some(x), Some(y)) if !descending => x.cmp(y),
        _ => b.cmp(a),
    });
    // A filtered list can contain remote placeholders. Switching to it is
    // not an explicit request to download the top-ranked original.
    let first_local = rows
        .iter()
        .take_while(|_| !cancel())
        .find(|(_, path)| files::can_read_background(path))
        .map(|(_, path)| (*path).clone());
    Ok(Listing {
        first_local,
        paths: rows.into_iter().map(|(_, p)| p.clone()).collect(),
        total: paths.len(),
        unknown,
    })
}
impl Viewer {
    pub(super) fn library_event(
        &mut self,
        ctx: &ComponentContext<Self>,
        update: Update,
    ) -> Result<(), String> {
        use Update::*;
        if (self.page != Page::Image || self.file_actions.exporting() || self.file_actions.modal())
            && !matches!(update, Loaded(_))
        {
            self.library.stop();
            return Ok(());
        }
        match update {
            Loaded(result) => {
                self.library.ready = true;
                self.library.marks = Arc::new(result?);
            }
            Close => {
                self.library.open = false;
                _ = self.canvas.request_focus();
            }
            Cancel => self.library.stop(),
            Sort(Some(i)) if i < 5 => self.library.query.sort = i,
            Filter(Some(i)) if i < 11 => self.library.query.filter = i,
            Reverse(v) => self.library.query.reverse = v,
            Rating(_) | Favorite | Reject if !self.loading && self.library.ready => {
                let Some(key) = &self.current else {
                    return Ok(());
                };
                let old = self.library.mark(&key.path);
                let mark = match update {
                    Rating(v) => old.rated(v),
                    Favorite => Mark(old.0 ^ 8),
                    _ => Mark(old.0 ^ 16),
                };
                self.library.stop();
                self.library.save(ctx, &key.path, Some(mark))?;
                store::update(
                    Arc::make_mut(&mut self.library.marks),
                    key.path.clone(),
                    mark,
                );
                if !self.library.open {
                    self.file_actions
                        .notify(ctx, &format!("{}   {}", tr!(LibStars), mark.badge()));
                }
                _ = self.canvas.request_focus();
            }
            Open if !self.file_actions.busy() && !self.file_actions.modal() => {
                if !ctx.run_window(|window| {
                    Message::Library(Picked(
                        files::pick_directory_with_title(window.as_raw() as isize, tr!(LibOpen))
                            .map_err(|e| e.to_string()),
                    ))
                }) {
                    return Err(tr!(PickerError).into());
                }
            }
            Picked(result) => {
                if let Some(dir) = result? {
                    self.library.stop();
                    self.library.job = Some(ctx.spawn_background(move |cancel| {
                        Message::Library(Folder(folder_start(&dir, || cancel.is_cancelled())))
                    }));
                }
            }
            Folder(result) => {
                // A drop can finish while a later background scan is ongoing.
                // Unregister its callback before changing the active album.
                self.library.stop();
                self.drop_task = None;
                let path = result?;
                self.library.open = false;
                self.open_files(ctx, vec![path]);
            }
            Reset if !self.loading => {
                if let Some(original) = self.library.source.take() {
                    self.explicit = original;
                    if let Some(k) = &self.current {
                        self.schedule_neighbours(ctx, k.path.clone());
                    }
                }
                self.library.reset();
                _ = self.canvas.request_focus();
            }
            Apply if !self.loading && self.library.job.is_none() && self.library.ready => {
                let Some(key) = &self.current else {
                    return Ok(());
                };
                let query = self.library.query;
                if query == Query::default() {
                    return self.library_event(ctx, Reset);
                }
                let original = self
                    .library
                    .source
                    .as_ref()
                    .unwrap_or(&self.explicit)
                    .clone();
                let path = key.path.clone();
                let catalog = self.catalog.clone();
                let cache = self.library.cache.clone();
                let marks = self.library.marks.clone();
                self.library.status = None;
                self.library.job = Some(ctx.spawn_background(move |cancel| {
                    let stop = || cancel.is_cancelled();
                    let result = catalog
                        .album(&path, &original, false, stop)
                        .and_then(|album| listing(&album.paths, query, &marks, &cache, &stop));
                    Message::Library(Done(result))
                }));
            }
            Done(result) => {
                self.library.job = None;
                if self.loading {
                    return Ok(());
                }
                let Some(key) = &self.current else {
                    return Ok(());
                };
                let list = result?;
                self.library.status =
                    Some(tr!(LibCount, list.paths.len(), list.total, list.unknown));
                if list.paths.is_empty() {
                    self.library.status = Some(format!(
                        "{}\n{}",
                        self.library.status.as_deref().unwrap_or_default(),
                        tr!(LibNoMatch)
                    ));
                    return Ok(());
                }
                let here = list
                    .paths
                    .iter()
                    .any(|p| files::index::same_path(p, &key.path));
                let next = if here {
                    None
                } else if let Some(path) = list.first_local {
                    Some(path)
                } else {
                    self.library.status = Some(tr!(LibEmpty).into());
                    return Ok(());
                };
                if self.library.source.is_none() {
                    self.library.source = Some(self.explicit.clone());
                }
                self.explicit = Some(list.paths);
                if let Some(next) = next {
                    self.start(ctx, next, 0);
                } else {
                    self.schedule_neighbours(ctx, key.path.clone());
                }
                _ = self.canvas.request_focus();
            }
            _ => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn opening_another_file_keeps_the_filter_reversible_until_success() {
        let original: Paths = ["first.jpg", "second.avif"].map(PathBuf::from).into();
        let mut viewer = Viewer::default();
        viewer.library.source = Some(Some(original.clone()));
        viewer.library.query.filter = 4;
        viewer.apply_open_files(vec!["broken.png".into()], false, |_| Ok(()));
        assert_eq!(viewer.library.source, Some(Some(original)));
        assert_eq!(viewer.library.query.filter, 4);
    }

    #[test]
    fn folder_resume_checks_membership_access_and_fallback() {
        let list = [PathBuf::from("A.jpg"), PathBuf::from("B.heic")];
        for (name, expected) in [("b.HEIC", 1), ("old.png", 0)] {
            assert_eq!(
                choose_start(&list, Some(Path::new(name)), |_| true),
                Some(list[expected].clone())
            )
        }
        assert_eq!(
            choose_start(&list, Some(&list[1]), |p| p != list[1]),
            Some(list[0].clone())
        );
        assert!(choose_start(&list, None, |_| false).is_none());
    }
    #[test]
    fn rating_and_flags_filter_independently() {
        let list = [
            PathBuf::from("B.jpg"),
            PathBuf::from("C.heic"),
            PathBuf::from("A.avif"),
        ];
        let mut marks = Marks::new();
        for (path, mark) in list.iter().zip([Mark(8 + 4), Mark(16 + 5), Mark(8 + 1)]) {
            store::update(&mut marks, path.clone(), mark);
        }
        let cache = Default::default();
        for (sort, filter, reverse, want) in [
            (4, 0, false, vec![1, 0, 2]),
            (0, 4, true, vec![2, 0]),
            (4, 5, false, vec![1]),
            (4, 9, false, vec![1, 0]),
        ] {
            let l = listing(
                &list,
                Query {
                    sort,
                    filter,
                    reverse,
                },
                &marks,
                &cache,
                &|| false,
            )
            .unwrap();
            assert_eq!(
                l.paths.to_vec(),
                want.into_iter()
                    .map(|i| list[i].clone())
                    .collect::<Vec<_>>()
            );
        }
        assert!(listing(&list, Query::default(), &marks, &cache, &|| true).is_err());
        let info = Info::new(1, 1, false, true);
        assert!(
            Query {
                filter: 1,
                ..Default::default()
            }
            .matches(Mark(0), Some(info))
        );
        assert!(
            Query {
                filter: 3,
                ..Default::default()
            }
            .matches(Mark(0), Some(info))
        );
        assert!(
            !Query {
                filter: 2,
                ..Default::default()
            }
            .matches(Mark(0), Some(info))
        );
    }
}
