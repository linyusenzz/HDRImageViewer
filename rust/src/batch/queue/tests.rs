use super::*;
use crate::{color, decode, renderer::output::Bitmap};
use std::{
    cell::Cell,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

struct Sandbox(PathBuf);
impl Sandbox {
    fn new() -> Self {
        static ID: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "hdr-batch-{}-{}",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("out")).unwrap();
        Self(root)
    }
    fn out(&self) -> PathBuf {
        self.0.join("out")
    }
    fn put(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        path
    }
    fn files(&self) -> usize {
        fs::read_dir(self.out()).unwrap().count()
    }
    fn execute(&self, queue: &mut Queue, format: Option<ExportFormat>) {
        let events = Mutex::new(Vec::new());
        run(
            queue.jobs(),
            &self.out(),
            format,
            || false,
            |change| events.lock().unwrap().push(change),
        );
        for change in events.into_inner().unwrap() {
            queue.change(change);
        }
        queue.finish(false);
        assert_eq!(queue.counts.finished(), queue.items.len());
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn nested_folders_dedup_and_reserve_names_in_input_order() {
    let temp = Sandbox::new();
    let a = temp.put("a/图.png", b"first");
    let b = temp.put("a/b/图.PNG", b"second");
    temp.put("a/b/skip.png.txt", b"text");
    let folder = temp.0.join("a");
    assert!(collect(vec![folder.clone()], || true).is_empty());
    let mut queue = Queue::default();
    queue.add(vec![a.clone()]);
    queue.add(collect(vec![folder.clone(), b.clone(), folder], || false));
    assert_eq!(queue.jobs(), vec![(0, a), (1, b)]);
    let occupied = temp.put("out/图-export.PNG", b"old");
    fs::create_dir(temp.out().join("图-export-2.png")).unwrap();
    temp.execute(&mut queue, None);
    assert_eq!(queue.counts.completed, 2);
    assert_eq!(fs::read(occupied).unwrap(), b"old");
    assert_eq!(
        fs::read(temp.out().join("图-export-3.png")).unwrap(),
        b"first"
    );
    assert_eq!(
        fs::read(temp.out().join("图-export-4.png")).unwrap(),
        b"second"
    );
    assert_eq!(temp.files(), 4);
}

#[test]
fn retry_does_not_copy_successes_again() {
    let temp = Sandbox::new();
    let missing = temp.0.join("missing.jpg");
    let mut queue = Queue::default();
    queue.add(vec![missing.clone(), temp.put("ok.jpg", b"copy")]);
    temp.execute(&mut queue, None);
    assert!(queue.counts.retryable());
    assert_eq!((queue.counts.completed, queue.counts.failed), (1, 1));
    temp.put("missing.jpg", b"fixed");
    queue.retry();
    assert_eq!(queue.jobs(), vec![(0, missing)]);
    temp.execute(&mut queue, None);
    assert_eq!(queue.counts.completed, 2);
    assert_eq!(temp.files(), 2);
    assert_eq!(
        fs::read(temp.out().join("missing-export.jpg")).unwrap(),
        b"fixed"
    );
    queue.remove(&HashSet::from([0]));
    assert_eq!(queue.counts.completed, 1);
    assert!(!queue.counts.retryable());
    assert!(queue.jobs().is_empty());
}

#[test]
fn cancel_running_and_waiting_jobs() {
    let temp = Sandbox::new();
    let mut queue = Queue::default();
    queue.add(
        (0..12)
            .map(|i| temp.put(&format!("{i}.jpg"), b"copy"))
            .collect(),
    );
    let stop = AtomicBool::new(false);
    let events = Mutex::new(Vec::new());
    run(
        queue.jobs(),
        &temp.out(),
        None,
        || stop.load(Ordering::Acquire),
        |change| {
            stop.store(true, Ordering::Release);
            events.lock().unwrap().push(change);
        },
    );
    for change in events.into_inner().unwrap() {
        queue.change(change);
    }
    queue.finish(true);
    assert_eq!((queue.counts.pending, queue.counts.canceled), (0, 12));
    assert_eq!(temp.files(), 0);
    queue.retry();
    assert_eq!(queue.jobs().len(), 12);
    assert_eq!(queue.counts.finished(), 0);
}

#[test]
fn interrupted_write_and_destination_race_leave_no_temp_files() {
    let temp = Sandbox::new();
    let key = Key::read(temp.put("photo.jpg", &[0xab; 50000])).unwrap();
    let dest = || Destination {
        path: temp.out().join("target.jpg"),
        format: None,
    };
    let checks = Cell::new(0);
    assert!(
        save_new(&key, dest(), None, &|| {
            checks.set(checks.get() + 1);
            checks.get() >= 3
        })
        .is_err()
    );
    assert_eq!(temp.files(), 0);
    // Another writer wins after we have begun copying the data.
    let raced = Cell::new(false);
    assert!(
        save_new(&key, dest(), None, &|| {
            if !raced.get() && temp.files() != 0 {
                fs::write(dest().path, b"winner").unwrap();
                raced.set(true);
            }
            false
        })
        .is_err()
    );
    assert_eq!(fs::read(dest().path).unwrap(), b"winner");
    assert_eq!(temp.files(), 1);
    assert_eq!(Key::read(key.path.clone()).unwrap(), key);
}

#[test]
fn convert_pq_with_a_reused_device_and_check_each_output() -> Result<(), String> {
    let temp = Sandbox::new();
    let key = Key::read(temp.put("seed", b"raw"))?;
    let source = temp.0.join("hdr.png");
    save_new(
        &key,
        Destination {
            path: source.clone(),
            format: Some(ExportFormat::Pq),
        },
        Some(Bitmap {
            format: ExportFormat::Pq,
            width: 32,
            height: 8,
            pixels: [0, 128, 0, 128, 0, 128, 255, 255].repeat(32 * 8),
        }),
        &|| false,
    )?;
    let mut encoder = Encoder::default();
    for format in ExportFormat::choices(true) {
        let path = temp
            .out()
            .join(format!("test-{}.{}", format.index(), format.extension()));
        encoder.export(source.clone(), &path, Some(*format), &|| false)?;
        let image = decode::load(&path)?;
        assert_eq!((image.width, image.height), (32, 8));
        if format.hdr() {
            let trc = if *format == ExportFormat::Pq { 16 } else { 18 };
            assert_eq!(
                color::png(fs::File::open(&path).unwrap()),
                Some(color::Color::cicp(9, trc))
            );
        }
    }
    let sdr = temp.out().join("test-0.png");
    let failed = temp.out().join("unsupported.png");
    assert!(
        encoder
            .export(sdr, &failed, Some(ExportFormat::Pq), &|| false)
            .is_err()
    );
    assert!(!failed.exists());
    Ok(())
}
