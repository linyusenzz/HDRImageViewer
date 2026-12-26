mod export;
use super::*;
use crate::{
    files::actions as file,
    renderer::output::{Codec, ExportFormat, GainCodec, Output, Readback, Reconstruction},
};
use std::time::Duration;
use windows::Storage::Streams::InMemoryRandomAccessStream;

const READBACK_INTERVAL: Duration = Duration::from_millis(4);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Command {
    Save,
    Export,
    ApplyCrop,
    Copy,
    Path,
    Reveal,
    Info,
    Delete,
}

pub enum Update {
    ExportMode(Target, Option<ExportMode>),
    Transfer(Target, Option<usize>),
    HlgPeak(Target, Option<f64>),
    GainMode(Target, Option<usize>),
    Page(Option<Target>, i32),
    AutoWeight(bool),
    Weight(Option<f64>),
    Closed(ContentDialogResult),
    Picked(
        Key,
        Option<[u32; 4]>,
        Result<Option<file::Destination>, String>,
    ),
    Copied(file::ClipboardWrite, Result<file::CopyData, String>),
    PollCopy(Key, file::ClipboardWrite),
    RetryCopy(file::ClipboardWrite, file::CopyData, Option<PathBuf>),
    Revealed(Result<(), String>),
    Deleted(Key, Result<(), String>),
    Prepare(Key, Option<[u32; 4]>, file::Destination),
    CancelExport,
    Saved(Key, bool, String, Result<(), String>),
    ClearNotice,
    FinishClose,
}

#[derive(Default)]
pub(super) struct FileActions {
    dialog: Option<(Key, Command)>,
    crop_error: Option<String>,
    pub(super) modal_guard: std::rc::Rc<std::cell::Cell<bool>>,
    closing: Option<ComponentTimer>,
    pub(super) busy: bool,
    progress: Option<export::Progress>,
    readback: Option<Box<Readback>>,
    stream: Option<InMemoryRandomAccessStream>,
    copy_retry: Option<ComponentTimer>,
    pub notice: Option<String>,
    crop: ExportOptions,
    save: ExportOptions,
    manual_weight: bool,
    weight_percent: f32,
    timer: Option<ComponentTimer>,
}

impl FileActions {
    fn begin_copy(&mut self) -> file::ClipboardWrite {
        // Dropping a Reactor timer cancels even an already queued delivery.
        self.copy_retry = None;
        file::ClipboardWrite::begin()
    }

    fn publish(
        &mut self,
        ctx: &ComponentContext<Viewer>,
        mut write: file::ClipboardWrite,
        copy: file::CopyData,
        path: Option<PathBuf>,
    ) -> Result<(), String> {
        self.copy_retry = None;
        let result = write.publish(&copy.package);
        if write.content_set() {
            // Even when Flush fails, the installed package can still refer
            // to its in-memory image until a subsequent copy replaces it.
            self.stream = copy.stream.clone();
        }
        match result {
            Ok(file::Publication::Superseded) => {}
            Ok(file::Publication::Retry(delay)) => {
                self.copy_retry = Some(
                    ctx.set_timeout(delay, Message::File(Update::RetryCopy(write, copy, path))),
                );
            }
            Ok(file::Publication::Done) => self.notify(
                ctx,
                if path.is_some() {
                    tr!(PathCopied)
                } else {
                    tr!(ImageCopied)
                },
            ),
            Err(error) => {
                return Err(match path {
                    Some(path) => tr!(StatusCopyPathFailedFormat, path.display(), error),
                    None => format!("{} · {error}", tr!(ClipboardError)),
                });
            }
        }
        Ok(())
    }

    fn weight(&self) -> Option<f32> {
        self.manual_weight.then_some(self.weight_percent)
    }
    pub(super) fn notify(&mut self, ctx: &ComponentContext<Viewer>, text: &str) {
        self.notice = Some(text.into());
        self.timer =
            Some(ctx.set_timeout(Duration::from_secs(2), Message::File(Update::ClearNotice)));
    }
    pub(super) fn close_with_window(&mut self, ctx: &ComponentContext<Viewer>) {
        if let Some(progress) = self.progress.as_mut() {
            progress.cancel(true);
            return;
        }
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

    pub(super) fn exporting(&self) -> bool {
        self.progress.is_some()
    }
    pub fn modal(&self) -> bool {
        self.dialog.is_some() || self.exporting()
    }
}

fn remaining(paths: &[PathBuf], path: &std::path::Path) -> (Vec<PathBuf>, Option<PathBuf>) {
    let Some(index) = paths
        .iter()
        .position(|p| crate::files::index::same_path(p, path))
    else {
        return (paths.to_vec(), None);
    };
    let mut paths = paths.to_vec();
    paths.remove(index);
    let next = paths.get(index).or_else(|| paths.last()).cloned();
    (paths, next)
}

// Keep crop edits across toggles. Whole-image Save As starts a fresh session.
// The file type is chosen later, in the Windows save picker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Whole,
    Crop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportMode {
    Sdr,
    Preserve,
    Gain,
    Single,
    Original,
}

impl ExportMode {
    fn label(self, target: Target) -> &'static str {
        match (self, target) {
            (Self::Sdr, _) => tr!(CropModeSdrPreview),
            (Self::Original, _) => tr!(OriginalCopy),
            (Self::Preserve, Target::Crop) => tr!(CropModeGainMapLossless),
            (Self::Gain, Target::Crop) => tr!(CropModeConvertToUltraHdr),
            (Self::Single, Target::Crop) => tr!(CropModeSingleLayerHdr),
            (Self::Preserve, Target::Whole) => tr!(SaveAsModeGainMapPreserve),
            (Self::Gain, Target::Whole) => tr!(SaveAsModeUltraHdrConvert),
            (Self::Single, Target::Whole) => tr!(SaveAsModeSingleLayerHdr),
        }
    }

    fn choices(target: Target, hdr: bool, preserve: bool) -> &'static [Self] {
        use ExportMode::*;
        match (target, hdr, preserve) {
            (Target::Crop, false, _) => &[Sdr],
            (Target::Crop, true, false) => &[Sdr, Gain, Single],
            (Target::Crop, true, true) => &[Sdr, Preserve, Gain, Single],
            (Target::Whole, false, _) => &[Original, Sdr],
            (Target::Whole, true, false) => &[Single, Gain, Sdr, Original],
            (Target::Whole, true, true) => &[Single, Gain, Preserve, Sdr, Original],
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct ExportOptions {
    mode: ExportMode,
    hlg: bool,
    peak: u16,
    rgb: bool,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            mode: ExportMode::Sdr,
            hlg: false,
            peak: 1000,
            rgb: false,
        }
    }
}

impl ExportOptions {
    fn format(self) -> Option<ExportFormat> {
        match self.mode {
            ExportMode::Original => None,
            ExportMode::Preserve => Some(ExportFormat::Preserve),
            ExportMode::Sdr => Some(ExportFormat::Png),
            ExportMode::Gain => Some(ExportFormat::Gain(GainCodec::Jpeg, self.rgb)),
            ExportMode::Single if self.hlg => Some(ExportFormat::Hlg(Codec::Png, self.peak)),
            ExportMode::Single => Some(ExportFormat::Pq(Codec::Png)),
        }
    }
}

impl FileActions {
    fn options(&mut self, target: Target) -> &mut ExportOptions {
        match target {
            Target::Crop => &mut self.crop,
            Target::Whole => &mut self.save,
        }
    }

    fn begin_save(&mut self, hdr: bool) {
        self.save = ExportOptions {
            mode: if hdr {
                ExportMode::Single
            } else {
                ExportMode::Original
            },
            ..Default::default()
        };
        self.manual_weight = false;
        self.weight_percent = 100.;
    }
}

impl Viewer {
    pub(super) fn context_menu_specs() -> [crate::overflow::ContextItem; 6] {
        [
            crate::overflow::ContextItem {
                id: "SaveAsMenuItem",
                label: tr!(ContextMenuSaveAs),
                shortcut: "Ctrl+S",
                glyph: "\u{e74e}",
                critical: false,
            },
            crate::overflow::ContextItem {
                id: "CopyImageMenuItem",
                label: tr!(ContextMenuCopy),
                shortcut: "Ctrl+C",
                glyph: "\u{e8c8}",
                critical: false,
            },
            crate::overflow::ContextItem {
                id: "CopyPathMenuItem",
                label: tr!(ContextMenuCopyPath),
                shortcut: "Ctrl+Shift+C",
                glyph: "\u{e8a5}",
                critical: false,
            },
            crate::overflow::ContextItem {
                id: "ShowInExplorerMenuItem",
                label: tr!(ContextMenuShowInExplorer),
                shortcut: "Ctrl+E",
                glyph: "\u{e8b7}",
                critical: false,
            },
            crate::overflow::ContextItem {
                id: "FileInfoMenuItem",
                label: tr!(ContextMenuFileInfo),
                shortcut: "Alt+Enter",
                glyph: "\u{e946}",
                critical: false,
            },
            crate::overflow::ContextItem {
                id: "DeleteImageMenuItem",
                label: tr!(ContextMenuDelete),
                shortcut: "Delete",
                glyph: "\u{e74d}",
                critical: true,
            },
        ]
    }

    pub(super) fn context_menu(&self, ctx: &ViewContext<Self>) -> Menu {
        Menu::new(
            [
                MenuItem::item("save", tr!(SaveMenu)),
                MenuItem::item("copy", tr!(CopyMenu)),
                MenuItem::item("path", tr!(CopyPathMenu)),
                MenuItem::item("show", tr!(RevealMenu)),
                MenuItem::separator("before-info"),
                MenuItem::item("info", tr!(InfoMenu)),
                MenuItem::separator("before-delete"),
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
        self.has_gain && self.current.is_some() && self.kind == crate::decode::Container::Jpeg
    }

    fn modes(&self, target: Target) -> &'static [ExportMode] {
        // A full-frame gain JPEG can be copied unchanged even when the
        // renderer can't safely crop its auxiliary image (e.g. Apple).
        let keep = self.jpeg_gain()
            && (target == Target::Whole
                || self.renderer.as_ref().is_some_and(Renderer::can_keep_gain));
        ExportMode::choices(target, self.hdr, keep)
    }

    pub(super) fn validate_crop_mode(&mut self) {
        if !self
            .modes(Target::Crop)
            .contains(&self.file_actions.crop.mode)
        {
            self.file_actions.crop.mode = ExportMode::Sdr;
        }
    }

    fn strength_fields(&self, ctx: &ViewContext<Self>, fields: &mut Vec<View>) {
        if !self.jpeg_gain() {
            return;
        }
        let state = &self.file_actions;
        let Some(value) = self.renderer.as_ref().and_then(|r| {
            r.save_reconstruction(state.save.format()?, self.controls, true, state.weight())
        }) else {
            return;
        };
        let auto = !state.manual_weight;
        fields.push(
            CheckBox::new()
                .automation_id("ExportAutoGainWeight")
                .content(tr!(SaveAsDialogAutoGainMapWeight))
                .is_checked(auto)
                .on_is_checked_changed(ctx.callback(|v: Option<bool>| {
                    Message::File(Update::AutoWeight(v.unwrap_or(false)))
                }))
                .into(),
        );
        if auto {
            fields.push(
                TextBlock::new()
                    .text(tr!(
                        SaveAsAutoEstimateFormat,
                        format_args!("{:.0}", value.weight * 100.)
                    ))
                    .opacity(0.70)
                    .text_wrapping(TextWrapping::Wrap)
                    .into(),
            );
        } else {
            let weight = NumberBox::new()
                .automation_id("ExportGainWeightBox")
                .header(tr!(SaveAsDialogGainMapWeight))
                .automation_name(tr!(SaveAsDialogGainMapWeight))
                .minimum(0.)
                .maximum(100.)
                .small_change(5.)
                .value(f64::from(state.weight_percent))
                .spin_button_placement_mode(NumberBoxSpinButtonPlacementMode::Inline)
                .on_value_changed(ctx.callback(|v| Message::File(Update::Weight(v))));
            fields.push(Self::number_field(ctx, weight, None));
        }
    }

    // Reactor exposes SmallChange but not NumberBox.LargeChange.
    fn number_field(ctx: &ViewContext<Self>, field: NumberBox, peak: Option<Target>) -> View {
        let sender = ctx.sender();
        Border::new()
            .on_preview_key_down(RoutedCallback::new(move |key: KeyEventInfo| {
                let direction = match (key.key, key.modifiers) {
                    (VirtualKey::PAGE_UP, InputModifiers::NONE) => 1,
                    (VirtualKey::PAGE_DOWN, InputModifiers::NONE) => -1,
                    _ => return false,
                };
                _ = sender.send(Message::File(Update::Page(peak, direction)));
                true
            }))
            .content(field)
            .into()
    }

    pub(super) fn crop_output(&self, ctx: &ViewContext<Self>) -> View {
        self.output_selector(ctx, Target::Crop)
    }

    fn output_selector(&self, ctx: &ViewContext<Self>, target: Target) -> View {
        let crop = target == Target::Crop;
        let state = if crop {
            self.file_actions.crop
        } else {
            self.file_actions.save
        };
        let modes = self.modes(target);
        let index = modes
            .iter()
            .position(|&m| m == state.mode)
            .unwrap_or_default();
        let label = if crop {
            tr!(CropExportMode)
        } else {
            tr!(SaveAsDialogExportMode)
        };
        let mut selector = ComboBox::new()
            .automation_id(if crop {
                "CropExportModeSelector"
            } else {
                "ExportModeSelector"
            })
            .automation_name(label)
            .header(label)
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .items_source(modes.iter().map(|m| m.label(target)))
            .selected_index(index)
            .on_selection_changed(ctx.callback(move |i: Option<usize>| {
                Message::File(Update::ExportMode(
                    target,
                    i.and_then(|i| modes.get(i).copied()),
                ))
            }));
        if !crop {
            // Reserve four DIPs on either side for the keyboard focus ring.
            selector = selector.min_width(312.);
        }
        let combo = |field: ComboBox| -> View {
            if crop {
                self.shortcut_scope(FocusKind::Adjust, field).into()
            } else {
                field.into()
            }
        };
        let mut fields = vec![combo(selector)];
        match state.mode {
            ExportMode::Single => {
                let title = if crop {
                    tr!(CropHdrCurve)
                } else {
                    tr!(SaveAsDialogSingleLayerCurve)
                };
                fields.push(combo(
                    ComboBox::new()
                        .automation_id(if crop {
                            "CropHdrTransferSelector"
                        } else {
                            "ExportTransferSelector"
                        })
                        .automation_name(title)
                        .header(title)
                        .horizontal_alignment(HorizontalAlignment::Stretch)
                        .items_source(["PQ HDR10", "HLG"])
                        .selected_index(usize::from(state.hlg))
                        .on_selection_changed(
                            ctx.callback(move |i| Message::File(Update::Transfer(target, i))),
                        ),
                ));
                if state.hlg {
                    let title = tr!(SaveAsDialogHlgPeak);
                    let field = NumberBox::new()
                        .automation_id(if crop {
                            "CropHlgPeakBox"
                        } else {
                            "ExportHlgPeakBox"
                        })
                        .automation_name(title)
                        .header(title)
                        .minimum(400.)
                        .maximum(1000.)
                        .small_change(100.)
                        .value(f64::from(state.peak))
                        .spin_button_placement_mode(NumberBoxSpinButtonPlacementMode::Inline)
                        .on_value_changed(
                            ctx.callback(move |v| Message::File(Update::HlgPeak(target, v))),
                        );
                    let peak = Self::number_field(ctx, field, Some(target));
                    fields.push(if crop {
                        self.shortcut_scope(FocusKind::Text, peak).into()
                    } else {
                        peak
                    });
                }
                if !crop {
                    self.strength_fields(ctx, &mut fields);
                }
            }
            ExportMode::Gain => {
                let title = if crop {
                    tr!(CropUltraHdrGainMapMode)
                } else {
                    tr!(SaveAsDialogUltraHdrGainMap)
                };
                fields.push(combo(
                    ComboBox::new()
                        .automation_id(if crop {
                            "CropUltraHdrGainMapModeSelector"
                        } else {
                            "ExportGainMapMode"
                        })
                        .automation_name(if !crop {
                            title
                        } else if state.rgb {
                            tr!(GainRgb)
                        } else {
                            tr!(GainMono)
                        })
                        .header(title)
                        .horizontal_alignment(HorizontalAlignment::Stretch)
                        .items_source([
                            if crop {
                                tr!(CropUltraHdrMonochrome)
                            } else {
                                tr!(SaveAsGainMapMonochrome)
                            },
                            tr!(SaveAsGainMapRgb),
                        ])
                        .selected_index(usize::from(state.rgb))
                        .on_selection_changed(
                            ctx.callback(move |i| Message::File(Update::GainMode(target, i))),
                        ),
                ));
                let gamut = if crop {
                    tr!(CropUltraHdrBaseGamut)
                } else {
                    tr!(SaveAsDialogUltraHdrSdrGamut)
                };
                fields.push(
                    ComboBox::new()
                        .automation_id(if crop {
                            "CropUltraHdrBaseGamutSelector"
                        } else {
                            "ExportBaseGamutSelector"
                        })
                        .automation_name(gamut)
                        .header(gamut)
                        .horizontal_alignment(HorizontalAlignment::Stretch)
                        .is_enabled(false)
                        .items_source([if crop {
                            tr!(CropUltraHdrBaseGamutP3)
                        } else {
                            tr!(SaveAsGamutDisplayP3AutoToneMapping)
                        }])
                        .selected_index(0)
                        .into(),
                );
            }
            ExportMode::Preserve if crop => {
                fields.push(inspector::caption(tr!(PreserveNote)).into())
            }
            _ => {}
        }
        StackPanel::new()
            .margin(if crop { 0. } else { 4. })
            .spacing(if crop { 6. } else { 12. })
            .children(fields)
            .into()
    }
    pub(super) fn file_dialog(&self, ctx: &ViewContext<Self>) -> ContentDialog {
        let dialog = ContentDialog::new()
            .is_open(self.file_actions.dialog.is_some() && self.file_actions.closing.is_none())
            .default_button(ContentDialogButton::Close)
            .close_button_text(tr!(CropCancel))
            .on_closed(ctx.callback(|result| Message::File(Update::Closed(result))));
        let Some((key, command)) = &self.file_actions.dialog else {
            return dialog;
        };
        let name = key.path.file_name().unwrap_or_default().to_string_lossy();
        if *command == Command::ApplyCrop {
            dialog
                .title(tr!(DialogCannotSaveCropTitle))
                .close_button_text(tr!(DialogOk))
                .content(
                    TextBlock::new()
                        .text(
                            self.file_actions
                                .crop_error
                                .as_deref()
                                .unwrap_or(tr!(ErrorCropBoundsInvalid)),
                        )
                        .text_wrapping(TextWrapping::Wrap),
                )
        } else if *command == Command::Delete {
            dialog
                .title(tr!(DeleteDialogTitleFormat, name))
                .primary_button_text(tr!(DeleteDialogConfirm))
                .close_button_text(tr!(DeleteDialogCancel))
                .content(
                    TextBlock::new()
                        .text(format!(
                            "{}\n\n{}",
                            tr!(DeleteDialogContent_Text),
                            key.path.display()
                        ))
                        .text_wrapping(TextWrapping::Wrap),
                )
        } else {
            dialog
                .title(if self.hdr {
                    tr!(SaveAsDialogTitle)
                } else {
                    tr!(ExportImage)
                })
                .primary_button_text(tr!(SaveAsDialogContinue))
                .default_button(ContentDialogButton::Primary)
                .content(
                    // Leave the dialog title and actions fixed. The native
                    // ContentScrollViewer measures a tall StackPanel unbounded.
                    ScrollViewer::new()
                        .automation_id("ExportOptionsScroll")
                        .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
                        .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
                        .max_height((self.chrome.height - 240.).clamp(72., 520.))
                        .content(self.output_selector(ctx, Target::Whole)),
                )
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
            Command::ApplyCrop => {
                if self.zoom_motion.is_some() {
                    self.finish_zoom();
                    self.draw()?;
                }
                if let Some(crop) = &self.crop {
                    if let Some(rect) = crop.pixels() {
                        self.choose_output(ctx, key, self.file_actions.crop.format(), Some(rect));
                    } else {
                        self.file_actions.crop_error = None;
                        self.file_actions.dialog = Some((key, command));
                        self.file_actions.modal_guard.set(true);
                    }
                }
            }
            Command::Save if !self.hdr => {
                self.stop_live()?;
                self.choose_output(ctx, key, None, None);
            }
            Command::Save | Command::Export | Command::Delete => {
                self.stop_live()?;
                if command != Command::Delete {
                    self.file_actions.begin_save(self.hdr);
                } else {
                    _ = ctx.run_window(|_| Message::StyleDeleteDialog);
                }
                self.file_actions.crop_error = None;
                self.file_actions.dialog = Some((key, command));
                self.file_actions.modal_guard.set(true);
            }
            Command::Info => {
                // Keep the saved toggle behavior while an exclusive view
                // occupies the sidebar. Otherwise File Info is idempotent.
                if self.crop.is_some() || self.chrome.fullscreen() {
                    self.controls.prefs.inspector = !self.controls.prefs.inspector;
                } else {
                    self.controls.prefs.inspector = true;
                    if !self.chrome.wide() {
                        self.chrome.narrow_inspector_requested = true;
                    }
                    self.tab = 0;
                    self.detail_expanded.insert("FileExpander", true);
                    _ = ctx.run_window(|_| Message::ScrollInspectorTop);
                }
                self.save_preferences(ctx, self.controls.prefs)?;
            }
            Command::Path => {
                let write = self.file_actions.begin_copy();
                let copy = file::path_package(&key.path)
                    .map_err(|e| tr!(StatusCopyPathFailedFormat, key.path.display(), e))?;
                self.file_actions
                    .publish(ctx, write, copy, Some(key.path))?;
            }
            Command::Reveal => {
                let done = ctx.completion();
                std::thread::Builder::new()
                    .name("reveal".into())
                    .spawn(move || {
                        let result = file::reveal(&key.path).map_err(|e| e.to_string());
                        _ = done.complete(Message::File(Update::Revealed(result)));
                    })
                    .map_err(|e| format!("{} · {e}", tr!(ContextMenuShowInExplorer)))?;
            }
            Command::Copy => {
                let write = self.file_actions.begin_copy();
                self.copy_image(ctx, key, write)?;
            }
        }
        Ok(())
    }

    fn readback(
        &mut self,
        area: Option<[u32; 4]>,
        format: ExportFormat,
        gain: Option<Reconstruction>,
    ) -> Result<Option<Output>, String> {
        let pending = self.file_actions.readback.take();
        let renderer = self
            .renderer
            .as_ref()
            .ok_or(tr!(ExceptionImageDisplayAreaNotReady))?;
        let mut request = if let Some(request) = pending {
            request
        } else {
            Box::new(
                renderer
                    .submit_output(area, format, gain)
                    .map_err(|e| e.to_string())?,
            )
        };
        if request.poll(renderer).map_err(|e| e.to_string())? {
            Ok(Some(request.finish()))
        } else {
            self.file_actions.readback = Some(request);
            Ok(None)
        }
    }

    fn copy_image(
        &mut self,
        ctx: &ComponentContext<Self>,
        key: Key,
        write: file::ClipboardWrite,
    ) -> Result<(), String> {
        self.file_actions.copy_retry = None;
        self.file_actions.busy = false;
        if self.current.as_ref() != Some(&key) {
            self.file_actions.readback = None;
            return Ok(());
        }
        // Ordinary SDR photos convert to an oriented sRGB PNG on the
        // worker. HDR and native codecs use the full GPU source.
        let bitmap = if self.file_actions.readback.is_none() && !self.hdr && self.kind.common_wic()
        {
            None
        } else {
            match self.readback(None, ExportFormat::Png, None)? {
                Some(Output::Rendered(image)) => Some(image),
                Some(Output::Crop(_)) => unreachable!(),
                None => {
                    self.file_actions.busy = true;
                    self.file_actions.copy_retry = Some(ctx.set_timeout(
                        READBACK_INTERVAL,
                        Message::File(Update::PollCopy(key, write)),
                    ));
                    return Ok(());
                }
            }
        };
        self.file_actions.busy = true;
        ctx.spawn_background(move |_| {
            Message::File(Update::Copied(
                write,
                file::image_package(&key, bitmap)
                    .map_err(|e| tr!(StatusCopyImageFailedFormat, key.path.display(), e)),
            ))
        });
        Ok(())
    }

    fn choose_output(
        &mut self,
        ctx: &ComponentContext<Self>,
        key: Key,
        format: Option<ExportFormat>,
        rect: Option<[u32; 4]>,
    ) {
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
            Update::ExportMode(target, Some(mode)) if self.modes(target).contains(&mode) => {
                self.file_actions.options(target).mode = mode;
            }
            Update::Transfer(target, Some(index @ 0..=1)) => {
                self.file_actions.options(target).hlg = index == 1;
            }
            Update::GainMode(target, Some(index @ 0..=1)) => {
                self.file_actions.options(target).rgb = index == 1;
            }
            Update::ExportMode(..) | Update::Transfer(..) | Update::GainMode(..) => {}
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
            Update::HlgPeak(target, value) => {
                self.file_actions.options(target).peak = value
                    .filter(|v| v.is_finite())
                    .unwrap_or(1000.)
                    .round()
                    .clamp(400., 1000.)
                    as u16;
            }
            Update::Page(Some(target), direction) => {
                let peak = &mut self.file_actions.options(target).peak;
                *peak = (i32::from(*peak) + direction * 500).clamp(400, 1000) as u16;
            }
            Update::Page(None, direction) => {
                let value = &mut self.file_actions.weight_percent;
                *value = (*value + direction as f32 * 25.).clamp(0., 100.);
            }
            Update::ClearNotice => {
                self.file_actions.notice = None;
                self.file_actions.timer = None;
            }
            Update::FinishClose => {
                self.file_actions.dialog = None;
                self.file_actions.crop_error = None;
                self.file_actions.modal_guard.set(false);
                _ = ctx.close_window();
            }
            Update::Closed(_) if self.file_actions.closing.is_some() => {}
            Update::Closed(result) => {
                self.file_actions.modal_guard.set(false);
                self.file_actions.crop_error = None;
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
                    (Command::Save | Command::Export, ContentDialogResult::Primary) => {
                        self.choose_output(ctx, key, self.file_actions.save.format(), None);
                    }
                    _ => {}
                }
            }
            Update::Picked(key, rect, result) => {
                self.file_actions.busy = false;
                let Some(dest) = result? else {
                    return Ok(());
                };
                self.start_export(ctx, key, rect, dest);
            }
            Update::Prepare(key, rect, dest) => self.prepare_export(ctx, key, rect, dest)?,
            Update::PollCopy(key, write) => self.copy_image(ctx, key, write)?,
            Update::Revealed(result) => {
                result.map_err(|e| format!("{} · {e}", tr!(ContextMenuShowInExplorer)))?;
            }
            Update::CancelExport => {
                if let Some(progress) = self.file_actions.progress.as_mut() {
                    progress.cancel(false);
                }
            }
            Update::Saved(key, cropped, summary, result) => {
                self.finish_export(ctx, key, cropped, summary, result)?
            }
            Update::Copied(write, result) => {
                self.file_actions.busy = false;
                self.file_actions.publish(ctx, write, result?, None)?;
            }
            Update::RetryCopy(write, copy, path) => {
                self.file_actions.publish(ctx, write, copy, path)?;
            }
            Update::Deleted(key, result) => {
                self.file_actions.busy = false;
                result.map_err(|e| tr!(StatusDeleteFailedFormat, key.path.display(), e))?;
                self.after_delete(ctx, key)?;
            }
        }
        Ok(())
    }

    fn clear_deleted_image_state(&mut self) {
        self.comparison = None;
        self.locked_anchor = None;
        self.cancel_worker();
        if let Some(job) = self.neighbours.take() {
            job.cancel();
        }
        if let Some(job) = self.exif_job.take() {
            job.cancel();
        }
        self.queue.clear();
        self.live.reset();
        self.zoom_motion = None;
        self.current = None;
        self.exif = None;
        self.hdr = false;
        self.has_gain = false;
        self.last_export_status = None;
        self.status.clear();
        self.format.clear();
        self.decoder.clear();
        self.strip.select(files::Album::default(), None, false);
        self.cache = Cache::default();
        if let Some(renderer) = self.renderer.as_mut() {
            renderer.clear();
        }
        self.tools.clear();
        self.tools.heatmap = false;
        self.tools.split = None;
    }

    fn after_delete(&mut self, ctx: &ComponentContext<Self>, key: Key) -> Result<(), String> {
        if self.current.as_ref() != Some(&key) || self.loading {
            return Ok(());
        }
        let deleted_name = key
            .path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        self.restore.cancel();
        let paths = self
            .active_explicit
            .as_ref()
            .unwrap_or(&self.strip.album.paths);
        let (remaining, next) = remaining(paths, &key.path);
        self.library.remove(&key.path);
        if self.active_explicit.is_some() {
            self.explicit = (!remaining.is_empty()).then(|| Arc::from(remaining));
            self.active_explicit = self.explicit.clone();
        }
        self.clear_deleted_image_state();
        self.navigation.update(ctx, [false; 2]);
        self.draw()?;
        self.file_actions
            .notify(ctx, &tr!(StatusMovedToRecycleBinFormat, deleted_name));
        if let Some(path) = next {
            self.reload = true;
            self.start(ctx, path, 0);
        } else if self.chrome.fullscreen() {
            self.request_fullscreen(ctx, false)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn crop_and_whole_image_modes_follow_source_capabilities() {
        use ExportMode::*;
        assert_eq!(ExportMode::choices(Target::Crop, false, false), [Sdr]);
        assert_eq!(
            ExportMode::choices(Target::Crop, true, false),
            [Sdr, Gain, Single]
        );
        assert_eq!(
            ExportMode::choices(Target::Crop, true, true),
            [Sdr, Preserve, Gain, Single]
        );
        assert_eq!(
            ExportMode::choices(Target::Whole, false, false),
            [Original, Sdr]
        );
        assert_eq!(
            ExportMode::choices(Target::Whole, true, false),
            [Single, Gain, Sdr, Original]
        );
        assert_eq!(
            ExportMode::choices(Target::Whole, true, true),
            [Single, Gain, Preserve, Sdr, Original]
        );
    }

    #[test]
    fn save_resets_only_whole_image_options_and_keeps_curve_across_modes() {
        let mut state = FileActions::default();
        assert_eq!(state.crop.format(), Some(ExportFormat::Png));
        state.crop = ExportOptions {
            mode: ExportMode::Single,
            hlg: true,
            peak: 600,
            rgb: true,
        };
        state.begin_save(true);
        assert_eq!(state.save.format(), Some(ExportFormat::Pq(Codec::Png)));
        state.save.hlg = true;
        state.save.peak = 725;
        state.manual_weight = true;
        state.weight_percent = 37.5;
        state.save.mode = ExportMode::Gain;
        assert_eq!(
            state.save.format(),
            Some(ExportFormat::Gain(GainCodec::Jpeg, false))
        );
        state.save.rgb = true;
        state.save.mode = ExportMode::Single;
        assert_eq!(
            state.save.format(),
            Some(ExportFormat::Hlg(Codec::Png, 725))
        );
        assert_eq!(state.weight(), Some(37.5));
        state.begin_save(true);
        assert_eq!(state.weight(), None);
        assert_eq!(state.weight_percent, 100.);
        assert_eq!(state.save.peak, 1000);
        assert!(!state.save.hlg && !state.save.rgb);
        assert_eq!(
            state.crop.format(),
            Some(ExportFormat::Hlg(Codec::Png, 600))
        );
        state.begin_save(false);
        assert_eq!(state.save.format(), None);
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

    #[test]
    fn deleting_matches_windows_case_alias_paths() {
        let paths: Vec<_> = ["X0001.png", "X0002.png", "École.png"]
            .into_iter()
            .map(PathBuf::from)
            .collect();
        let (left, next) = remaining(&paths, std::path::Path::new("x0001.png"));
        assert_eq!(
            left,
            vec![PathBuf::from("X0002.png"), PathBuf::from("École.png")]
        );
        assert_eq!(next, Some(PathBuf::from("X0002.png")));
        let (left, next) = remaining(&paths, std::path::Path::new("école.png"));
        assert_eq!(
            left,
            vec![PathBuf::from("X0001.png"), PathBuf::from("X0002.png")]
        );
        assert_eq!(next, Some(PathBuf::from("X0002.png")));
    }

    #[test]
    fn deleting_last_image_clears_exif_hdr_flags_and_export_status() {
        let mut viewer = Viewer {
            hdr: true,
            has_gain: true,
            exif: Some("Camera: Test".into()),
            last_export_status: Some("Saved as PNG: out.png".into()),
            status: "JPEG Gain Map · 100 × 100 · 1.0 KB".into(),
            ..Viewer::default()
        };
        viewer.clear_deleted_image_state();
        assert!(viewer.current.is_none());
        assert!(viewer.exif.is_none());
        assert!(viewer.exif_job.is_none());
        assert!(!viewer.hdr);
        assert!(!viewer.has_gain);
        assert!(viewer.last_export_status.is_none());
        assert!(viewer.status.is_empty());
    }
}
