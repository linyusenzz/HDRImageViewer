//! Read the release's RESW files at build time. The application needs
//! neither an installed resource package nor an XML reader on startup.
use std::{collections::BTreeMap, env, fmt::Write, fs, path::PathBuf};

fn read(path: &str) -> String {
    println!("cargo:rerun-if-changed={path}");
    fs::read_to_string(path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn placeholders(value: &str) -> Vec<usize> {
    let mut fields: Vec<_> = value
        .split('{')
        .skip(1)
        .filter_map(|s| s.split_once('}')?.0.parse().ok())
        .collect();
    fields.sort_unstable();
    fields.dedup();
    fields
}

fn main() {
    let languages = read("strings/languages.txt");
    let entries: Vec<_> = languages
        .lines()
        .map(|row| row.split_once('|').unwrap())
        .collect();
    let mut out = format!(
        "pub const LANGUAGES: [(&str, &str); {}] = {entries:?};\n",
        entries.len()
    );
    let mut rows = BTreeMap::<String, Vec<String>>::new();
    for (index, (tag, _)) in entries.iter().enumerate() {
        let xml = read(&format!("../Strings/{tag}/Resources.resw"));
        let doc = roxmltree::Document::parse(&xml).unwrap();
        for item in doc
            .root_element()
            .children()
            .filter(|n| n.has_tag_name("data"))
        {
            let key = item.attribute("name").unwrap().replace('.', "_");
            let value = item
                .children()
                .find(|n| n.has_tag_name("value"))
                .and_then(|n| n.text())
                .unwrap();
            let row = rows.entry(key.clone()).or_default();
            assert_eq!(row.len(), index, "missing or duplicate {key} at {tag}");
            // The Rust diagram and the packaged CIE notice use all 321
            // wavelengths. The shared translations still describe 5 nm steps.
            row.push(if key == "GamutCieNotice_Text" {
                value
                    .replace("5 nm", "1 nm")
                    .replace("5 нм", "1 нм")
                    .replace("5-nm", "1-nm")
            } else {
                value.to_owned()
            });
        }
    }
    let extra = read("strings/viewer.txt");
    for line in extra
        .lines()
        .filter(|s| !s.is_empty() && !s.starts_with('#'))
    {
        let (key, values) = line.split_once('|').unwrap();
        let row: Vec<_> = values.split('|').map(|s| s.replace("\\n", "\n")).collect();
        assert!(
            rows.insert(key.to_owned(), row).is_none(),
            "duplicate {key}"
        );
    }
    // Resolve shortcuts and technical labels at build time. The Chinese
    // column preserves established Rust UI wording when it differs.
    for line in read("strings/labels.txt")
        .lines()
        .filter(|s| !s.is_empty() && !s.starts_with('#'))
    {
        let parts: Vec<_> = line.split('|').collect();
        let [key, base, pattern, zh] = parts.as_slice() else {
            panic!("invalid label {line}")
        };
        let mut row: Vec<_> = if *base == "-" {
            vec![pattern.to_string(); entries.len()]
        } else {
            rows[*base]
                .iter()
                .map(|s| pattern.replace("{}", s))
                .collect()
        };
        if !zh.is_empty() {
            row[0] = zh.replace("\\n", "\n");
        }
        assert!(
            rows.insert(key.to_string(), row).is_none(),
            "duplicate label {key}"
        );
    }
    for (key, row) in rows {
        assert_eq!(row.len(), entries.len(), "missing translation for {key}");
        let expected = placeholders(&row[0]);
        for ((tag, _), text) in entries.iter().zip(&row) {
            assert!(!text.trim().is_empty(), "empty {key} in {tag}");
            assert_eq!(
                placeholders(text),
                expected,
                "wrong placeholders for {key} in {tag}"
            );
        }
        let arity = expected.last().map_or(0, |n| n + 1);
        writeln!(
            &mut out,
            "pub static {key}: super::Row<{arity}> = super::Row({row:?});"
        )
        .unwrap();
    }
    fs::write(
        PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("resources.rs"),
        out,
    )
    .unwrap();
}
