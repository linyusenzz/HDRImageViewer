//! Select in panel DIPs. The retained rectangle is in oriented original pixels,
//! so zooming after a measurement only moves the outline.
use super::*;

type Point = (f64, f64);

pub(super) struct Drag {
    id: u32,
    start: Point,
    end: Point,
}
impl Drag {
    pub(super) fn new(id: u32, start: Point) -> Self {
        Self {
            id,
            start,
            end: start,
        }
    }
    pub(super) fn update(&mut self, id: u32, end: Point) -> bool {
        if id != self.id {
            return false;
        }
        self.end = end;
        true
    }

    pub(super) fn area(
        &self,
        viewport: Point,
        size: (u32, u32),
        [w, h, x, y]: [f32; 4],
    ) -> Option<[u32; 4]> {
        let axis = |a: f64, b: f64, panel: f64, start: f32, span: f32, pixels: u32| {
            if panel <= 0. || span <= 0. || pixels == 0 {
                return None;
            }
            let at = |p: f64| {
                ((p.clamp(0., panel) / panel - f64::from(start)) / f64::from(span))
                    * f64::from(pixels)
            };
            let lo = at(a.min(b));
            let hi = at(a.max(b));
            if hi < 0. || lo >= f64::from(pixels) {
                return None;
            }
            let first = lo.floor().max(0.) as u32;
            let last = (hi.ceil() as u32).min(pixels).max(first + 1);
            Some((first, last))
        };
        let (l, r) = axis(self.start.0, self.end.0, viewport.0, x, w, size.0)?;
        let (t, b) = axis(self.start.1, self.end.1, viewport.1, y, h, size.1)?;
        Some([l, t, r, b])
    }
}

pub(super) fn label([left, top, right, bottom]: [u32; 4]) -> String {
    format!(
        "{} · ({left}, {top}) · {} × {}",
        tr!(AnalysisArea),
        right - left,
        bottom - top
    )
}

impl Viewer {
    pub(in crate::viewer) fn measurement_overlay(&self, ctx: &ViewContext<Self>) -> Option<View> {
        let tools = &self.tools;
        if !tools.active || tools.comparing || (!tools.selecting && tools.area.is_none()) {
            return None;
        }
        let r = self.renderer.as_ref()?;
        let size = r.image_size()?;
        let layout = r.image_layout(self.zoom())?;
        let (width, height) = self.viewport;
        let mut items = Vec::<View>::new();
        if tools.selecting {
            let down = ctx.sender();
            let up = ctx.sender();
            let motion = ctx.sender();
            items.push(
                Border::new()
                    .automation_id("MeasureRegionCanvas")
                    .automation_name(tr!(AnalysisDragRect))
                    .capture_pointer_on_press(true)
                    .background(Color::argb(1, 0, 0, 0))
                    .on_pointer_pressed(RoutedCallback::new(move |p: PointerEventInfo| {
                        if p.is_left_button_pressed && p.capture_succeeded == Some(true) {
                            _ = down
                                .send(Message::Tools(Update::AreaStart(p.pointer_id, (p.x, p.y))));
                        }
                        true
                    }))
                    .on_pointer_moved(move |p: PointerEventInfo| {
                        if p.is_left_button_pressed {
                            _ = motion
                                .send(Message::Tools(Update::AreaMove(p.pointer_id, (p.x, p.y))));
                        }
                    })
                    .on_pointer_released(RoutedCallback::new(move |p: PointerEventInfo| {
                        _ = up.send(Message::Tools(Update::AreaEnd(p.pointer_id, (p.x, p.y))));
                        true
                    }))
                    .on_pointer_canceled(ctx.callback(|()| Message::Tools(Update::AreaCancel)))
                    .on_pointer_capture_lost(ctx.callback(|()| Message::Tools(Update::AreaCancel)))
                    .into(),
            );
        }
        let area = if let Some(drag) = &tools.rect_drag {
            drag.area(self.viewport, size, layout)
        } else {
            tools.area
        };
        if let Some([l, t, r, b]) = area {
            let [w, h, x, y] = layout.map(f64::from);
            let dx = |p| ((x + w * f64::from(p) / f64::from(size.0)) * width).clamp(0., width);
            let dy = |p| ((y + h * f64::from(p) / f64::from(size.1)) * height).clamp(0., height);
            let (left, top, right, bottom) = (dx(l), dy(t), dx(r), dy(b));
            if left < right && top < bottom {
                items.push(
                    Border::new()
                        .is_hit_test_visible(false)
                        .margin(Thickness::new(left, top, width - right, height - bottom))
                        .border_thickness(1.)
                        .border_brush(Color::argb(240, 8, 12, 20))
                        .content(
                            Border::new()
                                .border_thickness(1.)
                                .border_brush(Color::argb(255, 110, 235, 245)),
                        )
                        .into(),
                );
            }
        }
        if tools.selecting {
            items.push(
                Border::new()
                    .is_hit_test_visible(false)
                    .horizontal_alignment(HorizontalAlignment::Center)
                    .vertical_alignment(VerticalAlignment::Top)
                    .background(Color::argb(210, 15, 18, 20))
                    .corner_radius(8.)
                    .margin(12.)
                    .padding(10.)
                    .content(
                        TextBlock::new()
                            .text(tr!(AnalysisDragRect))
                            .text_wrapping(TextWrapping::Wrap)
                            .foreground(Color::argb(255, 255, 255, 255)),
                    )
                    .into(),
            );
        }
        Some(
            Grid::new()
                .is_hit_test_visible(tools.selecting)
                .children(items)
                .into(),
        )
    }

    pub(super) fn region_controls(&self, ctx: &ViewContext<Self>, items: &mut Vec<View>) {
        let t = &self.tools;
        let label = if t.selecting {
            tr!(CropCancel)
        } else {
            tr!(AnalysisMeasureRect)
        };
        let selecting = t.selecting;
        items.push(
            Button::new()
                .automation_id("MeasureRegionButton")
                .automation_name(label)
                .is_enabled(t.report_path.is_none())
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .content(
                    TextBlock::new()
                        .text(label)
                        .text_wrapping(TextWrapping::Wrap),
                )
                .on_click(ctx.callback(move |()| Message::Tools(Update::SelectArea(!selecting))))
                .tooltip(tr!(AnalysisDragRect)),
        );
        if t.area.is_some() {
            items.push(
                Button::new()
                    .automation_id("ClearMeasureRegionButton")
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .content(tr!(AnalysisClearArea))
                    .is_enabled(t.report_path.is_none())
                    .on_click(ctx.callback(|()| Message::Tools(Update::ClearArea)))
                    .into(),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rectangle_clips_letterboxing_and_maps_reverse_drags_after_pan() {
        let mut d = Drag::new(9, (75., 80.));
        let area = |d: &Drag| d.area((100., 100.), (400, 200), [2., 0.5, -0.5, 0.25]);
        assert!(!d.update(2, (0., 0.)));
        assert_eq!(area(&d), None);
        assert!(d.update(9, (25., 0.)));
        assert_eq!(area(&d), Some([150, 0, 250, 200]));
        let point = Drag::new(1, (50., 50.));
        assert_eq!(area(&point), Some([200, 100, 201, 101]));
    }
}
