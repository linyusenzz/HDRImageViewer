//! A non-destructive crop in oriented source pixels. Keep the stored
//! rectangle independent of window size, DPI and the SDR output resolution.
use super::*;
use crate::viewer::inspector::caption;

#[derive(Clone, Copy)]
struct Drag {
    origin: (f64, f64),
    edges: (i8, i8),
    initial: [u32; 4],
}

pub(super) struct Crop {
    source: (u32, u32),
    pub rect: [u32; 4], // x, y, width, height
    drag: Option<Drag>,
    zoom: Zoom,
    pan: (f32, f32),
}

pub enum Update {
    Start((i8, i8), (f64, f64)),
    Move((f64, f64)),
    End,
    Reset,
    All,
}

// A resized window can make the source crop much smaller than the original
// drag handles. Reserve the middle third for the edge and move the corners
// outwards on very thin pictures, keeping the three hit regions disjoint.
fn grip_span(length: f64, direction: i8) -> (f64, f64) {
    let third = length / 3.;
    if direction == 0 {
        let size = third.min(22.);
        return ((length - size) * 0.5, size);
    }
    let size = (third - 2.).clamp(12., 24.);
    let start = (third - size).min(2.);
    (
        if direction < 0 {
            start
        } else {
            length - start - size
        },
        size,
    )
}

impl Crop {
    /// The release leaves the frame in place when navigating in crop mode.
    /// Project those canvas edges onto the new image and clip to real pixels.
    pub(super) fn change_source(&mut self, source: (u32, u32), view: (f64, f64)) {
        let old = self.source;
        let previous_scale = self.scale(view);
        self.source = source;
        self.drag = None;
        // Cancelling this crop must not apply the previous file's pan or zoom.
        self.zoom = Zoom::Fit;
        self.pan = (0., 0.);
        if old == source {
            return;
        }
        let ratio = previous_scale / self.scale(view);
        let axis = |start: u32, length: u32, before: u32, after: u32| {
            let project = |edge: u32| {
                ((edge as f64 - before as f64 / 2.) * ratio + after as f64 / 2.).round() as u32
            };
            let first = project(start);
            let end = project(start + length).min(after);
            (end > first).then(|| (first, end - first))
        };
        let [x, y, w, h] = self.rect;
        if let (Some((x, w)), Some((y, h))) =
            (axis(x, w, old.0, source.0), axis(y, h, old.1, source.1))
        {
            self.rect = [x, y, w, h];
        } else {
            // A selection near the edge may lie wholly in a new letterbox.
            self.change(Update::Reset, view);
        }
    }

    fn scale(&self, view: (f64, f64)) -> f64 {
        (view.0 / self.source.0 as f64)
            .min(view.1 / self.source.1 as f64)
            .max(0.0001)
    }

    pub fn change(&mut self, update: Update, view: (f64, f64)) {
        let scale = self.scale(view);
        let (w, h) = self.source;
        match update {
            Update::Reset => {
                let initial = |size: u32, min: f64| {
                    ((size as f64 * 0.72).max(min / scale).round() as u32).clamp(1, size)
                };
                let (cw, ch) = (initial(w, 160.), initial(h, 120.));
                self.rect = [(w - cw) / 2, (h - ch) / 2, cw, ch];
                self.drag = None;
            }
            Update::All => {
                self.rect = [0, 0, w, h];
                self.drag = None;
            }
            Update::Start(edges, origin) => {
                self.drag = Some(Drag {
                    origin,
                    edges,
                    initial: self.rect,
                })
            }
            Update::End => self.drag = None,
            Update::Move(point) => {
                let Some(d) = self.drag else {
                    return;
                };
                let [x, y, cw, ch] = d.initial;
                let resize = |start: u32, length: u32, max: u32, delta: f64, edge: i8, min: f64| {
                    let a = start as i64;
                    let len = length as i64;
                    let limit = max as i64;
                    let min = ((min / scale).ceil() as i64).clamp(1, len);
                    let offset = (delta / scale).round().clamp(-(max as f64), max as f64) as i64;
                    let (a, b) = match edge {
                        -1 => ((a + offset).clamp(0, a + len - min), a + len),
                        1 => (a, (a + len + offset).clamp(a + min, limit)),
                        _ if d.edges == (0, 0) => {
                            let a = (a + offset).clamp(0, limit - len);
                            (a, a + len)
                        }
                        _ => (a, a + len),
                    };
                    (a as u32, (b - a) as u32)
                };
                let (x, cw) = resize(x, cw, w, point.0 - d.origin.0, d.edges.0, 96.);
                let (y, ch) = resize(y, ch, h, point.1 - d.origin.1, d.edges.1, 72.);
                self.rect = [x, y, cw, ch];
            }
        }
    }

    pub fn overlay(&self, ctx: &ViewContext<Viewer>, view: (f64, f64)) -> View {
        let scale = self.scale(view);
        let (w, h) = (self.source.0 as f64 * scale, self.source.1 as f64 * scale);
        let [x, y, cw, ch] = self.rect.map(|v| v as f64 * scale);
        let white = Color::argb(245, 255, 255, 255);
        let ink = Color::argb(160, 0, 0, 0);
        let at = |left: f64, top: f64, width: f64, height: f64| {
            Border::new()
                .horizontal_alignment(HorizontalAlignment::Left)
                .vertical_alignment(VerticalAlignment::Top)
                .margin(Thickness::new(left, top, 0., 0.))
                .width(width.max(0.))
                .height(height.max(0.))
        };
        let draggable = |border: Border, edges, id: &'static str, label: &'static str| {
            let sender = ctx.sender();
            border
                .automation_id(id)
                .automation_name(label)
                .capture_pointer_on_press(true)
                .on_pointer_pressed(ctx.callback(move |p: PointerEventInfo| {
                    Message::Crop(if p.is_left_button_pressed {
                        Update::Start(edges, (p.window_x, p.window_y))
                    } else {
                        Update::End
                    })
                }))
                .on_pointer_moved(move |p: PointerEventInfo| {
                    if p.is_left_button_pressed {
                        _ = sender.send(Message::Crop(Update::Move((p.window_x, p.window_y))));
                    }
                })
                .on_pointer_released(ctx.callback(|_: PointerEventInfo| Message::Crop(Update::End)))
                .on_pointer_capture_lost(ctx.callback(|()| Message::Crop(Update::End)))
        };
        let mut parts: Vec<View> = Vec::new();
        for mask in [
            at(0., 0., w, y),
            at(0., y + ch, w, h - y - ch),
            at(0., y, x, ch),
            at(x + cw, y, w - x - cw, ch),
        ] {
            parts.push(mask.background(Color::argb(155, 0, 0, 0)).into());
        }
        parts.push(
            draggable(
                at(x, y, cw, ch)
                    .corner_radius(4.)
                    .border_brush(ink)
                    .border_thickness(2.)
                    .background(Color::argb(1, 0, 0, 0)),
                (0, 0),
                "CropFrame",
                tr!(MoveCrop),
            )
            .into(),
        );
        // A light line with a dark edge stays legible over both black and HDR white.
        let mut guide = |left, top, width, height| {
            parts.push(
                at(left, top, width, height)
                    .is_hit_test_visible(false)
                    .background(Color::argb(108, 0, 0, 0))
                    .into(),
            );
        };
        for n in [1., 2.] {
            guide(x + cw * n / 3., y, 2., ch);
            guide(x, y + ch * n / 3., cw, 2.);
        }
        for n in [1., 2.] {
            for line in [
                at(x + cw * n / 3., y, 1., ch),
                at(x, y + ch * n / 3., cw, 1.),
            ] {
                parts.push(
                    line.is_hit_test_visible(false)
                        .background(Color::argb(155, 255, 255, 255))
                        .into(),
                );
            }
        }
        for (a, b, id, label) in [
            (0, -1, "CropTopThumb", tr!(CropHandleTop)),
            (0, 1, "CropBottomThumb", tr!(CropHandleBottom)),
            (-1, 0, "CropLeftThumb", tr!(CropHandleLeft)),
            (1, 0, "CropRightThumb", tr!(CropHandleRight)),
            (-1, -1, "CropTopLeftThumb", tr!(CropHandleTopLeft)),
            (1, -1, "CropTopRightThumb", tr!(CropHandleTopRight)),
            (-1, 1, "CropBottomLeftThumb", tr!(CropHandleBottomLeft)),
            (1, 1, "CropBottomRightThumb", tr!(CropHandleBottomRight)),
        ] {
            let (left, width) = grip_span(cw, a);
            let (top, height) = grip_span(ch, b);
            let stroke = (width.min(height) * 0.3).clamp(2., 5.);
            let mut mark: Vec<View> = Vec::new();
            let grip = |gx, gy, gw, gh| {
                at(gx, gy, gw, gh)
                    .background(white)
                    .border_brush(Color::argb(165, 0, 0, 0))
                    .border_thickness(1.)
                    .corner_radius(2.)
            };
            if b != 0 {
                mark.push(
                    grip(
                        0.,
                        if b < 0 { 0. } else { height - stroke },
                        width,
                        stroke.min(height),
                    )
                    .into(),
                );
            }
            if a != 0 {
                mark.push(
                    grip(
                        if a < 0 { 0. } else { width - stroke },
                        0.,
                        stroke.min(width),
                        height,
                    )
                    .into(),
                );
            }
            parts.push(
                draggable(
                    at(x + left, y + top, width, height)
                        .background(Color::argb(1, 0, 0, 0))
                        .content(Grid::new().children(mark)),
                    (a, b),
                    id,
                    label,
                )
                .into(),
            );
        }
        Border::new()
            .background(Color::argb(1, 0, 0, 0))
            .content(
                Grid::new()
                    .width(w)
                    .height(h)
                    .horizontal_alignment(HorizontalAlignment::Center)
                    .vertical_alignment(VerticalAlignment::Center)
                    .children(parts),
            )
            .into()
    }

    pub fn panel(&self, ctx: &ViewContext<Viewer>, viewer: &Viewer) -> View {
        let wide = viewer.chrome.wide();
        let [x, y, w, h] = self.rect;
        let info = StackPanel::new().spacing(12.).children((
            TextBlock::new()
                .text(tr!(ViewerCommandCrop))
                .automation_id("CropPanelTitle")
                .font_size(20.)
                .font_weight(FontWeight::SEMI_BOLD),
            caption(tr!(ViewerCropHint)).automation_id("CropPanelHint"),
            TextBlock::new()
                .automation_id("CropOutputLabel")
                .text(tr!(ViewerCropOutput))
                .font_weight(FontWeight::SEMI_BOLD),
            viewer.crop_output(ctx),
            TextBlock::new()
                .automation_id("CropSize")
                .text(format!("{w} × {h} px"))
                .font_weight(FontWeight::SEMI_BOLD),
            caption(tr!(CropOrigin, x, y)),
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(8.)
                .children((
                    Button::new()
                        .content(tr!(InspectorReset_Content))
                        .automation_id("CropReset")
                        .on_click(ctx.callback(|()| Message::Crop(Update::Reset))),
                    Button::new()
                        .content(tr!(SelectAll))
                        .automation_id("CropAll")
                        .on_click(ctx.callback(|()| Message::Crop(Update::All))),
                )),
        ));
        let actions =
            Grid::new()
                .grid_row(1)
                .margin(Thickness::new(0., 8., 0., 0.))
                .columns([GridLength::STAR; 2])
                .children((
                    Button::new()
                        .horizontal_alignment(HorizontalAlignment::Stretch)
                        .content(tr!(CropCancel))
                        .automation_id("CancelCropButton")
                        .margin(Thickness::new(0., 0., 4., 0.))
                        .on_click(ctx.callback(|()| Message::Action(Action::Crop))),
                    Button::new()
                        .grid_column(1)
                        .horizontal_alignment(HorizontalAlignment::Stretch)
                        .margin(Thickness::new(4., 0., 0., 0.))
                        .style(ButtonStyle::Accent)
                        .content(tr!(CropApply))
                        .automation_id("ApplyCropButton")
                        .on_click(ctx.callback(|()| {
                            Message::Action(Action::File(actions::Command::ApplyCrop))
                        })),
                ));
        let panel = Border::new()
            .automation_id("CropToolsPanel")
            .margin(Thickness::new(8., 8., 12., 8.))
            .padding(16.)
            .corner_radius(8.)
            .border_thickness(1.)
            .border_brush(ThemeBrush::CardStroke)
            .background(viewer.layer_fill())
            .content(
                Grid::new()
                    .rows([GridLength::STAR, GridLength::Auto])
                    .children((
                        ScrollViewer::new()
                            .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
                            .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
                            .content(info),
                        actions,
                    )),
            );
        let panel = viewer.panels.crop.apply(panel, 16.);
        if wide {
            panel
                .grid_column(1)
                .width(chrome::INSPECTOR_WIDTH - 20.)
                .into()
        } else {
            panel
                .grid_row(1)
                .max_height(viewer.chrome.crop_height())
                .into()
        }
    }
}

impl Viewer {
    pub(super) fn toggle_crop(&mut self, ctx: &ComponentContext<Self>) -> Result<(), String> {
        self.finish_zoom();
        let Some(renderer) = self.renderer.as_mut() else {
            return Ok(());
        };
        self.contacts = Default::default();
        if let Some(crop) = self.crop.take() {
            self.magnification = crop.zoom;
            renderer.set_pan(crop.pan);
        } else {
            let Some(source) = renderer.image_size() else {
                return Ok(());
            };
            let mut crop = Crop {
                source,
                rect: [0; 4],
                drag: None,
                zoom: self.magnification,
                pan: renderer.pan(),
            };
            // Fit to the canvas that will remain after placing the controls.
            // A later resize must preserve the chosen source rectangle.
            let chrome = &self.chrome;
            let mut view = (chrome.width, chrome.height - 48. - 44.);
            if chrome.wide() {
                view.0 -= chrome::INSPECTOR_WIDTH;
            } else {
                view.1 -= chrome.crop_height() + 16.;
            }
            crop.change(Update::Reset, view);
            self.crop = Some(crop);
            self.magnification = Zoom::Fit;
            renderer.center();
            self.strip.stop();
        }
        _ = self.canvas.request_focus();
        self.load_strip(ctx);
        self.draw()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn crop_navigation_projects_the_frame_and_discards_a_drag_on_the_old_image() {
        let mut crop = Crop {
            source: (640, 320),
            rect: [89, 45, 461, 230],
            drag: None,
            zoom: Zoom::Pixels(2.),
            pan: (1., 1.),
        };
        let view = (960., 640.);
        crop.change(Update::Start((1, 1), (0., 0.)), view);
        crop.change_source((384, 96), view);
        assert_eq!(crop.rect, [53, 0, 277, 96]);
        assert_eq!(crop.zoom, Zoom::Fit);
        assert_eq!(crop.pan, (0., 0.));
        crop.change(Update::Move((100., 100.)), view);
        assert_eq!(crop.rect, [53, 0, 277, 96]);
        crop.rect = [0, 0, 2, 10];
        crop.change_source((1, 1000), view);
        let [x, y, w, h] = crop.rect;
        assert_eq!((x, w), (0, 1));
        assert!(h > 0 && y + h <= 1000);
    }

    #[test]
    fn small_frames_have_separate_edge_and_corner_handles() {
        for size in [3., 6.5, 32., 45., 64., 100., 4096.] {
            let (left, a) = grip_span(size, -1);
            let (center, b) = grip_span(size, 0);
            let (right, c) = grip_span(size, 1);
            assert!(left + a <= center + 1e-6 && center + b <= right + 1e-6);
            assert!((left + right + c - size).abs() < 1e-6);
            assert!(a >= 12. && c >= 12. && b > 0.);
        }
    }

    #[test]
    fn source_crop_tracks_drag_and_stays_inside_image() {
        let mut crop = Crop {
            source: (4000, 3000),
            rect: [0; 4],
            drag: None,
            zoom: Zoom::Fit,
            pan: (0., 0.),
        };
        let view = (1000., 900.);
        crop.change(Update::Reset, view);
        assert_eq!(crop.rect, [560, 420, 2880, 2160]);
        crop.change(Update::Start((0, 0), (50., 50.)), view);
        crop.change(Update::Move((-500., 500.)), view);
        assert_eq!(crop.rect, [0, 840, 2880, 2160]);
        crop.change(Update::Start((-1, 1), (0., 0.)), view);
        crop.change(Update::Move((1000., -5000.)), view);
        assert_eq!(crop.rect, [2496, 840, 384, 288]);
        crop.change(Update::All, view);
        assert_eq!(crop.rect, [0, 0, 4000, 3000]);
    }
}
