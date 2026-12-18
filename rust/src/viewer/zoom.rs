use super::*;

/// Fit and fill follow the viewport. A specific percentage follows the
/// source pixels even if the window is resized or changes DPI.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Zoom {
    #[default]
    Fit,
    Fill,
    Pixels(f32),
}

impl Zoom {
    pub fn scale(self, (fit, fill): (f32, f32)) -> f32 {
        match self {
            Self::Fit => fit,
            Self::Fill => fill,
            Self::Pixels(scale) => scale.clamp(0.01, 8.),
        }
    }
}

impl Viewer {
    fn scales(&self) -> (f32, f32) {
        self.renderer
            .as_ref()
            .and_then(Renderer::scales)
            .unwrap_or((1., 1.))
    }

    pub(super) fn zoom(&self) -> f32 {
        let scales = self.scales();
        self.magnification.scale(scales) / scales.0
    }

    pub(super) fn change_zoom(&mut self, action: Action) -> Result<(), String> {
        if self.current.is_none() {
            return Ok(());
        }
        let scales = self.scales();
        let before = self.magnification.scale(scales);
        let next = match action {
            Action::Zoom(delta) => Zoom::Pixels((before * 1.25f32.powi(delta)).clamp(0.01, 8.)),
            Action::Scale(mode) => mode,
            _ => return Ok(()),
        };
        let after = next.scale(scales);
        self.magnification = next;
        self.error = None;
        if let Some(renderer) = &mut self.renderer {
            if matches!(action, Action::Scale(Zoom::Fit | Zoom::Fill)) {
                renderer.center();
            } else {
                renderer.scale_pan(after / before);
            }
        }
        self.draw()
    }

    pub(super) fn wheel_zoom(&mut self, delta: i32, point: (f64, f64)) -> Result<(), String> {
        self.zoom_around(1.06f32.powf(delta as f32 / 120.), point, point)
    }

    pub(super) fn zoom_around(
        &mut self,
        factor: f32,
        from: (f64, f64),
        to: (f64, f64),
    ) -> Result<(), String> {
        let before = self.magnification.scale(self.scales());
        let scale = (before * factor).clamp(0.01, 8.);
        let ratio = scale / before;
        self.magnification = Zoom::Pixels(scale);
        if let Some(renderer) = &mut self.renderer {
            let anchor = |start: f64, end: f64, length: f64| {
                let old = (start / length) as f32 - 0.5;
                let new = (end / length) as f32 - 0.5;
                new - old * ratio
            };
            renderer.scale_pan(ratio);
            renderer.pan_by(
                anchor(from.0, to.0, self.viewport.0),
                anchor(from.1, to.1, self.viewport.1),
            );
        }
        self.draw()
    }

    pub(super) fn zoom_controls(&self, ctx: &ViewContext<Self>) -> StackPanel {
        let scale = self.magnification.scale(self.scales());
        let percentage = if self.magnification == Zoom::Fit {
            self.renderer
                .as_ref()
                .and_then(Renderer::fit_scale)
                .unwrap_or(scale as f64)
                * 100.
        } else {
            (scale * 100.) as f64
        };
        let loaded = self.current.is_some();
        let interactive = loaded && self.crop.is_none();
        let label = if !loaded {
            "—".into()
        } else if (percentage - percentage.round()).abs() < 0.05 {
            format!("{percentage:.0}%")
        } else {
            format!("{percentage:.1}%")
        };
        let menu = Menu::new(
            [
                MenuItem::item("fit", tr!(FitShortcut)),
                MenuItem::item("actual", tr!(ActualShortcut)),
                MenuItem::item("fill", tr!(FillCanvas)),
                MenuItem::separator("sep"),
                MenuItem::item("25", "25%"),
                MenuItem::item("50", "50%"),
                MenuItem::item("200", "200%"),
                MenuItem::item("400", "400%"),
                MenuItem::item("800", "800%"),
            ],
            ctx.callback(|key: windows_reactor::Key| {
                let mode = match key.as_str().unwrap_or_default() {
                    "fit" => Zoom::Fit,
                    "fill" => Zoom::Fill,
                    "actual" => Zoom::Pixels(1.),
                    value => Zoom::Pixels(value.parse::<f32>().unwrap_or(100.) / 100.),
                };
                Message::Action(Action::Scale(mode))
            }),
        );
        let button = |glyph, label, id, action, enabled| {
            chrome::icon(glyph, label, id)
                .is_enabled(interactive && enabled)
                .on_click(ctx.callback(move |()| Message::Action(action)))
                .tooltip(label)
        };
        let mut tools = vec![
            button(
                "\u{e9a6}",
                tr!(FitCanvas),
                "ZoomFitButton",
                Action::Scale(Zoom::Fit),
                self.magnification != Zoom::Fit,
            ),
            DropDownButton::new()
                .is_enabled(interactive)
                .width(104.)
                .height(32.)
                .automation_name(format!("{} {label}", tr!(ViewerZoom)))
                .automation_id("ZoomMenuButton")
                .content(
                    TextBlock::new()
                        .automation_id("ZoomLevelText")
                        .text(label)
                        .font_size(12.),
                )
                .menu(menu),
        ];
        let width = self.chrome.width;
        if width >= 560. {
            tools.push(button(
                "\u{e71f}",
                tr!(ZoomOutShortcut),
                "ZoomOutButton",
                Action::Zoom(-1),
                percentage > 1.01,
            ));
        }
        if width >= 760. {
            tools.push(
                Slider::new()
                    .is_enabled(interactive)
                    .width(140.)
                    .minimum(1.)
                    .maximum(800.)
                    .step_frequency(1.)
                    .value(percentage.clamp(1., 800.))
                    .vertical_alignment(VerticalAlignment::Center)
                    .automation_id("ZoomSlider")
                    .automation_name(tr!(ZoomPercent))
                    .on_value_changed(ctx.callback(|v: f64| {
                        Message::Action(Action::Scale(Zoom::Pixels(v as f32 / 100.)))
                    }))
                    .into(),
            );
        }
        if width >= 560. {
            tools.push(button(
                "\u{e8a3}",
                tr!(ZoomInShortcut),
                "ZoomInButton",
                Action::Zoom(1),
                percentage < 799.99,
            ));
        }
        let (glyph, label) = if self.chrome.fullscreen() {
            ("\u{e73f}", tr!(ExitFullShortcut))
        } else {
            ("\u{e740}", tr!(FullscreenShortcut))
        };
        tools.push(button(
            glyph,
            label,
            "FullScreenButton",
            Action::Fullscreen,
            true,
        ));
        StackPanel::new()
            .spacing(4.)
            .grid_column(2)
            .orientation(Orientation::Horizontal)
            .children(tools)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fit_and_fill_follow_resize_but_actual_size_is_physical() {
        let mut r = Renderer::new(200, 300).unwrap();
        r.load(&crate::decode::Image {
            width: 400,
            height: 100,
            pixels: crate::decode::Pixels::Rgba8(vec![255; 400 * 100 * 4]),
        })
        .unwrap();
        let scales = r.scales().unwrap();
        assert_eq!(Zoom::Fit.scale(scales), 0.5);
        assert_eq!(Zoom::Fill.scale(scales), 3.);
        assert_eq!(Zoom::Pixels(1.).scale(scales), 1.);
        r.resize(800, 400).unwrap();
        let scales = r.scales().unwrap();
        assert_eq!(Zoom::Fit.scale(scales), 2.);
        assert_eq!(Zoom::Fill.scale(scales), 4.);
        assert_eq!(Zoom::Pixels(1.).scale(scales), 1.);
        assert_eq!(Zoom::Pixels(0.).scale(scales), 0.01);
        assert_eq!(Zoom::Pixels(99.).scale(scales), 8.);
    }
}
