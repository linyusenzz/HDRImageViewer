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
        if matches!(format, ExportFormat::Pq | ExportFormat::Hlg(_)) {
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

#[test]
fn float_crops_round_trip_negative_values_alpha_and_highlights() -> Result<(), String> {
    let temp = Sandbox::new();
    let key = Key::read(temp.put("seed", b"raw"))?;
    let mut r = Renderer::new(1, 1).unwrap();
    let expected = [
        [-0.25, 0.125, 3.25, 1.0],
        [10.0, 0.5, -0.375, 1.0],
        [0.0, 0.0, 0.0, 1.0],
        [0.25, 5.0, 2.25, 1.0],
    ];
    for format in [ExportFormat::FloatTiff, ExportFormat::Exr] {
        let source = decode::Image {
            width: 3,
            height: 2,
            pixels: decode::Pixels::ScRgb(vec![
                [5.; 4],
                expected[0],
                [20., 1., -0.75, 0.5],
                [4.; 4],
                [12., 3., 7., 0.],
                expected[3],
            ]),
        };
        r.load(&source)?;
        let image = r
            .output_region(Some([1, 0, 2, 2]), format)
            .map_err(|e| e.to_string())?;
        let path = temp.out().join(format!("裁剪.{}", format.extension()));
        save_new(
            &key,
            Destination {
                path: path.clone(),
                format: Some(format),
            },
            Some(image),
            &|| false,
        )?;
        let decoded = decode::load(&path)?;
        assert_eq!((decoded.width, decoded.height), (2, 2));
        match (&decoded.pixels, format) {
            (decode::Pixels::ScRgb(data), ExportFormat::FloatTiff) => {
                assert_eq!(data.as_slice(), expected)
            }
            (decode::Pixels::Exr(_), ExportFormat::Exr) => {}
            _ => panic!("wrong linear format for {format:?}"),
        }
        r.load(&decoded)?;
        let back = r
            .output_region(None, ExportFormat::FloatTiff)
            .map_err(|e| e.to_string())?;
        let channels: Vec<_> = back
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&s| f32::from_le_bytes(s))
            .collect();
        assert_eq!(channels.as_slice(), expected.as_flattened(), "{format:?}");
    }
    Ok(())
}

#[test]
fn reject_short_float_buffers_and_cancel_native_commit() -> Result<(), String> {
    let temp = Sandbox::new();
    let key = Key::read(temp.put("seed", b"raw"))?;
    for format in [ExportFormat::Exr, ExportFormat::FloatTiff] {
        let dest = || Destination {
            path: temp.out().join(format!("dest.{}", format.extension())),
            format: Some(format),
        };
        let image = |bytes| {
            Some(Bitmap {
                width: 2,
                height: 2,
                format,
                pixels: vec![0; bytes],
            })
        };
        assert!(save_new(&key, dest(), image(1), &|| false).is_err());
        assert_eq!(temp.files(), 0);
        let wrote_data = Cell::new(false);
        let length = if format == ExportFormat::Exr { 32 } else { 64 };
        let result = save_new(&key, dest(), image(length), &|| {
            let wrote = fs::read_dir(temp.out())
                .unwrap()
                .any(|p| p.unwrap().metadata().unwrap().len() > 0);
            wrote_data.set(wrote);
            wrote
        });
        assert!(result.is_err() && wrote_data.get());
        assert_eq!(temp.files(), 0);
    }
    Ok(())
}

#[test]
#[ignore = "needs HDR_VIEWER_INTEGRATION with 1.0.50 linear-direct images"]
fn linear_gain_exports_match_release() -> Result<(), String> {
    let dir = PathBuf::from(std::env::var_os("HDR_VIEWER_INTEGRATION").unwrap()).join("codecs");
    let temp = Sandbox::new();
    let mut encoder = Encoder::default();
    let mut r = Renderer::new(1, 1).unwrap();
    let mut linear = |path: &Path| -> Result<Bitmap, String> {
        r.load(&decode::load(path)?)?;
        r.output_region(None, ExportFormat::FloatTiff)
            .map_err(|e| e.to_string())
    };
    for format in [ExportFormat::FloatTiff, ExportFormat::Exr] {
        let name = format!("linear-direct.{}", format.extension());
        let path = temp.out().join(&name);
        encoder.export(dir.join("ultrahdr-Rgb.jpg"), &path, Some(format), &|| false)?;
        let got = linear(&path)?;
        let reference = linear(&dir.join(&name))?;
        assert_eq!((got.width, got.height), (reference.width, reference.height));
        let mut error = 0.;
        let mut energy = 0.;
        for (actual, expected) in got
            .pixels
            .as_chunks::<16>()
            .0
            .iter()
            .zip(reference.pixels.as_chunks::<16>().0)
        {
            for (a, b) in actual[..12]
                .as_chunks::<4>()
                .0
                .iter()
                .zip(expected[..12].as_chunks::<4>().0)
            {
                let x = f64::from(f32::from_le_bytes(*a));
                let y = f64::from(f32::from_le_bytes(*b));
                error += (x - y).powi(2);
                energy += y * y;
            }
        }
        let rms = (error / energy).sqrt();
        println!("{name}: relative RGB RMS {:.4}%", rms * 100.);
        assert!(rms < 0.015, "{name}: {rms}");
    }
    Ok(())
}
