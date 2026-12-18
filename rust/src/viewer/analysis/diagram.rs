//! Both diagrams use the same xy transform. Keep the type and markers
//! native so that moving the pointer never forces a bitmap upload.
use super::*;

impl Viewer {
    pub(super) fn histogram_view(&self, snapshot: Option<&Snapshot>, items: &mut Vec<View>) {
        use crate::renderer::analysis::CHANNELS;
        let [r, g, b] = self.tools.layers.surface();
        let width = if self.chrome.wide() { 270. } else { 262. };
        let bitmap = snapshot.map(|s| s.histogram.clone()).unwrap_or_else(|| {
            self.tools
                .empty_histogram
                .get_or_init(|| crate::renderer::analysis::empty_histogram(self.tools.layers.light))
                .clone()
        });
        let mut chart = vec![View::from(
            Image::new()
                .source_data(EncodedImage::new(bitmap))
                .stretch(Stretch::Fill)
                .automation_id("LuminanceHistogram")
                .automation_name(tr!(HistogramDescription)),
        )];
        if snapshot.is_none() && self.current.is_none() {
            chart.push(
                caption(tr!(HistogramEmptyText_Text))
                    .automation_id("HistogramEmptyText")
                    .horizontal_alignment(HorizontalAlignment::Center)
                    .vertical_alignment(VerticalAlignment::Center)
                    .into(),
            );
        }
        let tick = |i: f64| {
            caption(format!("+{i}"))
                .horizontal_alignment(HorizontalAlignment::Left)
                .vertical_alignment(VerticalAlignment::Top)
                .margin(Thickness::new(width * (0.5 + i / 12.) + 3., 0., 0., 0.))
        };
        chart.extend([View::from(tick(2.)), View::from(tick(4.))]);
        let legend = |i: usize, name: &str| {
            let [r, g, b] = CHANNELS[i];
            TextBlock::new()
                .text(name)
                .font_size(12.)
                .foreground(Color::argb(255, r, g, b))
        };
        let white = snapshot
            .map(|s| {
                let value = format!("{:.1}", s.white_nits());
                tr!(HistogramSdrWhiteFormat, value.trim_end_matches(".0"))
            })
            .unwrap_or_else(|| tr!(HistogramWhiteText_Text).into());
        items.push(
            Border::new()
                .background(Color::argb(255, r, g, b))
                .border_brush(self.ink(15))
                .border_thickness(1.)
                .padding(8.)
                .corner_radius(4.)
                .content(
                    StackPanel::new().spacing(6.).children((
                        Grid::new().height(128.).width(width).children(chart),
                        Grid::new().columns([GridLength::STAR; 2]).children((
                            caption("SDR").horizontal_alignment(HorizontalAlignment::Center),
                            Border::new()
                                .grid_column(1)
                                .width(1.)
                                .background(self.ink(18))
                                .horizontal_alignment(HorizontalAlignment::Left),
                            caption("HDR")
                                .horizontal_alignment(HorizontalAlignment::Center)
                                .grid_column(1),
                        )),
                        Border::new().height(1.).background(self.ink(20)),
                        Grid::new()
                            .columns([GridLength::Auto, GridLength::STAR])
                            .children((
                                StackPanel::new()
                                    .orientation(Orientation::Horizontal)
                                    .spacing(8.)
                                    .children((legend(0, "R"), legend(1, "G"), legend(2, "B"))),
                                caption(white)
                                    .grid_column(1)
                                    .automation_id("HistogramWhiteText")
                                    .text_alignment(TextAlignment::Right),
                            )),
                    )),
                )
                .into(),
        );
        let readout = |column, id: &'static str, title: &'static str, v: Option<f64>| {
            StackPanel::new().grid_column(column).spacing(4.).children((
                caption(title),
                TextBlock::new()
                    .automation_id(id)
                    .font_weight(FontWeight::SEMI_BOLD)
                    .font_size(20.)
                    .text_wrapping(TextWrapping::Wrap)
                    .text(
                        v.map(|v| format!("{v:.1} nits"))
                            .unwrap_or_else(|| "—".into()),
                    ),
            ))
        };
        items.push(
            Grid::new()
                .columns([GridLength::STAR; 2])
                .column_spacing(12.)
                .children((
                    readout(
                        0,
                        "AverageLuminanceText",
                        tr!(HistogramAvgLuminance_Text),
                        snapshot.map(|s| s.mean),
                    ),
                    readout(
                        1,
                        "PeakLuminanceText",
                        tr!(HistogramPeakLuminance_Text),
                        snapshot.map(|s| s.peak as f64),
                    ),
                ))
                .into(),
        );
    }

    pub(super) fn gamut_about(&self) -> View {
        let description = if self.tools.comparing {
            tr!(GamutComparisonHelp)
        } else {
            tr!(GamutAboutDescription_Text)
        };
        Button::new()
            .automation_id("GamutAboutButton")
            .content(tr!(GamutAboutButton_Content))
            .style(ButtonStyle::TextLink)
            .padding(0.)
            .flyout_with(Flyout::rich(
                ScrollViewer::new()
                    .max_height(350.)
                    .max_width(300.)
                    .content(
                        StackPanel::new().max_width(280.).spacing(12.).children((
                            TextBlock::new()
                                .text(description)
                                .automation_id("GamutAboutDescriptionText")
                                .text_wrapping(TextWrapping::Wrap),
                            TextBlock::new()
                                .text(tr!(GamutClassificationHelp_Text))
                                .text_wrapping(TextWrapping::Wrap),
                            caption(tr!(GamutCieNotice_Text))
                                .automation_id("GamutAboutDataSourceText"),
                            HyperlinkButton::new()
                                .content(tr!(GamutCieDataSource_Content))
                                .navigate_uri("https://doi.org/10.25039/CIE.DS.xvudnb9b")
                                .expect("valid CIE dataset URI"),
                        )),
                    ),
            ))
    }

    pub(super) fn histogram_about(&self) -> View {
        let mut children = vec![View::from(
            TextBlock::new()
                .text(tr!(AnalysisAboutValuesDescription_Text))
                .automation_id("AnalysisAboutValuesText")
                .text_wrapping(TextWrapping::Wrap),
        )];
        if let Some(s) = &self.tools.snapshot {
            children.push(
                Image::new()
                    .source_data(EncodedImage::new(s.luminance.clone()))
                    .stretch(Stretch::Uniform)
                    .automation_name(tr!(LumaChart))
                    .into(),
            );
            children.push(caption(tr!(LumaScale)).into());
        }
        Button::new()
            .automation_id("AnalysisAboutValuesButton")
            .content(tr!(AnalysisAboutValuesButton_Content))
            .style(ButtonStyle::TextLink)
            .padding(0.)
            .flyout_with(Flyout::rich(
                ScrollViewer::new()
                    .max_height(350.)
                    .max_width(300.)
                    .content(
                        StackPanel::new()
                            .max_width(280.)
                            .spacing(8.)
                            .children(children),
                    ),
            ))
    }

    pub(super) fn xy_plot(&self, bitmap: Arc<[u8]>, comparison: bool) -> View {
        let layers = self.tools.layers;
        let width = if self.chrome.wide() { 288. } else { 280. };
        let plot = width - 50.;
        let scale = plot / 0.8;
        let height = 0.9 * scale;
        let left = 36.;
        let top = 16.;
        let point = |[x, y]: [f32; 2]| (left + scale * x as f64, top + height - scale * y as f64);
        let at = |x, y| Thickness::new(x, y, 0., 0.);
        let label = |value: &str, x, y| {
            View::from(
                caption(value)
                    .horizontal_alignment(HorizontalAlignment::Left)
                    .vertical_alignment(VerticalAlignment::Top)
                    .margin(at(x, y)),
            )
        };
        let (id, name) = if comparison {
            ("GamutOverlayImage", tr!(GamutComparisonSubtitle))
        } else {
            ("ChromaticityCanvas", tr!(GamutDiagramDescription))
        };
        let mut display = vec![View::from(
            Image::new()
                .source_data(EncodedImage::new(bitmap))
                .stretch(Stretch::Fill)
                .width(plot)
                .height(height)
                .horizontal_alignment(HorizontalAlignment::Left)
                .vertical_alignment(VerticalAlignment::Top)
                .margin(at(left, top))
                .automation_id(id)
                .automation_name(name),
        )];
        for i in 0..=4 {
            let tick = i as f32 * 0.2;
            let (x, y) = point([tick, tick]);
            let text = format!("{tick:.1}");
            display.push(label(&text, x - 8., top + height + 4.));
            display.push(label(&text, left - 24., y - 8.));
        }
        display.push(label("x", left + plot - 8., top + height + 18.));
        display.push(label("y", left - 18., 0.));
        for ((show, triangle), name) in layers
            .outlines
            .into_iter()
            .zip(PRIMARIES)
            .zip(["sRGB", "P3", "2020"])
        {
            if show {
                let (x, y) = point(triangle[1]);
                display.push(label(name, x + 4., y - 20.));
            }
        }
        let (x, y) = point([0.3127, 0.3290]);
        display.push(label("D65", x - 32., y + 6.));
        display.push(
            Border::new()
                .width(6.)
                .height(6.)
                .horizontal_alignment(HorizontalAlignment::Left)
                .vertical_alignment(VerticalAlignment::Top)
                .margin(at(x - 3., y - 3.))
                .border_brush(self.ink(150))
                .border_thickness(1.)
                .corner_radius(3.)
                .into(),
        );
        if !comparison
            && let Some((p, _)) = self.tools.probe.point()
            && gamut::in_plot(p)
        {
            let (x, y) = point(p);
            for (line, color) in [(3., 0), (1., 255)] {
                for (w, h) in [(16., line), (line, 16.)] {
                    display.push(
                        Border::new()
                            .width(w)
                            .height(h)
                            .horizontal_alignment(HorizontalAlignment::Left)
                            .vertical_alignment(VerticalAlignment::Top)
                            .margin(at(x - w / 2., y - h / 2.))
                            .background(Color::argb(255, color, color, color))
                            .into(),
                    );
                }
            }
        }
        let [r, g, b] = layers.surface();
        Border::new()
            .width(width)
            .height(height + 58.)
            .horizontal_alignment(HorizontalAlignment::Center)
            .background(Color::argb(255, r, g, b))
            .border_brush(self.ink(15))
            .border_thickness(1.)
            .corner_radius(4.)
            .automation_id("GamutPlotSurface")
            .content(Grid::new().children(display))
            .into()
    }
}
