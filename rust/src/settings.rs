use crate::display::Display;
use windows_reactor::WindowTheme;
mod keys;
pub use keys::Shortcuts;

pub const THEMES: [WindowTheme; 3] = [WindowTheme::System, WindowTheme::Light, WindowTheme::Dark];
pub const MAX_RADIUS: usize = 12;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Loading {
    pub preload: bool,
    pub radius: usize,
    pub skip_cloud: bool,
}
impl Default for Loading {
    fn default() -> Self {
        Self {
            preload: true,
            radius: 5,
            skip_cloud: true,
        }
    }
}
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::Duration,
};

// Numeric order is shared with ViewModeParams in GainMap.hlsl.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(u8)]
pub enum Mode {
    Sdr,
    #[default]
    Adaptive,
    Alternate,
    Gain,
}

impl Mode {
    pub const ALL: [Self; 4] = [Self::Sdr, Self::Adaptive, Self::Alternate, Self::Gain];
    pub fn label(self) -> &'static str {
        match self {
            Self::Sdr => "SDR",
            Self::Adaptive => tr!(AdaptiveHdr),
            Self::Alternate => tr!(FullHdr),
            Self::Gain => tr!(GainMapName),
        }
    }

    pub fn effective(self, hdr: bool, gain: bool) -> Self {
        if !hdr {
            Self::Sdr
        } else if self == Self::Gain && !gain {
            Self::Adaptive
        } else {
            self
        }
    }

    pub fn next(self, gain: bool) -> Self {
        match self {
            Self::Adaptive => Self::Sdr,
            Self::Sdr if gain => Self::Gain,
            Self::Sdr | Self::Gain => Self::Alternate,
            Self::Alternate => Self::Adaptive,
        }
    }

    pub fn uses_white(self) -> bool {
        matches!(self, Self::Adaptive | Self::Alternate)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(u8)]
pub enum Headroom {
    #[default]
    System,
    Manual,
    Abl,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Preferences {
    pub shortcuts: Shortcuts,
    pub language: crate::i18n::Language,
    pub theme: WindowTheme,
    pub loading: Loading,
    pub mode: Mode,
    pub clip: bool,
    pub inspector: bool,
    pub filmstrip: bool,
    pub wheel_zoom: bool,
    pub pinch: bool,
}

// Slider positions and overrides only live for the current viewer session.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Controls {
    pub prefs: Preferences,
    pub display: Display,
    pub headroom: Headroom,
    pub peak_nits: Option<f32>,
    pub white_nits: Option<f32>,
    pub white_saved: Option<f32>,
}

impl Controls {
    pub const DEFAULT_REFERENCE_NITS: f32 = 203.;

    pub fn target(self) -> f32 {
        self.peak_nits
            .unwrap_or_else(|| self.display.default_target())
            .clamp(100., 4000.)
    }

    pub fn manual_stops(self) -> f32 {
        (self.target() / (self.display.white.max(1.) * 80.))
            .max(1.)
            .log2()
    }

    pub fn reference_nits(self) -> f32 {
        self.white_nits
            .unwrap_or(Self::DEFAULT_REFERENCE_NITS)
            .clamp(80., 600.)
    }
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            shortcuts: Shortcuts::default(),
            language: Default::default(),
            theme: WindowTheme::System,
            loading: Loading::default(),
            mode: Mode::Adaptive,
            inspector: true,
            clip: false,
            wheel_zoom: false,
            pinch: true,
            filmstrip: true,
        }
    }
}

impl Preferences {
    pub(crate) fn path() -> Option<PathBuf> {
        let dir = std::env::var_os("HDR_VIEWER_SETTINGS_DIR")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("LOCALAPPDATA")
                    .map(|v| PathBuf::from(v).join("HDRImageViewer.Rust"))
            })?;
        Some(dir.join("viewer.ini"))
    }
    pub fn load() -> Self {
        Self::path()
            .and_then(|p| fs::read_to_string(p).ok())
            .map(|s| Self::parse(&s))
            .unwrap_or_default()
    }
    fn parse(s: &str) -> Self {
        let mut result = Self::default();
        for (key, value) in s.lines().filter_map(|line| line.split_once('=')) {
            match key {
                "shortcuts" => result.shortcuts = Shortcuts::parse(value).unwrap_or_default(),
                "language" => result.language = crate::i18n::Language::parse(value),
                "theme" => {
                    result.theme = match value {
                        "light" => WindowTheme::Light,
                        "dark" => WindowTheme::Dark,
                        _ => WindowTheme::System,
                    }
                }
                "preload" => result.loading.preload = value != "false",
                "radius" => {
                    if let Ok(n) = value.parse::<usize>() {
                        result.loading.radius = n.clamp(1, MAX_RADIUS);
                    }
                }
                "skip_cloud" => result.loading.skip_cloud = value != "false",
                "mode" => {
                    result.mode = value
                        .parse::<usize>()
                        .ok()
                        .and_then(|i| Mode::ALL.get(i).copied())
                        .unwrap_or_default()
                }
                "clip" => result.clip = value == "true",
                "pinch" => result.pinch = value != "false",
                "wheel_zoom" => result.wheel_zoom = value == "true",
                "filmstrip" => result.filmstrip = value != "false",
                "inspector" => result.inspector = value != "false",
                _ => {}
            }
        }
        result
    }
    fn save(self) -> io::Result<()> {
        let path = Self::path().ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        self.write(&path)
    }
    fn write(self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let temp = path.with_extension(format!("{}.tmp", std::process::id()));
        let theme = match self.theme {
            WindowTheme::Light => "light",
            WindowTheme::Dark => "dark",
            WindowTheme::System => "system",
        };
        let Loading {
            preload,
            radius,
            skip_cloud,
        } = self.loading;
        fs::write(
            &temp,
            format!(
                "theme={theme}\npreload={preload}\nradius={radius}\nskip_cloud={skip_cloud}\nmode={}\nclip={}\ninspector={}\nwheel_zoom={}\nfilmstrip={}\npinch={}\nlanguage={}\nshortcuts={}\n",
                self.mode as u8,
                self.clip,
                self.inspector,
                self.wheel_zoom,
                self.filmstrip,
                self.pinch,
                self.language.tag(),
                self.shortcuts.encode()
            ),
        )
        .and_then(|()| fs::rename(&temp, path))
        .inspect_err(|_| {
            let _ = fs::remove_file(&temp);
        })
    }
}

struct Save {
    prefs: Preferences,
    failed: Box<dyn FnOnce(&io::Error) + Send>,
}

// A single writer owns the temporary file. Dropping the sender interrupts
// the debounce wait and drains the newest snapshot before restart or exit.
#[derive(Default)]
pub struct Writer {
    worker: Option<(mpsc::Sender<Save>, thread::JoinHandle<io::Result<()>>)>,
    latest: Option<Preferences>,
}

impl Writer {
    pub fn save(
        &mut self,
        prefs: Preferences,
        failed: impl FnOnce(&io::Error) + Send + 'static,
    ) -> io::Result<()> {
        if self.worker.is_none() {
            let (tx, rx) = mpsc::channel();
            let task = thread::Builder::new()
                .name("settings".into())
                .spawn(move || write_changes(rx, Preferences::save))?;
            self.worker = Some((tx, task));
        }
        let (tx, _) = self.worker.as_ref().unwrap();
        tx.send(Save {
            prefs,
            failed: Box::new(failed),
        })
        .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
        self.latest = Some(prefs);
        Ok(())
    }

    pub fn flush(&mut self) -> io::Result<()> {
        // Retry the last snapshot if a previous restart failed to save it.
        if self.worker.is_none()
            && let Some(prefs) = self.latest
        {
            self.save(prefs, |_| {})?;
        }
        if let Some((tx, task)) = self.worker.take() {
            drop(tx);
            task.join()
                .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))??;
            self.latest = None;
        }
        Ok(())
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        _ = self.flush();
    }
}

fn write_changes(
    rx: mpsc::Receiver<Save>,
    mut write: impl FnMut(Preferences) -> io::Result<()>,
) -> io::Result<()> {
    let mut result = Ok(());
    while let Ok(mut change) = rx.recv() {
        while let Ok(next) = rx.recv_timeout(Duration::from_millis(120)) {
            change = next;
        }
        result = write(change.prefs);
        if let Err(error) = &result {
            (change.failed)(error);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shutdown_drains_the_latest_settings_and_reports_write_errors() {
        let (tx, rx) = mpsc::channel();
        let (errors, failures) = mpsc::channel();
        for mode in Mode::ALL {
            let errors = errors.clone();
            tx.send(Save {
                prefs: Preferences {
                    mode,
                    ..Default::default()
                },
                failed: Box::new(move |e| errors.send(e.kind()).unwrap()),
            })
            .unwrap();
        }
        drop(tx);
        let mut written = Vec::new();
        let result = write_changes(rx, |p| {
            written.push(p.mode);
            Err(io::ErrorKind::PermissionDenied.into())
        });
        assert_eq!(written, [Mode::Gain]);
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(
            failures.try_recv().unwrap(),
            io::ErrorKind::PermissionDenied
        );
    }
    #[test]
    fn manual_headroom_is_relative_to_display_white() {
        let mut controls = Controls::default();
        controls.display.white = 4.;
        controls.peak_nits = Some(1280.);
        assert_eq!(controls.manual_stops(), 2.);
        controls.peak_nits = Some(200.);
        assert_eq!(controls.manual_stops(), 0.);
    }
    #[test]
    fn fresh_hdr_view_defaults_to_adaptive_and_preserves_explicit_modes() {
        for input in ["", "theme=dark", "mode=invalid", "mode=99"] {
            let mode = Preferences::parse(input).mode;
            assert_eq!(mode.effective(true, true), Mode::Adaptive);
            assert_eq!(mode.effective(true, false), Mode::Adaptive);
            assert_eq!(mode.effective(false, false), Mode::Sdr);
        }
        for mode in Mode::ALL {
            assert_eq!(
                Preferences::parse(&format!("mode={}", mode as u8)).mode,
                mode
            );
        }
    }

    #[test]
    fn fallback_does_not_replace_preferred_mode() {
        let mode = Mode::Gain;
        assert_eq!(mode.effective(false, false), Mode::Sdr);
        assert_eq!(mode.effective(true, false), Mode::Adaptive);
        assert_eq!(mode.effective(true, true), Mode::Gain);
        assert_eq!(Mode::Sdr.next(false), Mode::Alternate);
    }
    #[test]
    fn failed_replacement_cleans_up_the_staged_settings() {
        let path =
            std::env::temp_dir().join(format!("hdr-viewer-{}-blocked.ini", std::process::id()));
        fs::create_dir(&path).unwrap();
        assert!(Preferences::default().write(&path).is_err());
        assert!(
            !path
                .with_extension(format!("{}.tmp", std::process::id()))
                .exists()
        );
        fs::remove_dir(path).unwrap();
    }

    #[test]
    fn settings_round_trip_and_corrupt_values() {
        let path = std::env::temp_dir().join(format!("hdr-viewer-{}-test.ini", std::process::id()));
        let prefs = Preferences {
            shortcuts: Shortcuts::parse("67,76,66,73,71,70,65,0,0,0,0,0").unwrap(),
            language: crate::i18n::Language::parse("ja-JP"),
            theme: WindowTheme::Light,
            loading: Loading {
                preload: false,
                radius: 12,
                skip_cloud: false,
            },
            mode: Mode::Alternate,
            clip: true,
            inspector: true,
            filmstrip: false,
            wheel_zoom: true,
            pinch: false,
        };
        assert_eq!(Preferences::parse("radius=999").loading.radius, MAX_RADIUS);
        assert_eq!(Preferences::parse("radius=0").loading.radius, 1);
        assert!(Preferences::parse("skip_cloud=corrupt").loading.skip_cloud);
        assert!(Preferences::parse("inspector=corrupt").inspector);
        assert!(!Preferences::parse("inspector=false").inspector);
        assert_eq!(Controls::default().white_saved, None);
        Preferences::default().write(&path).unwrap();
        prefs.write(&path).unwrap();
        assert_eq!(
            Preferences::parse(&fs::read_to_string(&path).unwrap()),
            prefs
        );
        fs::remove_file(path).unwrap();
        assert_eq!(
            Preferences::parse("mode=999\nclip=oops\nnew-option=1"),
            Preferences::default()
        );
    }
}
