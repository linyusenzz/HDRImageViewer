//! The active texture belongs to Renderer. Cached neighbours together may
//! occupy up to 256 MiB of nominal pixel data, including mips and gain maps.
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
    time::SystemTime,
};
use windows::Win32::{
    Foundation::HANDLE,
    Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_BASIC_INFO, FILE_FLAG_OPEN_NO_RECALL, FILE_ID_INFO,
        FILE_READ_ATTRIBUTES, FileBasicInfo, FileIdInfo, GetFileInformationByHandleEx,
    },
};

pub const BUDGET: u64 = 256 * 1024 * 1024;

#[derive(Clone, Debug, Eq)]
pub struct Key {
    pub path: PathBuf,
    pub length: u64,
    modified: SystemTime,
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
fn revision(path: &Path, attributes: u32) -> Option<(FILE_ID_INFO, i64)> {
    if !files::local(attributes) || attributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return None;
    }
    let file = std::fs::File::options()
        .access_mode(FILE_READ_ATTRIBUTES.0)
        .custom_flags(FILE_FLAG_OPEN_NO_RECALL.0)
        .open(path)
        .ok()?;
    let handle = HANDLE(file.as_raw_handle());
    let mut id = FILE_ID_INFO::default();
    let mut basic = FILE_BASIC_INFO::default();
    // SAFETY: file owns this handle for both calls. Each output and size
    // correspond to the requested information class.
    unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileIdInfo,
            (&raw mut id).cast(),
            size_of_val(&id) as u32,
        )
        .ok()?;
        GetFileInformationByHandleEx(
            handle,
            FileBasicInfo,
            (&raw mut basic).cast(),
            size_of_val(&basic) as u32,
        )
        .ok()?;
    }
    Some((id, basic.ChangeTime))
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
        let metadata = path.metadata().map_err(|e| e.to_string())?;
        Ok(Self {
            revision: revision(&path, metadata.file_attributes()),
            path,
            length: metadata.len(),
            modified: metadata.modified().map_err(|e| e.to_string())?,
        })
    }

    pub fn prepare(
        &self,
        device: &Uploader,
        limit: Option<(u64, bool)>,
        cancelled: impl Fn() -> bool,
    ) -> Result<Load<Box<Prepared>>, String> {
        if cancelled() {
            return Err(tr!(LoadingCancelled).into());
        }
        if matches!(limit, Some((_, true))) && !files::can_read_background(&self.path) {
            return Ok(Load::Offline);
        }
        let mut origin = decode::Origin::default();
        let budget = limit.map(|(available, _)| available);
        let (loaded, kind) =
            decode::load_for_view(&self.path, &device.scratch, &mut origin, budget)?;
        if cancelled() || Self::read(self.path.clone())? != *self {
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
        let mut prepared = device.submit(image)?;
        prepared.set_origin(origin, kind);
        prepared.enable_fit_cache(|| self.on_fixed_disk());
        Ok(Load::Ready(Box::new(prepared)))
    }

    // Called only by the loader. Do not rely on a network share, removable
    // drive or offline placeholder for on-demand recovery of source data.
    fn on_fixed_disk(&self) -> bool {
        use std::path::{Component, Prefix};
        use windows::{
            Win32::{Storage::FileSystem::GetDriveTypeW, System::WindowsProgramming::DRIVE_FIXED},
            core::HSTRING,
        };
        let Some(Component::Prefix(prefix)) = self.path.components().next() else {
            return false;
        };
        let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
            return false;
        };
        let root = HSTRING::from(format!("{}:\\", char::from(letter)));
        unsafe { GetDriveTypeW(&root) == DRIVE_FIXED && files::can_read_background(&self.path) }
    }

    pub fn restore(
        &self,
        device: &Uploader,
        cancelled: impl Fn() -> bool,
    ) -> Result<Box<Prepared>, String> {
        if cancelled() || !self.on_fixed_disk() || Self::read(self.path.clone())? != *self {
            return Err(tr!(FileChanged).into());
        }
        self.prepare(device, None, cancelled)?
            .ready()
            .ok_or_else(|| tr!(FileChanged).into())
    }
}

pub fn neighbours(album: &files::Album, direction: i32, loading: Loading) -> Vec<Key> {
    if !loading.preload {
        return Vec::new();
    }
    // Pop nearest first, alternating sides with the travel direction first.
    let sides: [isize; 2] = if direction < 0 { [1, -1] } else { [-1, 1] };
    (1..=loading.radius.min(MAX_RADIUS))
        .rev()
        .flat_map(|distance| sides.map(|d| d * distance as isize))
        .filter_map(|offset| album.index.checked_add_signed(offset))
        .filter_map(|i| album.paths.get(i))
        .filter(|path| !loading.skip_cloud || files::can_read_background(path))
        .filter_map(|p| Key::read(p.to_owned()).ok())
        .collect()
}

#[derive(Default)]
pub struct Cache {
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

    pub fn remaining(&self) -> u64 {
        BUDGET
            - self
                .textures
                .iter()
                .map(|(_, texture)| texture.cache_bytes())
                .sum::<u64>()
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
                    && texture.cache_bytes() <= BUDGET / 2)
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

    pub fn insert(&mut self, key: Key, texture: Texture) {
        self.remember_size(&key, texture.bytes);
        let bytes = texture.cache_bytes();
        if bytes > BUDGET {
            return;
        }
        self.textures
            .retain(|(k, _)| !files::index::same_path(&k.path, &key.path));
        while self.textures.len() >= 2 * MAX_RADIUS || bytes > self.remaining() {
            let victim = self
                .textures
                .iter()
                .enumerate()
                .min_by_key(|(index, (k, _))| (self.priority(k), *index))
                .map(|(index, _)| index)
                .unwrap();
            self.textures.remove(victim);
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
            neighbours(&album, direction, loading)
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
                        pixels: Pixels::Rgba8(vec![255; 16]),
                    })
                    .unwrap(),
            )
        };
        let key = |i| Key {
            path: format!("{i}.jpg").into(),
            length: 10,
            modified: SystemTime::UNIX_EPOCH,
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
        changed.modified += std::time::Duration::from_secs(1);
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
                        pixels: Pixels::Rgba8(vec![255; 16]),
                    })
                    .unwrap(),
            )
        };
        let make_key = |name: &str| Key {
            path: PathBuf::from(name),
            length: 42,
            modified: SystemTime::UNIX_EPOCH,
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
            modified: SystemTime::UNIX_EPOCH,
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
