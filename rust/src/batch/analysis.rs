//! Keep one source on the GPU and allow a bounded lookahead on the CPU.
//! The UI queue only retains scalar results.
mod pipeline;
use super::queue::{Change, Encoder, State, check_local};
use crate::{
    cache::Key,
    renderer::{
        Renderer,
        analysis::{Measurement, Reduction},
    },
};
use std::{path::PathBuf, thread, time::Duration};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metrics {
    pub mean: f64,
    pub peak: f32,
    pub p99: f32,
    pub highlights: u32,
    pub pixels: u32,
}

impl Metrics {
    pub fn percent(&self) -> f64 {
        100. * f64::from(self.highlights) / f64::from(self.pixels.max(1))
    }
}

#[derive(Clone, Copy)]
struct Plan {
    overlap: bool,
    metrics_only: bool,
}

const OPTIMIZED: Plan = Plan {
    overlap: true,
    metrics_only: true,
};

fn measure(
    r: &Renderer,
    canceled: &(dyn Fn() -> bool + Sync),
    plan: Plan,
) -> Result<Metrics, String> {
    let mut totals = None;
    let mut cpu = false;
    'tile: loop {
        if canceled() {
            return Err(tr!(BatchStateCanceled).into());
        }
        let reduction = if cpu {
            Reduction::Cpu
        } else if plan.metrics_only {
            Reduction::Metrics
        } else {
            Reduction::Histogram
        };
        let pending = r
            .capture_analyzed(1., None, true, reduction, totals.as_deref())
            .map_err(|e| e.to_string())?;
        let frame = loop {
            if canceled() {
                return Err(tr!(BatchStateCanceled).into());
            }
            match r.poll_reusing(&pending, totals.as_deref_mut()) {
                Ok(Some(frame)) => break frame,
                Ok(None) => {
                    thread::sleep(Duration::from_millis(if plan.metrics_only { 1 } else { 2 }))
                }
                Err(_) if pending.reduced() && !cpu => {
                    cpu = true;
                    continue 'tile;
                }
                Err(e) => return Err(e.to_string()),
            }
        };
        drop(pending);
        match frame.advance_scope(totals.take(), Default::default(), false, false, canceled) {
            Some(Measurement::More(part)) => totals = Some(part),
            Some(Measurement::Complete(snapshot)) if snapshot.count > 0 => {
                return Ok(Metrics {
                    mean: snapshot.mean,
                    peak: snapshot.peak,
                    p99: snapshot.percentiles[2],
                    highlights: snapshot.highlights[2],
                    pixels: snapshot.count,
                });
            }
            _ => return Err(tr!(AnalysisError).into()),
        }
    }
}

fn analyze(
    encoder: &mut Encoder,
    source: PathBuf,
    next: Option<&std::path::Path>,
    mut decoder: Option<&mut pipeline::Decoder>,
    local_only: bool,
    canceled: &(dyn Fn() -> bool + Sync),
    plan: Plan,
) -> Result<(Metrics, bool), String> {
    // Consume any outstanding ticket before considering an early return.
    // A failed/deleted entry must never shift later frames by one job.
    let staged = match &mut decoder {
        Some(decoder) => decoder.take()?,
        None => None,
    };
    if canceled() {
        return Err(tr!(BatchStateCanceled).into());
    }
    check_local(&source, local_only)?;
    let (key, input) = match staged {
        Some(item) if item.key.path == source => (item.key, Some((item.pixels, item.limit))),
        _ => (Key::read(source)?, None),
    };
    let (r, used_stage) = encoder.prepare(&key, None, input, canceled)?;
    // Only after finish() has released CPU pixels and recycled its scratch
    // buffer may the next decode begin. This also bounds large-file fallback.
    if let (Some(decoder), Some(path)) = (decoder, next)
        && !canceled()
    {
        decoder.start(path, &r.scratch);
    }
    let result = measure(r, canceled, plan);
    r.clear();
    r.flush();
    let metrics = result?;
    if Key::read(key.path.clone())? != key {
        return Err(tr!(FileChanged).into());
    }
    Ok((metrics, used_stage))
}

pub fn run(
    jobs: Vec<(usize, PathBuf)>,
    local_only: bool,
    canceled: impl Fn() -> bool + Sync,
    report: impl Fn(Change),
) {
    run_plan(jobs, local_only, canceled, report, OPTIMIZED);
}

fn run_plan(
    jobs: Vec<(usize, PathBuf)>,
    local_only: bool,
    canceled: impl Fn() -> bool + Sync,
    report: impl Fn(Change),
    plan: Plan,
) -> usize {
    let _wic = crate::decode::wic_worker();
    let _threads = crate::jxl::batch_threads(if plan.metrics_only { 2 } else { 1 });
    let mut encoder = Encoder::default();
    thread::scope(|scope| {
        let mut decoder = if plan.overlap && jobs.len() > 1 && !canceled() {
            pipeline::Decoder::spawn(scope, &canceled)
        } else {
            None
        };
        let mut hits = 0;
        let mut pending = jobs.into_iter().peekable();
        while let Some((index, source)) = pending.next() {
            if canceled() {
                break;
            }
            report(Change {
                index,
                state: State::Running,
                detail: tr!(BatchAnalysis).into(),
                measurement: None,
            });
            let (state, detail, measurement) = match analyze(
                &mut encoder,
                source,
                pending.peek().map(|(_, p)| p.as_path()),
                decoder.as_mut(),
                local_only,
                &canceled,
                plan,
            ) {
                Ok((metrics, used_stage)) => {
                    hits += usize::from(used_stage);
                    (
                        State::Completed,
                        tr!(AnalysisSourcePixels, metrics.pixels),
                        Some(metrics),
                    )
                }
                Err(_) if canceled() => (State::Canceled, tr!(BatchStateCanceled).into(), None),
                Err(e) => (State::Failed, e, None),
            };
            report(Change {
                index,
                state,
                detail,
                measurement,
            });
        }
        hits
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::{Image, Pixels};
    use std::{cell::RefCell, time::Instant};

    const SERIAL: Plan = Plan {
        overlap: false,
        metrics_only: true,
    };
    const ORIGINAL: Plan = Plan {
        overlap: false,
        metrics_only: false,
    };

    fn compare_rows(actual: &[Metrics], expected: &[Metrics]) {
        assert_eq!(actual.len(), expected.len());
        for (a, e) in actual.iter().zip(expected) {
            assert_eq!((a.pixels, a.highlights), (e.pixels, e.highlights));
            assert_eq!((a.peak, a.p99), (e.peak, e.p99));
            assert!((a.mean - e.mean).abs() < 0.001, "{a:?} vs {e:?}");
        }
    }

    // HDR_VIEWER_BENCH_INPUT is a semicolon-separated list of local files.
    // Include startup and teardown as well as decode, upload, all GPU tiles
    // and readback. Keep source order fixed and rotate the strategy order.
    #[test]
    #[ignore = "requires HDR_VIEWER_BENCH_INPUT and D3D11"]
    fn batch_analysis_pipeline_cost() {
        let inputs =
            std::env::var_os("HDR_VIEWER_BENCH_INPUT").expect("Set HDR_VIEWER_BENCH_INPUT");
        let jobs: Vec<_> = std::env::split_paths(&inputs)
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| p.canonicalize().unwrap())
            .enumerate()
            .collect();
        assert!(jobs.len() >= 2, "Supply at least two local files");
        let rounds = std::env::var("HDR_VIEWER_BATCH_RUNS")
            .ok()
            .and_then(|r| r.parse::<usize>().ok())
            .unwrap_or(5)
            .clamp(3, 15);
        let variants = [ORIGINAL, SERIAL, OPTIMIZED];
        let labels = ["serial histogram", "serial metrics", "pipelined metrics"];
        let mut samples = [Vec::new(), Vec::new(), Vec::new()];
        let mut reference = Vec::new();
        let mut uses = 0;
        for round in 0..=rounds {
            for i in 0..variants.len() {
                let slot = (i + round) % variants.len();
                let output = RefCell::new(Vec::with_capacity(jobs.len()));
                let start = Instant::now();
                let hits = run_plan(
                    jobs.clone(),
                    true,
                    || false,
                    |event| {
                        if event.state != State::Running {
                            assert_eq!(
                                event.state,
                                State::Completed,
                                "{} {}",
                                jobs[event.index].1.display(),
                                event.detail
                            );
                            let mut rows = output.borrow_mut();
                            assert_eq!(event.index, rows.len());
                            rows.push(event.measurement.unwrap());
                        }
                    },
                    variants[slot],
                );
                let elapsed = start.elapsed().as_secs_f64() * 1000.;
                let rows = output.into_inner();
                assert_eq!(rows.len(), jobs.len());
                if reference.is_empty() {
                    reference = rows;
                } else {
                    compare_rows(&rows, &reference);
                }
                if round > 0 {
                    samples[slot].push(elapsed);
                    if slot == 2 {
                        uses += hits;
                    } else {
                        assert_eq!(hits, 0);
                    }
                }
            }
        }
        let pixels: u64 = reference.iter().map(|m| u64::from(m.pixels)).sum();
        println!(
            "{} files, {pixels} pixels, 1 warmup + {rounds} interleaved runs, {uses}/{} staged uploads",
            jobs.len(),
            rounds * (jobs.len() - 1)
        );
        let mut medians = [0.; 3];
        for (i, times) in samples.iter_mut().enumerate() {
            times.sort_by(f64::total_cmp);
            let median = (times[(rounds - 1) / 2] + times[rounds / 2]) * 0.5;
            medians[i] = median;
            println!(
                "{} median {median:.2} ms/batch ({:.2} files/s), samples {times:.2?}",
                labels[i],
                1000. * jobs.len() as f64 / median
            );
        }
        println!(
            "total reduction {:.1}%, pipeline-only reduction {:.1}%, all rows match",
            100. * (1. - medians[2] / medians[0]),
            100. * (1. - medians[2] / medians[1])
        );
    }

    #[test]
    fn full_source_uses_all_pixels_including_transparency_and_exact_threshold() {
        let mut r = Renderer::new(1, 1).unwrap();
        let mut data = Vec::new();
        for level in [0x3c00, 0x4200, 0x4500, 0x4a40, 0x4e40] {
            data.extend_from_slice(&[level, level, level, 0x3c00]);
        }
        data.extend_from_slice(&[0x5100, 0x5100, 0x5100, 0]);
        r.load(&Image {
            width: 6,
            height: 1,
            has_alpha: true,
            pixels: Pixels::Half(data, 0.),
        })
        .unwrap();
        assert!(measure(&r, &|| true, OPTIMIZED).is_err());
        let stats = measure(&r, &|| false, OPTIMIZED).unwrap();
        compare_rows(&[stats], &[measure(&r, &|| false, ORIGINAL).unwrap()]);
        assert_eq!((stats.highlights, stats.pixels), (2, 6));
        assert!((stats.percent() - 100. / 3.).abs() < 0.0001);
        assert!((stats.mean - 620.).abs() < 0.01);
        assert!((stats.peak - 2000.).abs() < 0.01);
        assert!((stats.p99 - 2000.).abs() < 15.);
    }
}
