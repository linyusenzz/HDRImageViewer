//! Opt-in benchmark. Set HDR_VIEWER_BENCH_INPUT to semicolon-separated paths
//! and run cargo test --release bench::decode_and_upload -- --ignored --nocapture.
use crate::{decode, renderer::Renderer};
use std::{
    env,
    time::{Duration, Instant},
};

#[derive(Default, Clone)]
struct Samples {
    width: u32,
    height: u32,
    decode: Vec<Duration>,
    upload: Vec<Duration>,
    total: Vec<Duration>,
}

fn median_ms(times: &mut [Duration]) -> f64 {
    times.sort_unstable();
    times[times.len() / 2].as_secs_f64() * 1000.0
}

#[test]
#[ignore = "requires HDR_VIEWER_BENCH_INPUT and D3D11"]
fn decode_and_upload() -> Result<(), String> {
    const WARMUP: usize = 3;
    const REPEATS: usize = 15;
    let input = env::var_os("HDR_VIEWER_BENCH_INPUT").ok_or("Set HDR_VIEWER_BENCH_INPUT")?;
    let paths: Vec<_> = env::split_paths(&input)
        .filter(|p| !p.as_os_str().is_empty())
        .collect();
    if paths.is_empty() {
        return Err("No benchmark images supplied".into());
    }
    let mut renderer = Renderer::new(3072, 2304)?;
    let expected_gain = env::var("HDR_VIEWER_BENCH_GAIN").ok().map(|v| v == "1");
    let mut samples = vec![Samples::default(); paths.len()];
    for round in 0..WARMUP + REPEATS {
        for offset in 0..paths.len() {
            let index = if round % 2 == 0 {
                offset
            } else {
                paths.len() - 1 - offset
            };
            let path = &paths[index];
            let start = Instant::now();
            let image = decode::load_with_scratch(path, &renderer.scratch)
                .map_err(|e| format!("{}: {e}", path.display()))?;
            let decoded = Instant::now();
            let size = (image.width, image.height);
            let prepared = renderer.uploader().submit(image)?;
            let texture = renderer.finish(prepared);
            if let Some(gain) = expected_gain {
                assert_eq!(texture.has_gain(), gain, "{path:?}");
            }
            renderer.select(texture);
            let submitted = Instant::now();
            // Match the C# hardware benchmark, without draw or VSync.
            renderer.flush();
            if round >= WARMUP {
                let s = &mut samples[index];
                (s.width, s.height) = size;
                s.decode.push(decoded - start);
                s.upload.push(submitted - decoded);
                s.total.push(submitted - start);
            }
        }
    }
    println!(
        "CPU medians (ms), {WARMUP} warmups + {REPEATS} runs, 3072x2304 target, excluding draw/present"
    );
    for (path, mut s) in paths.iter().zip(samples) {
        println!(
            "{} ({}x{}): decode {:.2}, texture submission {:.2}, combined {:.2}",
            path.display(),
            s.width,
            s.height,
            median_ms(&mut s.decode),
            median_ms(&mut s.upload),
            median_ms(&mut s.total)
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires adjacent hlg-test.heic and pq.avif in HDR_VIEWER_HEIF_SAMPLES"]
fn adjacent_texture_switch() -> Result<(), String> {
    use crate::{
        cache::{BUDGET, Cache, Key},
        files,
    };
    let directory = std::path::PathBuf::from(
        env::var_os("HDR_VIEWER_HEIF_SAMPLES").ok_or("Set HDR_VIEWER_HEIF_SAMPLES")?,
    );
    let mut renderer = Renderer::new(3072, 2304)?;
    let mut cache = Cache::default();
    let mut current = Key::read(directory.join("hlg-test.heic"))?;
    let next = Key::read(directory.join("pq.avif"))?;
    let uploader = renderer.uploader();
    let upload = |key: &Key, limit| {
        key.prepare(&uploader, limit, || false)?
            .ready()
            .map(|prepared| *prepared)
            .ok_or("Fixture exceeds the prefetch budget".to_owned())
    };
    renderer.select(renderer.finish(upload(&current, None)?));
    renderer.draw(1.0)?;
    cache.insert(
        next.clone(),
        renderer.finish(upload(&next, Some((cache.remaining(), true)))?),
    );
    let catalog = files::Catalog::default();
    let mut lookup = Vec::new();
    let mut switch = Vec::new();
    for round in 0..18 {
        for step in [1, -1] {
            let start = Instant::now();
            let target = Key::locate(
                &catalog,
                current.path.clone(),
                step,
                &None,
                || false,
                &mut Vec::new(),
            )?
            .ok_or("Expected an adjacent target")?;
            let found = Instant::now();
            let texture = cache
                .take(&target)
                .ok_or("Expected adjacent images and a cache hit")?;
            cache.insert(current, renderer.select(texture).unwrap());
            current = target;
            let selected = Instant::now();
            renderer.draw(1.0)?;
            if round >= 3 {
                lookup.push(selected - start);
                switch.push(selected - found);
            }
        }
    }
    println!(
        "30 cache hits, CPU medians excluding draw/present: folder index + file stamp + swap {:.3} ms, swap alone {:.3} us; extra texture {:.2} MiB",
        median_ms(&mut lookup),
        median_ms(&mut switch) * 1000.0,
        (BUDGET - cache.remaining()) as f64 / 1048576.0
    );
    Ok(())
}
