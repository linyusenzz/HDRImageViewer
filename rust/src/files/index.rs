//! A shared, immutable directory snapshot. Navigation, the strip and texture
//! prefetch all borrow the same sorted list until Windows reports a change.
use super::supported;
mod order;
use std::{
    borrow::Cow,
    collections::VecDeque,
    ffi::OsStr,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{HANDLE, WAIT_TIMEOUT},
        Globalization::{CSTR_EQUAL, CompareStringOrdinal},
        Storage::FileSystem::*,
        System::Threading::WaitForSingleObject,
    },
    core::HSTRING,
};

fn wide_name<'a>(name: &OsStr, buf: &'a mut [u16; 260]) -> Cow<'a, [u16]> {
    let mut units = name.encode_wide();
    for (len, dst) in buf.iter_mut().enumerate() {
        let Some(unit) = units.next() else {
            return Cow::Borrowed(&buf[..len]);
        };
        *dst = unit;
    }
    if units.next().is_some() {
        // A full path need not fit MAX_PATH. Do not truncate it or
        // replace unpaired surrogates when comparing file identity.
        return Cow::Owned(name.encode_wide().collect());
    }
    Cow::Borrowed(buf)
}

fn same_name(left: &OsStr, right: &OsStr) -> bool {
    if left.as_encoded_bytes().is_ascii() && right.as_encoded_bytes().is_ascii() {
        return left.eq_ignore_ascii_case(right);
    }
    // File identity uses ordinal case folding even when the directory
    // comparator equates different spellings, punctuation or numeric runs.
    let mut a = [0; 260];
    let mut b = [0; 260];
    unsafe {
        CompareStringOrdinal(&wide_name(left, &mut a), &wide_name(right, &mut b), true)
            == CSTR_EQUAL
    }
}

pub fn same_path(left: &std::path::Path, right: &std::path::Path) -> bool {
    same_name(left.as_os_str(), right.as_os_str())
}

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
        let index = if explicit {
            paths
                .iter()
                .position(|p| p == path)
                .or_else(|| {
                    paths
                        .iter()
                        .position(|p| same_name(p.as_os_str(), path.as_os_str()))
                })
                .ok_or(0)
        } else {
            let name = path.file_name().unwrap_or_default();
            let order = order::current();
            paths
                .binary_search_by(|p| order.compare(p.file_name().unwrap_or_default(), name))
                .or_else(|index| {
                    // A differently cased command-line name can sort anywhere
                    // within a whole run of equivalent numbers (01, 001, 1).
                    paths
                        .iter()
                        .position(|p| p.file_name().is_some_and(|s| same_name(s, name)))
                        .ok_or(index)
                })
        };
        match index {
            Ok(index) => Self { paths, index },
            Err(index) => {
                // A user may open a hidden path, or the current file may have
                // vanished. Keep its position without altering the shared list.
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

fn scan(dir: &Path, cancelled: impl Fn() -> bool) -> Result<Arc<[PathBuf]>, String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("{} · {e}", tr!(FolderReadError)))?;
    let mut names = Vec::new();
    let order = order::current();
    let mut keyed = true;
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
            let key = if keyed { order.sort_key(&name) } else { None };
            keyed = key.is_some();
            names.push((name, key.unwrap_or_default()));
        }
    }
    if cancelled() {
        return Err(tr!(ScanCancelled).into());
    }
    if keyed {
        names.sort_unstable_by(|(a, ka), (b, kb)| {
            ka.cmp(kb)
                .then_with(|| a.encode_wide().cmp(b.encode_wide()))
        });
    } else {
        // Keep a single total ordering even if ICU cannot produce one key.
        names.sort_unstable_by(|(a, _), (b, _)| order.compare(a, b));
    }
    Ok(names.into_iter().map(|(name, _)| dir.join(name)).collect())
}

struct Watch(isize);

impl Watch {
    fn start(path: &Path) -> Option<Self> {
        let flags = FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME;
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
    pub fn folder(dir: &Path, cancelled: impl Fn() -> bool) -> Result<Arc<[PathBuf]>, String> {
        scan(dir, cancelled)
    }

    fn directory(&self, dir: &Path) -> Directory {
        let mut lru = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let entry = lru
            .iter()
            .position(|(path, _)| same_path(path, dir))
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
    fn opening_case_aliases_does_not_insert_duplicate_files() {
        // The ordinal tie-breaker can place x0001 after the whole group
        // even though the existing name is the first equivalent number.
        for (names, alias) in [
            (["X0001.png", "X01.png", "X1.png"], "x0001.png"),
            (["Ä1.png", "Ä2.png", "Ä3.png"], "ä1.png"),
        ] {
            let paths: Arc<[PathBuf]> = names.map(PathBuf::from).into();
            for explicit in [false, true] {
                let album = Album::at(paths.clone(), Path::new(alias), explicit);
                assert!(Arc::ptr_eq(&paths, &album.paths), "{alias} {explicit}");
                assert_eq!(album.index, 0);
                assert_eq!(album.target(1), Some(paths[1].as_path()));
            }
        }
    }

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
        std::fs::write(folder.join("z2.hdr"), b"changed").unwrap();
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
    fn same_path_matches_windows_ascii_and_unicode_case_aliases() {
        assert!(same_path(
            Path::new(r"C:\Photos\x0001.png"),
            Path::new(r"c:\photos\X0001.png")
        ));
        assert!(same_path(
            Path::new(r"C:\Photos\école.png"),
            Path::new(r"C:\Photos\École.png")
        ));
        assert!(!same_path(Path::new("x0001.png"), Path::new("x01.png")));
        assert!(!same_path(Path::new("a.png"), Path::new("ä.png")));
        let long = "Ä".repeat(260);
        assert!(same_name(
            OsStr::new(&long),
            OsStr::new(&long.to_lowercase())
        ));
        assert!(!same_name(
            OsStr::new(&long),
            OsStr::new(&format!("{long}a"))
        ));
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
