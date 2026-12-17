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

impl Viewer {
    pub(super) fn context_menu(&self, ctx: &ViewContext<Self>) -> Menu {
        Menu::new(
            [
                MenuItem::item("save", "另存为…    Ctrl+S"),
                MenuItem::item("copy", "复制图像    Ctrl+C"),
                MenuItem::item("path", "复制路径    Ctrl+Shift+C"),
                MenuItem::item("show", "在文件资源管理器中显示    Ctrl+E"),
                MenuItem::separator("separator"),
                MenuItem::item("info", "文件信息    I"),
                MenuItem::item("delete", "删除    Delete"),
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
                .and_then(|key| key.path.extension())
                .is_some_and(|ext| {
                    ["jpeg", "jpg", "jpe"]
                        .iter()
                        .any(|e| ext.eq_ignore_ascii_case(e))
                })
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
                .content("自动计算 Gain-map 重建强度")
                .is_checked(auto)
                .on_is_checked_changed(ctx.callback(|v: Option<bool>| {
                    Message::File(Update::AutoWeight(v.unwrap_or(false)))
                }));
        let detail: View = if auto {
            inspector::caption(format!(
                "自动参考 {:.0}%（匹配当前预览）",
                value.weight * 100.
            ))
            .into()
        } else {
            Grid::new()
                .columns([GridLength::STAR, GridLength::Auto])
                .children((
                    inspector::caption("Gain-map 重建强度 (%)")
                        .vertical_alignment(VerticalAlignment::Center),
                    NumberBox::new()
                        .grid_column(1)
                        .automation_id("ExportGainWeightBox")
                        .automation_name("Gain-map 重建强度 (%)")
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

    pub(super) fn output_selector(&self, ctx: &ViewContext<Self>) -> View {
        let t = self.file_actions.format;
        let selector = ComboBox::new()
            .automation_id("ExportFormatSelector")
            .automation_name(format!("输出格式 · {}", t.label()))
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .items_source(self.formats().iter().copied().map(ExportFormat::label))
            .selected_index(t.index())
            .on_selection_changed(ctx.callback(|i| Message::File(Update::ExportFormat(i))));
        if t == ExportFormat::Preserve && self.crop.is_some() {
            return StackPanel::new()
                .spacing(6.)
                .children((
                    selector,
                    inspector::caption(
                        "基础图与增益图分别裁剪，重新压缩 JPEG，保留原映射参数和色彩配置。",
                    ),
                ))
                .into();
        }
        if let ExportFormat::Gain(_, rgb) = t {
            let mode = ComboBox::new()
                .automation_id("ExportGainMapMode")
                .automation_name(if rgb {
                    "增益图模式 · RGB"
                } else {
                    "增益图模式 · 单色"
                })
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .items_source(["单色 Gain-map", "RGB Gain-map"])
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
            .automation_name("HLG 峰值（尼特）")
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
                inspector::caption("HLG 峰值（尼特）")
                    .vertical_alignment(VerticalAlignment::Center),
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
            .close_button_text("取消")
            .on_closed(ctx.callback(|result| Message::File(Update::Closed(result))));
        let Some((key, command)) = &self.file_actions.dialog else {
            return dialog;
        };
        let name = key.path.file_name().unwrap_or_default().to_string_lossy();
        if *command == Command::Delete {
            dialog
                .title(format!("删除“{name}”？"))
                .primary_button_text("删除")
                .content(
                    TextBlock::new()
                        .text(format!(
                            "将删除以下原文件。能否从回收站恢复取决于所在位置。\n\n{}",
                            key.path.display()
                        ))
                        .text_wrapping(TextWrapping::Wrap),
                )
        } else {
            let button = match self.file_actions.format {
                ExportFormat::Tiff | ExportFormat::FloatTiff => "导出 TIFF",
                ExportFormat::Exr => "导出 EXR",
                ExportFormat::Jxr => "导出 JXR",
                ExportFormat::Pq(Codec::Jxl) | ExportFormat::Hlg(Codec::Jxl, _) => "导出 JXL",
                ExportFormat::Pq(Codec::Avif) | ExportFormat::Hlg(Codec::Avif, _) => "导出 AVIF",
                ExportFormat::Pq(Codec::Heic) | ExportFormat::Hlg(Codec::Heic, _) => "导出 HEIC",
                ExportFormat::Gain(GainCodec::Avif, _) => "导出 AVIF",
                ExportFormat::Gain(GainCodec::Heic, _) => "导出 HEIC",
                ExportFormat::Preserve => "保真另存为",
                ExportFormat::Jpeg | ExportFormat::Gain(GainCodec::Jpeg, _) => "导出 JPEG",
                _ => "导出 PNG",
            };
            let note = match self.file_actions.format {
                ExportFormat::Preserve => "完整复制原 JPEG 和增益图，不重新编码。",
                ExportFormat::Gain(..) => {
                    "Display P3（自动色调映射）。将根据当前 HDR 图像重新生成增益图。"
                }
                ExportFormat::Png => "8 位 sRGB，保留透明度。",
                ExportFormat::Tiff => "16 位 sRGB，保留透明度。",
                ExportFormat::Jpeg => "8 位 sRGB，透明区域合成到黑底。",
                ExportFormat::Jxr | ExportFormat::Exr => {
                    "16 位半精度浮点，线性 scRGB，透明区域合成到黑底。"
                }
                ExportFormat::FloatTiff => "32 位浮点，线性 scRGB，透明区域合成到黑底。",
                ExportFormat::Pq(Codec::Avif | Codec::Heic) => "10 位 BT.2020 PQ，不保留透明度。",
                ExportFormat::Hlg(Codec::Avif | Codec::Heic, _) => {
                    "10 位 BT.2020 HLG，不保留透明度。峰值可设为 400 至 1000 尼特。"
                }
                ExportFormat::Pq(_) => "16 位 BT.2020 PQ，不保留透明度。",
                ExportFormat::Hlg(..) => {
                    "16 位 BT.2020 HLG，不保留透明度。峰值可设为 400 至 1000 尼特。"
                }
            };
            let preserve = self.file_actions.format == ExportFormat::Preserve;
            let message = if preserve {
                name.to_string()
            } else {
                format!(
                    "{name}\n\n原文件副本保留图像和元数据。转换格式使用原图尺寸，不保留原始元数据。"
                )
            };
            let description = TextBlock::new()
                .text(message)
                .text_wrapping(TextWrapping::Wrap);
            let mut fields: Vec<View> = vec![description.into(), self.output_selector(ctx)];
            fields.extend(self.strength_selector(ctx));
            fields.push(inspector::caption(note).into());
            dialog
                .title("导出图片")
                .primary_button_text(if preserve { "" } else { "原文件副本" })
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
                file::copy_path(&key.path).map_err(|e| format!("复制路径失败。{e}"))?;
                self.file_actions.notify(ctx, "已复制文件路径");
            }
            Command::Reveal => {
                file::reveal(&key.path).map_err(|e| format!("无法在资源管理器中显示。{e}"))?
            }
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
                            .map_err(|e| format!("复制图像失败。{e}")),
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
        let format = convert
            .then_some(self.file_actions.format)
            .filter(|t| *t != ExportFormat::Preserve || rect.is_some());
        self.file_actions.busy = ctx.run_window(move |window| {
            let result = file::choose_destination(window.as_raw() as isize, &key.path, format)
                .map_err(|e| format!("无法选择保存位置。{e}"));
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
                    self.file_actions.format = t;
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
                    return Err("当前图片已更改，已取消导出".into());
                }
                let image = if let (Some(ExportFormat::Preserve), Some(area)) = (dest.format, rect)
                {
                    let crop = self
                        .renderer
                        .as_ref()
                        .unwrap()
                        .jpeg_crop(area)
                        .map_err(|e| e.to_string())?;
                    file::SaveData::Crop(crop)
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
                result.map_err(|e| format!("导出失败。{e}"))?;
                if cropped.is_some() && self.current == cropped && self.crop.is_some() {
                    self.toggle_crop(ctx)?;
                }
                self.file_actions.notify(ctx, "已保存图片");
            }
            Update::Copied(result) => {
                self.file_actions.busy = false;
                let copy = result?;
                file::publish(&copy.package).map_err(|e| format!("无法写入剪贴板。{e}"))?;
                self.file_actions.stream = copy.stream;
                self.file_actions.notify(ctx, "已复制图像");
            }
            Update::Deleted(key, result) => {
                self.file_actions.busy = false;
                result.map_err(|e| format!("删除失败。{e}"))?;
                self.after_delete(ctx, key)?;
            }
        }
        Ok(())
    }

    fn after_delete(&mut self, ctx: &ComponentContext<Self>, key: Key) -> Result<(), String> {
        if self.current.as_ref() != Some(&key) || self.loading {
            return Ok(());
        }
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
