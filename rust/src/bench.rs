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
            let image = decode::load(path).map_err(|e| format!("{}: {e}", path.display()))?;
            let decoded = Instant::now();
            renderer.load(&image)?;
            let submitted = Instant::now();
            // Keep resource turnover realistic. Present, VSync and GPU completion
            // are deliberately outside the measured CPU intervals.
            renderer.draw(1.0)?;
            if round >= WARMUP {
                let s = &mut samples[index];
                (s.width, s.height) = (image.width, image.height);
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
