//! Queue state lives on the UI thread. A run takes only the pending paths
//! and reports index-based changes while adding/removing rows is disabled.
use crate::{
    cache::Key,
    files::{
        self,
        actions::{Destination, save_new},
    },
    renderer::{Renderer, output::ExportFormat},
};
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet, VecDeque},
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex},
    thread,
};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum State {
    Pending,
    Running,
    Completed,
    Failed,
    Canceled,
}

impl State {
    pub fn label(self) -> &'static str {
        match self {
            Self::Pending => tr!(BatchStateWaiting),
            Self::Running => tr!(BatchStateRunning),
            Self::Completed => tr!(BatchStateCompleted),
            Self::Failed => tr!(BatchStateFailed),
            Self::Canceled => tr!(BatchStateCanceled),
        }
    }
}

pub struct Item {
    pub source: PathBuf,
    pub state: State,
    pub detail: String,
}

pub struct Change {
    pub index: usize,
    pub state: State,
    pub detail: String,
}

#[derive(Default)]
pub struct Counts {
    pub completed: usize,
    pub failed: usize,
    pub canceled: usize,
    pub pending: usize,
}
impl Counts {
    pub fn finished(&self) -> usize {
        self.completed + self.failed + self.canceled
    }
    pub fn retryable(&self) -> bool {
        self.failed + self.canceled > 0
    }
    fn adjust(&mut self, state: State, delta: isize) {
        let counter = match state {
            State::Pending => &mut self.pending,
            State::Running => return,
            State::Completed => &mut self.completed,
            State::Failed => &mut self.failed,
            State::Canceled => &mut self.canceled,
        };
        *counter = counter.saturating_add_signed(delta);
    }
}
#[derive(Default)]
pub struct Queue {
    pub items: Vec<Item>,
    pub counts: Counts,
    seen: HashSet<String>,
}

impl Queue {
    pub fn add_drop(&mut self, paths: Vec<PathBuf>) -> Result<(), String> {
        if paths.is_empty() {
            return Err(tr!(StatusDragDropNoSupportedFiles).into());
        }
        self.add(paths);
        Ok(())
    }

    pub fn add(&mut self, paths: Vec<PathBuf>) {
        for source in files::unique_paths(paths, &mut self.seen) {
            self.items.push(Item {
                source,
                state: State::Pending,
                detail: tr!(WaitExport).into(),
            });
            self.counts.pending += 1;
        }
    }
    pub fn remove(&mut self, indices: &HashSet<usize>) {
        let mut index = 0;
        self.items.retain(|item| {
            let keep = !indices.contains(&index);
            if !keep {
                self.counts.adjust(item.state, -1);
                self.seen
                    .remove(&item.source.to_string_lossy().to_lowercase());
            }
            index += 1;
            keep
        });
    }
    pub fn retry(&mut self) {
        for item in &mut self.items {
            if matches!(item.state, State::Failed | State::Canceled) {
                self.counts.adjust(item.state, -1);
                self.counts.pending += 1;
                item.state = State::Pending;
                item.detail = tr!(WaitRetry).into();
            }
        }
    }
    pub fn jobs(&self) -> Vec<(usize, PathBuf)> {
        self.items
            .iter()
            .enumerate()
            .filter(|(_, v)| v.state == State::Pending)
            .map(|(i, v)| (i, v.source.clone()))
            .collect()
    }
    pub fn change(&mut self, value: Change) {
        let item = &mut self.items[value.index];
        self.counts.adjust(item.state, -1);
        self.counts.adjust(value.state, 1);
        item.state = value.state;
        item.detail = value.detail;
    }
    pub fn finish(&mut self, canceled: bool) {
        for item in &mut self.items {
            if matches!(item.state, State::Pending | State::Running) {
                self.counts.adjust(item.state, -1);
                item.state = if canceled {
                    State::Canceled
                } else {
                    State::Failed
                };
                item.detail = if canceled {
                    tr!(CancelWrite)
                } else {
                    tr!(BatchStateFailed)
                }
                .into();
                self.counts.adjust(item.state, 1);
            }
        }
    }
}

/// Walk dropped folders off the UI thread. Skip nested directory reparse
/// points, hidden and system entries so a junction cannot create a cycle.
pub fn collect(paths: Vec<PathBuf>, canceled: impl Fn() -> bool) -> Vec<PathBuf> {
    use std::os::windows::fs::MetadataExt;
    use windows::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_SYSTEM,
    };
    let mut found = Vec::new();
    let mut roots = Vec::new();
    for path in paths {
        if canceled() {
            return Vec::new();
        }
        if path.is_dir() {
            roots.push(path);
        } else if files::supported(&path) {
            found.push(path);
        }
    }
    // Match Directory.EnumerateFiles: breadth first in filesystem order,
    // finishing each root before the next. This also determines name suffixes.
    let mut roots = roots.into_iter();
    let mut dirs = VecDeque::new();
    let mut seen = HashSet::new();
    while let Some(dir) = dirs.pop_front().or_else(|| roots.next()) {
        if canceled() {
            return Vec::new();
        }
        if !seen.insert(dir.to_string_lossy().to_lowercase()) {
            continue;
        }
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if canceled() {
                return Vec::new();
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let attr = meta.file_attributes();
            if attr & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM).0 != 0 {
                continue;
            }
            if meta.is_dir() {
                if attr & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0 {
                    dirs.push_back(entry.path());
                }
            } else if meta.is_file() && files::supported(Path::new(&entry.file_name())) {
                found.push(entry.path());
            }
        }
    }
    found
}

// Hand out tickets in input order, but serialize disk probes only for
// colliding names. The commit still refuses files created by another app.
#[derive(Default)]
struct Names(HashMap<String, (usize, Arc<Reservations>)>);

#[derive(Default)]
struct Reservations {
    cursor: Mutex<Cursor>,
    ready: Condvar,
}

#[derive(Default)]
struct Cursor {
    turn: usize,
    suffix: u64,
}

struct Name<'a> {
    stem: Cow<'a, str>,
    ext: &'a str,
    ticket: usize,
    reservations: Arc<Reservations>,
}

impl Names {
    fn reserve<'a>(
        &mut self,
        source: &'a Path,
        format: Option<ExportFormat>,
    ) -> Result<Name<'a>, String> {
        let stem = source
            .file_stem()
            .ok_or(tr!(MissingName))?
            .to_string_lossy();
        let ext = match format {
            Some(kind) => kind.extension(),
            None => source
                .extension()
                .and_then(|s| s.to_str())
                .ok_or(tr!(StatusSaveAsNoExtension))?,
        };
        let (next, reservations) = self
            .0
            .entry(format!("{stem}.{ext}").to_lowercase())
            .or_default();
        let ticket = *next;
        *next += 1;
        Ok(Name {
            stem,
            ext,
            ticket,
            reservations: reservations.clone(),
        })
    }
}

impl Name<'_> {
    fn choose(self, dir: &Path, canceled: &dyn Fn() -> bool) -> Result<PathBuf, String> {
        let shared = &self.reservations;
        let mut cursor = shared.cursor.lock().unwrap_or_else(|e| e.into_inner());
        while cursor.turn != self.ticket {
            cursor = shared.ready.wait(cursor).unwrap_or_else(|e| e.into_inner());
        }
        // Waiters cannot acquire the cursor until this probe exits. Advance
        // now so even a panicking callback cannot strand the next worker.
        cursor.turn += 1;
        shared.ready.notify_all();
        let next = &mut cursor.suffix;
        let (stem, ext) = (self.stem, self.ext);
        loop {
            if canceled() {
                return Err(tr!(BatchStateCanceled).into());
            }
            *next += 1;
            let suffix = if *next == 1 {
                String::new()
            } else {
                format!("-{next}")
            };
            let path = dir.join(format!("{stem}-export{suffix}.{ext}"));
            match fs::symlink_metadata(&path) {
                Ok(_) => continue,
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(path),
                Err(e) => return Err(e.to_string()),
            }
        }
    }
}

#[derive(Default)]
struct Encoder(Option<Renderer>);

impl Encoder {
    fn export(
        &mut self,
        source: PathBuf,
        path: &Path,
        format: Option<ExportFormat>,
        canceled: &(dyn Fn() -> bool + Sync),
    ) -> Result<(), String> {
        let key = Key::read(source)?;
        let bitmap = if let Some(format) = format {
            if self.0.is_none() {
                let mut renderer = Renderer::new(1, 1)?;
                renderer.controls.prefs.filmstrip = false;
                self.0 = Some(renderer);
            }
            let r = self.0.as_mut().unwrap();
            let prepared = key
                .prepare_batch(&r.uploader(), canceled)?
                .ready()
                .ok_or(tr!(BatchStateFailed))?;
            let texture = r.finish(*prepared);
            if !format.accepts_source(&texture) {
                return Err(tr!(NoHdr).into());
            }
            if canceled() {
                return Err(tr!(BatchStateCanceled).into());
            }
            r.select(texture);
            let result = r.batch_output(format);
            r.clear();
            // Offscreen contexts never Present. Submit after releasing the
            // source so D3D11 can retire old allocations during encoding.
            r.flush();
            Some(result.map_err(|e| e.to_string())?)
        } else {
            None
        };
        save_new(
            &key,
            Destination {
                path: path.to_owned(),
                format,
            },
            bitmap,
            canceled,
        )
    }
}

fn worker_count(format: Option<ExportFormat>, jobs: usize, cores: usize, available: u64) -> usize {
    use crate::renderer::output::{Codec, GainCodec};
    use ExportFormat::*;
    let limit = match format {
        // Both paths use a multithreaded AV1 encoder and its reference frames.
        Some(Pq(Codec::Avif) | Hlg(Codec::Avif, _) | Gain(GainCodec::Avif, _)) => 1,
        None => 4,
        Some(Png | Jpeg | Tiff | FloatTiff | Jxr | Pq(Codec::Png) | Hlg(Codec::Png, _)) => {
            // Each worker can retain a 1 GiB decode buffer, an output bitmap
            // and staging/encoder storage. Fall back to serial on low memory.
            (available / (3 << 30)).clamp(1, 4) as usize
        }
        Some(_) => {
            if cores >= 16 && available >= 6 << 30 {
                2
            } else {
                1
            }
        }
    };
    jobs.min(cores).min(limit)
}

pub fn run(
    jobs: Vec<(usize, PathBuf)>,
    dir: &Path,
    format: Option<ExportFormat>,
    canceled: impl Fn() -> bool + Sync,
    report: impl Fn(Change) + Sync,
) {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut memory = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: the writable buffer has the requested structure size.
    let available = unsafe { GlobalMemoryStatusEx(&mut memory) }
        .map_or(0, |_| memory.ullAvailPhys.min(memory.ullAvailPageFile));
    let cores = thread::available_parallelism().map_or(1, usize::from);
    let workers = worker_count(format, jobs.len(), cores, available);
    let pending = Mutex::new((jobs.into_iter(), Names::default()));
    let worker = || {
        let _wic = crate::decode::wic_worker();
        let _jxl_threads = crate::jxl::batch_threads(workers.max(1));
        let mut encoder = Encoder::default();
        while !canceled() {
            let (index, source);
            let name = {
                let mut lock = pending.lock().unwrap_or_else(|e| e.into_inner());
                let Some(job) = lock.0.next() else {
                    break;
                };
                (index, source) = job;
                lock.1.reserve(&source, format)
            };
            let path = name.and_then(|name| name.choose(dir, &canceled));
            if canceled() {
                break;
            }
            report(Change {
                index,
                state: State::Running,
                detail: if format.is_some() {
                    tr!(Decoding)
                } else {
                    tr!(Copying)
                }
                .into(),
            });
            let result =
                path.and_then(|p| encoder.export(source, &p, format, &canceled).map(|_| p));
            let (state, detail) = match result {
                Ok(path) => (State::Completed, path.display().to_string()),
                Err(_) if canceled() => (State::Canceled, tr!(CancelWrite).to_owned()),
                Err(e) => (State::Failed, e),
            };
            report(Change {
                index,
                state,
                detail,
            });
        }
    };
    thread::scope(|scope| {
        for index in 2..=workers {
            if thread::Builder::new()
                .name(format!("batch-{index}"))
                .spawn_scoped(scope, worker)
                .is_err()
            {
                break; // The calling thread always drains the queue.
            }
        }
        worker();
    });
}

#[cfg(test)]
mod tests;
