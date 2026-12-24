//! The frame stays in preview DIPs. Zoom, pan and navigation move the
//! rendered image underneath it, so the output coordinates follow the image.
use super::*;
use crate::viewer::inspector::caption;

#[derive(Clone, Copy, Default, PartialEq, Debug)]
struct Frame {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

impl Frame {
    fn clipped(self, (w, h): (f64, f64)) -> Self {
        let x = self.x.clamp(0., w);
        let y = self.y.clamp(0., h);
        Self {
            x,
            y,
            w: (self.x + self.w).clamp(x, w) - x,
            h: (self.y + self.h).clamp(y, h) - y,
        }
    }

    // WinUI lays out the origin and the size on the physical pixel grid.
    fn arranged(self, (sx, sy): (f32, f32)) -> Self {
        let snap = |v: f64, s: f32| (v * f64::from(s)).round() / f64::from(s);
        Self {
            x: snap(self.x, sx),
            y: snap(self.y, sy),
            w: snap(self.w, sx),
            h: snap(self.h, sy),
        }
    }
}

#[derive(Clone, Copy)]
struct Drag {
    origin: (f64, f64),
    edges: (i8, i8),
    initial: Frame,
}

pub(super) struct Crop {
    source: (u32, u32),
    image: Frame,
    view: (f64, f64),
    scale: (f32, f32),
    frame: Frame,
    // Preserve source pixels across layout passes, including fractional DPI.
    // Re-rounding the arranged frame after each resize loses small selections.
    layout_pixels: Option<[u32; 4]>,
    // The swap chain can still have its pre-crop size on the first draw.
    awaiting_layout: bool,
    drag: Option<Drag>,
}

pub enum Update {
    Start((i8, i8), (f64, f64)),
    Move((f64, f64)),
    End,
    Reset,
    All,
}

// Match the release's 36 DIP corner grips and stretched 20 DIP edge targets
// inside a 2 DIP border. The corners are painted last and take precedence in
// the 4 DIP overlap. Keep three distinct targets even on very thin pictures.
fn grip_span(length: f64, direction: i8, corner: bool) -> (f64, f64) {
    // Two 36 DIP corners inside the border leave a 12 DIP unobstructed
    // stretch target at 88 DIP. Below that, split the space three ways.
    const FULL_GRIPS: f64 = 2. * (2. + 36.) + 12.;
    if length >= FULL_GRIPS {
        if direction == 0 {
            return (34., length - 68.);
        }
        let size = if corner { 36. } else { 20. };
        return (
            if direction < 0 {
                2.
            } else {
                length - 2. - size
            },
            size,
        );
    }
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
    fn new(source: (u32, u32), awaiting_layout: bool) -> Self {
        Self {
            source,
            awaiting_layout,
            image: Frame::default(),
            view: (0., 0.),
            scale: (1., 1.),
            frame: Frame::default(),
            layout_pixels: None,
            drag: None,
        }
    }

    pub(super) fn change_source(&mut self, source: (u32, u32)) {
        self.source = source;
        self.layout_pixels = None;
        self.drag = None;
        self.awaiting_layout = false;
    }

    pub(super) fn present(&mut self, [w, h, x, y]: [f32; 4], view: (f64, f64), scale: (f32, f32)) {
        let initial = self.view == (0., 0.);
        let resized = self.view != view || self.scale != scale;
        let image = Frame {
            x: f64::from(x) * view.0,
            y: f64::from(y) * view.1,
            w: f64::from(w) * view.0,
            h: f64::from(h) * view.1,
        };
        if !resized && self.image == image {
            return;
        }
        let preserve = resized && !initial && !self.awaiting_layout;
        let selection = if preserve {
            self.layout_pixels.or_else(|| self.pixels())
        } else {
            None
        };
        self.layout_pixels = None;
        self.view = view;
        self.scale = scale;
        self.image = image;
        if let Some([x, y, width, height]) = selection {
            let sx = image.w / f64::from(self.source.0);
            let sy = image.h / f64::from(self.source.1);
            self.frame = Frame {
                x: image.x + f64::from(x) * sx,
                y: image.y + f64::from(y) * sy,
                w: f64::from(width) * sx,
                h: f64::from(height) * sy,
            };
            self.layout_pixels = selection;
        } else if initial || (self.awaiting_layout && resized) {
            self.reset();
        }
        if !initial && resized {
            self.awaiting_layout = false;
            self.drag = None;
        }
    }

    fn reset(&mut self) {
        self.layout_pixels = None;
        let visible = self.image.clipped(self.view);
        let w = (visible.w * 0.72).max(160.).min(visible.w);
        let h = (visible.h * 0.72).max(120.).min(visible.h);
        self.frame = Frame {
            x: visible.x + (visible.w - w) * 0.5,
            y: visible.y + (visible.h - h) * 0.5,
            w,
            h,
        };
        self.drag = None;
    }

    /// Intersect with the complete rendered surface. As in ViewerViewportMath,
    /// round each edge independently, keeping at least one source pixel.
    pub(super) fn pixels(&self) -> Option<[u32; 4]> {
        if let Some(pixels) = self.layout_pixels {
            return (self.frame.w >= 2. && self.frame.h >= 2.).then_some(pixels);
        }
        // A subpixel pan at low magnification must not trim a whole source
        // column when the user explicitly selected the entire image.
        if self.frame == self.image && self.image.w >= 2. && self.image.h >= 2. {
            return Some([0, 0, self.source.0, self.source.1]);
        }
        let f = self.frame.arranged(self.scale);
        // The image has a pixel-sized backing surface, but a pan can place
        // its origin between physical pixels. Keep that fractional offset.
        let i = Frame {
            x: self.image.x,
            y: self.image.y,
            ..self.image.arranged(self.scale)
        };
        let axis = |start: f64, length: f64, origin: f64, extent: f64, count: u32| {
            if count == 0 || !extent.is_finite() || extent <= 1. {
                return None;
            }
            let a = (start - origin).clamp(0., extent);
            let b = (start + length - origin).clamp(0., extent);
            if b - a < 2. {
                return None;
            }
            // The reference TransformPoint and ActualWidth/Height pass through
            // WinUI's single-precision layout before the double-precision ratio.
            let project = |edge: f64| {
                (f64::from(edge as f32) / f64::from(extent as f32) * f64::from(count))
                    .round_ties_even() as u32
            };
            let first = project(a).min(count - 1);
            Some((first, project(b).clamp(first + 1, count) - first))
        };
        let (x, w) = axis(f.x, f.w, i.x, i.w, self.source.0)?;
        let (y, h) = axis(f.y, f.h, i.y, i.h, self.source.1)?;
        Some([x, y, w, h])
    }

    pub fn change(&mut self, update: Update) {
        match update {
            Update::Reset => self.reset(),
            Update::All => {
                // Select All includes off-screen pixels even at 100% on a panorama.
                self.layout_pixels = None;
                self.frame = self.image;
                self.drag = None;
            }
            Update::Start(edges, origin) => {
                self.drag = Some(Drag {
                    origin,
                    edges,
                    initial: self.frame,
                });
            }
            Update::End => {
                self.drag = None;
                return;
            }
            Update::Move(point) => {
                let Some(d) = self.drag else {
                    return;
                };
                let visible = self.image.clipped(self.view);
                let resize = |start: f64,
                              length: f64,
                              origin: f64,
                              extent: f64,
                              delta: f64,
                              edge: i8,
                              min: f64| {
                    // Refit on drag, including after a resize or a zoom out.
                    let min = min.min(extent);
                    let len = length.clamp(min, extent);
                    let max = origin + extent;
                    let a = start.clamp(origin, (max - len).max(origin));
                    let b = a + len;
                    match edge {
                        -1 => {
                            let first = (a + delta).clamp(origin, (b - min).max(origin));
                            (first, b - first)
                        }
                        1 => (a, (b + delta).clamp((a + min).min(max), max) - a),
                        _ if d.edges == (0, 0) => {
                            ((a + delta).clamp(origin, (max - len).max(origin)), len)
                        }
                        _ => (a, len),
                    }
                };
                let (x, w) = resize(
                    d.initial.x,
                    d.initial.w,
                    visible.x,
                    visible.w,
                    point.0 - d.origin.0,
                    d.edges.0,
                    96.,
                );
                let (y, h) = resize(
                    d.initial.y,
                    d.initial.h,
                    visible.y,
                    visible.h,
                    point.1 - d.origin.1,
                    d.edges.1,
                    72.,
                );
                self.layout_pixels = None;
                self.frame = Frame { x, y, w, h };
            }
        }
        self.awaiting_layout = false;
    }

    pub fn overlay(
        &self,
        ctx: &ViewContext<Viewer>,
        view: (f64, f64),
        moves: &Rc<gesture::Moves>,
    ) -> View {
        let (w, h) = view;
        let Frame { x, y, w: cw, h: ch } = self.frame.arranged(self.scale).clipped(view);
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
            let moves = moves.clone();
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
                    if p.is_left_button_pressed
                        && moves.crop.replace(Some((p.window_x, p.window_y))).is_none()
                        && !moves.observing.get()
                    {
                        _ = sender.send(Message::RequestFrame);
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
            let corner = a != 0 && b != 0;
            let (left, width) = grip_span(cw, a, corner);
            let (top, height) = grip_span(ch, b, corner);
            let stroke = (width.min(height) * 0.3).clamp(2., 4.);
            let mut mark: Vec<View> = Vec::new();
            let grip = |gx, gy, gw, gh| {
                at(gx, gy, gw, gh)
                    .background(white)
                    .border_brush(Color::argb(165, 0, 0, 0))
                    .border_thickness(1.)
                    .corner_radius(2.)
            };
            if corner {
                let arm = width.min(height).min(24.);
                mark.push(
                    grip(
                        if a < 0 { 0. } else { width - arm },
                        if b < 0 { 0. } else { height - stroke },
                        arm,
                        stroke.min(height),
                    )
                    .into(),
                );
                mark.push(
                    grip(
                        if a < 0 { 0. } else { width - stroke },
                        if b < 0 { 0. } else { height - arm },
                        stroke.min(width),
                        arm,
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
            .content(Grid::new().children(parts))
            .into()
    }

    pub fn panel(&self, ctx: &ViewContext<Viewer>, viewer: &Viewer) -> View {
        let wide = viewer.chrome.wide();
        let pixels = self.pixels();
        let reset = Button::new()
            .content(tr!(InspectorReset_Content))
            .automation_id("CropReset")
            .on_click(ctx.callback(|()| Message::Crop(Update::Reset)));
        let info: View = if let Some([x, y, _, _]) = pixels {
            let content = StackPanel::new().spacing(12.).children((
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
                caption(tr!(CropOrigin, x, y)),
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(8.)
                    .children((
                        reset,
                        Button::new()
                            .content(tr!(SelectAll))
                            .automation_id("CropAll")
                            .on_click(ctx.callback(|()| Message::Crop(Update::All))),
                    )),
            ));
            ScrollViewer::new()
                .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
                .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
                .content(content)
                .into()
        } else {
            Grid::new()
                .column_spacing(8.)
                .columns([GridLength::STAR, GridLength::Auto])
                .children((
                    TextBlock::new()
                        .automation_id("CropBoundsWarning")
                        .text(tr!(ErrorCropBoundsInvalid))
                        .font_size(12.)
                        .text_wrapping(TextWrapping::Wrap)
                        .vertical_alignment(VerticalAlignment::Center)
                        .foreground(ThemeBrush::SystemCritical),
                    reset.grid_column(1),
                ))
                .into()
        };
        let buttons =
            Grid::new()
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
                        .content(
                            TextBlock::new()
                                .text(tr!(SaveSelection))
                                .text_alignment(TextAlignment::Center)
                                .text_wrapping(TextWrapping::Wrap),
                        )
                        .automation_name(tr!(SaveSelection))
                        .automation_id("ApplyCropButton")
                        .is_enabled(pixels.is_some())
                        .on_click(ctx.callback(|()| {
                            Message::Action(Action::File(actions::Command::ApplyCrop))
                        })),
                ));
        let mut footer = Vec::<View>::new();
        if let Some([_, _, w, h]) = pixels {
            footer.push(
                TextBlock::new()
                    .automation_id("CropSize")
                    .text(format!("{w} × {h} px"))
                    .margin(Thickness::new(0., 6., 0., 0.))
                    .horizontal_alignment(HorizontalAlignment::Center)
                    .font_weight(FontWeight::SEMI_BOLD)
                    .into(),
            );
        }
        footer.push(buttons.into());
        let actions = StackPanel::new().grid_row(1).children(footer);
        let panel = Border::new()
            .automation_id("CropToolsPanel")
            .margin(Thickness::new(
                8.,
                8.,
                12.,
                if viewer.chrome.fullscreen() { 52. } else { 8. },
            ))
            .padding(16.)
            .corner_radius(8.)
            .border_thickness(1.)
            .border_brush(ThemeBrush::CardStroke)
            .background(viewer.layer_fill())
            .content(
                Grid::new()
                    .rows([GridLength::STAR, GridLength::Auto])
                    .children((info, actions)),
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
        self.contacts = Default::default();
        self.moves.crop.take();
        if self.crop.take().is_none() {
            let Some(source) = self.renderer.as_ref().and_then(Renderer::image_size) else {
                return Ok(());
            };
            let resize = !self.chrome.wide() || !self.inspector_visible() || self.strip_visible();
            let mut crop = Crop::new(source, resize);
            if resize
                && let Some(layout) = self
                    .renderer
                    .as_ref()
                    .and_then(|r| r.image_layout(self.zoom()))
            {
                // Seed the overlay without presenting at the old canvas size.
                crop.present(layout, self.viewport, self.viewport_scale);
            }
            self.crop = Some(crop);
            self.strip.stop();
        }
        _ = self.canvas.request_focus();
        self.load_strip(ctx);
        if self.crop.as_ref().is_some_and(|c| c.awaiting_layout) {
            return Ok(());
        }
        self.draw()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canvas_flyout_sync_only_runs_on_mount_and_remount() {
        let mut viewer = Viewer::default();
        let key = Key::read(std::env::current_exe().unwrap()).unwrap();
        let calls = Cell::new(0);
        let schedule = || {
            calls.set(calls.get() + 1);
            true
        };
        viewer.sync_canvas_menu(true, schedule);
        viewer.current = Some(key.clone());
        viewer.sync_canvas_menu(false, schedule);
        assert_eq!(calls.get(), 0);
        viewer.sync_canvas_menu(true, schedule);
        viewer.current.as_mut().unwrap().path = "second.jpg".into();
        viewer.sync_canvas_menu(true, schedule);
        assert_eq!(calls.get(), 1);
        viewer.crop = Some(Crop::new((640, 320), false));
        viewer.sync_canvas_menu(true, schedule);
        viewer.crop = None;
        viewer.sync_canvas_menu(true, schedule);
        assert_eq!(calls.get(), 2);
        viewer.page = Page::Settings;
        viewer.sync_canvas_menu(true, schedule);
        viewer.page = Page::Image;
        viewer.sync_canvas_menu(true, schedule);
        assert_eq!(calls.get(), 3);
        viewer.current = None;
        viewer.sync_canvas_menu(true, schedule);
        viewer.current = Some(key);
        viewer.sync_canvas_menu(true, schedule);
        assert_eq!(calls.get(), 4);
    }

    #[test]
    fn crop_navigation_projects_the_frame_and_discards_an_old_drag() {
        let mut c = Crop::new((640, 320), false);
        c.present([1., 0.75, 0., 0.125], (960., 640.), (1., 1.));
        c.change(Update::Start((1, 1), (0., 0.)));
        let saved = c.frame;
        c.change_source((384, 96));
        c.present([1., 0.375, 0., 0.3125], (960., 640.), (1., 1.));
        c.change(Update::Move((100., 100.)));
        assert_eq!(c.frame, saved);
        assert_eq!(c.pixels(), Some([54, 0, 276, 96]));
        c.frame = Frame {
            x: 0.,
            y: 0.,
            w: 100.,
            h: 20.,
        };
        assert_eq!(c.pixels(), None);
        c.change(Update::Reset);
        assert!(c.pixels().is_some());
    }

    #[test]
    fn resize_keeps_source_edges_across_breakpoints_and_dpi() {
        let mut c = Crop::new((640, 320), false);
        let wide = [1., 0.75, 0., 0.125];
        c.present(wide, (960., 640.), (1.5, 1.5));
        c.change(Update::Start((0, 0), (0., 0.)));
        c.change(Update::Move((35., 15.)));
        let selection = c.pixels().unwrap();
        for _ in 0..5 {
            for (layout, view, scale) in [
                ([1., 0.9, 0., 0.05], (720., 400.), (1.5, 1.5)),
                ([0.32, 1., 0.34, 0.], (420., 67.2), (1., 1.)),
                (wide, (960., 640.), (1.5, 1.5)),
            ] {
                c.present(layout, view, scale);
                c.present(layout, view, scale);
                c.change(Update::Move((50., 80.)));
                let f = c.frame;
                assert!(f.x >= 0. && f.y >= 0.);
                assert!(f.x + f.w <= view.0 && f.y + f.h <= view.1);
                assert_eq!(c.pixels(), Some(selection));
            }
        }
        c.present([2., 1.5, -0.5, -0.25], c.view, c.scale);
        assert_ne!(c.pixels(), Some(selection));
        c.change(Update::All);
        c.present(wide, (480., 320.), (2., 2.));
        assert_eq!(c.pixels(), Some([0, 0, 640, 320]));
        c.change(Update::Reset);
        assert_ne!(c.pixels(), Some([0, 0, 640, 320]));
    }

    #[test]
    fn zoom_projects_screen_edges_without_rounding_accumulation() {
        let mut c = Crop::new((640, 320), true);
        let view = (1430. / 1.5, 1109. / 1.5);
        let dpi = (1.5, 1.5);
        let fit = [1., 715. / 1109., 0., 197. / 1109.];
        c.present(fit, (view.0, view.1 - 80.), dpi);
        c.present(fit, view, dpi);
        assert_eq!(c.pixels(), Some([90, 45, 460, 230]));
        let f = c.frame;
        let zoom = [2560. / 1430., 1280. / 1109., -565. / 1430., -85.5 / 1109.];
        for _ in 0..20 {
            c.present(zoom, view, dpi);
            assert_eq!(c.frame, f);
            assert_eq!(c.pixels(), Some([191, 96, 258, 128]));
            c.present(fit, view, dpi);
            assert_eq!(c.frame, f);
            assert_eq!(c.pixels(), Some([90, 45, 460, 230]));
        }
    }

    #[test]
    fn arranged_edges_match_the_144_dpi_release_exports() {
        let mut c = Crop::new((640, 320), false);
        let view = (1430. / 1.5, 1110. / 1.5);
        let dpi = (1.5, 1.5);
        c.present([1., 715. / 1110., 0., 198. / 1110.], view, dpi);
        assert_eq!(c.pixels(), Some([90, 45, 460, 230]));
        c.present(
            [2560. / 1430., 1280. / 1110., -565. / 1430., -85. / 1110.],
            view,
            dpi,
        );
        assert_eq!(c.pixels(), Some([191, 96, 258, 129]));
    }

    #[test]
    fn panned_panorama_all_includes_invisible_pixels_and_reset_uses_visible_area() {
        let mut c = Crop::new((20003, 128), false);
        let view = (1000., 700.);
        c.present(
            [20003. / 1000., 128. / 700., -8., 286. / 700.],
            view,
            (1., 1.),
        );
        assert_eq!(c.pixels(), Some([8140, 4, 720, 120]));
        c.change(Update::All);
        assert_eq!(c.pixels(), Some([0, 0, 20003, 128]));
        c.change(Update::Reset);
        assert_eq!(c.pixels(), Some([8140, 4, 720, 120]));
        c.present([2.0003, 12.8 / 700., -0.75, 0.49], view, (1.5, 1.5));
        c.change(Update::All);
        assert_eq!(c.pixels(), Some([0, 0, 20003, 128]));
        c.present([0.001, 0.001, 0.5, 0.5], view, (1., 1.));
        assert_eq!(c.pixels(), None);
    }

    #[test]
    fn small_frames_have_separate_edge_and_corner_handles() {
        assert_eq!(grip_span(600., 0, false), (34., 532.));
        assert_eq!(grip_span(600., 1, true), (562., 36.));
        assert_eq!(grip_span(600., 1, false), (578., 20.));
        for size in [3., 6.5, 32., 45., 64., 87.9] {
            let (left, a) = grip_span(size, -1, true);
            let (center, b) = grip_span(size, 0, false);
            let (right, c) = grip_span(size, 1, true);
            assert!(left + a <= center + 1e-6 && center + b <= right + 1e-6);
            assert!((left + right + c - size).abs() < 1e-6);
            assert!(a >= 12. && c >= 12. && b > 0.);
        }
    }

    #[test]
    fn release_grips_fit_short_frames_without_losing_the_edge_target() {
        for size in [88., 96., 100., 101.5, 111., 112.] {
            let (left, a) = grip_span(size, -1, true);
            let (right, b) = grip_span(size, 1, true);
            let (edge, span) = grip_span(size, 0, false);
            assert_eq!((left, a, right, b), (2., 36., size - 38., 36.));
            assert_eq!((edge, span), (34., size - 68.));
            assert!(right - (left + a) >= 12.);
        }
    }

    #[test]
    fn source_crop_tracks_drag_and_stays_inside_image() {
        let mut c = Crop::new((4000, 3000), false);
        c.present([1., 750. / 900., 0., 75. / 900.], (1000., 900.), (1., 1.));
        assert_eq!(c.pixels(), Some([560, 420, 2880, 2160]));
        c.change(Update::Start((0, 0), (50., 50.)));
        c.change(Update::Move((-500., 500.)));
        assert_eq!(c.pixels(), Some([0, 840, 2880, 2160]));
        c.change(Update::Start((-1, 1), (0., 0.)));
        c.change(Update::Move((1000., -5000.)));
        assert_eq!(c.pixels(), Some([2496, 840, 384, 288]));
        c.change(Update::All);
        assert_eq!(c.pixels(), Some([0, 0, 4000, 3000]));
    }
}
