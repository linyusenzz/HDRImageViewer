//! Reports contain filenames and statistics only. A report never overwrites
//! an image or an earlier report, even if another writer races the save.
use super::{
    analysis::Metrics,
    queue::{Queue, State},
};
use std::{
    fs,
    io::{self, BufWriter, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};
use windows::{
    Win32::{
        Foundation::{ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS},
        Storage::FileSystem::MoveFileW,
    },
    core::HSTRING,
};

#[derive(Clone, Copy)]
pub enum Kind {
    Csv,
    Html,
}

pub struct Row {
    name: String,
    state: State,
    metrics: Option<Metrics>,
}

pub fn rows(queue: &Queue) -> Vec<Row> {
    queue
        .items
        .iter()
        .map(|item| Row {
            name: item
                .source
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            state: item.state,
            metrics: item.measurement,
        })
        .collect()
}

fn html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn csv(value: &str) -> String {
    // Quoting alone does not prevent spreadsheet formula execution.
    let unsafe_start = value
        .trim_start()
        .starts_with(['=', '+', '-', '@', '＝', '＋', '－', '＠'])
        || value.starts_with(['\t', '\r', '\n']);
    let prefix = if unsafe_start { "'" } else { "" };
    format!("\"{prefix}{}\"", value.replace('"', "\"\""))
}

fn numbers(m: Metrics) -> [String; 6] {
    [
        format!("{:.4}", m.mean),
        format!("{:.4}", m.peak),
        format!("{:.4}", m.p99),
        format!("{:.8}", m.percent()),
        m.highlights.to_string(),
        m.pixels.to_string(),
    ]
}

fn content(
    writer: &mut impl Write,
    rows: &[Row],
    kind: Kind,
    canceled: &dyn Fn() -> bool,
) -> io::Result<()> {
    match kind {
        Kind::Csv => {
            writer.write_all(b"\xef\xbb\xbfNo,FileName,Status,MeanNits,PeakNits,P99Nits,AtLeast1000NitsPercent,AtLeast1000NitsPixels,Pixels\r\n")?;
        }
        Kind::Html => {
            writeln!(
                writer,
                r#"<!doctype html>
<meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'">
<title>{title}</title>
<style>
body{{font:15px/1.55 system-ui,sans-serif;color:#183044;background:#f8fafc;margin:4vw auto;padding:0 3vw;max-width:1300px}}
h1{{font-size:1.55rem;margin:0}} p{{margin:.4em 0 1.5em;color:#45657e}}
div{{overflow:auto}} table{{background:#fff;border-collapse:collapse;font-variant-numeric:tabular-nums;width:100%}}
th,td{{text-align:right;padding:.6em .8em;border-bottom:1px solid #dbe4ed;white-space:nowrap}} thead th{{background:#eaf2fb;color:#214e73}}
th:nth-child(2),td:nth-child(2){{text-align:left;white-space:normal;overflow-wrap:anywhere;min-width:12em}}
tbody tr:hover{{background:#eef6ff}} tr{{break-inside:avoid}}
</style><header>HDR Image Viewer<h1>{title}</h1><p>{scope}<br>{description}</p></header>
<div><table><thead><tr><th>#</th><th>{name}</th><th>{status}</th><th>{mean} (nits)</th><th>{peak} (nits)</th><th>P99 (nits)</th><th>≥ 1000 nits (%)</th><th>≥ 1000 nits ({pixels})</th><th>{pixels}</th></tr></thead><tbody>"#,
                title = tr!(BatchAnalysis),
                scope = tr!(AnalysisSourceScope),
                description = tr!(BatchPercentile),
                name = tr!(BatchSourceFile),
                status = tr!(BatchReportStatus),
                mean = tr!(BatchMean),
                peak = tr!(BatchPeak),
                pixels = tr!(BatchReportPixels)
            )?;
        }
    }
    for (i, row) in rows.iter().enumerate() {
        if canceled() {
            return Err(io::Error::other(tr!(CancelWrite)));
        }
        let n = i + 1;
        let cells = row.metrics.map(numbers).unwrap_or_default();
        match kind {
            Kind::Csv => write!(
                writer,
                "{n},{},{},{}\r\n",
                csv(&row.name),
                csv(row.state.label()),
                cells.join(",")
            )?,
            Kind::Html => writeln!(
                writer,
                "<tr><td>{n}</td><td><bdi>{}</bdi></td><td>{}</td><td>{}</td></tr>",
                html(&row.name),
                html(row.state.label()),
                cells.join("</td><td>")
            )?,
        }
    }
    if matches!(kind, Kind::Html) {
        writeln!(writer, "</tbody></table></div>")?;
    }
    Ok(())
}

pub fn save(
    dir: &Path,
    rows: &[Row],
    kind: Kind,
    canceled: &dyn Fn() -> bool,
) -> Result<PathBuf, String> {
    let ext = match kind {
        Kind::Csv => "csv",
        Kind::Html => "html",
    };
    static SERIAL: AtomicU64 = AtomicU64::new(0);
    let tmp = dir.join(format!(
        ".hdr-report-{}-{}.tmp",
        std::process::id(),
        SERIAL.fetch_add(1, Ordering::Relaxed)
    ));
    let file = fs::File::create_new(&tmp).map_err(|e| e.to_string())?;
    let result = (|| {
        let mut writer = BufWriter::new(file);
        content(&mut writer, rows, kind, canceled).map_err(|e| e.to_string())?;
        writer.flush().map_err(|e| e.to_string())?;
        writer.get_ref().sync_all().map_err(|e| e.to_string())?;
        drop(writer);
        for n in 1u64.. {
            if canceled() {
                return Err(tr!(CancelWrite).into());
            }
            let suffix = if n == 1 {
                String::new()
            } else {
                format!("-{n}")
            };
            let final_path = dir.join(format!("HDR-analysis{suffix}.{ext}"));
            // Same-directory atomic commit. MoveFileW never replaces a destination.
            match unsafe {
                MoveFileW(
                    &HSTRING::from(tmp.as_path()),
                    &HSTRING::from(final_path.as_path()),
                )
            } {
                Ok(()) => return Ok(final_path),
                Err(e)
                    if e.code() == ERROR_ALREADY_EXISTS.to_hresult()
                        || e.code() == ERROR_FILE_EXISTS.to_hresult() => {}
                Err(e) => return Err(e.to_string()),
            }
        }
        unreachable!()
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_escape_names_keep_metrics_and_never_replace_existing_files() {
        let dir = std::env::temp_dir().join(format!("hdr-batch-report-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let existing = dir.join("HDR-analysis.csv");
        fs::write(&existing, b"original").unwrap();
        let rows = [
            Row {
                name: "=1+1,\"图\".jpg".into(),
                state: State::Completed,
                metrics: Some(Metrics {
                    mean: 12.5,
                    peak: 1400.,
                    p99: 801.,
                    highlights: 5,
                    pixels: 80,
                }),
            },
            Row {
                name: "<script>&.png".into(),
                state: State::Failed,
                metrics: None,
            },
        ];
        let csv_path = save(&dir, &rows, Kind::Csv, &|| false).unwrap();
        assert_eq!(csv_path, dir.join("HDR-analysis-2.csv"));
        let data = fs::read_to_string(&csv_path).unwrap();
        assert!(data.starts_with("\u{feff}No,FileName,Status,"));
        assert!(data.contains("\"'=1+1,\"\"图\"\".jpg\""));
        assert!(data.contains(",12.5000,1400.0000,801.0000,6.25000000,5,80\r\n"));
        assert_eq!(fs::read(&existing).unwrap(), b"original");
        let html_path = save(&dir, &rows, Kind::Html, &|| false).unwrap();
        let report = fs::read_to_string(&html_path).unwrap();
        assert!(report.contains("&lt;script&gt;&amp;.png"));
        assert!(!report.contains("<script>"));
        assert!(report.contains("6.25000000"));
        assert!(save(&dir, &rows, Kind::Html, &|| true).is_err());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 3);
        for path in [existing, csv_path, html_path] {
            fs::remove_file(path).unwrap();
        }
        fs::remove_dir(dir).unwrap();
    }
}
