use super::*;
use crate::{
    color, decode,
    renderer::output::{Bitmap, Codec, GainCodec},
};
use std::{
    cell::Cell,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

struct Sandbox(PathBuf);

#[test]
fn over_budget_stage_falls_back_and_changed_file_is_never_uploaded() {
    let temp = Sandbox::new();
    let file = temp.0.join("input.png");
    let mut encoder = png::Encoder::new(fs::File::create(&file).unwrap(), 512, 256);
    encoder.set_color(png::ColorType::Rgb);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&[128; 3].repeat(512 * 256))
        .unwrap();
    let key = Key::read(file.clone()).unwrap();
    let mut encoder = Encoder::default();
    let scratch = decode::Scratch::default();
    let limited = key.decode(&scratch, Some(65536), &|| false).unwrap();
    let (renderer, staged) = encoder
        .prepare(&key, None, Some((limited, 65536)), &|| false)
        .unwrap();
    assert!(!staged);
    assert_eq!(renderer.image_size(), Some((512, 256)));
    renderer.clear();
    let decoded = key.decode(&scratch, Some(1 << 20), &|| false).unwrap();
    let (renderer, staged) = encoder
        .prepare(&key, None, Some((decoded, 1 << 20)), &|| false)
        .unwrap();
    assert!(staged);
    renderer.clear();
    let decoded = key.decode(&scratch, Some(1 << 20), &|| false).unwrap();
    fs::write(&file, b"replaced").unwrap();
    assert!(
        encoder
            .prepare(&key, None, Some((decoded, 1 << 20)), &|| false)
            .is_err()
    );
}

#[test]
fn pipeline_survives_a_bad_middle_frame_and_stops_on_cancellation() {
    use super::super::analysis;
    let temp = Sandbox::new();
    let mut files = vec![];
    for width in [12, 16, 24, 36] {
        let path = temp.0.join(format!("{width}.png"));
        let mut encoder = png::Encoder::new(fs::File::create(&path).unwrap(), width, 8);
        encoder.set_color(png::ColorType::Rgb);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&[128; 3].repeat(width as usize * 8))
            .unwrap();
        files.push(path);
    }
    fs::write(&files[1], b"invalid PNG").unwrap();
    let run = |cancel_after_first| {
        let canceled = AtomicBool::new(false);
        let events = std::cell::RefCell::new(Vec::new());
        analysis::run(
            files.iter().cloned().enumerate().collect(),
            true,
            || canceled.load(Ordering::Acquire),
            |event| {
                if event.state != State::Running {
                    events
                        .borrow_mut()
                        .push((event.index, event.measurement.map(|m| m.pixels)));
                    canceled.store(cancel_after_first, Ordering::Release);
                }
            },
        );
        events.into_inner()
    };
    assert_eq!(run(true), vec![(0, Some(12 * 8))]);
    assert_eq!(
        run(false),
        vec![
            (0, Some(12 * 8)),
            (1, None),
            (2, Some(24 * 8)),
            (3, Some(36 * 8))
        ]
    );
}

#[test]
fn scanner_reports_intermediate_batches_and_cancellation_keeps_visible_items() {
    use super::super::scan;
    let temp = Sandbox::new();
    let path = temp.put("picture.png", b"existing");
    let stop = Cell::new(false);
    let mut visible = Queue::default();
    let tail = scan::walk(
        vec![path.clone(); 513],
        true,
        || stop.get(),
        |chunk| {
            if !chunk.paths.is_empty() {
                assert!(chunk.paths.len() <= 256);
                visible.add(chunk.paths);
                stop.set(true);
            }
            true
        },
    );
    assert!(tail.is_none());
    assert_eq!(visible.jobs(), vec![(0, path.clone())]);
    let existing = visible.items.len();
    let unsupported = temp.put("ignore.txt", b"text");
    let missing = temp.0.join("missing.png");
    let tail = scan::walk(
        vec![path.clone(), unsupported, missing],
        true,
        || false,
        |chunk| {
            visible.add(chunk.paths);
            true
        },
    )
    .unwrap();
    visible.add(tail.paths);
    assert_eq!(tail.totals.checked, 3);
    assert_eq!(tail.totals.skipped(visible.items.len() - existing), 3);
    assert_eq!(visible.jobs(), vec![(0, path)]);
}

#[test]
fn analysis_keeps_exports_separate_and_retries_only_canceled_and_failed_images() {
    use super::super::analysis;
    let temp = Sandbox::new();
    let file = temp.0.join("source.png");
    let mut encoder = png::Encoder::new(fs::File::create(&file).unwrap(), 4, 1);
    encoder.set_color(png::ColorType::Rgb);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&[255; 12])
        .unwrap();
    let invalid = temp.put("broken.png", b"not a PNG");
    let mut queue = Queue::default();
    queue.add(vec![file.clone(), invalid.clone()]);
    temp.execute(&mut queue, None);
    assert_eq!(queue.counts.completed, 2);
    let export_path = queue.items[0].detail.clone();
    queue.set_analysis(true);
    assert_eq!(queue.counts.pending, 2);
    let analyze = |queue: &mut Queue, cancel: bool| {
        let events = std::cell::RefCell::new(Vec::new());
        let canceled = AtomicBool::new(false);
        analysis::run(
            queue.jobs(),
            true,
            || canceled.load(Ordering::Acquire),
            |change| {
                if cancel && change.state == State::Running {
                    canceled.store(true, Ordering::Release);
                }
                events.borrow_mut().push(change);
            },
        );
        for change in events.into_inner() {
            queue.change(change);
        }
        queue.finish(canceled.load(Ordering::Acquire));
    };
    analyze(&mut queue, true);
    assert_eq!(queue.counts.canceled, 2);
    queue.retry();
    analyze(&mut queue, false);
    assert_eq!((queue.counts.completed, queue.counts.failed), (1, 1));
    let metrics = queue.items[0].measurement.unwrap();
    assert_eq!((metrics.pixels, metrics.highlights), (4, 0));
    assert!(metrics.mean > 0. && (metrics.mean - f64::from(metrics.peak)).abs() < 0.01);
    assert!((metrics.p99 - metrics.peak).abs() < 2.);
    queue.set_analysis(false);
    assert!(queue.jobs().is_empty());
    assert_eq!(queue.items[0].detail, export_path);
    assert_eq!(queue.counts.completed, 2);
    queue.set_analysis(true);
    queue.retry();
    assert_eq!(queue.jobs(), vec![(1, invalid)]);
    assert_eq!(queue.items[0].measurement, Some(metrics));
    queue.reset_analysis();
    assert!(queue.items.iter().all(|row| row.measurement.is_none()));
    assert_eq!(queue.counts.pending, 2);
    assert_eq!(temp.files(), 2);
}

#[test]
fn duplicate_tracking_survives_removal_and_readdition() {
    let temp = Sandbox::new();
    let first = temp.put("École.png", b"first");
    let alias = temp.0.join("école.PNG");
    let other = temp.put("other.png", b"other");
    let mut queue = Queue::default();
    queue.add(vec![first.clone(), other.clone()]);
    queue.add(vec![alias.clone()]);
    assert_eq!(queue.counts.pending, 2);
    queue.remove(&HashSet::from([0]));
    queue.add(vec![alias.clone(), first, other.clone()]);
    assert_eq!(queue.jobs(), vec![(0, other), (1, alias)]);
    assert_eq!(queue.counts.pending, 2);
}

#[test]
fn name_probe_failure_releases_the_next_ticket() {
    let temp = Sandbox::new();
    let mut names = Names::default();
    let first = names.reserve(Path::new("a/test.png"), None).unwrap();
    let second = names.reserve(Path::new("b/test.png"), None).unwrap();
    let other = names.reserve(Path::new("c/other.png"), None).unwrap();
    let out = temp.out();
    thread::scope(|scope| {
        let pending = scope.spawn(|| second.choose(&out, &|| false));
        assert_eq!(
            other.choose(&out, &|| false).unwrap(),
            out.join("other-export.png")
        );
        assert!(first.choose(&out, &|| true).is_err());
        assert_eq!(
            pending.join().unwrap().unwrap(),
            out.join("test-export.png")
        );
    });
}

#[test]
fn workers_respect_codec_memory_and_queue_limits() {
    use ExportFormat::*;
    let plenty = 32 << 30;
    for format in [
        Pq(Codec::Avif),
        Hlg(Codec::Avif, 1000),
        Gain(GainCodec::Avif, false),
        Gain(GainCodec::Avif, true),
    ] {
        assert_eq!(worker_count(Some(format), 20, 32, plenty), 1);
    }
    for format in [
        Png,
        Jpeg,
        Tiff,
        FloatTiff,
        Jxr,
        Pq(Codec::Png),
        Hlg(Codec::Png, 1000),
    ] {
        assert_eq!(worker_count(Some(format), 20, 8, plenty), 4);
        assert_eq!(worker_count(Some(format), 20, 8, 6 << 30), 2);
        assert_eq!(worker_count(Some(format), 20, 8, 0), 1);
    }
    assert_eq!(worker_count(None, 20, 8, 0), 4);
    assert_eq!(worker_count(None, 2, 8, plenty), 2);
    assert_eq!(worker_count(None, 8, 1, plenty), 1);
    assert_eq!(worker_count(Some(Pq(Codec::Jxl)), 8, 16, plenty), 2);
    assert_eq!(
        worker_count(Some(Gain(GainCodec::Heic, false)), 8, 8, plenty),
        1
    );
}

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
            true,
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
fn dropped_roots_keep_input_order_for_duplicate_output_names() {
    let temp = Sandbox::new();
    let first = temp.put("z/nested/图.png", b"first");
    let second = temp.put("a/图.png", b"second");
    let third = temp.put("m/图.png", b"third");
    let mut queue = Queue::default();
    let roots = ["z", "a", "m"].map(|name| temp.0.join(name));
    queue.add(collect(roots.into(), || false));
    assert_eq!(queue.jobs(), vec![(0, first), (1, second), (2, third)]);

    temp.execute(&mut queue, None);
    assert_eq!(queue.counts.completed, 3);
    for (name, expected) in [
        ("图-export.png", "first"),
        ("图-export-2.png", "second"),
        ("图-export-3.png", "third"),
    ] {
        assert_eq!(
            fs::read(temp.out().join(name)).unwrap(),
            expected.as_bytes()
        );
    }
}

#[test]
fn dropped_siblings_and_descendants_keep_filesystem_order_within_each_root() {
    let temp = Sandbox::new();
    let root = temp.0.join("root");
    for name in ["z", "a"] {
        temp.put(&format!("root/{name}/图.png"), name.as_bytes());
        temp.put(
            &format!("root/{name}/sub/图.png"),
            format!("{name}-sub").as_bytes(),
        );
    }
    // The release uses Directory.EnumerateFiles, without sorting siblings.
    let siblings: Vec<_> = fs::read_dir(&root)
        .unwrap()
        .map(|d| d.unwrap().path())
        .collect();
    let direct = temp.put("direct/图.png", b"direct");
    let last = temp.put("other/图.png", b"last");
    let mut queue = Queue::default();
    let dropped = vec![
        root,
        direct.clone(),
        temp.0.join("other"),
        siblings[0].clone(),
    ];
    queue.add_drop(collect(dropped, || false)).unwrap();
    let expected = [
        direct,
        siblings[0].join("图.png"),
        siblings[1].join("图.png"),
        siblings[0].join("sub/图.png"),
        siblings[1].join("sub/图.png"),
        last,
    ];
    assert_eq!(
        queue.jobs(),
        expected.iter().cloned().enumerate().collect::<Vec<_>>()
    );
    temp.execute(&mut queue, None);
    assert_eq!(queue.counts.completed, expected.len());
    for (index, source) in expected.iter().enumerate() {
        let suffix = if index == 0 {
            String::new()
        } else {
            format!("-{}", index + 1)
        };
        let output = temp.out().join(format!("图-export{suffix}.png"));
        assert_eq!(fs::read(output).unwrap(), fs::read(source).unwrap());
    }
}

#[test]
fn unsupported_drop_reports_release_message_and_keeps_queue() {
    let temp = Sandbox::new();
    let image = temp.put("existing.png", b"existing");
    let mut queue = Queue::default();
    queue.add(vec![image.clone()]);
    temp.put("folder/nested/text.txt", b"text");
    let dropped = vec![temp.0.join("folder"), temp.put("note.md", b"note")];
    let error = queue.add_drop(collect(dropped, || false)).unwrap_err();
    assert_eq!(error, tr!(StatusDragDropNoSupportedFiles));
    queue.add(Vec::new()); // Canceled file picker.
    queue.add_drop(vec![image.clone()]).unwrap(); // Supported duplicate.
    assert_eq!(queue.jobs(), vec![(0, image)]);
    assert_eq!(queue.counts.pending, 1);
}

#[test]
fn canceling_a_folder_scan_discards_partial_results() {
    let temp = Sandbox::new();
    let direct = temp.put("direct.png", b"direct");
    temp.put("images/nested/图.png", b"nested");
    let checks = Cell::new(0);
    let paths = collect(vec![direct, temp.0.join("images")], || {
        checks.set(checks.get() + 1);
        checks.get() == 4
    });
    assert_eq!(checks.get(), 4);
    assert!(paths.is_empty());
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
        true,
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
fn rendered_batch_still_rejects_a_changed_source_before_commit() {
    let temp = Sandbox::new();
    let key = Key::read(temp.put("seed", b"before")).unwrap();
    temp.put("seed", b"after");
    let result = save_new(
        &key,
        Destination {
            path: temp.out().join("changed.png"),
            format: Some(ExportFormat::Png),
        },
        Some(Bitmap {
            width: 1,
            height: 1,
            format: ExportFormat::Png,
            pixels: vec![255; 4],
        }),
        &|| false,
    );
    assert_eq!(result.unwrap_err(), tr!(FileChanged));
    assert_eq!(temp.files(), 0);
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
            format: Some(ExportFormat::Pq(Codec::Png)),
        },
        Some(Bitmap {
            format: ExportFormat::Pq(Codec::Png),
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
        if let Some((codec, trc)) = format.coded() {
            let expected = color::Color::cicp(9, trc);
            match (codec, &image.pixels) {
                (Codec::Png, _) => {
                    assert_eq!(color::png(fs::File::open(&path).unwrap()), Some(expected))
                }
                (Codec::Jxl, decode::Pixels::Encoded16(_, actual)) => assert_eq!(*actual, expected),
                (Codec::Avif | Codec::Heic, decode::Pixels::Heif(p)) => {
                    assert_eq!(
                        (p.bits, p.pq, p.hlg, p.bt2020),
                        (10, trc == 16, trc == 18, true),
                        "{format:?}"
                    );
                    let bytes = fs::read(&path).unwrap();
                    assert!(
                        bytes
                            .windows(11)
                            .any(|w| w == [b'n', b'c', b'l', b'x', 0, 9, 0, trc, 0, 9, 128]),
                        "{format:?}: nclx"
                    );
                    let i = bytes.windows(4).position(|w| w == b"clli").expect("clli");
                    assert_eq!(&bytes[i + 4..i + 8], &[0, 93, 0, 93], "{format:?}");
                }
                _ => panic!("lost HDR data for {format:?}"),
            }
        }
        if format.hdr() {
            let mut r = Renderer::new(1, 1).unwrap();
            r.load(&image)?;
            let out = r
                .output_region(None, ExportFormat::FloatTiff)
                .map_err(|e| e.to_string())?;
            for v in out.pixels[..12].as_chunks::<4>().0 {
                let nits = 80. * f32::from_le_bytes(*v);
                assert!((nits - 92.25).abs() < 3.0, "{format:?}: {nits} nits");
            }
        }
    }
    let sdr = temp.out().join("test-0.png");
    let failed = temp.out().join("unsupported.png");
    assert!(
        encoder
            .export(sdr, &failed, Some(ExportFormat::Pq(Codec::Png)), &|| false)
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
            has_alpha: true,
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
fn reject_short_buffers_and_cancel_native_commit() -> Result<(), String> {
    let temp = Sandbox::new();
    let key = Key::read(temp.put("seed", b"raw"))?;
    for format in [
        ExportFormat::Exr,
        ExportFormat::FloatTiff,
        ExportFormat::Jxr,
        ExportFormat::Pq(Codec::Avif),
        ExportFormat::Pq(Codec::Heic),
        ExportFormat::Pq(Codec::Jxl),
        ExportFormat::Gain(GainCodec::Jpeg, false),
        ExportFormat::Gain(GainCodec::Heic, true),
        ExportFormat::Gain(GainCodec::Avif, false),
    ] {
        let dest = || Destination {
            path: temp.out().join(format!("dest.{}", format.extension())),
            format: Some(format),
        };
        let image = |bytes| {
            Some(Bitmap {
                width: 32,
                height: 8,
                format,
                pixels: vec![0; bytes],
            })
        };
        assert!(save_new(&key, dest(), image(1), &|| false).is_err());
        assert_eq!(temp.files(), 0);
        let wrote_data = Cell::new(false);
        let length = 32
            * 8
            * if format == ExportFormat::FloatTiff {
                16
            } else {
                8
            };
        let result = save_new(&key, dest(), image(length), &|| {
            let wrote = fs::read_dir(temp.out())
                .unwrap()
                .any(|p| p.unwrap().metadata().unwrap().len() > 0);
            wrote_data.set(wrote);
            wrote
        });
        assert!(
            result.is_err() && wrote_data.get(),
            "{format:?}: {result:?}"
        );
        assert_eq!(temp.files(), 0);
    }
    Ok(())
}

#[test]
#[ignore = "needs HDR_VIEWER_INTEGRATION with 1.0.50 codec and linear-direct images"]
fn hdr_exports_match_release() -> Result<(), String> {
    let dir = PathBuf::from(std::env::var_os("HDR_VIEWER_INTEGRATION").unwrap()).join("codecs");
    let temp = Sandbox::new();
    let mut encoder = Encoder::default();
    let mut r = Renderer::new(1, 1).unwrap();
    let mut linear = |path: &Path| -> Result<Bitmap, String> {
        r.load(&decode::load(path)?)?;
        r.output_region(None, ExportFormat::FloatTiff)
            .map_err(|e| e.to_string())
    };
    for &format in ExportFormat::choices(true) {
        let (source, kind) = match format {
            ExportFormat::FloatTiff | ExportFormat::Exr => {
                (dir.join("ultrahdr-Rgb.jpg"), "linear-direct")
            }
            ExportFormat::Pq(Codec::Jxl | Codec::Avif | Codec::Heic) => (
                dir.parent().unwrap().join("synthetic-hdr-pq-640x320.png"),
                "codec-Pq",
            ),
            ExportFormat::Hlg(Codec::Jxl | Codec::Avif | Codec::Heic, _) => (
                dir.parent().unwrap().join("synthetic-hdr-pq-640x320.png"),
                "codec-Hlg",
            ),
            _ => continue,
        };
        let name = format!("{kind}.{}", format.extension());
        let path = temp.out().join(&name);
        encoder.export(source, &path, Some(format), &|| false)?;
        let got = linear(&path)?;
        let reference = linear(&dir.join(&name))?;
        assert_eq!((got.width, got.height), (reference.width, reference.height));
        check_relative_rgb(&name, got, reference);
    }
    Ok(())
}

fn check_relative_rgb(name: &str, got: Bitmap, reference: Bitmap) {
    let rms = relative_rgb(name, got, reference);
    assert!(rms < 0.015, "{name}: {rms}");
}

fn relative_rgb(name: &str, got: Bitmap, reference: Bitmap) -> f64 {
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
    rms
}

#[test]
fn cropped_hdr_light_levels_use_selected_area_and_peak() -> Result<(), String> {
    let temp = Sandbox::new();
    let key = Key::read(temp.put("seed", b"raw"))?;
    let mut r = Renderer::new(1, 1).unwrap();
    let pixels = (0..39 * 23)
        .map(|i| {
            let n = match i % 39 {
                0..=1 => 10000.,
                2..=18 => 80.,
                _ => 6000.,
            };
            [n / 80., n / 80., n / 80., 1.]
        })
        .collect();
    r.load(&decode::Image {
        width: 39,
        height: 23,
        has_alpha: true,
        pixels: decode::Pixels::ScRgb(pixels),
    })?;
    for codec in [Codec::Avif, Codec::Heic] {
        for (format, peak) in [
            (ExportFormat::Pq(codec), 6000u16),
            (ExportFormat::Hlg(codec, 725), 725),
        ] {
            let path = temp
                .out()
                .join(format!("裁剪 {}.{}", format.suffix(), format.extension()));
            let bitmap = r
                .output_region(Some([2, 2, 35, 19]), format)
                .map_err(|e| e.to_string())?;
            save_new(
                &key,
                Destination {
                    path: path.clone(),
                    format: Some(format),
                },
                Some(bitmap),
                &|| false,
            )?;
            let decoded = decode::load(&path)?;
            assert_eq!((decoded.width, decoded.height), (35, 19), "{format:?}");
            let bytes = fs::read(path).unwrap();
            let i = bytes.windows(4).position(|w| w == b"clli").unwrap();
            let max = u16::from_be_bytes([bytes[i + 4], bytes[i + 5]]);
            let avg = u16::from_be_bytes([bytes[i + 6], bytes[i + 7]]);
            let expected = (17 * 80 + 18 * u32::from(peak)).div_ceil(35) as u16;
            assert!(
                max.abs_diff(peak) <= 1 && avg.abs_diff(expected) <= 1,
                "{format:?}: {max}/{avg}, expected {peak}/{expected}"
            );
        }
    }
    Ok(())
}

#[test]
#[ignore = "needs HDR_VIEWER_INTEGRATION with 1.0.50 gain maps"]
fn gain_map_encoders_match_release() -> Result<(), String> {
    let root = PathBuf::from(std::env::var_os("HDR_VIEWER_INTEGRATION").unwrap());
    let dir = root.join("codecs");
    let temp = Sandbox::new();
    let mut source = Renderer::new(1, 1).unwrap();
    let mut r = Renderer::new(1, 1).unwrap();
    let key = Key::read(root.join("synthetic-hdr-pq-640x320.png"))?;
    source.load(&decode::load(&key.path)?)?;
    for codec in [GainCodec::Jpeg, GainCodec::Heic, GainCodec::Avif] {
        for mode in ["Monochrome", "Rgb", "crop"] {
            let crop = mode == "crop";
            let format = ExportFormat::Gain(codec, mode == "Rgb");
            let prefix = if codec == GainCodec::Jpeg {
                "ultrahdr"
            } else {
                "gainmap"
            };
            let name = format!("{prefix}-{mode}.{}", format.extension());
            let path = temp.out().join(&name);
            let area = crop.then_some([32, 24, 257, 129]);
            let bitmap = source
                .output_region(area, format)
                .map_err(|e| e.to_string())?;
            save_new(
                &key,
                Destination {
                    path: path.clone(),
                    format: Some(format),
                },
                Some(bitmap),
                &|| false,
            )?;
            let file = fs::read(&path).unwrap();
            let has = |tag: &[u8]| file.windows(tag.len()).any(|w| w == tag);
            if codec == GainCodec::Jpeg {
                assert!(
                    has(b"urn:iso:std:iso:ts:21496:-1") && has(b"hdr-gain-map"),
                    "{name}"
                );
            } else {
                assert!(
                    has(b"tmap") && has(b"dimg") && has(b"nclx\0\x0c\0\x0d"),
                    "{name}"
                );
            }
            let image = decode::load(&path)?;
            let decode::Pixels::Gain(pair) = &image.pixels else {
                panic!("missing gain map in {name}")
            };
            let size = if crop { (257, 129) } else { (640, 320) };
            assert_eq!((image.width, image.height), size);
            assert_eq!((pair.map.width, pair.map.height), size);
            assert!(pair.meta.headroom[1] > 0. && !pair.meta.apple);
            assert_eq!(pair.meta.base_gamut, 1., "{name}");
            if crop && codec == GainCodec::Jpeg {
                continue;
            }
            let mut linear = |input: &decode::Image| -> Result<Bitmap, String> {
                r.load(input)?;
                r.output_region(None, ExportFormat::FloatTiff)
                    .map_err(|e| e.to_string())
            };
            let got = linear(&image)?;
            let reference = linear(&decode::load(&dir.join(&name))?)?;
            assert_eq!((reference.width, reference.height), size);
            check_relative_rgb(&name, got, reference);
        }
    }
    Ok(())
}

#[test]
#[ignore = "needs HDR_VIEWER_INTEGRATION with original JPEG and C# preserved crops"]
fn preserve_jpeg_crops() -> Result<(), String> {
    use crate::files::actions::{SaveData, save};
    let dir = PathBuf::from(std::env::var_os("HDR_VIEWER_INTEGRATION").unwrap()).join("codecs");
    let temp = Sandbox::new();
    let original = fs::read(dir.join("ultrahdr-Rgb.jpg")).unwrap();
    let mut r = Renderer::new(1, 1).unwrap();
    let mut errors = Vec::new();
    for i in 0..=8 {
        let (input, area, reference) = if i == 0 {
            (
                dir.join("alternate.jpg"),
                [8, 8, 128, 64],
                dir.join("alternate-crop.jpg"),
            )
        } else {
            let mut jpeg =
                b"\xff\xd8\xff\xe1\0\x22Exif\0\0II\x2a\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0"
                    .to_vec();
            jpeg.extend([i, 0, 0, 0, 0, 0, 0, 0]);
            jpeg.extend(&original[2..]);
            (
                temp.put(&format!("方向 {i}.jpg"), &jpeg),
                [17, 23, 131, 79],
                dir.join(format!("orientation-{i}-preserved.jpg")),
            )
        };
        let key = Key::read(input)?;
        let image = decode::load(&key.path)?;
        r.load(&image)?;
        assert!(r.can_keep_gain());
        let crop = r.jpeg_crop(area).map_err(|e| e.to_string())?;
        let out = temp.out().join(format!("保留 {i}.jpg"));
        save(
            &key,
            Destination {
                path: out.clone(),
                format: Some(ExportFormat::Preserve),
            },
            SaveData::Crop(crop),
        )?;
        assert_eq!(Key::read(key.path.clone())?, key);
        let (before, profiles) = crate::gain::jpeg_profiles(&key.path).unwrap();
        let (after, icc) = crate::gain::jpeg_profiles(&out).unwrap();
        assert_eq!(profiles, icc);
        assert_eq!(before.use_base, after.use_base);
        let decoded = decode::load(&out)?;
        let decode::Pixels::Gain(pair) = &decoded.pixels else {
            panic!("lost gain data")
        };
        assert_eq!((pair.base.width, pair.base.height), (area[2], area[3]));
        assert_eq!((pair.map.width, pair.map.height), (area[2], area[3]));
        let t = ExportFormat::FloatTiff;
        let initial = r.output_region(Some(area), t).unwrap();
        r.load(&decoded)?;
        let actual = r.output_region(None, t).unwrap();
        let target = if i == 1 {
            initial
        } else {
            r.load(&decode::load(&reference)?)?;
            r.output_region(None, t).unwrap()
        };
        assert_eq!((actual.width, actual.height), (target.width, target.height));
        errors.push(relative_rgb(&format!("preserve-{i}"), actual, target));
    }
    assert!(errors.into_iter().all(|v| v < 0.025));
    Ok(())
}

#[test]
#[ignore = "needs HDR_VIEWER_INTEGRATION and libuhdr"]
fn preserve_smaller_monochrome_map() -> Result<(), String> {
    use crate::files::actions::{SaveData, save};
    let dir = PathBuf::from(std::env::var_os("HDR_VIEWER_INTEGRATION").unwrap()).join("codecs");
    let source = Key::read(dir.join("ultrahdr-Monochrome.jpg"))?;
    let temp = Sandbox::new();
    let mut renderer = Renderer::new(1, 1).unwrap();
    renderer.load(&decode::load(&source.path)?)?;
    let region = |rect| renderer.jpeg_crop(rect).map_err(|e| e.to_string());
    assert!(region([640, 0, 1, 1]).is_err());
    assert!(region([1, 0, u32::MAX, 1]).is_err());
    assert!(region([0, 0, 1, 0]).is_err());
    // Construct an actual JPEG with a 4:1 size ratio from the two
    // differently sized regions. This also exercises monochrome input.
    let mut planes = region([0, 0, 640, 320])?;
    planes.gain = region([0, 0, 160, 80])?.gain;
    let write = |name: &str, key: &Key, crop| {
        let path = temp.out().join(name);
        save(
            key,
            Destination {
                path: path.clone(),
                format: Some(ExportFormat::Preserve),
            },
            SaveData::Crop(crop),
        )?;
        Key::read(path)
    };
    let small = write("small.jpg", &source, planes)?;
    let image = decode::load(&small.path)?;
    renderer.load(&image)?;
    let area = [17, 23, 131, 79];
    let planes = renderer.jpeg_crop(area).map_err(|e| e.to_string())?;
    // x spans [4.25,37), y spans [5.75,25.5).
    assert_eq!((planes.gain.width, planes.gain.height), (33, 21));
    let output = write("crop.jpg", &small, planes)?;
    let decode::Pixels::Gain(pair) = decode::load(&output.path)?.pixels else {
        panic!("lost smaller recovery map");
    };
    assert_eq!((pair.base.width, pair.base.height), (131, 79));
    assert_eq!((pair.map.width, pair.map.height), (33, 21));
    assert_eq!(
        crate::gain::jpeg_profiles(&source.path).unwrap().1,
        crate::gain::jpeg_profiles(&output.path).unwrap().1
    );
    Ok(())
}
