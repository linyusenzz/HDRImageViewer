//! Read the release's RESW files at build time. The application needs
//! neither an installed resource package nor an XML reader on startup.
use std::{
    collections::BTreeMap,
    env,
    fmt::Write,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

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
            } else if *tag == "zh-CN" {
                match key.as_str() {
                    "TopToolbarToggleInspector" => "切换侧栏".into(),
                    "InspectorToggleShow" => "显示侧栏 (I)".into(),
                    "InspectorToggleHide" => "隐藏侧栏 (I)".into(),
                    "ViewerCloseInspector" => "关闭侧栏".into(),
                    "ZoomModeFit" => "适应".into(),
                    "ZoomModeFill" => "填充".into(),
                    _ => value.replace("裁切", "裁剪"),
                }
            } else {
                value.to_owned()
            });
        }
    }
    let extra = [
        "viewer",
        "library-extra",
        "compare-extra",
        "analysis-extra",
        "batch-extra",
    ]
    .map(|name| read(&format!("strings/{name}.txt")))
    .join("\n");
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
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(out_dir.join("resources.rs"), out).unwrap();
    println!("cargo:rerun-if-env-changed=HDR_VIEWER_VERSION");
    let display_version = match env::var("HDR_VIEWER_VERSION")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
    {
        Some(v) => v,
        None => format!("Rust Preview {}", env::var("CARGO_PKG_VERSION").unwrap()),
    };
    println!("cargo:rustc-env=HDR_VIEWER_DISPLAY_VERSION={display_version}");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        compile_windows_resources(&out_dir);
    }
}

fn parse_pe_version(raw: &str) -> ([u16; 4], String) {
    let trimmed = raw.trim();
    let numeric = trimmed
        .split(['-', '+'])
        .next()
        .expect("version string must not be empty");
    let mut parts = [0u16; 4];
    let mut count = 0usize;
    for segment in numeric.split('.') {
        assert!(
            count < parts.len(),
            "PE version '{raw}' has more than 4 numeric components"
        );
        parts[count] = segment
            .parse::<u16>()
            .unwrap_or_else(|e| panic!("invalid PE version component '{segment}' in '{raw}': {e}"));
        count += 1;
    }
    assert!(count > 0, "PE version '{raw}' has no numeric components");
    let formatted = format!("{}.{}.{}.{}", parts[0], parts[1], parts[2], parts[3]);
    (parts, formatted)
}

fn target_sdk_arches() -> &'static [&'static str] {
    match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => &["arm64", "x64", "x86"],
        Ok("x86") => &["x86", "x64"],
        _ => &["x64", "x86"],
    }
}

fn find_rc_in_sdk_bin(bin_root: &Path, arches: &[&str]) -> Option<PathBuf> {
    let entries = fs::read_dir(bin_root).ok()?;
    let mut versions: Vec<(Vec<u32>, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let parsed: Option<Vec<u32>> = name.split('.').map(|s| s.parse::<u32>().ok()).collect();
        if let Some(version) = parsed
            && !version.is_empty()
        {
            versions.push((version, path));
        }
    }
    versions.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, dir) in versions {
        for arch in arches {
            let candidate = dir.join(arch).join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    for arch in arches {
        let candidate = bin_root.join(arch).join("rc.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn find_rc_via_vswhere(arches: &[&str]) -> Option<PathBuf> {
    let mut installers = Vec::new();
    for key in ["ProgramFiles(x86)", "ProgramFiles"] {
        if let Some(root) = env::var_os(key) {
            installers.push(
                PathBuf::from(root)
                    .join("Microsoft Visual Studio")
                    .join("Installer")
                    .join("vswhere.exe"),
            );
        }
    }
    for vswhere in installers {
        if !vswhere.is_file() {
            continue;
        }
        let Ok(output) = Command::new(&vswhere)
            .args(["-latest", "-products", "*", "-property", "installationPath"])
            .output()
        else {
            continue;
        };
        if !output.status.success() {
            continue;
        }
        let install = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        if install.is_empty() {
            continue;
        }
        let install_path = PathBuf::from(&install);
        for arch in arches {
            for rel in [
                PathBuf::from("VC")
                    .join("Tools")
                    .join("Llvm")
                    .join(arch)
                    .join("bin")
                    .join("llvm-rc.exe"),
                PathBuf::from("Windows Kits")
                    .join("10")
                    .join("bin")
                    .join(arch)
                    .join("rc.exe"),
            ] {
                let candidate = install_path.join(rel);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

fn find_rc() -> PathBuf {
    let arches = target_sdk_arches();
    if let Some(explicit) = env::var_os("RC")
        && !explicit.is_empty()
    {
        let path = PathBuf::from(explicit);
        assert!(
            path.is_file(),
            "RC environment variable points to missing file: {}",
            path.display()
        );
        return path;
    }
    if let Some(ver_bin) = env::var_os("WindowsSdkVerBinPath") {
        let dir = PathBuf::from(ver_bin);
        for arch in arches {
            let candidate = dir.join(arch).join("rc.exe");
            if candidate.is_file() {
                return candidate;
            }
        }
        let direct = dir.join("rc.exe");
        if direct.is_file() {
            return direct;
        }
    }
    if let Some(sdk_dir) = env::var_os("WindowsSdkDir")
        && let Some(found) = find_rc_in_sdk_bin(&PathBuf::from(sdk_dir).join("bin"), arches)
    {
        return found;
    }
    for key in ["ProgramFiles(x86)", "ProgramFiles"] {
        if let Some(root) = env::var_os(key)
            && let Some(found) = find_rc_in_sdk_bin(
                &PathBuf::from(root)
                    .join("Windows Kits")
                    .join("10")
                    .join("bin"),
                arches,
            )
        {
            return found;
        }
    }
    if let Some(found) = find_rc_in_sdk_bin(
        Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin"),
        arches,
    ) {
        return found;
    }
    if let Some(paths) = env::var_os("PATH") {
        for dir in env::split_paths(&paths) {
            let candidate = dir.join("rc.exe");
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    if let Some(found) = find_rc_via_vswhere(arches) {
        return found;
    }
    panic!(
        "Could not locate Windows SDK rc.exe; install the Windows 10/11 SDK or set RC / WindowsSdkVerBinPath"
    );
}

fn compile_windows_resources(out_dir: &Path) {
    println!("cargo:rerun-if-changed=../Assets/AppIcon.ico");
    println!("cargo:rerun-if-changed=../app.manifest");
    println!("cargo:rerun-if-env-changed=RC");
    println!("cargo:rerun-if-env-changed=WindowsSdkVerBinPath");
    println!("cargo:rerun-if-env-changed=WindowsSdkDir");

    // Stage ASCII-named copies in OUT_DIR so rc.exe resolves them relative to
    // current_dir regardless of non-ASCII characters in the checkout path.
    fs::copy("../Assets/AppIcon.ico", out_dir.join("AppIcon.ico"))
        .expect("failed to stage ../Assets/AppIcon.ico for rc.exe");
    fs::copy("../app.manifest", out_dir.join("app.manifest"))
        .expect("failed to stage ../app.manifest for rc.exe");

    let raw_version = env::var("HDR_VIEWER_VERSION")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| env::var("CARGO_PKG_VERSION").unwrap());
    let ([v0, v1, v2, v3], version_str) = parse_pe_version(&raw_version);

    let rc_script = format!(
        "1 ICON \"AppIcon.ico\"\r\n\
1 24 \"app.manifest\"\r\n\
\r\n\
1 VERSIONINFO\r\n\
FILEVERSION {v0},{v1},{v2},{v3}\r\n\
PRODUCTVERSION {v0},{v1},{v2},{v3}\r\n\
FILEFLAGSMASK 0x3fL\r\n\
FILEFLAGS 0x0L\r\n\
FILEOS 0x40004L\r\n\
FILETYPE 0x1L\r\n\
FILESUBTYPE 0x0L\r\n\
BEGIN\r\n\
    BLOCK \"StringFileInfo\"\r\n\
    BEGIN\r\n\
        BLOCK \"040904B0\"\r\n\
        BEGIN\r\n\
            VALUE \"CompanyName\", \"LinYuSen\"\r\n\
            VALUE \"FileDescription\", \"HDR Image Viewer\"\r\n\
            VALUE \"FileVersion\", \"{version_str}\"\r\n\
            VALUE \"InternalName\", \"HdrImageViewer.exe\"\r\n\
            VALUE \"OriginalFilename\", \"HdrImageViewer.exe\"\r\n\
            VALUE \"ProductName\", \"HDR Image Viewer\"\r\n\
            VALUE \"ProductVersion\", \"{version_str}\"\r\n\
        END\r\n\
    END\r\n\
    BLOCK \"VarFileInfo\"\r\n\
    BEGIN\r\n\
        VALUE \"Translation\", 0x0409, 1200\r\n\
    END\r\n\
END\r\n"
    );
    fs::write(out_dir.join("app.rc"), rc_script).expect("failed to write app.rc");

    let rc = find_rc();
    let is_llvm_rc = rc
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("llvm-rc.exe"));
    let mut cmd = Command::new(&rc);
    cmd.current_dir(out_dir);
    if !is_llvm_rc {
        cmd.arg("/nologo");
    }
    let output = cmd
        .args(["/c", "65001", "/fo", "app.res", "app.rc"])
        .output()
        .unwrap_or_else(|e| panic!("failed to invoke {}: {e}", rc.display()));
    assert!(
        output.status.success(),
        "{} failed ({}):\nstdout: {}\nstderr: {}",
        rc.display(),
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let res = out_dir.join("app.res");
    assert!(
        res.metadata().is_ok_and(|m| m.len() > 0),
        "rc.exe did not produce a non-empty resource file at {}",
        res.display()
    );
    println!(
        "cargo:rustc-link-arg-bin=hdr-image-viewer={}",
        res.display()
    );
}
