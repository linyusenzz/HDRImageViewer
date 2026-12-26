//! Queue direct files first, then walk each root in breadth-first filesystem
//! order. Report before the next expensive directory or metadata lookup.
use crate::files;
use std::{
    collections::{HashSet, VecDeque},
    fs,
    os::windows::fs::MetadataExt,
    path::PathBuf,
    time::{Duration, Instant},
};
use windows::{
    Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_ATTRIBUTE_SYSTEM, GetFileAttributesW, INVALID_FILE_ATTRIBUTES,
    },
    core::HSTRING,
};

#[derive(Default, Clone, Copy, Debug)]
pub struct Stats {
    pub checked: usize,
    found: usize,
    cloud: usize,
    unsupported: usize,
    unreadable: usize,
    excluded: usize,
    duplicate_dirs: usize,
}

impl Stats {
    pub fn empty_notice(&self) -> Option<String> {
        if self.found > 0 {
            None
        } else if self.cloud > 0 {
            Some(tr!(BatchCloudSkipped).into())
        } else if self.unreadable > 0 {
            Some(tr!(FolderReadError).into())
        } else {
            Some(tr!(StatusDragDropNoSupportedFiles).into())
        }
    }

    fn duplicates(&self, added: usize) -> usize {
        self.duplicate_dirs + self.found.saturating_sub(added)
    }

    pub fn skipped(&self, added: usize) -> usize {
        self.cloud + self.unsupported + self.unreadable + self.excluded + self.duplicates(added)
    }

    pub fn summary(&self, added: usize) -> String {
        tr!(BatchScanStats, self.checked, added, self.skipped(added))
    }

    pub fn reasons(&self, added: usize) -> String {
        tr!(
            BatchSkipReasons,
            self.cloud,
            self.unsupported,
            self.unreadable,
            self.excluded,
            self.duplicates(added)
        )
    }
}

#[derive(Default)]
pub struct Chunk {
    pub paths: Vec<PathBuf>,
    pub totals: Stats,
}

impl Chunk {
    fn visit(
        &mut self,
        path: PathBuf,
        attr: u32,
        direct: bool,
        local_only: bool,
        dirs: &mut VecDeque<PathBuf>,
    ) {
        let stats = &mut self.totals;
        stats.checked += 1;
        let dir = attr & FILE_ATTRIBUTE_DIRECTORY.0 != 0;
        if attr == INVALID_FILE_ATTRIBUTES {
            stats.unreadable += 1;
        } else if !direct
            && (attr & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM).0 != 0
                || dir && attr & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0)
        {
            stats.excluded += 1;
        } else if !dir && !files::supported(&path) {
            stats.unsupported += 1;
        } else if local_only && !files::local(attr) {
            stats.cloud += 1;
        } else if dir {
            dirs.push_back(path);
        } else {
            stats.found += 1;
            self.paths.push(path);
        }
    }
}

/// The returned chunk is the unreported tail. A canceled scan leaves the
/// chunks already applied to the UI intact and never posts its tail.
pub fn walk(
    paths: Vec<PathBuf>,
    local_only: bool,
    canceled: impl Fn() -> bool,
    mut report: impl FnMut(Chunk) -> bool,
) -> Option<Chunk> {
    let mut chunk = Chunk::default();
    let mut last = Instant::now();
    let mut tick = |chunk: &mut Chunk| {
        if canceled() {
            return false;
        }
        if chunk.paths.len() >= 256 || last.elapsed() >= Duration::from_millis(100) {
            last = Instant::now();
            return report(Chunk {
                paths: std::mem::take(&mut chunk.paths),
                totals: chunk.totals,
            });
        }
        true
    };
    let mut roots = VecDeque::new();
    for path in paths {
        if !tick(&mut chunk) {
            return None;
        }
        // Only inspect attributes. Do not follow reparse points or open a
        // cloud-only file stream to decide whether to add it.
        let attr = unsafe { GetFileAttributesW(&HSTRING::from(path.as_path())) };
        chunk.visit(path, attr, true, local_only, &mut roots);
    }
    let mut dirs = VecDeque::new();
    let mut seen = HashSet::new();
    while let Some(dir) = dirs.pop_front().or_else(|| roots.pop_front()) {
        if !tick(&mut chunk) {
            return None;
        }
        if !seen.insert(dir.to_string_lossy().to_lowercase()) {
            chunk.totals.duplicate_dirs += 1;
            continue;
        }
        let Ok(entries) = fs::read_dir(dir) else {
            chunk.totals.unreadable += 1;
            continue;
        };
        for entry in entries {
            if !tick(&mut chunk) {
                return None;
            }
            let Ok(entry) = entry else {
                chunk.totals.checked += 1;
                chunk.totals.unreadable += 1;
                continue;
            };
            let attr = entry
                .metadata()
                .map_or(INVALID_FILE_ATTRIBUTES, |m| m.file_attributes());
            chunk.visit(entry.path(), attr, false, local_only, &mut dirs);
        }
    }
    (!canceled()).then_some(chunk)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
    };

    #[test]
    fn skipped_counts_distinguish_cloud_duplicates_errors_and_hidden_links() {
        let mut chunk = Chunk::default();
        let mut dirs = VecDeque::new();
        for attr in [
            FILE_ATTRIBUTE_OFFLINE.0,
            FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0,
        ] {
            chunk.visit("online.png".into(), attr, false, true, &mut dirs);
            chunk.visit("online.png".into(), attr, false, false, &mut dirs);
        }
        for attr in [
            FILE_ATTRIBUTE_HIDDEN.0,
            FILE_ATTRIBUTE_REPARSE_POINT.0 | FILE_ATTRIBUTE_DIRECTORY.0,
            INVALID_FILE_ATTRIBUTES,
        ] {
            chunk.visit("input.png".into(), attr, false, true, &mut dirs);
        }
        chunk.visit("note.txt".into(), 0, false, true, &mut dirs);
        let t = chunk.totals;
        assert!(dirs.is_empty());
        assert_eq!(chunk.paths.len(), 2);
        assert_eq!(
            (t.cloud, t.excluded, t.unreadable, t.unsupported),
            (2, 2, 1, 1)
        );
        assert_eq!(t.skipped(1), 7);
        assert_eq!(t.checked, 8);
        assert!(t.empty_notice().is_none());
        let skipped = Stats {
            cloud: 2,
            ..Stats::default()
        };
        assert_eq!(
            skipped.empty_notice().as_deref(),
            Some(tr!(BatchCloudSkipped))
        );
    }
}
