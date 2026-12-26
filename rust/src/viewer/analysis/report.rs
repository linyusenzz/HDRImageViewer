//! Self-contained HTML, generated from the same immutable snapshot as the inspector.
use super::*;
use std::{
    fs,
    io::{self, Write},
    path::Path,
    sync::atomic::AtomicU64,
};

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut result = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let mut word = [0; 4];
        word[1..=chunk.len()].copy_from_slice(chunk);
        let bits = u32::from_be_bytes(word);
        for i in 0..4 {
            result.push(if i <= chunk.len() {
                ALPHABET[((bits >> (18 - 6 * i)) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    result
}

// Internal chart bitmaps use top-down BGRA. PNG also works in print and
// avoids embedding an uncompressed copy of each chart.
fn png(bmp: &[u8]) -> Result<String, String> {
    let invalid = || tr!(AnalysisError).to_string();
    let header = bmp.get(..26).ok_or_else(invalid)?;
    let value = |start| u32::from_le_bytes(header[start..start + 4].try_into().unwrap());
    let width = value(18);
    let height = value(22).wrapping_neg();
    let mut rgba = bmp.get(value(10) as usize..).ok_or_else(invalid)?.to_vec();
    if width.checked_mul(height).and_then(|n| n.checked_mul(4)) != Some(rgba.len() as u32) {
        return Err(invalid());
    }
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let mut data = Vec::new();
    let mut encoder = png::Encoder::new(&mut data, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
    writer.write_image_data(&rgba).map_err(|e| e.to_string())?;
    writer.finish().map_err(|e| e.to_string())?;
    Ok(base64(&data))
}

fn html(source: &Path, full: bool, s: &Snapshot) -> Result<String, String> {
    let name = escape(&source.file_name().unwrap_or_default().to_string_lossy());
    let scope = if full {
        s.source_area()
            .map_or_else(|| tr!(AnalysisSourceScope).to_string(), region::label)
    } else {
        tr!(HistogramSubtitle_Text).to_string()
    };
    let quantiles = PERCENTILES
        .into_iter()
        .zip(s.percentiles)
        .map(|(name, n)| format!("<span>{name} ≈ {n:.2}</span>"))
        .collect::<String>();
    let pixels = if full {
        tr!(AnalysisSourcePixels, count(s.count))
    } else {
        tr!(AnalysisPixelCountFormat, count(s.count))
    };
    let [x, y] = s.peak_pixel;
    let rows = HIGHLIGHTS
        .into_iter()
        .zip(s.highlights)
        .map(|(nits, n)| {
            format!(
                "<tr><th>≥ {nits} nits</th><td>{}</td><td>{}</td></tr>",
                count(n),
                escape(&percentage(n, s.count))
            )
        })
        .collect::<String>();
    let layers = s.layers();
    let dist = s
        .distribution
        .as_ref()
        .ok_or_else(|| tr!(AnalysisError).to_string())?;
    let filter = THRESHOLDS[layers.filter];
    let summary = escape(&classification(dist.counts(layers.filter)));
    let axes = (0..=4)
        .map(|i| {
            let value = i as f32 * 0.2;
            format!(
                r#"<text x="{}" y="377">{value:.1}</text><text x="-16" y="{}">{value:.1}</text>"#,
                i * 80,
                364 - i * 80
            )
        })
        .collect::<String>();
    let labels = layers
        .outlines
        .into_iter()
        .zip(PRIMARIES)
        .zip(["sRGB", "P3", "2020"])
        .filter(|((enabled, _), _)| *enabled)
        .map(|((_, points), label)| {
            let [u, v] = points[1];
            format!(
                r#"<text x="{}" y="{}">{label}</text>"#,
                u * 400.,
                350. - v * 400.
            )
        })
        .collect::<String>();
    let fg = if layers.light { "#181818" } else { "#f4f4f4" };
    Ok(format!(
        r#"<!doctype html>
<meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src data:; style-src 'unsafe-inline'">
<title>{title} · {name}</title>
<style>
body{{font:16px/1.5 system-ui,sans-serif;max-width:860px;margin:auto;padding:4vw;color:#1c2432;overflow-wrap:anywhere}}
h1{{font-size:1.55rem;margin:0}} h2{{font-size:1.1rem}} small,footer{{color:#526077}}
section,table{{margin-block:1.5rem}} article{{break-inside:avoid}}
section{{display:grid;gap:2rem;grid-template-columns:repeat(auto-fit,minmax(min(100%,300px),1fr))}}
table,img,svg{{width:100%}} th,td{{padding:.48rem;border-bottom:1px solid #ccd3db;text-align:right}} th{{text-align:left}}
table,strong,.levels{{font-variant-numeric:tabular-nums}} strong{{font-size:1.25rem}} svg{{display:block;font-size:12px;text-anchor:middle;max-width:400px;margin-bottom:.5rem}}
.levels{{display:grid;grid-template-columns:repeat(auto-fit,minmax(min(100%,10rem),1fr));gap:.5rem}}
.wave{{font-size:16px}}
.legend{{display:flex;justify-content:space-around}} footer{{font-size:.8rem;border-top:1px solid #ccd3db;padding-top:1rem}}
</style>
<header><small>HDR Image Viewer · {title}</small><h1>{name}</h1>{scope} · {pixels}</header>
<section><article>
<p>{avg}<br><strong>{mean:.2} nits</strong></p>
<p>{peak}<br><strong>{max:.2} nits</strong> · (x {x}, y {y})</p>
<h2>{percentile_title}</h2><p class="levels">{quantiles}</p><small>{precision}</small>
<h2>{share}</h2><table>{rows}</table>
<h2>{hist}</h2><img alt="{hist}" src="data:image/png;base64,{hist_png}">
<div class="legend"><span>SDR</span><span>HDR</span></div>
<small>RGB · {white}</small>
</article><article><h2>{gamut}</h2>
<svg role="img" aria-label="{gamut}" viewBox="-30 -18 368 408">
<image width="320" height="360" href="data:image/png;base64,{xy_png}"/>
<text x="-16" y="-4">y</text><text x="332" y="363">x</text>{axes}
<g fill="{fg}">{labels}<circle cx="125.08" cy="228.4" r="3" stroke="{fg}" fill="none"/><text x="109" y="244">D65</text></g>
</svg>
<small>CIE 1931 xy · ≥ {filter} nits</small><p>{summary}</p>
<h2>{membership_title}</h2><p>{membership}</p><small>{gamut_help}</small>
<h2>{wave_title}</h2>
<svg class="wave" role="img" aria-label="{wave_title}" viewBox="-50 0 562 234">
<image width="512" height="224" href="data:image/png;base64,{wave_png}"/>
<text x="-26" y="36">4095</text><text x="-26" y="100">255</text>
<text x="-26" y="164">15</text><text x="-26" y="228">0</text>
</svg><small>{wave_hint}</small>
</article></section>
<footer>{notice} <a href="https://doi.org/10.25039/CIE.DS.xvudnb9b">CIE 2019</a> · <a href="https://creativecommons.org/licenses/by-sa/4.0/">CC BY-SA 4.0</a></footer>"#,
        title = tr!(AnalysisHtmlTitle),
        avg = tr!(HistogramAvgLuminance_Text),
        mean = s.mean,
        peak = tr!(HistogramPeakLuminance_Text),
        max = s.peak,
        share = tr!(AnalysisHighlightShare),
        membership_title = tr!(AnalysisGamutShare),
        membership = escape(&gamut_shares(dist.counts(layers.filter))),
        gamut_help = tr!(AnalysisGamutHelp),
        percentile_title = tr!(AnalysisPercentiles),
        precision = tr!(AnalysisPercentilePrecision),
        wave_title = escape(tr!(AnalysisWaveform)),
        wave_png = png(&s.waveform)?,
        wave_hint = tr!(AnalysisWaveformHint),
        hist = escape(tr!(HistogramTitle_Text)),
        hist_png = png(&s.histogram)?,
        white = tr!(
            HistogramSdrWhiteFormat,
            format_args!("{:.1}", s.white_nits())
        ),
        gamut = escape(tr!(GamutDistributionTitle_Text)),
        xy_png = png(&s.gamut)?,
        notice = escape(tr!(GamutCieNotice_Text))
    ))
}

pub(super) fn write(
    source: &Path,
    path: &Path,
    full: bool,
    snapshot: &Snapshot,
) -> Result<(), String> {
    if !path
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("html"))
    {
        return Err(tr!(ExtensionMismatch).into());
    }
    if files::index::same_path(source, path) {
        return Err(tr!(ProtectSource).into());
    }
    let content = html(source, full, snapshot)?;
    atomic_write(path, content.as_bytes()).map_err(|e| e.to_string())
}

fn atomic_write(path: &Path, content: &[u8]) -> io::Result<()> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let temp = path.with_file_name(format!(
        ".hdr-report-{}-{}.tmp",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = fs::File::create_new(&temp)?;
    let result = (|| {
        file.write_all(content)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn measure(renderer: &Renderer) -> Box<Snapshot> {
        let mut partial = None;
        let layers = Layers {
            light: true,
            ..Layers::default()
        };
        loop {
            let request = renderer
                .capture_analyzed(1., None, true, Reduction::WithGamut, partial.as_deref())
                .unwrap();
            let start = Instant::now();
            let frame = loop {
                if let Some(frame) = renderer
                    .poll_reusing(&request, partial.as_deref_mut())
                    .unwrap()
                {
                    break frame;
                }
                assert!(start.elapsed() < Duration::from_secs(10));
                std::thread::sleep(Duration::from_millis(1));
            };
            match frame
                .advance_scope(partial.take(), layers, false, true, || false)
                .unwrap()
            {
                Measurement::More(next) => partial = Some(next),
                Measurement::Complete(snapshot) => return snapshot,
                Measurement::Density(_) => unreachable!(),
            }
        }
    }

    #[test]
    #[ignore = "requires HDR_VIEWER_REPORT_INPUT and HDR_VIEWER_REPORT_DIR"]
    fn export_analysis_sample() {
        let source = PathBuf::from(std::env::var_os("HDR_VIEWER_REPORT_INPUT").unwrap());
        let directory = PathBuf::from(std::env::var_os("HDR_VIEWER_REPORT_DIR").unwrap());
        let mut r = Renderer::new(800, 600).unwrap();
        r.load(&crate::decode::load(&source).unwrap()).unwrap();
        let snapshot = measure(&r);
        let (width, height) = r.image_size().unwrap();
        assert_eq!(snapshot.count, width * height);
        fs::create_dir_all(&directory).unwrap();
        let output = directory.join("analysis-report.html");
        write(&source, &output, true, &snapshot).unwrap();
        let report = fs::read_to_string(&output).unwrap();
        assert!(report.contains(&format!("{:.2} nits", snapshot.peak)));
        assert_eq!(
            report.matches("data:image/png;base64,iVBORw0KGgo").count(),
            3
        );
        assert_eq!(report.matches("<tr>").count(), HIGHLIGHTS.len());
        assert!(!report.contains("<script"));
        println!(
            "{} · {width} × {height}, {:.2} nits peak at {:?}, {:.2} nits average, highlights {:?}",
            output.display(),
            snapshot.peak,
            snapshot.peak_pixel,
            snapshot.mean,
            snapshot.highlights
        );
    }

    #[test]
    fn report_does_not_embed_the_image_or_path_and_protects_the_original() {
        use crate::decode::{Image, Pixels};
        let mut r = Renderer::new(64, 64).unwrap();
        r.load(&Image {
            width: 2,
            height: 1,
            has_alpha: false,
            pixels: Pixels::Half(
                vec![
                    0x3c00, 0x3c00, 0x3c00, 0x3c00, 0x5100, 0x5100, 0x5100, 0x3c00,
                ],
                0.,
            ),
        })
        .unwrap();
        let snapshot = measure(&r);
        let source = Path::new(r"C:\private\sample&photo.png");
        let report = html(source, true, &snapshot).unwrap();
        assert!(!report.contains("private"));
        assert!(report.contains("sample&amp;photo.png"));
        assert!(report.contains("3200.00 nits"));
        assert!(report.contains("(x 1, y 0)"));
        assert!(report.contains("P99.9 ≈ 3200.00"));
        assert!(report.contains("BT.2020  100.00%"));
        assert_eq!(report.matches("50.00%").count(), HIGHLIGHTS.len());
        assert_eq!(
            report.matches("data:image/png;base64,iVBORw0KGgo").count(),
            3
        );
        assert!(write(source, source, true, &snapshot).is_err());
        let path = std::env::temp_dir().join(format!("analysis-{}.html", std::process::id()));
        assert!(write(&path, &path, true, &snapshot).is_err());
        write(source, &path, true, &snapshot).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), report);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn charts_are_self_contained_and_names_are_text() {
        assert_eq!(escape("<img>'\"&"), "&lt;img&gt;&#39;&quot;&amp;");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert!(png(&[]).is_err());
        assert!(
            png(&crate::renderer::analysis::empty_histogram(false))
                .unwrap()
                .starts_with("iVBORw0KGgo")
        );
        assert!(
            png(&Layers::default().empty_plot())
                .unwrap()
                .starts_with("iVBORw0KGgo")
        );
        assert_eq!(percentage(1, 1_000_000), "<0.01%");
        assert_eq!(percentage(400, 1000), "40.00%");
    }
}
