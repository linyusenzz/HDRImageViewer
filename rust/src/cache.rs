//! The active texture belongs to Renderer. Neighbour admission counts
//! nominal pixel data, including mips and gain maps, against a live budget.
use crate::{
    decode::{self, Load},
    files,
    renderer::{Prepared, Texture, Uploader},
    settings::{Loading, MAX_RADIUS},
};
use std::{
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
    sync::Arc,
};
use windows::Win32::{
    Foundation::HANDLE,
    Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_BASIC_INFO, FILE_FLAG_OPEN_NO_RECALL, FILE_ID_INFO,
        FILE_READ_ATTRIBUTES, FILE_STANDARD_INFO, FileBasicInfo, FileIdInfo, FileStandardInfo,
        GetFileInformationByHandleEx,
    },
};

pub const BUDGET: u64 = 256 * 1024 * 1024;

#[derive(Clone, Debug, Eq)]
pub struct Key {
    pub path: PathBuf,
    pub length: u64,
    modified: u64, // Windows FILETIME ticks, also used by MetadataExt.
    local: bool,
    revision: Option<(FILE_ID_INFO, i64)>,
}

impl PartialEq for Key {
    fn eq(&self, other: &Self) -> bool {
        self.length == other.length
            && self.modified == other.modified
            && self.revision == other.revision
            && files::index::same_path(&self.path, &other.path)
    }
}

// A replacement or an in-place edit can preserve both length and last write
// time. Check identity and change time without reading the image a second time.
// Keep the old metadata-only fallback for placeholders and unsupported volumes.
type Stamp = (u64, u64, bool, Option<(FILE_ID_INFO, i64)>);
fn read_stamp(path: &Path) -> Option<Stamp> {
    let file = std::fs::File::options()
        .access_mode(FILE_READ_ATTRIBUTES.0)
        .custom_flags(FILE_FLAG_OPEN_NO_RECALL.0)
        .open(path)
        .ok()?;
    let handle = HANDLE(file.as_raw_handle());
    let mut basic = FILE_BASIC_INFO::default();
    let mut standard = FILE_STANDARD_INFO::default();
    // SAFETY: the file owns this handle throughout. Each output type and
    // size correspond to its requested information class.
    unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileBasicInfo,
            (&raw mut basic).cast(),
            size_of_val(&basic) as u32,
        )
        .ok()?;
        GetFileInformationByHandleEx(
            handle,
            FileStandardInfo,
            (&raw mut standard).cast(),
            size_of_val(&standard) as u32,
        )
        .ok()?;
    }
    let local = files::local(basic.FileAttributes);
    let revision = if local && basic.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0 {
        let mut id = FILE_ID_INFO::default();
        unsafe {
            GetFileInformationByHandleEx(
                handle,
                FileIdInfo,
                (&raw mut id).cast(),
                size_of_val(&id) as u32,
            )
        }
        .ok()
        .map(|()| (id, basic.ChangeTime))
    } else {
        None
    };
    Some((
        standard.EndOfFile.try_into().ok()?,
        basic.LastWriteTime as u64,
        local,
        revision,
    ))
}

pub(crate) struct Decoded {
    image: Load<decode::Image>,
    origin: decode::Origin,
    kind: decode::Container,
}

// The input is cloned by Reactor. Exactly one viewer can claim the decoder,
// and only a background task may wait for it.
type LaunchCancellation = std::sync::OnceLock<Box<dyn Fn() -> bool + Send + Sync>>;

pub struct Predecode {
    cancel: Arc<LaunchCancellation>,
    pub path: PathBuf,
    job: std::thread::JoinHandle<Result<(Key, Decoded), String>>,
}

#[derive(Clone, Default)]
pub struct LaunchImage(std::rc::Rc<std::cell::Cell<Option<Predecode>>>);

impl PartialEq for LaunchImage {
    fn eq(&self, other: &Self) -> bool {
        std::rc::Rc::ptr_eq(&self.0, &other.0)
    }
}

impl LaunchImage {
    pub fn begin(path: Option<&PathBuf>) -> Self {
        let result = Self::default();
        if let Some(path) = path.filter(|p| files::supported(p)) {
            let source = path.clone();
            // The first decode starts before Reactor creates its task. Attach
            // the token once claimed, or stop when the launch is discarded.
            let cancel = Arc::new(LaunchCancellation::new());
            let pending = Arc::downgrade(&cancel);
            if let Ok(job) = std::thread::Builder::new()
                .name("first-image".into())
                .spawn(move || {
                    let key = Key::read(source)?;
                    let decoded = key.decode(&decode::Scratch::default(), None, &|| {
                        pending
                            .upgrade()
                            .is_none_or(|slot| slot.get().is_some_and(|cancelled| cancelled()))
                    })?;
                    Ok((key, decoded))
                })
            {
                result.0.set(Some(Predecode {
                    cancel,
                    path: path.clone(),
                    job,
                }));
            }
        }
        result
    }

    pub fn take(&self) -> Option<Predecode> {
        self.0.take()
    }
}

impl Predecode {
    pub fn submit(
        self,
        device: &Uploader,
        cancelled: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Result<(Key, Box<Prepared>), String> {
        let cancelled = self.cancel.get_or_init(|| Box::new(cancelled));
        let (key, decoded) = self.job.join().map_err(|_| tr!(BadImage).to_owned())??;
        let Load::Ready(prepared) = key.submit(device, decoded, None, true, cancelled)? else {
            return Err(tr!(BadImage).into());
        };
        Ok((key, prepared))
    }
}

impl Key {
    pub fn locate(
        catalog: &files::Catalog,
        path: PathBuf,
        steps: i32,
        explicit: &Option<Arc<[PathBuf]>>,
        cancelled: impl Fn() -> bool,
        skipped: &mut Vec<PathBuf>,
    ) -> Result<Option<Self>, String> {
        // Direct opens, reloads and clicks must report the requested file's error.
        if steps == 0 {
            return Self::read(path).map(Some);
        }
        catalog.navigate(
            &path,
            steps,
            explicit,
            cancelled,
            |candidate| match Self::read(candidate.to_owned()) {
                Ok(key) => Some(key),
                Err(_) => {
                    skipped.push(candidate.to_owned());
                    None
                }
            },
        )
    }

    pub fn read(path: PathBuf) -> Result<Self, String> {
        if let Some((length, modified, local, revision)) = read_stamp(&path) {
            return Ok(Self {
                path,
                length,
                modified,
                local,
                revision,
            });
        }
        let metadata = path.metadata().map_err(|e| e.to_string())?;
        Ok(Self {
            revision: None,
            local: files::local(metadata.file_attributes()),
            path,
            length: metadata.len(),
            modified: metadata.last_write_time(),
        })
    }

    pub fn prepare(
        &self,
        device: &Uploader,
        limit: Option<(u64, bool)>,
        cancelled: impl Fn() -> bool + Sync,
    ) -> Result<Load<Box<Prepared>>, String> {
        if cancelled() {
            return Err(tr!(LoadingCancelled).into());
        }
        if matches!(limit, Some((_, true))) && !files::can_read_background(&self.path) {
            return Ok(Load::Offline);
        }
        let budget = limit.map(|(available, _)| available);
        let decoded = self.decode(&device.scratch, budget, &cancelled)?;
        self.submit(device, decoded, budget, true, cancelled)
    }

    pub fn prepare_batch(
        &self,
        device: &Uploader,
        cancelled: impl Fn() -> bool + Sync,
    ) -> Result<Load<Box<Prepared>>, String> {
        let decoded = self.decode(&device.scratch, None, &cancelled)?;
        self.submit(device, decoded, None, false, cancelled)
    }

    pub(crate) fn decode(
        &self,
        scratch: &decode::Scratch,
        budget: Option<u64>,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<Decoded, String> {
        let mut origin = decode::Origin::default();
        let (image, kind) =
            decode::load_for_view(&self.path, scratch, &mut origin, budget, cancelled)?;
        Ok(Decoded {
            image,
            origin,
            kind,
        })
    }

    pub(crate) fn submit(
        &self,
        device: &Uploader,
        decoded: Decoded,
        budget: Option<u64>,
        fit_cache: bool,
        cancelled: impl Fn() -> bool,
    ) -> Result<Load<Box<Prepared>>, String> {
        let Decoded {
            image: loaded,
            origin,
            kind,
        } = decoded;
        if cancelled() {
            return Err(tr!(ChangedOrCancelled).into());
        }
        let current = Self::read(self.path.clone())?;
        if current != *self {
            return Err(tr!(ChangedOrCancelled).into());
        }
        let image = match loaded {
            Load::Ready(image) => image,
            Load::OverBudget(bytes) => return Ok(Load::OverBudget(bytes)),
            Load::Offline => return Ok(Load::Offline),
        };
        if let Some(available) = budget {
            let bytes = image.texture_bytes();
            if bytes > available {
                return Ok(Load::OverBudget(bytes));
            }
        }
        // A network metadata read can outlive the request. Do not submit
        // obsolete frames to D3D even if the file stamp still matches.
        if cancelled() {
            return Err(tr!(ChangedOrCancelled).into());
        }
        let mut prepared = device.submit(image)?;
        prepared.set_origin(origin, kind);
        if fit_cache {
            prepared.enable_fit_cache(|| current.on_fixed_disk());
        }
        Ok(Load::Ready(Box::new(prepared)))
    }

    // Called only by the loader. Do not rely on a network share, removable
    // drive or offline placeholder for on-demand recovery of source data.
    pub(crate) fn on_fixed_disk(&self) -> bool {
        self.local && Self::fixed_drive(&self.path)
    }

    pub(crate) fn fixed_drive(path: &Path) -> bool {
        use std::path::{Component, Prefix};
        use windows::{
            Win32::{Storage::FileSystem::GetDriveTypeW, System::WindowsProgramming::DRIVE_FIXED},
            core::HSTRING,
        };
        let Some(Component::Prefix(prefix)) = path.components().next() else {
            return false;
        };
        let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
            return false;
        };
        let root = HSTRING::from(format!("{}:\\", char::from(letter)));
        unsafe { GetDriveTypeW(&root) == DRIVE_FIXED }
    }

    pub fn restore(
        &self,
        device: &Uploader,
        cancelled: impl Fn() -> bool + Sync,
    ) -> Result<Box<Prepared>, String> {
        if cancelled() {
            return Err(tr!(FileChanged).into());
        }
        // A placeholder can be evicted without changing length or modified time.
        let current = Self::read(self.path.clone())?;
        if !current.on_fixed_disk() || current != *self {
            return Err(tr!(FileChanged).into());
        }
        current
            .prepare(device, None, cancelled)?
            .ready()
            .ok_or_else(|| tr!(FileChanged).into())
    }
}

pub fn neighbours(
    album: &files::Album,
    direction: i32,
    loading: Loading,
    cancelled: impl Fn() -> bool,
) -> Vec<Key> {
    neighbour_range(album, direction, loading, 1, cancelled)
}

pub fn neighbour_range(
    album: &files::Album,
    direction: i32,
    loading: Loading,
    first: usize,
    cancelled: impl Fn() -> bool,
) -> Vec<Key> {
    if !loading.preload {
        return Vec::new();
    }
    // Pop nearest first, alternating sides with the travel direction first.
    let forward = if direction < 0 { -1 } else { 1 };
    let mut offsets: Vec<isize> = (first as isize..=loading.radius.min(MAX_RADIUS) as isize)
        .flat_map(|n| [n, -n])
        .collect();
    if direction.unsigned_abs() > 1 {
        // Keep a one-step reversal fast, but while stepping continuously
        // spend the remaining budget in the direction of travel first.
        offsets.sort_by_key(|&n| n < -1);
    }
    let mut keys: Vec<_> = offsets
        .into_iter()
        .map(|n| n * forward)
        .filter_map(|offset| album.index.checked_add_signed(offset))
        .filter_map(|i| album.paths.get(i))
        .take_while(|_| !cancelled())
        .filter_map(|p| Key::read(p.to_owned()).ok())
        .filter(|key| !loading.skip_cloud || key.local)
        .collect();
    keys.reverse();
    keys
}

#[derive(Default)]
pub struct Cache {
    budget: Option<u64>,
    textures: Vec<(Key, Texture)>,
    previous: Option<Key>,
    order: Vec<Key>,
    sizes: Vec<(Key, u64)>,
}

impl Cache {
    // A large viewport may prevent compaction until the next idle pass.
    // Report remaining candidates without skipping any other neighbours.
    pub fn compact(&mut self, renderer: &crate::renderer::Renderer) -> bool {
        let mut pending = false;
        for (_, texture) in &mut self.textures {
            renderer.cache_fit(texture);
            pending |= texture.can_cache_fit();
        }
        pending
    }

    pub fn used(&self) -> u64 {
        self.textures
            .iter()
            .map(|(_, texture)| texture.cache_bytes())
            .sum()
    }

    /// Estimate the prior view and the next two uploads, or up to four
    /// ahead during continuous travel. Use real upload costs (including
    /// mips and gain planes), not the compressed sizes of the files.
    pub fn working_set(&self, source: u64, radius: usize, direction: i32) -> u64 {
        let ahead = radius.min(if direction.unsigned_abs() > 1 { 4 } else { 2 });
        let measured = self.sizes.iter().rev().take(4);
        let count = measured.len() as u64;
        let typical =
            measured.fold(source, |sum, (_, size)| sum.saturating_add(*size)) / (count + 1);
        source.saturating_add(typical.saturating_mul(ahead as u64))
    }

    fn budget(&self) -> u64 {
        self.budget.unwrap_or(BUDGET)
    }

    pub fn remaining(&self) -> u64 {
        self.budget().saturating_sub(self.used())
    }

    pub fn set_budget(&mut self, bytes: u64) {
        self.budget = Some(bytes);
        while self.used() > bytes {
            self.evict_one();
        }
    }

    // When jumping via the filmstrip, keep the previous view within the
    // same preload radius. The next image in the direction of travel still
    // has first priority. Do not let a stale stamp pin a changed file.
    pub fn leave(&mut self, key: Key, texture: Texture) {
        self.previous = Some(key.clone());
        self.insert(key, texture);
    }

    pub fn plan(&mut self, keys: &mut Vec<Key>, jump_from: Option<&std::path::Path>) {
        if let Some(previous) = &self.previous
            && let Some(index) = keys.iter().position(|key| key == previous)
            && index + 2 < keys.len()
        {
            let recent = keys.remove(index);
            keys.insert(keys.len() - 1, recent);
        }
        let keep_last = self.previous.as_ref().is_some_and(|key| {
            jump_from.is_some_and(|from| files::index::same_path(&key.path, from))
        });
        self.retain(keys, keep_last);
        self.sizes.retain(|(k, _)| keys.contains(k));
    }

    fn priority(&self, key: &Key) -> usize {
        if let Some(pos) = self.order.iter().position(|v| v == key) {
            pos + 1
        } else if self.order.is_empty() || self.previous.as_ref() == Some(key) {
            self.order.len() + 1
        } else {
            0
        }
    }

    fn retain(&mut self, keys: &[Key], keep_last: bool) {
        // A large jump can be a comparison between two distant images.
        // Keep the last displayed texture without adding a read outside
        // the preload radius. Leave at least half the budget for neighbours.
        // A later take still needs the exact current file stamp.
        self.order = keys.to_vec();
        self.textures.retain(|(k, texture)| {
            keys.contains(k)
                || (keep_last
                    && self.previous.as_ref() == Some(k)
                    && texture.cache_bytes() <= self.budget.unwrap_or(BUDGET) / 2)
        });
        self.textures
            .sort_by_key(|(k, _)| keys.iter().position(|v| v == k).unwrap_or(keys.len()));
    }

    // Repeated navigation can encounter the same over-budget neighbour
    // many times. Reuse the measured allocation for an unchanged file.
    pub fn fits(&self, key: &Key, farther: &[Key]) -> bool {
        self.sizes
            .iter()
            .find(|(k, _)| k == key)
            .is_none_or(|(_, size)| *size <= self.available_for(farther))
    }

    // Only lower priority entries may be evicted.
    pub fn available_for(&self, farther: &[Key]) -> u64 {
        self.remaining()
            + self
                .textures
                .iter()
                .filter(|(k, _)| farther.contains(k))
                .map(|(_, t)| t.cache_bytes())
                .sum::<u64>()
    }

    pub fn thumbnail(&self, key: &Key) -> Option<&crate::renderer::thumbnail::Preview> {
        self.textures
            .iter()
            .find(|(k, _)| k == key)?
            .1
            .thumbnail
            .as_ref()
    }

    pub fn contains(&self, key: &Key) -> bool {
        self.textures.iter().any(|(k, _)| k == key)
    }

    pub fn take(&mut self, key: &Key) -> Option<Texture> {
        let index = self.textures.iter().position(|(k, _)| k == key)?;
        Some(self.textures.remove(index).1)
    }

    pub fn remember_size(&mut self, key: &Key, bytes: u64) {
        self.sizes
            .retain(|(k, _)| !files::index::same_path(&k.path, &key.path));
        if self.sizes.len() > 2 * MAX_RADIUS {
            self.sizes.remove(0);
        }
        self.sizes.push((key.clone(), bytes));
    }

    fn evict_one(&mut self) {
        let victim = self
            .textures
            .iter()
            .enumerate()
            .min_by_key(|(index, (k, _))| (self.priority(k), *index))
            .expect("eviction requires at least one cached neighbour")
            .0;
        self.textures.remove(victim);
    }

    pub fn insert(&mut self, key: Key, texture: Texture) {
        self.remember_size(&key, texture.bytes);
        let bytes = texture.cache_bytes();
        if bytes > self.budget() {
            return;
        }
        self.textures
            .retain(|(k, _)| !files::index::same_path(&k.path, &key.path));
        while !self.textures.is_empty()
            && (self.textures.len() >= 2 * MAX_RADIUS || bytes > self.remaining())
        {
            self.evict_one();
        }
        self.textures.push((key, texture));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        decode::{Image, Pixels},
        renderer::Renderer,
    };
    #[test]
    fn explicit_navigation_skips_missing_metadata_once_in_either_direction() {
        let dir = std::env::temp_dir().join(format!("hdr-nav-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let paths: Arc<[PathBuf]> = (0..6).map(|n| dir.join(format!("{n}.png"))).collect();
        for i in [1, 4] {
            std::fs::write(&paths[i], [0]).unwrap();
        }
        let catalog = files::Catalog::default();
        let explicit = Some(paths.clone());
        for (start, step, target, missing) in [
            (1, 1, Some(4), vec![2, 3]),
            (4, -1, Some(1), vec![3, 2]),
            (4, i32::MIN, Some(1), vec![0]),
            (1, i32::MAX, Some(4), vec![5]),
            (1, -1, None, vec![0]),
            (4, 1, None, vec![5]),
        ] {
            let mut skipped = Vec::new();
            let key = Key::locate(
                &catalog,
                paths[start].clone(),
                step,
                &explicit,
                || false,
                &mut skipped,
            )
            .unwrap();
            assert_eq!(key.map(|k| k.path), target.map(|i: usize| paths[i].clone()));
            assert_eq!(
                skipped,
                missing
                    .iter()
                    .map(|&i: &usize| paths[i].clone())
                    .collect::<Vec<_>>()
            );
        }
        let mut skipped = Vec::new();
        assert!(
            Key::locate(
                &catalog,
                paths[2].clone(),
                0,
                &explicit,
                || false,
                &mut skipped
            )
            .is_err()
        );
        assert!(
            Key::locate(
                &catalog,
                paths[1].clone(),
                1,
                &explicit,
                || true,
                &mut skipped
            )
            .is_err()
        );
        assert!(skipped.is_empty());
        for i in [1, 4] {
            std::fs::remove_file(&paths[i]).unwrap();
        }
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn nearest_first_without_duplicates_at_album_edges() {
        let dir = std::env::temp_dir().join(format!("hdr-neighbours-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let paths: Vec<_> = (0..7)
            .map(|i| {
                let p = dir.join(format!("{i}.png"));
                std::fs::write(&p, [0]).unwrap();
                p
            })
            .collect();
        let album = files::Album {
            paths: paths.clone().into(),
            index: 2,
        };
        let order = |direction, loading| {
            neighbours(&album, direction, loading, || false)
                .into_iter()
                .rev()
                .map(|k| k.path)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            order(1, Loading::default()),
            [3, 1, 4, 0, 5, 6].map(|i| paths[i].clone())
        );
        assert_eq!(
            order(2, Loading::default()),
            [3, 1, 4, 5, 6, 0].map(|i| paths[i].clone())
        );
        // Publishing the first two neighbours early must keep the complete
        // queue identical, including the reversal slot on a fast sequence.
        for dir in [-2, -1, 1, 2] {
            let loading = Loading::default();
            let mut staged = neighbour_range(&album, dir, loading, 2, || false);
            staged.extend(neighbours(
                &album,
                dir,
                Loading {
                    radius: 1,
                    ..loading
                },
                || false,
            ));
            assert_eq!(staged, neighbours(&album, dir, loading, || false));
        }
        assert!(neighbours(&album, 1, Loading::default(), || true).is_empty());
        assert_eq!(
            order(
                -1,
                Loading {
                    radius: 1,
                    ..Default::default()
                }
            ),
            [paths[1].clone(), paths[3].clone()]
        );
        assert!(
            order(
                1,
                Loading {
                    preload: false,
                    ..Default::default()
                }
            )
            .is_empty()
        );
        for p in paths {
            std::fs::remove_file(p).unwrap()
        }
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn cache_rejects_stale_entries_and_limits_memory() {
        let renderer = Renderer::new(2, 2).unwrap();
        let create = || {
            renderer.finish(
                renderer
                    .uploader()
                    .prepare(&Image {
                        width: 2,
                        height: 2,
                        has_alpha: true,
                        pixels: Pixels::Rgba8(vec![255; 16]),
                    })
                    .unwrap(),
            )
        };
        let key = |i| Key {
            path: format!("{i}.jpg").into(),
            length: 10,
            modified: 0,
            local: true,
            revision: None,
        };
        let mut cache = Cache::default();
        for i in 1..=3 {
            cache.insert(key(i), create());
        }
        assert!(cache.contains(&key(1)));
        cache.retain(&[key(3), key(2)], false);
        assert!(!cache.contains(&key(1)));
        assert_eq!(cache.available_for(&[key(3)]), BUDGET - 20);
        assert_eq!(cache.remaining(), BUDGET - 40);
        let mut changed = key(2);
        changed.length += 1;
        assert!(cache.take(&changed).is_none());
        changed.length -= 1;
        changed.modified += 10_000_000;
        assert!(cache.take(&changed).is_none());
        cache.retain(&[key(2)], false);
        assert!(cache.take(&key(3)).is_none());
        assert!(cache.take(&key(2)).is_some());
        let mut huge = create();
        huge.bytes = BUDGET + 1;
        cache.insert(key(4), huge);
        assert_eq!(cache.remaining(), BUDGET);
        assert!(!cache.fits(&key(4), &[]));
        let mut changed = key(4);
        changed.length += 1;
        assert!(cache.fits(&changed, &[]));

        // Repeated jumps must preserve the last view ahead of speculative
        // work, yet still respect the total budget and configured radius.
        for i in 1..=3 {
            let mut t = create();
            t.bytes = BUDGET / 2;
            if i == 3 {
                cache.leave(key(i), t)
            } else {
                cache.insert(key(i), t)
            }
        }
        let mut keys = vec![key(3), key(2), key(1)];
        cache.plan(&mut keys, None);
        assert_eq!(keys, vec![key(2), key(3), key(1)]);
        assert!(cache.fits(&key(1), &keys[..2]));
        let mut t = create();
        t.bytes = BUDGET / 2;
        cache.insert(key(1), t);
        assert!(!cache.fits(&key(2), &[]));
        assert!(cache.contains(&key(3)));
        assert_eq!(cache.remaining(), 0);
        let mut next = vec![key(2), key(1)];
        // A far jump may reuse an existing image but cannot schedule a
        // download or decode of that old image outside the configured radius.
        cache.plan(&mut next, Some(&key(3).path));
        assert_eq!(next, vec![key(2), key(1)]);
        assert!(cache.contains(&key(3)));
        assert_eq!(cache.remaining(), 0);
        let mut stale = key(3);
        stale.length += 1;
        assert!(cache.take(&stale).is_none());
        cache.plan(&mut next, Some(&key(4).path));
        assert!(!cache.contains(&key(3)));
        let mut large = create();
        large.bytes = BUDGET / 2 + 1;
        cache.leave(key(8), large);
        cache.plan(&mut next, Some(&key(8).path));
        assert!(!cache.contains(&key(8)));
    }

    #[test]
    fn key_and_cache_match_windows_case_alias_paths() {
        let renderer = Renderer::new(2, 2).unwrap();
        let create = || {
            renderer.finish(
                renderer
                    .uploader()
                    .prepare(&Image {
                        width: 2,
                        height: 2,
                        has_alpha: true,
                        pixels: Pixels::Rgba8(vec![255; 16]),
                    })
                    .unwrap(),
            )
        };
        let make_key = |name: &str| Key {
            path: PathBuf::from(name),
            length: 42,
            modified: 0,
            local: true,
            revision: None,
        };
        let lower_ascii = make_key(r"C:\Album\x0001.png");
        let upper_ascii = make_key(r"C:\Album\X0001.png");
        let lower_accent = make_key(r"C:\Album\école.png");
        let upper_accent = make_key(r"C:\Album\École.png");
        assert_eq!(lower_ascii, upper_ascii);
        assert_eq!(lower_accent, upper_accent);

        let mut cache = Cache::default();
        cache.insert(lower_ascii.clone(), create());
        cache.insert(lower_accent.clone(), create());
        assert!(cache.contains(&upper_ascii));
        assert!(cache.contains(&upper_accent));
        // Updating under an alias casing replaces rather than duplicating.
        cache.insert(upper_ascii.clone(), create());
        assert_eq!(cache.textures.len(), 2);
        assert!(cache.take(&upper_ascii).is_some());
        assert!(!cache.contains(&lower_ascii));

        // jump_from case-alias retains previous texture across far jump.
        let mut t = create();
        t.bytes = BUDGET / 4;
        cache.leave(lower_accent.clone(), t);
        let mut plan = vec![make_key(r"C:\Album\other.png")];
        cache.plan(&mut plan, Some(Path::new(r"c:\album\École.png")));
        assert!(cache.contains(&upper_accent));

        // An unexpectedly large retained texture cannot wrap the remaining
        // budget and admit another upload without eviction.
        cache.textures[0].1.bytes = BUDGET + 1;
        assert_eq!(cache.remaining(), 0);
        cache.insert(lower_ascii.clone(), create());
        assert!(!cache.contains(&upper_accent));
        assert!(cache.contains(&lower_ascii));
    }

    #[test]
    fn working_set_follows_measured_upload_sizes_direction_and_radius() {
        let mut cache = Cache::default();
        let mut key = Key::read(std::env::current_exe().unwrap()).unwrap();
        let mib = 1024 * 1024;
        assert_eq!(cache.working_set(100 * mib, 5, 1), 300 * mib);
        cache.remember_size(&key, 200 * mib);
        assert_eq!(cache.working_set(100 * mib, 5, 1), 400 * mib);
        assert_eq!(cache.working_set(100 * mib, 5, -2), 700 * mib);
        assert_eq!(cache.working_set(100 * mib, 1, 2), 250 * mib);
        key.length += 1;
        cache.remember_size(&key, 80 * mib);
        assert_eq!(cache.working_set(100 * mib, 5, 2), 460 * mib);
        cache.plan(&mut Vec::new(), None);
        assert_eq!(cache.working_set(100 * mib, 5, 2), 500 * mib);
        assert_eq!(cache.working_set(u64::MAX, 5, 2), u64::MAX);
    }

    #[test]
    fn stepping_forward_under_tight_budget_retains_next_image_over_farther_neighbours() {
        let renderer = Renderer::new(2, 2).unwrap();
        let sized = |bytes: u64| {
            let mut t = renderer.finish(
                renderer
                    .uploader()
                    .prepare(&Image {
                        width: 2,
                        height: 2,
                        has_alpha: true,
                        pixels: Pixels::Rgba8(vec![255; 16]),
                    })
                    .unwrap(),
            );
            t.bytes = bytes;
            t
        };
        let key = |i: usize| Key {
            path: PathBuf::from(format!("{i}.png")),
            length: 10,
            modified: 0,
            local: true,
            revision: None,
        };
        let mut cache = Cache::default();
        // Viewing image 0 going forward: keys are ordered farthest-first so pop() fetches 1, 2, 3.
        let mut keys = vec![key(4), key(3), key(2), key(1)];
        cache.plan(&mut keys, None);
        let mib = 1024 * 1024;
        cache.insert(key(1), sized(70 * mib));
        cache.insert(key(2), sized(90 * mib));
        cache.insert(key(3), sized(90 * mib));
        // Step 0 -> 1: take(1), then leave(0) before next plan() runs.
        assert!(cache.take(&key(1)).is_some());
        cache.leave(key(0), sized(90 * mib));
        // Tight budget (180 + 90 > 256 MiB) must evict farther neighbour 3, retaining +1 (2) and 0.
        assert!(
            cache.contains(&key(2)),
            "immediate +1 neighbour must be retained"
        );
        assert!(cache.contains(&key(0)), "just-left image must be retained");
        assert!(
            !cache.contains(&key(3)),
            "farther neighbour must be evicted first"
        );
        cache.set_budget(90 * mib);
        assert_eq!(cache.used(), 90 * mib);
        cache.set_budget(0);
        assert!(cache.textures.is_empty());
        assert_eq!(cache.remaining(), 0);
        cache.set_budget(480 * mib);
        cache.insert(key(4), sized(366 * mib));
        assert_eq!(cache.remaining(), 114 * mib);
    }

    #[test]
    #[ignore = "requires HDR_VIEWER_INTEGRATION release sample files and D3D11"]
    fn prefetch_gain_planes_fit_at_the_exact_uploaded_cost() {
        let dir = PathBuf::from(std::env::var_os("HDR_VIEWER_INTEGRATION").unwrap()).join("codecs");
        let renderer = Renderer::new(1, 1).unwrap();
        let device = renderer.uploader();
        for name in [
            "gainmap-Rgb.avif",
            "gainmap-Monochrome.heic",
            "ultrahdr-Rgb.jpg",
            "alternate.jpg",
        ] {
            let key = Key::read(dir.join(name)).unwrap();
            let load = |limit: Option<u64>| {
                key.prepare(&device, limit.map(|n| (n, true)), || false)
                    .unwrap()
            };
            let full = renderer.finish(*load(None).ready().unwrap());
            assert!(full.has_gain());
            let required = full.bytes;
            assert!(
                matches!(load(Some(required - 1)), Load::OverBudget(n) if n == required),
                "{name}"
            );
            let admitted = renderer.finish(*load(Some(required)).ready().unwrap());
            assert_eq!(admitted.bytes, required, "{name}");
            assert!(admitted.has_gain());
        }
    }

    #[test]
    fn launch_decode_is_single_use_and_rechecks_the_file_before_upload() {
        let path = std::env::temp_dir().join(format!("hdr-launch-test-{}.hdr", std::process::id()));
        std::fs::write(
            &path,
            b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 1 +X 1\n\x80\x80\x80\x81",
        )
        .unwrap();
        let renderer = Renderer::new(1, 1).unwrap();
        let uploader = renderer.uploader();
        let launch = LaunchImage::begin(Some(&path));
        let first = launch.clone().take().unwrap();
        assert!(launch.take().is_none());
        assert!(first.submit(&uploader, || false).is_ok());
        let cancelled = LaunchImage::begin(Some(&path)).take().unwrap();
        assert!(cancelled.submit(&uploader, || true).is_err());
        // The second poll follows the last file stamp check. Simulate a
        // new navigation while the underlying filesystem was responding.
        let stale = LaunchImage::begin(Some(&path)).take().unwrap();
        let (key, decoded) = stale.job.join().unwrap().unwrap();
        let checked = std::cell::Cell::new(false);
        assert!(matches!(
            key.submit(&uploader, decoded, None, true, || checked.replace(true)),
            Err(error) if error == tr!(ChangedOrCancelled)
        ));
        let pending = LaunchImage::begin(Some(&path)).take().unwrap();
        let (key, decoded) = pending.job.join().unwrap().unwrap();
        std::fs::write(&path, b"changed").unwrap();
        assert!(
            key.submit(&uploader, decoded, None, true, || false)
                .is_err()
        );
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn prefetch_skips_over_budget_but_foreground_can_still_open() {
        let path = std::env::temp_dir().join(format!("hdr-cache-test-{}.hdr", std::process::id()));
        std::fs::write(
            &path,
            b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 1 +X 1\n\x80\x80\x80\x81",
        )
        .unwrap();
        let key = Key::read(path.clone()).unwrap();
        let renderer = Renderer::new(1, 1).unwrap();
        let uploader = renderer.uploader();
        assert!(matches!(
            key.prepare(&uploader, Some((7, true)), || false).unwrap(),
            Load::OverBudget(8)
        ));
        assert!(
            key.prepare(&uploader, None, || false)
                .unwrap()
                .ready()
                .is_some()
        );
        assert!(key.prepare(&uploader, None, || true).is_err());
        let mut stale = key;
        stale.length += 1;
        assert!(stale.prepare(&uploader, None, || false).is_err());
        std::fs::remove_file(path).unwrap();
    }
}
