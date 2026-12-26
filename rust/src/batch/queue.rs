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
    collections::{HashMap, HashSet},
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
    pub measurement: Option<super::analysis::Metrics>,
    other: Option<(State, String)>,
}

pub struct Change {
    pub index: usize,
    pub state: State,
    pub detail: String,
    pub measurement: Option<super::analysis::Metrics>,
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
    pub analyzing: bool,
}

impl Queue {
    // Share paths, selection and order. Export completion and analysis results
    // are independent, so switching never repeats an already committed export.
    pub fn set_analysis(&mut self, enabled: bool) {
        if self.analyzing == enabled {
            return;
        }
        self.analyzing = enabled;
        self.counts = Counts::default();
        for item in &mut self.items {
            let (next, detail) = item
                .other
                .take()
                .unwrap_or_else(|| (State::Pending, pending_text(enabled)));
            item.other = Some((item.state, std::mem::replace(&mut item.detail, detail)));
            item.state = next;
            self.counts.adjust(next, 1);
        }
    }

    pub fn reset_analysis(&mut self) {
        if !self.analyzing {
            return;
        }
        self.counts = Counts {
            pending: self.items.len(),
            ..Counts::default()
        };
        for item in &mut self.items {
            item.state = State::Pending;
            item.detail = pending_text(true);
            item.measurement = None;
        }
    }

    #[cfg(test)]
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
                detail: pending_text(self.analyzing),
                measurement: None,
                other: None,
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
        if self.analyzing {
            item.measurement = value.measurement;
        }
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
                item.detail = if canceled && self.analyzing {
                    tr!(BatchStateCanceled)
                } else if canceled {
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

fn pending_text(analyzing: bool) -> String {
    if analyzing {
        tr!(BatchStateWaiting)
    } else {
        tr!(WaitExport)
    }
    .into()
}

#[cfg(test)]
fn collect(paths: Vec<PathBuf>, canceled: impl Fn() -> bool) -> Vec<PathBuf> {
    let mut all = Vec::new();
    let Some(tail) = super::scan::walk(paths, true, canceled, |c| {
        all.extend(c.paths);
        true
    }) else {
        return Vec::new();
    };
    all.extend(tail.paths);
    all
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
pub(super) struct Encoder(Option<Renderer>);

impl Encoder {
    pub(super) fn prepare(
        &mut self,
        key: &Key,
        format: Option<ExportFormat>,
        staged: Option<(crate::cache::Decoded, u64)>,
        canceled: &(dyn Fn() -> bool + Sync),
    ) -> Result<(&mut Renderer, bool), String> {
        if self.0.is_none() {
            let mut renderer = Renderer::new(1, 1)?;
            renderer.controls.prefs.filmstrip = false;
            self.0 = Some(renderer);
        }
        let r = self.0.as_mut().unwrap();
        let uploader = r.uploader();
        let prepared = match staged {
            Some((pixels, limit)) => key
                .submit(&uploader, pixels, Some(limit), false, canceled)?
                .ready(),
            None => None,
        };
        // A rejected speculative allocation is not an export failure. The
        // previous image is gone now, so a lone large source can be admitted.
        let used_stage = prepared.is_some();
        let prepared = match prepared {
            Some(prepared) => prepared,
            None => key
                .prepare_batch(&uploader, canceled)?
                .ready()
                .ok_or(tr!(BatchStateFailed))?,
        };
        let texture = r.finish(*prepared);
        if format.is_some_and(|kind| !kind.accepts_source(&texture)) {
            return Err(tr!(NoHdr).into());
        }
        if canceled() {
            return Err(tr!(BatchStateCanceled).into());
        }
        r.select(texture);
        Ok((r, used_stage))
    }

    fn export(
        &mut self,
        source: PathBuf,
        path: &Path,
        format: Option<ExportFormat>,
        canceled: &(dyn Fn() -> bool + Sync),
    ) -> Result<(), String> {
        let key = Key::read(source)?;
        let bitmap = if let Some(format) = format {
            let (r, _) = self.prepare(&key, Some(format), None, canceled)?;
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

pub(super) fn available_memory() -> u64 {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut memory = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: the writable buffer has the requested structure size.
    unsafe { GlobalMemoryStatusEx(&mut memory) }
        .map_or(0, |_| memory.ullAvailPhys.min(memory.ullAvailPageFile))
}

pub fn run(
    jobs: Vec<(usize, PathBuf)>,
    dir: &Path,
    format: Option<ExportFormat>,
    local_only: bool,
    canceled: impl Fn() -> bool + Sync,
    report: impl Fn(Change) + Sync,
) {
    let available = available_memory();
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
                measurement: None,
                detail: if format.is_some() {
                    tr!(Decoding)
                } else {
                    tr!(Copying)
                }
                .into(),
            });
            let result = path.and_then(|p| {
                check_local(&source, local_only)?;
                encoder.export(source, &p, format, &canceled).map(|_| p)
            });
            let (state, detail) = match result {
                Ok(path) => (State::Completed, path.display().to_string()),
                Err(_) if canceled() => (State::Canceled, tr!(CancelWrite).to_owned()),
                Err(e) => (State::Failed, e),
            };
            report(Change {
                index,
                state,
                detail,
                measurement: None,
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

pub(super) fn check_local(path: &Path, local_only: bool) -> Result<(), String> {
    // A file can be evicted from this machine while it waits in the queue.
    if local_only && !files::can_read_background(path) {
        // Missing files and permission failures should still report the OS error.
        fs::symlink_metadata(path).map_err(|e| e.to_string())?;
        return Err(tr!(BatchCloudSkipped).into());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
