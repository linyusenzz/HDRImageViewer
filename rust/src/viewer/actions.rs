use super::*;
use crate::{
    files::actions as file,
    renderer::output::{Codec, ExportFormat, GainCodec},
};
use std::time::Duration;
use windows::Storage::Streams::InMemoryRandomAccessStream;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Command {
    Save,
    Copy,
    Path,
    Reveal,
    Info,
    Delete,
}

pub enum Update {
    ExportFormat(Option<usize>),
    HlgPeak(Option<f64>),
    GainMode(Option<usize>),
    AutoWeight(bool),
    Weight(Option<f64>),
    Closed(ContentDialogResult),
    Picked(
        Key,
        Option<[u32; 4]>,
        Result<Option<file::Destination>, String>,
    ),
    Copied(Result<file::CopyData, String>),
    Deleted(Key, Result<(), String>),
    Saved(Option<Key>, Result<(), String>),
    ClearNotice,
    FinishClose,
}

#[derive(Default)]
pub(super) struct FileActions {
    dialog: Option<(Key, Command)>,
    pub(super) modal_guard: std::rc::Rc<std::cell::Cell<bool>>,
    closing: Option<ComponentTimer>,
    busy: bool,
    stream: Option<InMemoryRandomAccessStream>,
    pub notice: Option<String>,
    pub format: ExportFormat,
    manual_weight: bool,
    weight_percent: f32,
    timer: Option<ComponentTimer>,
}

impl FileActions {
    fn weight(&self) -> Option<f32> {
        self.manual_weight.then_some(self.weight_percent)
    }
    fn notify(&mut self, ctx: &ComponentContext<Viewer>, text: &str) {
        self.notice = Some(text.into());
        self.timer =
            Some(ctx.set_timeout(Duration::from_secs(2), Message::File(Update::ClearNotice)));
    }
    pub(super) fn close_with_window(&mut self, ctx: &ComponentContext<Viewer>) {
        if self.closing.is_some() {
            return;
        }
        // Reactor suppresses on_closed when is_open changes to false.
        // Leave the XAML root alive through the native dismissal animation.
        self.closing = Some(ctx.set_timeout(
            Duration::from_millis(500),
            Message::File(Update::FinishClose),
        ));
    }
    pub(super) fn busy(&self) -> bool {
        self.busy
    }

    pub fn modal(&self) -> bool {
        self.dialog.is_some()
    }
}

fn remaining(paths: &[PathBuf], path: &std::path::Path) -> (Vec<PathBuf>, Option<PathBuf>) {
    let Some(index) = paths.iter().position(|p| p == path) else {
        return (paths.to_vec(), None);
    };
    let mut paths = paths.to_vec();
    paths.remove(index);
    let next = paths.get(index).or_else(|| paths.last()).cloned();
    (paths, next)
}

// Only offer export modes supported by the current source. The concrete
// encoder remains selectable within a mode, including the linear formats.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum CropMode {
    Sdr,
    Preserve,
    Gain,
    Single,
}

impl CropMode {
    fn for_format(format: ExportFormat) -> Self {
        match format {
            ExportFormat::Preserve => Self::Preserve,
            ExportFormat::Gain(..) => Self::Gain,
            ExportFormat::Png | ExportFormat::Jpeg | ExportFormat::Tiff => Self::Sdr,
            _ => Self::Single,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Sdr => tr!(CropModeSdrPreview),
            Self::Preserve => tr!(CropModeGainMapLossless),
            Self::Gain => tr!(CropModeConvertToUltraHdr),
            Self::Single => tr!(CropModeSingleLayerHdr),
        }
    }

    fn options(formats: &[ExportFormat]) -> Vec<(Self, ExportFormat)> {
        [Self::Sdr, Self::Preserve, Self::Gain, Self::Single]
            .into_iter()
            .filter_map(|mode| {
                formats
                    .iter()
                    .copied()
                    .find(|&f| Self::for_format(f) == mode)
                    .map(|f| (mode, f))
            })
            .collect()
    }

    fn codecs(current: ExportFormat, formats: &[ExportFormat]) -> Vec<ExportFormat> {
        formats
            .iter()
            .copied()
            .filter(|&candidate| {
                if Self::for_format(current) != Self::for_format(candidate) {
                    return false;
                }
                match candidate {
                    ExportFormat::Pq(_) => !matches!(current, ExportFormat::Hlg(..)),
                    ExportFormat::Hlg(..) => matches!(current, ExportFormat::Hlg(..)),
                    _ => true,
                }
            })
            .collect()
    }
}

impl Viewer {
    pub(super) fn context_menu(&self, ctx: &ViewContext<Self>) -> Menu {
        Menu::new(
            [
                MenuItem::item("save", tr!(SaveMenu)),
                MenuItem::item("copy", tr!(CopyMenu)),
                MenuItem::item("path", tr!(CopyPathMenu)),
                MenuItem::item("show", tr!(RevealMenu)),
                MenuItem::separator("separator"),
                MenuItem::item("info", tr!(InfoMenu)),
                MenuItem::item("delete", tr!(DeleteMenu)),
            ],
            ctx.callback(|key: windows_reactor::Key| {
                Message::Action(Action::File(match key.as_str().unwrap_or_default() {
                    "save" => Command::Save,
                    "copy" => Command::Copy,
                    "path" => Command::Path,
                    "show" => Command::Reveal,
                    "delete" => Command::Delete,
                    _ => Command::Info,
                }))
            }),
        )
    }
    fn jpeg_gain(&self) -> bool {
        self.has_gain
            && self
                .current
                .as_ref()
                .is_some_and(|key| file::is_jpeg(&key.path))
    }

    fn formats(&self) -> &'static [ExportFormat] {
        if self.jpeg_gain() && self.renderer.as_ref().is_some_and(Renderer::can_keep_gain) {
            ExportFormat::available(self.hdr, true)
        } else {
            ExportFormat::choices(self.hdr)
        }
    }
    fn strength_selector(&self, ctx: &ViewContext<Self>) -> Option<View> {
        if !self.jpeg_gain() {
            return None;
        }
        let value = self.renderer.as_ref()?.save_reconstruction(
            self.file_actions.format,
            self.controls,
            true,
            self.file_actions.weight(),
        )?;
        let auto = !self.file_actions.manual_weight;
        let check =
            CheckBox::new()
                .automation_id("ExportAutoGainWeight")
                .content(tr!(SaveAsDialogAutoGainMapWeight))
                .is_checked(auto)
                .on_is_checked_changed(ctx.callback(|v: Option<bool>| {
                    Message::File(Update::AutoWeight(v.unwrap_or(false)))
                }));
        let detail: View = if auto {
            inspector::caption(tr!(AutoPercent, format_args!("{:.0}", value.weight * 100.))).into()
        } else {
            Grid::new()
                .columns([GridLength::STAR, GridLength::Auto])
                .children((
                    inspector::caption(tr!(SaveAsDialogGainMapWeight))
                        .vertical_alignment(VerticalAlignment::Center),
                    NumberBox::new()
                        .grid_column(1)
                        .automation_id("ExportGainWeightBox")
                        .automation_name(tr!(SaveAsDialogGainMapWeight))
                        .minimum(0.)
                        .maximum(100.)
                        .small_change(5.)
                        .value(f64::from(self.file_actions.weight_percent))
                        .width(150.)
                        .spin_button_placement_mode(NumberBoxSpinButtonPlacementMode::Inline)
                        .on_value_changed(ctx.callback(|v| Message::File(Update::Weight(v)))),
                ))
                .into()
        };
        Some(
            StackPanel::new()
                .spacing(4.)
                .children((check, detail))
                .into(),
        )
    }

    fn crop_output(&self, ctx: &ViewContext<Self>, current: ExportFormat) -> View {
        let mode = CropMode::for_format(current);
        let options = CropMode::options(self.formats());
        let selected = options
            .iter()
            .position(|&(m, _)| m == mode)
            .unwrap_or_default();
        let modes = ComboBox::new()
            .automation_id("CropExportModeSelector")
            .automation_name(tr!(CropExportMode))
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .items_source(options.iter().map(|(m, _)| m.label()))
            .selected_index(selected)
            .on_selection_changed(ctx.callback(move |i: Option<usize>| {
                let format = i
                    .filter(|&i| i != selected)
                    .and_then(|i| options.get(i))
                    .map(|(_, f)| f.index());
                Message::File(Update::ExportFormat(format))
            }));
        let mut fields: Vec<View> =
            vec![inspector::caption(tr!(CropExportMode)).into(), modes.into()];
        if mode == CropMode::Preserve {
            fields.push(inspector::caption(tr!(PreserveNote)).into());
        } else {
            if let Some((codec, transfer)) = current.coded() {
                let curve = ComboBox::new()
                    .automation_id("CropHdrTransferSelector")
                    .automation_name(tr!(CropHdrCurve))
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .items_source(["PQ HDR10", "HLG"])
                    .selected_index(usize::from(transfer == 18))
                    .on_selection_changed(ctx.callback(move |i| {
                        let format = match i {
                            Some(0) => Some(ExportFormat::Pq(codec)),
                            Some(1) => Some(ExportFormat::Hlg(codec, 1000)),
                            _ => None,
                        };
                        Message::File(Update::ExportFormat(format.map(ExportFormat::index)))
                    }));
                fields.push(inspector::caption(tr!(CropHdrCurve)).into());
                fields.push(curve.into());
            }
            let codecs = CropMode::codecs(current, self.formats());
            let index = codecs
                .iter()
                .position(|f| f.index() == current.index())
                .unwrap_or_default();
            let selector = ComboBox::new()
                .automation_id("ExportFormatSelector")
                .automation_name(format!("{} · {}", tr!(OutputFormat), current.label()))
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .items_source(codecs.iter().copied().map(ExportFormat::label))
                .selected_index(index)
                .on_selection_changed(ctx.callback(move |i: Option<usize>| {
                    Message::File(Update::ExportFormat(
                        i.and_then(|i| codecs.get(i)).map(|f| f.index()),
                    ))
                }));
            fields.push(inspector::caption(tr!(OutputFormat)).into());
            fields.push(self.format_options(ctx, selector, current));
            if mode == CropMode::Gain {
                fields.push(
                    ComboBox::new()
                        .automation_id("CropUltraHdrBaseGamutSelector")
                        .automation_name(tr!(CropUltraHdrBaseGamut))
                        .horizontal_alignment(HorizontalAlignment::Stretch)
                        .is_enabled(false)
                        .items_source([tr!(CropUltraHdrBaseGamutP3)])
                        .selected_index(0)
                        .into(),
                );
            }
        }
        StackPanel::new().spacing(6.).children(fields).into()
    }

    pub(super) fn output_selector(&self, ctx: &ViewContext<Self>) -> View {
        let t = self.file_actions.format;
        if self.crop.is_some() {
            return self.crop_output(ctx, t);
        }
        let selector = ComboBox::new()
            .automation_id("ExportFormatSelector")
            .automation_name(format!("{} · {}", tr!(OutputFormat), t.label()))
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .items_source(self.formats().iter().copied().map(ExportFormat::label))
            .selected_index(t.index())
            .on_selection_changed(ctx.callback(|i| Message::File(Update::ExportFormat(i))));
        self.format_options(ctx, selector, t)
    }

    fn format_options(&self, ctx: &ViewContext<Self>, selector: ComboBox, t: ExportFormat) -> View {
        if let ExportFormat::Gain(_, rgb) = t {
            let mode = ComboBox::new()
                .automation_id(if self.crop.is_some() {
                    "CropUltraHdrGainMapModeSelector"
                } else {
                    "ExportGainMapMode"
                })
                .automation_name(if rgb { tr!(GainRgb) } else { tr!(GainMono) })
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .items_source([tr!(CropUltraHdrMonochrome), tr!(SaveAsGainMapRgb)])
                .selected_index(usize::from(rgb))
                .on_selection_changed(ctx.callback(|i| Message::File(Update::GainMode(i))));
            return StackPanel::new()
                .spacing(6.)
                .children((selector, mode))
                .into();
        }
        let ExportFormat::Hlg(_, peak) = t else {
            return selector.into();
        };
        let field = NumberBox::new()
            .grid_column(1)
            .automation_id("ExportHlgPeakBox")
            .automation_name(tr!(HlgPeak))
            .minimum(400.)
            .maximum(1000.)
            .small_change(100.)
            .value(f64::from(peak))
            .width(150.)
            .spin_button_placement_mode(NumberBoxSpinButtonPlacementMode::Inline)
            .on_value_changed(ctx.callback(|value| Message::File(Update::HlgPeak(value))));
        let peak_row = Grid::new()
            .columns([GridLength::STAR, GridLength::Auto])
            .children((
                inspector::caption(tr!(HlgPeak)).vertical_alignment(VerticalAlignment::Center),
                field,
            ));
        StackPanel::new()
            .spacing(6.)
            .children((selector, peak_row))
            .into()
    }
    pub(super) fn file_dialog(&self, ctx: &ViewContext<Self>) -> ContentDialog {
        let dialog = ContentDialog::new()
            .is_open(self.file_actions.modal() && self.file_actions.closing.is_none())
            .default_button(ContentDialogButton::Close)
            .close_button_text(tr!(CropCancel))
            .on_closed(ctx.callback(|result| Message::File(Update::Closed(result))));
        let Some((key, command)) = &self.file_actions.dialog else {
            return dialog;
        };
        let name = key.path.file_name().unwrap_or_default().to_string_lossy();
        if *command == Command::Delete {
            dialog
                .title(tr!(DeleteDialogTitleFormat, name))
                .primary_button_text(tr!(ContextMenuDelete))
                .content(
                    TextBlock::new()
                        .text(format!("{}\n\n{}", tr!(DeleteWarning), key.path.display()))
                        .text_wrapping(TextWrapping::Wrap),
                )
        } else {
            let button = match self.file_actions.format {
                ExportFormat::Tiff | ExportFormat::FloatTiff => tr!(ExportTiff),
                ExportFormat::Exr => tr!(ExportExr),
                ExportFormat::Jxr => tr!(ExportJxr),
                ExportFormat::Pq(Codec::Jxl) | ExportFormat::Hlg(Codec::Jxl, _) => tr!(ExportJxl),
                ExportFormat::Pq(Codec::Avif) | ExportFormat::Hlg(Codec::Avif, _) => {
                    tr!(ExportAvif)
                }
                ExportFormat::Pq(Codec::Heic) | ExportFormat::Hlg(Codec::Heic, _) => {
                    tr!(ExportHeic)
                }
                ExportFormat::Gain(GainCodec::Avif, _) => tr!(ExportAvif),
                ExportFormat::Gain(GainCodec::Heic, _) => tr!(ExportHeic),
                ExportFormat::Preserve => tr!(SaveGain),
                ExportFormat::Jpeg | ExportFormat::Gain(GainCodec::Jpeg, _) => tr!(ExportJpeg),
                _ => tr!(ExportPng),
            };
            let note = match self.file_actions.format {
                ExportFormat::Preserve => tr!(KeepOriginal),
                ExportFormat::Gain(..) => {
                    tr!(MakeGain)
                }
                ExportFormat::Png => tr!(NotePng),
                ExportFormat::Tiff => tr!(NoteTiff),
                ExportFormat::Jpeg => tr!(NoteJpeg),
                ExportFormat::Jxr | ExportFormat::Exr => {
                    tr!(NoteHalf)
                }
                ExportFormat::FloatTiff => tr!(NoteFloat),
                ExportFormat::Pq(Codec::Avif | Codec::Heic) => tr!(NotePq10),
                ExportFormat::Hlg(Codec::Avif | Codec::Heic, _) => {
                    tr!(NoteHlg10)
                }
                ExportFormat::Pq(_) => tr!(NotePq16),
                ExportFormat::Hlg(..) => {
                    tr!(NoteHlg16)
                }
            };
            let preserve = self.file_actions.format == ExportFormat::Preserve;
            let message = if preserve {
                name.to_string()
            } else {
                format!("{name}\n\n{}", tr!(CopyNote))
            };
            let description = TextBlock::new()
                .text(message)
                .text_wrapping(TextWrapping::Wrap);
            let mut fields: Vec<View> = vec![description.into(), self.output_selector(ctx)];
            fields.extend(self.strength_selector(ctx));
            fields.push(inspector::caption(note).into());
            dialog
                .title(tr!(ExportImage))
                .primary_button_text(if preserve { "" } else { tr!(OriginalCopy) })
                .secondary_button_text(button)
                .content(StackPanel::new().spacing(12.).children(fields))
        }
    }

    pub(super) fn command(
        &mut self,
        ctx: &ComponentContext<Self>,
        command: Command,
    ) -> Result<(), String> {
        let Some(key) = self.current.clone() else {
            return Ok(());
        };
        if self.file_actions.busy || self.file_actions.modal() || self.loading {
            return Ok(());
        }
        self.error = None;
        match command {
            Command::Save | Command::Delete => {
                self.stop_live()?;
                self.file_actions.manual_weight = false;
                self.file_actions.weight_percent = 100.;
                self.file_actions.dialog = Some((key, command));
                self.file_actions.modal_guard.set(true);
            }
            Command::Info => return self.handle(Message::Action(Action::Inspector), ctx),
            Command::Path => {
                file::copy_path(&key.path)
                    .map_err(|e| tr!(StatusCopyPathFailedFormat, key.path.display(), e))?;
                self.file_actions.notify(ctx, tr!(PathCopied));
            }
            Command::Reveal => file::reveal(&key.path)
                .map_err(|e| format!("{} · {e}", tr!(ContextMenuShowInExplorer)))?,
            Command::Copy => {
                // For common SDR files the original stream also preserves alpha.
                let direct = !self.hdr
                    && key.path.extension().is_some_and(|s| {
                        ["png", "jpg", "jpeg", "bmp", "gif"]
                            .iter()
                            .any(|v| s.eq_ignore_ascii_case(v))
                    });
                let bitmap = if direct {
                    None
                } else {
                    Some(
                        self.renderer
                            .as_ref()
                            .unwrap()
                            .sdr_bitmap()
                            .map_err(|e| e.to_string())?,
                    )
                };
                self.file_actions.busy = true;
                ctx.spawn_background(move |_| {
                    Message::File(Update::Copied(
                        file::image_package(&key.path, bitmap)
                            .map_err(|e| tr!(StatusCopyImageFailedFormat, key.path.display(), e)),
                    ))
                });
            }
        }
        Ok(())
    }

    pub(super) fn save_crop(&mut self, ctx: &ComponentContext<Self>) {
        if self.file_actions.busy {
            return;
        }
        if let (Some(key), Some(crop)) = (self.current.clone(), self.crop.as_ref()) {
            self.choose_output(ctx, key, true, Some(crop.rect));
        }
    }
    fn choose_output(
        &mut self,
        ctx: &ComponentContext<Self>,
        key: Key,
        convert: bool,
        rect: Option<[u32; 4]>,
    ) {
        let format = convert.then_some(self.file_actions.format);
        let source_hdr = self.hdr;
        self.file_actions.busy = ctx.run_window(move |window| {
            let result = file::choose_destination(
                window.as_raw() as isize,
                &key.path,
                format,
                rect.is_some(),
                source_hdr,
            )
            .map_err(|e| tr!(StatusSaveAsFailedFormat, key.path.display(), e));
            Message::File(Update::Picked(key, rect, result))
        });
    }

    pub(super) fn update_file(
        &mut self,
        ctx: &ComponentContext<Self>,
        update: Update,
    ) -> Result<(), String> {
        match update {
            Update::ExportFormat(index) => {
                if let Some(&t) = index.and_then(|i| self.formats().get(i))
                    && t.index() != self.file_actions.format.index()
                {
                    self.file_actions.format = match (self.file_actions.format, t) {
                        (ExportFormat::Gain(_, rgb), ExportFormat::Gain(codec, _)) => {
                            ExportFormat::Gain(codec, rgb)
                        }
                        (ExportFormat::Hlg(_, peak), ExportFormat::Hlg(codec, _)) => {
                            ExportFormat::Hlg(codec, peak)
                        }
                        _ => t,
                    };
                }
            }
            Update::GainMode(index) => {
                if let (ExportFormat::Gain(c, _), Some(i @ 0..=1)) =
                    (self.file_actions.format, index)
                {
                    self.file_actions.format = ExportFormat::Gain(c, i == 1);
                }
            }
            Update::AutoWeight(auto) => self.file_actions.manual_weight = !auto,
            Update::Weight(value) => {
                if self.file_actions.manual_weight {
                    self.file_actions.weight_percent = value
                        .filter(|v| v.is_finite())
                        .unwrap_or(100.)
                        .clamp(0., 100.)
                        as f32;
                }
            }
            Update::HlgPeak(value) => {
                if let ExportFormat::Hlg(codec, _) = self.file_actions.format {
                    let nits = value
                        .filter(|v| v.is_finite())
                        .unwrap_or(1000.)
                        .round()
                        .clamp(400., 1000.);
                    self.file_actions.format = ExportFormat::Hlg(codec, nits as u16);
                }
            }
            Update::ClearNotice => {
                self.file_actions.notice = None;
                self.file_actions.timer = None;
            }
            Update::FinishClose => {
                self.file_actions.dialog = None;
                self.file_actions.modal_guard.set(false);
                _ = ctx.close_window();
            }
            Update::Closed(_) if self.file_actions.closing.is_some() => {}
            Update::Closed(result) => {
                self.file_actions.modal_guard.set(false);
                let Some((key, command)) = self.file_actions.dialog.take() else {
                    return Ok(());
                };
                if self.current.as_ref() != Some(&key) || self.loading {
                    return Ok(());
                }
                _ = self.canvas.request_focus();
                match (command, result) {
                    (Command::Delete, ContentDialogResult::Primary) => {
                        self.file_actions.busy = true;
                        ctx.spawn_background(move |_| {
                            let result = file::delete(&key);
                            Message::File(Update::Deleted(key, result))
                        });
                    }
                    (
                        Command::Save,
                        ContentDialogResult::Primary | ContentDialogResult::Secondary,
                    ) => {
                        let convert = result == ContentDialogResult::Secondary;
                        self.choose_output(ctx, key, convert, None);
                    }
                    _ => {}
                }
            }
            Update::Picked(key, rect, result) => {
                self.file_actions.busy = false;
                let Some(dest) = result? else {
                    return Ok(());
                };
                if self.current.as_ref() != Some(&key)
                    || self.loading
                    || self.crop.as_ref().map(|crop| crop.rect) != rect
                {
                    return Err(tr!(FileChanged).into());
                }
                let image = if dest.format == Some(ExportFormat::Preserve) {
                    if let Some(area) = rect {
                        let crop = self
                            .renderer
                            .as_ref()
                            .unwrap()
                            .jpeg_crop(area)
                            .map_err(|e| e.to_string())?;
                        file::SaveData::Crop(crop)
                    } else {
                        file::SaveData::OriginalGainJpeg
                    }
                } else if let Some(format) = dest.format {
                    let r = self.renderer.as_ref().unwrap();
                    let strength = if rect.is_none() {
                        r.save_reconstruction(
                            format,
                            self.controls,
                            self.jpeg_gain(),
                            self.file_actions.weight(),
                        )
                    } else {
                        None
                    };
                    file::SaveData::Rendered(
                        r.output_with_gain(rect, format, strength)
                            .map_err(|e| e.to_string())?,
                    )
                } else {
                    file::SaveData::Original
                };
                self.file_actions.busy = true;
                ctx.spawn_background(move |_| {
                    Message::File(Update::Saved(
                        rect.map(|_| key.clone()),
                        file::save(&key, dest, image),
                    ))
                });
            }
            Update::Saved(cropped, result) => {
                self.file_actions.busy = false;
                result.map_err(|e| format!("{} · {e}", tr!(ExportError)))?;
                if cropped.is_some() && self.current == cropped && self.crop.is_some() {
                    self.toggle_crop(ctx)?;
                }
                self.file_actions.notify(ctx, tr!(Saved));
            }
            Update::Copied(result) => {
                self.file_actions.busy = false;
                let copy = result?;
                file::publish(&copy.package)
                    .map_err(|e| format!("{} · {e}", tr!(ClipboardError)))?;
                self.file_actions.stream = copy.stream;
                self.file_actions.notify(ctx, tr!(ImageCopied));
            }
            Update::Deleted(key, result) => {
                self.file_actions.busy = false;
                result.map_err(|e| tr!(StatusDeleteFailedFormat, key.path.display(), e))?;
                self.after_delete(ctx, key)?;
            }
        }
        Ok(())
    }

    fn after_delete(&mut self, ctx: &ComponentContext<Self>, key: Key) -> Result<(), String> {
        if self.current.as_ref() != Some(&key) || self.loading {
            return Ok(());
        }
        self.restore.cancel();
        let paths = self
            .active_explicit
            .as_ref()
            .unwrap_or(&self.strip.album.paths);
        let (remaining, next) = remaining(paths, &key.path);
        if self.active_explicit.is_some() {
            self.explicit = (!remaining.is_empty()).then(|| Arc::from(remaining));
            self.active_explicit = self.explicit.clone();
        }
        self.cancel_worker();
        if let Some(job) = self.neighbours.take() {
            job.cancel();
        }
        self.queue.clear();
        self.live.reset();
        self.current = None;
        self.strip.select(files::Album::default(), None, false);
        self.navigation.update(ctx, [false; 2]);
        self.cache = Cache::default();
        self.renderer.as_mut().unwrap().clear();
        self.tools.clear();
        self.tools.heatmap = false;
        self.tools.split = None;
        self.draw()?;
        if let Some(path) = next {
            self.reload = true;
            self.start(ctx, path, 0);
        } else if self.chrome.fullscreen() {
            self.chrome.toggle(self.window).map_err(|e| e.to_string())?;
            self.navigation.set_top(48.);
            self.navigation.immersive = false;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn crop_modes_reach_every_supported_encoder_and_transfer() {
        use CropMode::*;
        for (hdr, keep, expected) in [
            (false, false, vec![Sdr]),
            (true, false, vec![Sdr, Gain, Single]),
            (true, true, vec![Sdr, Preserve, Gain, Single]),
        ] {
            let formats = ExportFormat::available(hdr, keep);
            let choices = CropMode::options(formats);
            assert_eq!(
                choices.iter().map(|&(m, _)| m).collect::<Vec<_>>(),
                expected
            );
            let mut reached = Vec::new();
            for (mode, first) in choices {
                let available = CropMode::codecs(first, formats);
                for f in available {
                    assert_eq!(CropMode::for_format(f), mode);
                    reached.push(f);
                    if let ExportFormat::Pq(codec) = f {
                        let hlg = ExportFormat::Hlg(codec, 1000);
                        assert!(CropMode::codecs(hlg, formats).contains(&hlg));
                        assert!(!CropMode::codecs(hlg, formats).contains(&f));
                        reached.push(hlg);
                    }
                }
            }
            reached.sort_by_key(|f| f.index());
            assert_eq!(reached, formats);
        }
    }

    #[test]
    fn deleting_prefers_next_then_previous_and_handles_the_last_file() {
        let paths: Vec<_> = ["a.png", "b.png", "c.png"]
            .into_iter()
            .map(PathBuf::from)
            .collect();
        assert_eq!(remaining(&paths, &paths[1]).1.as_ref(), Some(&paths[2]));
        assert_eq!(remaining(&paths, &paths[2]).1.as_ref(), Some(&paths[1]));
        assert_eq!(remaining(&paths[..1], &paths[0]), (vec![], None));
    }
}
