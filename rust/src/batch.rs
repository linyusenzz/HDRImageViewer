//! One batch window per viewer. The viewer owns its registration and
//! closes the window on shutdown. Closing just the queue leaves the viewer open.
mod analysis;
mod queue;
mod report;
mod scan;
mod view;

use crate::{
    files,
    renderer::output::{Codec, ExportFormat, GainCodec},
    settings::Preferences,
    viewer::Viewer,
};
use queue::{Change, Queue};
use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    path::PathBuf,
    rc::{Rc, Weak},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
};
use windows_reactor::*;

#[derive(Default)]
pub struct Handle(Rc<Registration>);
#[derive(Clone)]
struct Owner(Weak<Registration>);
#[derive(Default)]
struct Registration {
    opening: Cell<bool>,
    busy: Cell<bool>,
    sender: RefCell<Option<LocalSender<Message>>>,
}
impl Drop for Registration {
    fn drop(&mut self) {
        if let Some(sender) = self.sender.take() {
            _ = sender.send(Message::Close);
        }
    }
}
impl PartialEq for Owner {
    fn eq(&self, other: &Self) -> bool {
        Weak::ptr_eq(&self.0, &other.0)
    }
}
impl Handle {
    pub fn open(&self, ctx: &ComponentContext<Viewer>) -> Result<(), String> {
        if self.0.opening.get() || self.send(Message::Activate) {
            return Ok(());
        }
        self.0.opening.set(true);
        let policy = WindowPolicy::new()
            .title(tr!(BatchWorkspace))
            .client_size(880., 720.)
            .minimum_client_size(710., 440.);
        if !ctx.open_window_with_policy::<Batch>(Owner(Rc::downgrade(&self.0)), policy) {
            self.0.opening.set(false);
            return Err(tr!(BatchError).into());
        }
        Ok(())
    }
    fn send(&self, msg: Message) -> bool {
        self.0
            .sender
            .borrow()
            .as_ref()
            .is_some_and(|sender| sender.send(msg))
    }
    pub fn busy(&self) -> bool {
        self.0.busy.get()
    }

    pub fn theme(&self, theme: WindowTheme) {
        _ = self.send(Message::Theme(theme));
    }
}

// An export can still be inside a native decoder when the window closes.
// Signal cancellation immediately, then join retired workers only after
// the last window exits so partial output can be removed off the UI thread.
thread_local! {
    static RETIRED: RefCell<Vec<JoinHandle<()>>> = const { RefCell::new(Vec::new()) };
}
pub fn shutdown() {
    RETIRED.with(|list| {
        for handle in list.take() {
            _ = handle.join();
        }
    });
}

struct Run {
    cancel: Arc<AtomicBool>,
    events: Arc<Mutex<Vec<Change>>>,
    thread: Option<JoinHandle<()>>,
}
impl Drop for Run {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        if let Some(handle) = self.thread.take() {
            RETIRED.with_borrow_mut(|list| {
                list.retain(|thread| !thread.is_finished());
                list.push(handle);
            });
        }
    }
}

const ROW: f64 = 76.;

struct ScanJob {
    task: ComponentTask,
    chunks: Arc<Mutex<Vec<scan::Chunk>>>,
}

struct Batch {
    queue: Queue,
    run: Option<Run>,
    scan: Option<ScanJob>,
    scan_totals: scan::Stats,
    scan_added: usize,
    local_only: bool,
    saving: bool,
    directory: Option<PathBuf>,
    format: usize,
    selected: HashSet<usize>,
    anchor: Option<usize>,
    cursor: Option<usize>,
    scroll: ElementRef<ScrollView>,
    _observer: Option<ElementObservation>,
    metrics: ScrollViewMetrics,
    notice: Option<String>,
    visuals: WindowVisuals,
    theme: WindowTheme,
    scheme: ColorScheme,
    owner: Owner,
}
impl Drop for Batch {
    fn drop(&mut self) {
        if let Some(owner) = self.owner.0.upgrade() {
            owner.busy.set(false);
            owner.sender.take();
        }
        if let Some(task) = self.scan.take() {
            task.task.cancel();
        }
    }
}
enum Message {
    Close,
    Activate,
    Theme(WindowTheme),
    Scheme(ColorScheme),
    Add,
    AddFolder,
    Added(Result<Vec<PathBuf>, String>),
    Drop(Vec<PathBuf>),
    ScanProgress,
    Scanned(Option<scan::Chunk>),
    LocalOnly(Option<bool>),
    Mode(bool),
    Save(report::Kind),
    Destination(report::Kind, Result<Option<PathBuf>, String>),
    Saved(Result<PathBuf, String>),
    Folder,
    Picked(Result<Option<PathBuf>, String>),
    Select(usize, bool, bool),
    Step(isize, bool),
    SelectAll,
    Remove,
    Clear,
    Metrics(ScrollViewMetrics),
    Format(Option<usize>),
    Start,
    Retry,
    Cancel,
    Progress,
    Done(bool),
}

type FormatList = [(&'static str, Option<ExportFormat>); 15];
static FORMATS: std::sync::LazyLock<FormatList> = std::sync::LazyLock::new(|| {
    [
        (tr!(BatchFormatSdrPng), Some(ExportFormat::Png)),
        (tr!(BatchFormatSdrJpeg), Some(ExportFormat::Jpeg)),
        (
            tr!(BatchFormatGainMapJpeg),
            Some(ExportFormat::Gain(GainCodec::Jpeg, false)),
        ),
        (tr!(BatchFormatHdrPq), Some(ExportFormat::Pq(Codec::Png))),
        (
            tr!(BatchFormatHdrHlg),
            Some(ExportFormat::Hlg(Codec::Png, 1000)),
        ),
        (tr!(BatchFormatHdrTiff), Some(ExportFormat::FloatTiff)),
        (tr!(BatchFormatOpenExr), Some(ExportFormat::Exr)),
        (tr!(BatchFormatOriginal), None),
        (
            tr!(BatchFormatGainMapHeic),
            Some(ExportFormat::Gain(GainCodec::Heic, false)),
        ),
        (
            tr!(BatchFormatGainMapAvif),
            Some(ExportFormat::Gain(GainCodec::Avif, false)),
        ),
        ("JPEG XL HDR PQ (.jxl)", Some(ExportFormat::Pq(Codec::Jxl))),
        ("AVIF HDR PQ (.avif)", Some(ExportFormat::Pq(Codec::Avif))),
        ("HEIC HDR PQ (.heic)", Some(ExportFormat::Pq(Codec::Heic))),
        ("JPEG XR HDR (.jxr)", Some(ExportFormat::Jxr)),
        (tr!(BatchTiff), Some(ExportFormat::Tiff)),
    ]
});

impl Batch {
    fn busy(&self) -> bool {
        self.scan.is_some() || self.run.is_some()
    }
    fn change_selection(&mut self, index: usize, ctrl: bool, shift: bool) {
        if index >= self.queue.items.len() {
            return;
        }
        if !ctrl {
            self.selected.clear();
        }
        if shift {
            let start = *self.anchor.get_or_insert(index);
            self.selected.extend(start.min(index)..=start.max(index));
        } else {
            if !self.selected.insert(index) {
                self.selected.remove(&index);
            }
            self.anchor = Some(index);
        }
        self.cursor = Some(index);
    }
    fn step_selection(&mut self, delta: isize, shift: bool) {
        if let Some(next) = step_range(
            &mut self.selected,
            &mut self.anchor,
            &mut self.cursor,
            self.queue.items.len(),
            delta,
            shift,
        ) {
            self.scroll_into_view(next);
        }
    }
    fn scroll_into_view(&self, index: usize) {
        let view_height = self.metrics.viewport_height;
        if view_height <= 0. {
            return;
        }
        let top = index as f64 * ROW;
        let bottom = top + ROW;
        let view_top = self.metrics.vertical_offset;
        let target = if top < view_top {
            Some(top)
        } else if bottom > view_top + view_height {
            Some((bottom - view_height).max(0.))
        } else {
            None
        };
        if let Some(y) = target {
            let _ = self.scroll.request_scroll_to(0., y, false, |_| {});
        }
    }
    fn start(&mut self, ctx: &ComponentContext<Self>) -> Result<(), String> {
        let analyze = self.queue.analyzing;
        let dir = if analyze {
            None
        } else {
            Some(
                self.directory
                    .clone()
                    .ok_or(tr!(BatchExportSelectFolderPrompt))?,
            )
        };
        let local_only = self.local_only;
        let jobs = self.queue.jobs();
        if jobs.is_empty() {
            return Ok(());
        }
        let format = FORMATS[self.format].1;
        let notify = ctx.completion();
        let events = Arc::new(Mutex::new(Vec::new()));
        let pending = events.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let worker = thread::Builder::new()
            .name("batch".into())
            .spawn(move || {
                let status = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let canceled = || stop.load(Ordering::Acquire);
                    let report = |change| {
                        let first = {
                            let mut events = pending.lock().unwrap_or_else(|e| e.into_inner());
                            events.push(change);
                            events.len() == 1
                        };
                        if first && !notify.clone().complete(Message::Progress) {
                            stop.store(true, Ordering::Release);
                        }
                    };
                    if let Some(dir) = dir {
                        queue::run(jobs, &dir, format, local_only, canceled, report);
                    } else {
                        analysis::run(jobs, local_only, canceled, report);
                    }
                }));
                _ = notify.complete(Message::Done(status.is_ok()));
            })
            .map_err(|e| e.to_string())?;
        self.run = Some(Run {
            cancel,
            events,
            thread: Some(worker),
        });
        self.notice = None;
        Ok(())
    }
    fn save_report(
        &mut self,
        ctx: &ComponentContext<Self>,
        kind: report::Kind,
        dir: PathBuf,
    ) -> Result<(), String> {
        let rows = report::rows(&self.queue);
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let notify = ctx.completion();
        let worker = thread::Builder::new()
            .name("batch-report".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(|| {
                    report::save(&dir, &rows, kind, &|| stop.load(Ordering::Acquire))
                })
                .unwrap_or_else(|_| Err(tr!(BatchInterrupted).into()));
                _ = notify.complete(Message::Saved(result));
            })
            .map_err(|e| e.to_string())?;
        self.run = Some(Run {
            cancel,
            events: Default::default(),
            thread: Some(worker),
        });
        self.saving = true;
        self.notice = None;
        Ok(())
    }

    fn start_scan(&mut self, ctx: &ComponentContext<Self>, paths: Vec<PathBuf>) {
        self.notice = None;
        self.scan_totals = scan::Stats::default();
        self.scan_added = 0;
        let local_only = self.local_only;
        let notify = ctx.completion();
        let chunks = Arc::new(Mutex::new(Vec::new()));
        let pending = chunks.clone();
        let task = ctx.spawn_background(move |cancel| {
            let tail = scan::walk(
                paths,
                local_only,
                || cancel.is_cancelled(),
                |chunk| {
                    let first = {
                        let mut pending = pending.lock().unwrap_or_else(|e| e.into_inner());
                        pending.push(chunk);
                        pending.len() == 1
                    };
                    !first || notify.clone().complete(Message::ScanProgress)
                },
            );
            Message::Scanned(tail)
        });
        self.scan = Some(ScanJob { task, chunks });
    }

    fn drain_scan(&mut self, tail: Option<scan::Chunk>) {
        let Some(scan) = &self.scan else { return };
        let chunks = std::mem::take(&mut *scan.chunks.lock().unwrap_or_else(|e| e.into_inner()));
        for chunk in chunks.into_iter().chain(tail) {
            let old = self.queue.items.len();
            self.queue.add(chunk.paths);
            self.scan_added += self.queue.items.len() - old;
            self.scan_totals = chunk.totals;
        }
    }

    fn drain(&mut self) {
        if let Some(run) = &self.run {
            let batch = std::mem::take(&mut *run.events.lock().unwrap_or_else(|e| e.into_inner()));
            for change in batch {
                self.queue.change(change);
            }
        }
    }
    fn handle(&mut self, msg: Message, ctx: &ComponentContext<Self>) -> Result<(), String> {
        match msg {
            Message::Close => {
                if let Some(scan) = self.scan.take() {
                    scan.task.cancel();
                }
                self.run.take();
                _ = ctx.close_window();
            }
            Message::Activate => {
                _ = ctx.activate_window();
            }
            Message::Scheme(s) => self.scheme = s,
            Message::Theme(t) => self.theme = t,
            Message::Metrics(v) => self.metrics = v,
            Message::Select(i, ctrl, shift) => self.change_selection(i, ctrl, shift),
            Message::Step(delta, shift) => self.step_selection(delta, shift),
            Message::SelectAll => {
                let len = self.queue.items.len();
                self.selected = (0..len).collect();
                if len > 0 {
                    self.anchor.get_or_insert(0);
                    self.cursor = Some(len - 1);
                }
            }
            Message::Progress => self.drain(),
            Message::Saved(result) => {
                self.run.take();
                self.saving = false;
                self.notice = Some(tr!(AnalysisHtmlSaved, result?.display()));
            }
            Message::Done(success) => {
                self.drain();
                if let Some(run) = self.run.take() {
                    self.queue.finish(run.cancel.load(Ordering::Acquire));
                    if !success {
                        self.notice = Some(tr!(BatchInterrupted).into());
                    }
                }
            }
            Message::Cancel => {
                if let Some(run) = &self.run {
                    run.cancel.store(true, Ordering::Release);
                } else if let Some(scan) = self.scan.take() {
                    scan.task.cancel();
                    self.notice = Some(tr!(ScanCancelled).into());
                }
            }
            Message::ScanProgress => self.drain_scan(None),
            Message::Scanned(tail) => {
                if self.scan.is_some() {
                    self.drain_scan(tail);
                    self.scan.take();
                    self.notice = self.scan_totals.empty_notice();
                }
            }
            _ if self.busy() => {}
            Message::Add => {
                if !ctx.run_window(|window| Message::Added(files::pick(window.as_raw() as isize))) {
                    return Err(tr!(PickerError).into());
                }
            }
            Message::Added(paths) => {
                let paths = paths?;
                if !paths.is_empty() {
                    self.start_scan(ctx, paths);
                }
            }
            Message::AddFolder => {
                if !ctx.run_window(|window| {
                    Message::Added(
                        files::pick_directory_with_title(
                            window.as_raw() as isize,
                            tr!(BatchAddFolder),
                        )
                        .map(|p| p.into_iter().collect())
                        .map_err(|e| e.to_string()),
                    )
                }) {
                    return Err(tr!(PickerError).into());
                }
            }
            Message::Save(kind) => {
                if self.queue.analyzing
                    && self.queue.counts.completed > 0
                    && !ctx.run_window(move |window| {
                        Message::Destination(
                            kind,
                            files::pick_directory(window.as_raw() as isize)
                                .map_err(|e| e.to_string()),
                        )
                    })
                {
                    return Err(tr!(FolderError).into());
                }
            }
            Message::Destination(kind, dir) => {
                if let Some(dir) = dir?
                    && self.queue.analyzing
                    && self.queue.counts.completed > 0
                {
                    self.save_report(ctx, kind, dir)?;
                }
            }
            Message::Mode(analysis) => {
                if self.queue.analyzing != analysis {
                    self.queue.set_analysis(analysis);
                    self.notice = None;
                }
            }
            Message::LocalOnly(value) => {
                self.local_only = value.unwrap_or(true);
            }
            Message::Folder => {
                if !ctx.run_window(|window| {
                    Message::Picked(
                        files::pick_directory(window.as_raw() as isize).map_err(|e| e.to_string()),
                    )
                }) {
                    return Err(tr!(FolderError).into());
                }
            }
            Message::Picked(dir) => {
                if let Some(dir) = dir? {
                    self.directory = Some(dir);
                    self.notice = None;
                }
            }
            Message::Drop(paths) => self.start_scan(ctx, paths),
            Message::Clear | Message::Remove => {
                if matches!(msg, Message::Clear) {
                    let analyzing = self.queue.analyzing;
                    self.queue = Queue::default();
                    self.queue.set_analysis(analyzing);
                } else {
                    self.queue.remove(&self.selected);
                }
                self.anchor = None;
                self.scan_totals = scan::Stats::default();
                self.cursor = None;
                self.selected.clear();
                self.notice = None;
            }
            Message::Format(index) => {
                if let Some(index) = index.filter(|&v| v < FORMATS.len()) {
                    self.format = index;
                }
            }
            Message::Start | Message::Retry => {
                if matches!(msg, Message::Retry) {
                    self.queue.retry();
                } else if self.queue.analyzing
                    && self.queue.counts.pending == 0
                    && !self.queue.counts.retryable()
                {
                    self.queue.reset_analysis();
                }
                self.start(ctx)?;
            }
        }
        Ok(())
    }
}

impl Component for Batch {
    type Input = Owner;
    type Message = Message;
    fn create(owner: &Owner, ctx: &ComponentContext<Self>) -> Self {
        if let Some(registration) = owner.0.upgrade() {
            registration.opening.set(false);
            *registration.sender.borrow_mut() = Some(ctx.sender());
        } else {
            _ = ctx.close_window();
        }
        let scroll = ElementRef::new();
        let sender = ctx.sender();
        let observer = scroll.observe_view(move |v| {
            _ = sender.send(Message::Metrics(v));
        });
        Self {
            queue: Queue::default(),
            run: None,
            scan: None,
            scan_totals: scan::Stats::default(),
            scan_added: 0,
            local_only: true,
            saving: false,
            directory: None,
            format: 0,
            selected: HashSet::new(),
            anchor: None,
            cursor: None,
            scroll,
            _observer: Some(observer),
            metrics: Default::default(),
            notice: None,
            visuals: crate::viewer::window_visuals(),
            theme: Preferences::load().theme,
            scheme: Default::default(),
            owner: owner.clone(),
        }
    }
    fn update(&mut self, msg: Message, ctx: &ComponentContext<Self>) {
        if let Err(e) = self.handle(msg, ctx) {
            self.notice = Some(e);
        }
        if let Some(owner) = self.owner.0.upgrade() {
            owner.busy.set(self.busy());
        }
    }
    fn view(&self, _: &Owner, ctx: &mut ViewContext<Self>) -> View {
        self.window(ctx)
    }
}

fn step_range(
    selected: &mut HashSet<usize>,
    anchor: &mut Option<usize>,
    cursor: &mut Option<usize>,
    len: usize,
    delta: isize,
    shift: bool,
) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let next = match cursor.or(*anchor) {
        Some(cur) => cur.saturating_add_signed(delta).min(len - 1),
        None if delta < 0 => len - 1,
        None => 0,
    };
    selected.clear();
    if shift {
        let start = *anchor.get_or_insert(next);
        selected.extend(start.min(next)..=start.max(next));
    } else {
        selected.insert(next);
        *anchor = Some(next);
    }
    *cursor = Some(next);
    Some(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrow_key_selection_steps_clamps_and_extends_with_shift() {
        let mut selected = HashSet::new();
        let mut anchor = None;
        let mut cursor = None;

        assert_eq!(
            step_range(&mut selected, &mut anchor, &mut cursor, 0, 1, false),
            None
        );

        assert_eq!(
            step_range(&mut selected, &mut anchor, &mut cursor, 4, 1, false),
            Some(0)
        );
        assert_eq!(selected, HashSet::from([0]));

        assert_eq!(
            step_range(&mut selected, &mut anchor, &mut cursor, 4, 1, false),
            Some(1)
        );
        assert_eq!(selected, HashSet::from([1]));
        assert_eq!(anchor, Some(1));

        assert_eq!(
            step_range(&mut selected, &mut anchor, &mut cursor, 4, 1, true),
            Some(2)
        );
        assert_eq!(
            step_range(&mut selected, &mut anchor, &mut cursor, 4, 1, true),
            Some(3)
        );
        assert_eq!(selected, HashSet::from([1, 2, 3]));
        assert_eq!(anchor, Some(1));
        assert_eq!(cursor, Some(3));

        // Clamp at end.
        assert_eq!(
            step_range(&mut selected, &mut anchor, &mut cursor, 4, 1, true),
            Some(3)
        );
        assert_eq!(selected, HashSet::from([1, 2, 3]));

        // Reverse with Shift crosses anchor cleanly.
        assert_eq!(
            step_range(&mut selected, &mut anchor, &mut cursor, 4, -1, true),
            Some(2)
        );
        assert_eq!(selected, HashSet::from([1, 2]));
        assert_eq!(
            step_range(&mut selected, &mut anchor, &mut cursor, 4, -1, true),
            Some(1)
        );
        assert_eq!(selected, HashSet::from([1]));
        assert_eq!(
            step_range(&mut selected, &mut anchor, &mut cursor, 4, -1, true),
            Some(0)
        );
        assert_eq!(selected, HashSet::from([0, 1]));

        // Plain Up clamps at 0 and resets anchor.
        assert_eq!(
            step_range(&mut selected, &mut anchor, &mut cursor, 4, -1, false),
            Some(0)
        );
        assert_eq!(selected, HashSet::from([0]));
        assert_eq!(anchor, Some(0));
    }

    #[test]
    fn up_from_empty_selection_selects_last_row() {
        let mut selected = HashSet::new();
        let mut anchor = None;
        let mut cursor = None;
        assert_eq!(
            step_range(&mut selected, &mut anchor, &mut cursor, 3, -1, false),
            Some(2)
        );
        assert_eq!(selected, HashSet::from([2]));
    }

    #[test]
    fn batch_formats_use_localized_resource_strings() {
        assert_eq!(FORMATS[3].0, tr!(BatchFormatHdrPq));
        assert_eq!(FORMATS[4].0, tr!(BatchFormatHdrHlg));
        assert_eq!(FORMATS[6].0, tr!(BatchFormatOpenExr));
        assert_eq!(FORMATS[8].0, tr!(BatchFormatGainMapHeic));
        assert_eq!(FORMATS[9].0, tr!(BatchFormatGainMapAvif));
    }
}
