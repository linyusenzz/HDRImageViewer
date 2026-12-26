//! Personal flags live alongside the viewer preferences, never in image files.
//! An append-only, path-keyed record keeps independent viewer windows from
//! replacing each other's edits. A position is a single local file per folder.
use super::{Mark, Marks};
use std::{
    ffi::{OsStr, OsString},
    fs::{self, OpenOptions},
    io::{self, BufRead, Write},
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
};
fn root() -> io::Result<PathBuf> {
    crate::settings::Preferences::path()
        .map(|p| p.with_file_name("library-v1"))
        .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))
}
fn encode(s: &OsStr) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    for unit in s.encode_wide() {
        let _ = write!(out, "{unit:04x}");
    }
    out
}
fn decode(s: &str) -> Option<PathBuf> {
    if s.is_empty() || !s.len().is_multiple_of(4) || !s.is_ascii() {
        return None;
    }
    let words = s
        .as_bytes()
        .as_chunks::<4>()
        .0
        .iter()
        .map(|word| u16::from_str_radix(std::str::from_utf8(word).ok()?, 16).ok())
        .collect::<Option<Vec<_>>>()?;
    Some(OsString::from_wide(&words).into())
}
fn read_marks(path: &Path) -> io::Result<Marks> {
    let mut marks = Marks::default();
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(marks),
        Err(e) => return Err(e),
    };
    for line in io::BufReader::new(file).lines() {
        let line = line?;
        if let Some((code, p)) = line.split_once(' ')
            && let Ok(code) = code.parse::<u8>()
            && code < 32
            && code & 7 <= 5
            && let Some(path) = decode(p)
        {
            update(&mut marks, path, Mark(code));
        }
    }
    Ok(marks)
}
pub(super) fn load() -> io::Result<Marks> {
    read_marks(&root()?.join("marks.txt"))
}
pub(super) fn update(db: &mut Marks, path: PathBuf, mark: Mark) {
    let id = super::identity(&path);
    if mark == Mark::default() {
        db.remove(&id);
    } else {
        db.insert(id, mark);
    }
}
fn position(root: &Path, dir: &Path) -> PathBuf {
    // Stable file-name index only. Validate folder and album membership
    // before using the stored name, even on a collision or a stale record.
    let id = super::identity(dir)
        .as_os_str()
        .encode_wide()
        .fold(0xcbf29ce484222325u64, |h, v| {
            (h ^ u64::from(v)).wrapping_mul(0x100000001b3)
        });
    root.join(format!("resume-{id:016x}.txt"))
}
pub(super) fn resume(dir: &Path) -> Option<PathBuf> {
    let path = position(&root().ok()?, dir);
    let image = decode(&fs::read_to_string(path).ok()?)?;
    crate::files::index::same_path(image.parent()?, dir).then_some(image)
}

struct Save {
    path: PathBuf,
    mark: Option<Mark>,
    failed: Box<dyn FnOnce(io::Error) + Send>,
}
fn persist(dir: &Path, path: &Path, mark: Option<Mark>) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let encoded = encode(path.as_os_str());
    if let Some(mark) = mark {
        let mut file = OpenOptions::new()
            .append(true)
            .create(true)
            .open(dir.join("marks.txt"))?;
        return file.write_all(format!("{} {encoded}\n", mark.0).as_bytes());
    }
    if let Some(parent) = path.parent() {
        let target = position(dir, parent);
        let tmp = target.with_extension(format!(
            "{}-{:?}.tmp",
            std::process::id(),
            thread::current().id()
        ));
        fs::write(&tmp, encoded)
            .and_then(|()| fs::rename(&tmp, target))
            .inspect_err(|_| {
                let _ = fs::remove_file(tmp);
            })?;
    }
    Ok(())
}
#[derive(Default)]
pub(super) struct Writer {
    worker: Option<(mpsc::Sender<Save>, thread::JoinHandle<()>)>,
}
impl Writer {
    pub fn save(
        &mut self,
        path: &Path,
        mark: Option<Mark>,
        failed: impl FnOnce(io::Error) + Send + 'static,
    ) -> io::Result<()> {
        if self.worker.is_none() {
            let (tx, rx) = mpsc::channel::<Save>();
            let worker = thread::Builder::new()
                .name("photo-notes".into())
                .spawn(move || {
                    for item in rx {
                        if let Err(e) = root().and_then(|p| persist(&p, &item.path, item.mark)) {
                            (item.failed)(e);
                        }
                    }
                })?;
            self.worker = Some((tx, worker));
        }
        self.worker
            .as_ref()
            .unwrap()
            .0
            .send(Save {
                path: path.to_owned(),
                mark,
                failed: Box::new(failed),
            })
            .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))
    }
}
impl Drop for Writer {
    fn drop(&mut self) {
        if let Some((tx, worker)) = self.worker.take() {
            drop(tx);
            let _ = worker.join();
        }
    }
}

#[test]
fn flags_and_folder_history_do_not_touch_photos() -> io::Result<()> {
    let dir = std::env::temp_dir().join(format!("hdr-local-marks-{}", std::process::id()));
    fs::create_dir_all(&dir)?;
    let img = Path::new(r"C:\旅行\暖色 夜景.heic");
    let file = dir.join("marks.txt");
    persist(&dir, img, Some(Mark(13)))?;
    let marks = read_marks(&file)?;
    assert_eq!(marks[&super::identity(img)].0, 13);
    persist(&dir, img, None)?;
    let pos = position(&dir, img.parent().unwrap());
    assert_eq!(decode(&fs::read_to_string(&pos)?).as_deref(), Some(img));
    assert_ne!(position(&dir, Path::new(r"C:\其他")), pos);
    persist(&dir, img, Some(Mark(0)))?;
    assert!(read_marks(&file)?.is_empty());
    fs::remove_file(file)?;
    fs::remove_file(pos)?;
    fs::remove_dir(dir)
}
