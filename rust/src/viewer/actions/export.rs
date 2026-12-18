//! The overlay stays up until the encoder releases the temporary file.
use super::*;

pub(super) struct Progress {
    cancel: Arc<AtomicBool>,
    close: bool,
    detail: String,
    // Defer the immediate-context readback to let WinUI mount the overlay.
    prepare: Option<ComponentTimer>,
}

impl Progress {
    pub(super) fn cancel(&mut self, close: bool) {
        self.close |= close;
        self.cancel.store(true, Ordering::Relaxed);
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

fn detail(format: Option<ExportFormat>, crop: bool) -> String {
    match format {
        None => tr!(ExportOverlayPreparing_Text).into(),
        Some(ExportFormat::Preserve) if crop => tr!(StatusCroppingBaseAndGainMap).into(),
        Some(ExportFormat::Preserve) => tr!(StatusCopyingOriginalGainMapBitstream).into(),
        Some(ExportFormat::Gain(_, rgb)) => {
            tr!(
                StatusEncodingGainMapFormat,
                if rgb { tr!(GainRgb) } else { tr!(GainMono) }
            )
        }
        Some(f) if !f.hdr() => tr!(StatusEncodingCropFormat, f.extension().to_ascii_uppercase()),
        _ if crop => tr!(StatusPreparingHdrPixels).into(),
        _ => tr!(StatusPreparingFullHdrPixels).into(),
    }
}

impl Viewer {
    pub(super) fn start_export(
        &mut self,
        ctx: &ComponentContext<Self>,
        key: Key,
        rect: Option<[u32; 4]>,
        dest: file::Destination,
    ) {
        let actions = &mut self.file_actions;
        actions.modal_guard.set(true);
        actions.busy = true;
        actions.progress = Some(Progress {
            close: false,
            cancel: Arc::default(),
            detail: detail(dest.format, rect.is_some()),
            prepare: Some(ctx.set_timeout(
                Duration::from_millis(1),
                Message::File(Update::Prepare(key, rect, dest)),
            )),
        });
    }

    fn export_pixels(
        &self,
        key: &Key,
        rect: Option<[u32; 4]>,
        format: Option<ExportFormat>,
    ) -> Result<file::SaveData, String> {
        if self.current.as_ref() != Some(key)
            || self.loading
            || (rect.is_some() && self.crop.as_ref().and_then(|crop| crop.pixels()) != rect)
        {
            return Err(tr!(FileChanged).into());
        }
        let Some(format) = format else {
            return Ok(file::SaveData::Original);
        };
        let r = self
            .renderer
            .as_ref()
            .ok_or_else(|| tr!(FileChanged).to_string())?;
        if format == ExportFormat::Preserve {
            return match rect {
                None => Ok(file::SaveData::OriginalGainJpeg),
                Some(area) => r
                    .jpeg_crop(area)
                    .map(file::SaveData::Crop)
                    .map_err(|e| e.to_string()),
            };
        }
        if let Some(rect) = rect
            && matches!(
                format,
                ExportFormat::Png | ExportFormat::Jpeg | ExportFormat::Tiff
            )
            && common_wic_image(&key.path)
        {
            return Ok(file::SaveData::SdrCrop {
                format,
                rect,
                source: r.image_size().ok_or_else(|| tr!(FileChanged).to_string())?,
            });
        }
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
        r.output_with_gain(rect, format, strength)
            .map(file::SaveData::Rendered)
            .map_err(|e| e.to_string())
    }

    pub(super) fn prepare_export(
        &mut self,
        ctx: &ComponentContext<Self>,
        key: Key,
        rect: Option<[u32; 4]>,
        dest: file::Destination,
    ) -> Result<(), String> {
        let Some(progress) = &mut self.file_actions.progress else {
            return Ok(());
        };
        progress.prepare = None;
        if progress.cancelled() {
            return self.finish_export(ctx, None, Err(tr!(StatusSaveAsCancelled).into()));
        }
        let cancel = progress.cancel.clone();
        let image = match self.export_pixels(&key, rect, dest.format) {
            Ok(image) => image,
            Err(e) => return self.finish_export(ctx, None, Err(e)),
        };
        ctx.spawn_background(move |_| {
            let result =
                file::save_cancellable(&key, dest, image, &|| cancel.load(Ordering::Relaxed));
            Message::File(Update::Saved(rect.map(|_| key), result))
        });
        Ok(())
    }

    pub(super) fn finish_export(
        &mut self,
        ctx: &ComponentContext<Self>,
        cropped: Option<Key>,
        result: Result<(), String>,
    ) -> Result<(), String> {
        let actions = &mut self.file_actions;
        let Some(progress) = actions.progress.take() else {
            return Ok(());
        };
        actions.busy = false;
        actions.modal_guard.set(false);
        if progress.close {
            _ = ctx.close_window();
            return Ok(());
        }
        _ = self.canvas.request_focus();
        // The atomic replace can win a race with a late cancel click.
        if let Err(e) = result {
            if progress.cancelled() {
                actions.notify(ctx, tr!(StatusSaveAsCancelled));
                return Ok(());
            }
            return Err(format!("{} · {e}", tr!(ExportError)));
        }
        if cropped.is_some() && self.current == cropped && self.crop.is_some() {
            self.toggle_crop(ctx)?;
        }
        self.file_actions.notify(ctx, tr!(Saved));
        Ok(())
    }

    pub(in crate::viewer) fn export_overlay(&self, ctx: &ViewContext<Self>) -> Option<View> {
        let progress = self.file_actions.progress.as_ref()?;
        let cancelling = progress.cancelled();
        let label = if cancelling {
            tr!(StatusExportCancelling)
        } else {
            &progress.detail
        };
        let caption = StackPanel::new().grid_column(1).spacing(2.).children((
            TextBlock::new()
                .automation_id("ExportProgressTitleText")
                .font_weight(FontWeight::SEMI_BOLD)
                .text(tr!(ExportOverlayTitle_Text)),
            TextBlock::new()
                .automation_id("ExportProgressDetailText")
                .foreground(self.ink(165))
                .text_wrapping(TextWrapping::Wrap)
                .text(label),
        ));
        let controls = StackPanel::new().spacing(12.).children((
            Grid::new()
                .columns([GridLength::Auto, GridLength::STAR])
                .column_spacing(12.)
                .children((
                    ProgressRing::new()
                        .width(32.)
                        .height(32.)
                        .is_active(true)
                        .is_indeterminate(true),
                    caption,
                )),
            ProgressBar::new()
                .automation_id("ExportProgressBar")
                .is_indeterminate(true),
            Button::new()
                .horizontal_alignment(HorizontalAlignment::Right)
                .automation_id("CancelExportButton")
                .content(tr!(ExportOverlayCancel_Content))
                .is_enabled(!cancelling)
                .on_click(ctx.callback(|()| Message::File(Update::CancelExport))),
        ));
        let card = Border::new()
            .width((self.chrome.width - 32.).clamp(280., 420.))
            .horizontal_alignment(HorizontalAlignment::Center)
            .vertical_alignment(VerticalAlignment::Center)
            .padding(16.)
            .corner_radius(8.)
            .background(self.panel_color())
            .border_brush(self.ink(30))
            .border_thickness(1.)
            .content(controls);
        Some(
            Border::new()
                .grid_column_span(2)
                .grid_row_span(3)
                .automation_id("ExportProgressOverlay")
                .background(Color::argb(77, 0, 0, 0))
                .content(card)
                .into(),
        )
    }
}
