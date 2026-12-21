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

fn export_summary(
    dest: &file::Destination,
    dimensions: Option<(u32, u32)>,
    cropped: bool,
    source_hdr: bool,
) -> String {
    let path = dest.path.display();
    match dest.format {
        None => tr!(StatusSavedAsFormat, tr!(OriginalCopy), path, tr!(Original)),
        Some(ExportFormat::Preserve) if cropped => {
            tr!(
                StatusExportedGainMapCropFormat,
                path,
                "JPEG gain-map preserve"
            )
        }
        Some(ExportFormat::Preserve) => {
            tr!(
                StatusSavedAsFormat,
                tr!(SaveAsModeGainMapPreserve),
                path,
                "preserved original JPEG gain-map bitstream"
            )
        }
        Some(ExportFormat::Gain(codec, rgb)) => {
            let channels = if rgb { tr!(GainRgb) } else { tr!(GainMono) };
            let detail = match dimensions {
                Some((w, h)) => format!("{codec:?} · {channels} · {w}x{h}"),
                None => format!("{codec:?} · {channels}"),
            };
            if cropped {
                tr!(StatusExportedUltraHdrFormat, path, detail)
            } else {
                tr!(
                    StatusSavedAsFormat,
                    tr!(SaveAsModeUltraHdrConvert),
                    path,
                    detail
                )
            }
        }
        Some(format) if !format.hdr() => {
            let ext = format.extension().to_ascii_uppercase();
            if cropped {
                let note = if source_hdr {
                    tr!(StatusCropSdrNotice)
                } else {
                    ""
                };
                format!("{}{note}", tr!(StatusExportedCropFormat, ext, path))
            } else {
                let detail = match dimensions {
                    Some((w, h)) => format!("{ext} SDR · {w}x{h}"),
                    None => format!("{ext} SDR"),
                };
                tr!(StatusSavedAsFormat, tr!(CropModeSdrPreview), path, detail)
            }
        }
        Some(format) => {
            let (backend, transfer) = match format {
                ExportFormat::FloatTiff => ("TIFF float", "scRGB"),
                ExportFormat::Jxr => ("WIC JPEG XR", "scRGB FP16"),
                ExportFormat::Exr => ("OpenEXR", "Linear RGBA16F"),
                ExportFormat::Pq(Codec::Png) => ("PNG 16-bit", "PQ"),
                ExportFormat::Pq(Codec::Jxl) => ("libjxl", "PQ"),
                ExportFormat::Pq(Codec::Avif) => ("libavif", "PQ"),
                ExportFormat::Pq(Codec::Heic) => ("libheif", "PQ"),
                ExportFormat::Hlg(Codec::Png, peak) => {
                    return format_hlg_summary(path, "PNG 16-bit", peak, dimensions, cropped);
                }
                ExportFormat::Hlg(Codec::Jxl, peak) => {
                    return format_hlg_summary(path, "libjxl", peak, dimensions, cropped);
                }
                ExportFormat::Hlg(Codec::Avif, peak) => {
                    return format_hlg_summary(path, "libavif", peak, dimensions, cropped);
                }
                ExportFormat::Hlg(Codec::Heic, peak) => {
                    return format_hlg_summary(path, "libheif", peak, dimensions, cropped);
                }
                _ => ("HDR", "HDR"),
            };
            let (w, h) = dimensions.unwrap_or_default();
            if cropped {
                tr!(
                    StatusExportedSingleLayerHdrFormat,
                    transfer,
                    path,
                    backend,
                    w,
                    h
                )
            } else {
                let mode = format!("{} {transfer}", tr!(SaveAsModeSingleLayerHdr));
                let detail = if w > 0 && h > 0 {
                    format!("{backend} · {w}x{h}")
                } else {
                    backend.into()
                };
                tr!(StatusSavedAsFormat, mode, path, detail)
            }
        }
    }
}

fn format_hlg_summary(
    path: std::path::Display<'_>,
    backend: &str,
    peak: u16,
    dimensions: Option<(u32, u32)>,
    cropped: bool,
) -> String {
    let transfer = format!("HLG ({peak} nits)");
    let (w, h) = dimensions.unwrap_or_default();
    if cropped {
        tr!(
            StatusExportedSingleLayerHdrFormat,
            transfer,
            path,
            backend,
            w,
            h
        )
    } else {
        let mode = format!("{} {transfer}", tr!(SaveAsModeSingleLayerHdr));
        let detail = if w > 0 && h > 0 {
            format!("{backend} · {w}x{h}")
        } else {
            backend.into()
        };
        tr!(StatusSavedAsFormat, mode, path, detail)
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
        &mut self,
        key: &Key,
        rect: Option<[u32; 4]>,
        format: Option<ExportFormat>,
    ) -> Result<Option<file::SaveData>, String> {
        if self.current.as_ref() != Some(key)
            || self.loading
            || (rect.is_some() && self.crop.as_ref().and_then(|crop| crop.pixels()) != rect)
        {
            return Err(tr!(FileChanged).into());
        }
        let Some(format) = format else {
            return Ok(Some(file::SaveData::Original));
        };
        let r = self
            .renderer
            .as_ref()
            .ok_or_else(|| tr!(FileChanged).to_string())?;
        if format == ExportFormat::Preserve && rect.is_none() {
            return Ok(Some(file::SaveData::OriginalGainJpeg));
        }
        if let Some(rect) = rect
            && matches!(
                format,
                ExportFormat::Png | ExportFormat::Jpeg | ExportFormat::Tiff
            )
            && self.kind.common_wic()
        {
            return Ok(Some(file::SaveData::SdrCrop {
                format,
                rect,
                source: r.image_size().ok_or_else(|| tr!(FileChanged).to_string())?,
            }));
        }
        let strength = if rect.is_none() && self.file_actions.readback.is_none() {
            r.save_reconstruction(
                format,
                self.controls,
                self.jpeg_gain(),
                self.file_actions.weight(),
            )
        } else {
            None
        };
        Ok(self.readback(rect, format, strength)?.map(|out| match out {
            Output::Rendered(image) => file::SaveData::Rendered(image),
            Output::Crop(crop) => file::SaveData::Crop(crop),
        }))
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
        let cropped = rect.is_some();
        let cancel = progress.cancel.clone();
        let image = if progress.cancelled() {
            Err(tr!(StatusSaveAsCancelled).into())
        } else {
            self.export_pixels(&key, rect, dest.format)
        };
        let image = match image {
            Ok(Some(image)) => image,
            Ok(None) => {
                if let Some(progress) = &mut self.file_actions.progress {
                    progress.prepare = Some(ctx.set_timeout(
                        READBACK_INTERVAL,
                        Message::File(Update::Prepare(key, rect, dest)),
                    ));
                }
                return Ok(());
            }
            Err(e) => return self.finish_export(ctx, key, cropped, String::new(), Err(e)),
        };
        let dimensions = rect
            .map(|[_, _, w, h]| (w, h))
            .or_else(|| self.renderer.as_ref().and_then(Renderer::image_size));
        let summary = export_summary(&dest, dimensions, cropped, self.hdr);
        ctx.spawn_background(move |_| {
            let result =
                file::save_cancellable(&key, dest, image, &|| cancel.load(Ordering::Relaxed));
            Message::File(Update::Saved(key, cropped, summary, result))
        });
        Ok(())
    }

    pub(super) fn finish_export(
        &mut self,
        ctx: &ComponentContext<Self>,
        key: Key,
        cropped: bool,
        summary: String,
        result: Result<(), String>,
    ) -> Result<(), String> {
        let actions = &mut self.file_actions;
        let Some(progress) = actions.progress.take() else {
            return Ok(());
        };
        actions.readback = None;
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
            let detail = format!("{} · {e}", tr!(ExportError));
            if self.current.as_ref() == Some(&key) {
                self.last_export_status = Some(detail.clone());
            }
            if cropped {
                self.file_actions.crop_error = Some(e);
                self.file_actions.dialog = Some((key, Command::ApplyCrop));
                self.file_actions.modal_guard.set(true);
                return Ok(());
            }
            return Err(detail);
        }
        if self.current.as_ref() == Some(&key) {
            self.last_export_status = Some(summary);
            if cropped && self.crop.is_some() {
                self.toggle_crop(ctx)?;
            }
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
