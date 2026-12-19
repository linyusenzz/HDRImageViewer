use super::*;

// Compare the standalone filmstrip decode to loading both layers. The
// original planes are already gone when the thumbnail is returned.
#[test]
#[ignore = "requires HDR_VIEWER_BENCH_INPUT containing HEIF gain photos"]
fn gain_preview_timings() {
    use std::{env, time::Instant};
    let paths = env::var_os("HDR_VIEWER_BENCH_INPUT").unwrap();
    for path in env::split_paths(&paths) {
        let preview = |full: bool| {
            let image = if full {
                crate::decode::load(&path)
            } else {
                crate::decode::preview(&path)
            }
            .unwrap();
            if full {
                assert!(matches!(image.pixels, Pixels::Gain(_)), "{path:?}");
            }
            thumbnail::Preview::from_image(&image).unwrap()
        };
        let expected = preview(true);
        let mut samples = [Vec::new(), Vec::new()];
        for i in 0..18 {
            for full in [i % 2 == 0, i % 2 != 0] {
                let start = Instant::now();
                let actual = preview(full);
                let elapsed = start.elapsed();
                assert_eq!(actual.aspect, expected.aspect);
                assert!(actual.bmp == expected.bmp, "{path:?}");
                if i >= 3 {
                    samples[usize::from(full)].push(elapsed.as_secs_f64() * 1000.);
                }
            }
        }
        let [preview, full] = samples.map(|mut v| {
            v.sort_unstable_by(f64::total_cmp);
            v[v.len() / 2]
        });
        println!(
            "{} ms: both layers {full:.3}, filmstrip {preview:.3}",
            path.file_name().unwrap().to_string_lossy()
        );
    }
}

// Separately time CPU preparation work for a decoded gain pair. These
// sub-measurements overlap during real uploads and must not be added up.
#[test]
#[ignore = "requires HDR_VIEWER_BENCH_INPUT containing only gain photos"]
fn gain_stage_timings() {
    use std::{env, hint::black_box, time::Instant};
    let paths = env::var_os("HDR_VIEWER_BENCH_INPUT").unwrap();
    let mut renderer = Renderer::new(3072, 2304).unwrap();
    renderer.controls.prefs.filmstrip = true;
    let uploader = renderer.uploader();
    for path in env::split_paths(&paths) {
        let image = crate::decode::load(&path).unwrap();
        let Pixels::Gain(pair) = &image.pixels else {
            panic!("Missing gain map in {path:?}")
        };
        let base = Uploader::plane_data(&pair.base, false).unwrap();
        let map = Uploader::plane_data(&pair.map, true).unwrap();
        let size = Some((base.width, base.height));
        let mut times: [Vec<f64>; 6] = Default::default();
        for r in 0..65 {
            let t0 = Instant::now();
            let mut primary = base.samples(size).unwrap();
            let aux = map.samples(size).unwrap();
            let t1 = Instant::now();
            primary.decode(base.encoding, Some((pair.meta, map.encoding, *aux)));
            let t2 = Instant::now();
            black_box(primary.stats(Some(pair.meta), pair.meta.base_gamut, 1., false, None));
            let t3 = Instant::now();
            black_box(thumbnail::Preview::from_plane(base, Some(pair.meta)));
            let t4 = Instant::now();
            let texture = renderer.finish(uploader.prepare_texture(&image).unwrap());
            renderer.select(texture);
            let t5 = Instant::now();
            let texture = renderer.finish(uploader.prepare(&image).unwrap());
            renderer.select(texture);
            let t6 = Instant::now();
            renderer.flush();
            if r >= 4 {
                for (samples, t) in times
                    .iter_mut()
                    .zip([t0, t1, t2, t3, t4, t5, t6].windows(2))
                {
                    samples.push((t[1] - t[0]).as_secs_f64() * 1e6);
                }
            }
        }
        let [capture, curves, stats, thumb, bare, all] = times.map(|mut v| {
            v.sort_unstable_by(f64::total_cmp);
            v[v.len() / 2]
        });
        println!(
            "{} us: capture {capture:.1}, curves {curves:.1}, stats {stats:.1}, thumbnail {thumb:.1}, without thumbnail {bare:.1}, all {all:.1}",
            path.file_name().unwrap().to_string_lossy()
        );
    }
}
