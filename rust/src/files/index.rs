//! A shared, immutable directory snapshot. Navigation, the strip and texture
//! prefetch all borrow the same sorted list until Windows reports a change.
use super::supported;
use std::{
    cmp::Ordering,
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{HANDLE, WAIT_TIMEOUT},
        Globalization::{CompareStringEx, NORM_IGNORECASE, SORT_DIGITSASNUMBERS},
        Storage::FileSystem::*,
        System::Threading::WaitForSingleObject,
    },
    core::{HSTRING, PCWSTR},
};

#[derive(Clone, Default)]
pub struct Album {
    pub paths: Arc<[PathBuf]>,
    pub index: usize,
}

impl Album {
    pub fn available(&self) -> [bool; 2] {
        [self.index > 0, self.index + 1 < self.paths.len()]
    }

    pub fn target(&self, steps: i32) -> Option<&Path> {
        self.paths
            .get(self.target_index(steps))
            .map(PathBuf::as_path)
    }

    fn target_index(&self, steps: i32) -> usize {
        self.index
            .saturating_add_signed(steps as isize)
            .min(self.paths.len().saturating_sub(1))
    }

    fn at(paths: Arc<[PathBuf]>, path: &Path, explicit: bool) -> Self {
        let name = HSTRING::from(path.file_name().unwrap_or_default());
        let index = if explicit {
            paths.iter().position(|p| p == path).ok_or(0)
        } else {
            paths.binary_search_by(|p| {
                let candidate = HSTRING::from(p.file_name().unwrap_or_default());
                natural(&candidate, &name)
            })
        };
        match index {
            Ok(index) => Self { paths, index },
            Err(index) => {
                // A user may open a hidden path, or the current file may have
                // vanished. Keep its position without altering the shared list.
                if let Some(found) = paths
                    .get(index.saturating_sub(1)..(index + 1).min(paths.len()))
                    .and_then(|items| {
                        items
                            .iter()
                            .position(|p| p.as_os_str().eq_ignore_ascii_case(path.as_os_str()))
                    })
                {
                    return Self {
                        paths,
                        index: index.saturating_sub(1) + found,
                    };
                }
                let mut copy = paths.to_vec();
                copy.insert(index, path.to_owned());
                Self {
                    paths: copy.into(),
                    index,
                }
            }
        }
    }
}

fn natural(left: &HSTRING, right: &HSTRING) -> Ordering {
    // Ignore case and sort numeric runs using the user's locale. Break ties
    // (1.jpg and 01.jpg) by ordinal UTF-16, as in FolderImageIndexCache.
    let result = unsafe {
        CompareStringEx(
            PCWSTR::null(),
            NORM_IGNORECASE | SORT_DIGITSASNUMBERS,
            left,
            right,
            None,
            None,
            None,
        )
    }
    .0;
    match result {
        1 => Ordering::Less,
        3 => Ordering::Greater,
        _ => left[..].cmp(&right[..]),
    }
}

fn scan(dir: &Path, cancelled: impl Fn() -> bool) -> Result<Arc<[PathBuf]>, String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("{} · {e}", tr!(FolderReadError)))?;
    let mut names = Vec::new();
    for (index, entry) in entries.flatten().enumerate() {
        if index % 64 == 0 && cancelled() {
            return Err(tr!(ScanCancelled).into());
        }
        let name = entry.file_name();
        if !supported(Path::new(&name))
            || name
                .as_encoded_bytes()
                .get(..12)
                .is_some_and(|s| s.eq_ignore_ascii_case(b".hdr-export-"))
        {
            continue;
        }
        // On Windows the entry data comes from directory enumeration. Do
        // not open a placeholder or resolve its contents to list its name.
        if entry.metadata().is_ok_and(|m| m.is_file()) {
            names.push(HSTRING::from(name));
        }
    }
    if cancelled() {
        return Err(tr!(ScanCancelled).into());
    }
    names.sort_unstable_by(natural);
    Ok(names
        .into_iter()
        .map(|name| dir.join(name.to_os_string()))
        .collect())
}

struct Watch(isize);

impl Watch {
    fn start(path: &Path) -> Option<Self> {
        let flags = FILE_NOTIFY_CHANGE_FILE_NAME
            | FILE_NOTIFY_CHANGE_ATTRIBUTES
            | FILE_NOTIFY_CHANGE_SIZE
            | FILE_NOTIFY_CHANGE_LAST_WRITE;
        let handle =
            unsafe { FindFirstChangeNotificationW(&HSTRING::from(path.as_os_str()), false, flags) }
                .ok()?;
        Some(Self(handle.0 as isize))
    }

    fn clean(&self) -> bool {
        unsafe { WaitForSingleObject(HANDLE(self.0 as _), 0) == WAIT_TIMEOUT }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        unsafe {
            let _ = FindCloseChangeNotification(HANDLE(self.0 as _));
        }
    }
}

struct Snapshot {
    paths: Arc<[PathBuf]>,
    watch: Option<Watch>,
    built: Instant,
}

impl Snapshot {
    fn fresh(&self) -> bool {
        self.watch.as_ref().map_or_else(
            || self.built.elapsed() < Duration::from_secs(1),
            Watch::clean,
        )
    }
}

type Directory = Arc<Mutex<Option<Snapshot>>>;
#[derive(Default, Clone)]
pub struct Catalog(Arc<Mutex<VecDeque<(PathBuf, Directory)>>>);

impl Catalog {
    fn directory(&self, dir: &Path) -> Directory {
        let mut lru = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let entry = lru
            .iter()
            .position(|(path, _)| path == dir)
            .and_then(|index| lru.remove(index))
            .unwrap_or_else(|| (dir.to_owned(), Directory::default()));
        let value = entry.1.clone();
        lru.push_front(entry);
        lru.truncate(4);
        value
    }

    pub fn album(
        &self,
        path: &Path,
        explicit: &Option<Arc<[PathBuf]>>,
        force: bool,
        cancelled: impl Fn() -> bool,
    ) -> Result<Album, String> {
        if let Some(paths) = explicit {
            return Ok(Album::at(paths.clone(), path, true));
        }
        let dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let cache = self.directory(dir);
        let mut snapshot = cache.lock().unwrap_or_else(|e| e.into_inner());
        if force || snapshot.as_ref().is_none_or(|current| !current.fresh()) {
            // Arm before enumeration so changes during the scan cannot be lost.
            let watch = Watch::start(dir);
            let paths = scan(dir, cancelled)?;
            *snapshot = Some(Snapshot {
                paths,
                watch,
                built: Instant::now(),
            });
        }
        let paths = snapshot.as_ref().unwrap().paths.clone();
        drop(snapshot);
        Ok(Album::at(paths, path, false))
    }

    // Walk one snapshot, even if several files disappeared since selection.
    // A failed Home/End target is retried towards the interior of the album.
    pub fn navigate<T>(
        &self,
        path: &Path,
        steps: i32,
        explicit: &Option<Arc<[PathBuf]>>,
        cancelled: impl Fn() -> bool,
        mut visit: impl FnMut(&Path) -> Option<T>,
    ) -> Result<Option<T>, String> {
        if steps == 0 {
            return Ok(visit(path));
        }
        let album = self.album(path, explicit, false, &cancelled)?;
        let mut i = album.target_index(steps);
        while let Some(candidate) = album.paths.get(i) {
            if cancelled() {
                return Err(tr!(LoadingCancelled).into());
            }
            if let Some(item) = visit(candidate) {
                return Ok(Some(item));
            }
            let Some(next) = i.checked_add_signed(retry_direction(steps) as isize) else {
                break;
            };
            i = next;
        }
        Ok(None)
    }
}

pub fn retry_direction(steps: i32) -> i32 {
    match steps {
        i32::MIN => 1,
        i32::MAX => -1,
        _ => steps.signum(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_and_watchers_track_folder_changes() -> Result<(), String> {
        let folder = std::env::temp_dir().join(format!("hdr-directory-{}", std::process::id()));
        std::fs::create_dir(&folder).unwrap();
        let names = [
            "z10.hdr",
            "z01.hdr",
            "z1.hdr",
            "z2.hdr",
            ".HDR-EXPORT-3.hdr",
            "readme.txt",
        ];
        for name in names {
            std::fs::write(folder.join(name), []).unwrap();
        }
        let catalog = Catalog::default();
        let get = || catalog.album(&folder.join("z2.hdr"), &None, false, || false);
        let initial = get()?;
        assert_eq!(
            &*initial.paths,
            &["z01.hdr", "z1.hdr", "z2.hdr", "z10.hdr"].map(|n| folder.join(n))
        );
        assert!(Arc::ptr_eq(&initial.paths, &get()?.paths));
        std::fs::rename(folder.join("z10.hdr"), folder.join("z3.hdr")).unwrap();
        let start = Instant::now();
        loop {
            if get()?.target(1) == Some(folder.join("z3.hdr").as_path()) {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(3));
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(initial.target(1), Some(folder.join("z10.hdr").as_path()));
        assert!(
            catalog
                .album(&folder.join("z2.hdr"), &None, true, || true)
                .is_err()
        );
        drop(catalog);
        for name in names.into_iter().skip(1).chain(["z3.hdr"]) {
            std::fs::remove_file(folder.join(name)).unwrap();
        }
        std::fs::remove_dir(folder).unwrap();
        Ok(())
    }

    #[test]
    fn explicit_order_is_independent_of_parent_folder() {
        let paths: Arc<[PathBuf]> =
            vec![PathBuf::from("x/3.png"), "y/1.jpg".into(), "x/2.png".into()].into();
        let album = Catalog::default()
            .album(&paths[1], &Some(paths.clone()), false, || false)
            .unwrap();
        assert_eq!(album.target(-1), Some(paths[0].as_path()));
        assert_eq!(album.target(i32::MAX), Some(paths[2].as_path()));
        assert_eq!(album.target(i32::MIN), Some(paths[0].as_path()));
        assert_eq!(album.available(), [true, true]);
    }
}
