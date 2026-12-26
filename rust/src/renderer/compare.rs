//! Compare two independent source textures on one FP16 swap chain. All file
//! commands still address B, the currently selected image. A never enters the
//! neighbour cache, the encoder or the active image's analysis pipeline.
use super::*;
mod difference;

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub(crate) enum CompareView {
    #[default]
    Side,
    Wipe(f32),
    Difference,
    Reference,
}

#[derive(Clone, Copy)]
struct Pane<'a> {
    texture: &'a Texture,
    layout: [f32; 4],
}

#[derive(Clone, Copy, Default)]
pub(crate) enum CompareScale {
    #[default]
    Fit,
    Fill,
    Pixels,
}

#[derive(Default)]
pub(super) struct Pair {
    pub(super) reference: Option<Texture>,
    pub(super) linear: linear::Linear,
    pub(super) wide: wide::Wide,
    scale: CompareScale,
    view: CompareView,
    difference: std::cell::RefCell<Option<difference::Difference>>,
}

type Point = (f32, f32);

fn extent(size: (u32, u32), image: (u32, u32), scale: f32) -> Point {
    (
        scale * image.0 as f32 / size.0 as f32,
        scale * image.1 as f32 / size.1 as f32,
    )
}

// The shared anchor is an offset in fractions of the source image. Clamp each
// pane independently, so the larger photo can pan past the smaller one's edge.
fn projection(size: (u32, u32), image: (u32, u32), scale: f32, anchor: Point) -> [f32; 4] {
    // Undo any rounding in the UI's fit-relative zoom ratio at 100%.
    let scale = if (scale - 1.).abs() <= f32::EPSILON {
        1.
    } else {
        scale
    };
    let axis = |limit: u32, n: u32, pos: f32| {
        let limit = limit as f32;
        let pixels = (n as f32 * scale).max(1.);
        let gap = limit - pixels;
        let start = if gap >= 0. {
            (gap * 0.5).floor()
        } else {
            (gap * 0.5 + pos * pixels).clamp(gap, 0.)
        };
        // At native scale put both images on integer pixel boundaries even
        // when one source dimension and the viewport have different parity.
        let start = if scale == 1. { start.round() } else { start };
        (pixels / limit, start / limit)
    };
    let (w, x) = axis(size.0, image.0, anchor.0);
    let (h, y) = axis(size.1, image.1, anchor.1);
    [w, h, x, y]
}

impl Renderer {
    pub(crate) fn take_reference(&mut self) -> Option<Texture> {
        let pair = self.pair.as_mut()?;
        pair.linear.clear();
        pair.wide.clear();
        pair.reference.take()
    }

    // Dragging the divider, probing and rendering consecutive heatmap bands
    // should not repeatedly linearize the same photo. A and B share the same
    // preview budget, evicting the *other* pane only when necessary.
    pub(super) fn reserve_pair_preview(&self, current: bool, bytes: u64) {
        let Some(pair) = &self.pair else {
            return;
        };
        let (linear, wide) = if current {
            (&pair.linear, &pair.wide)
        } else {
            (&self.linear, &self.wide)
        };
        if linear.cached_bytes() + wide.cached_bytes() + bytes > PREVIEW_BUDGET {
            linear.clear();
            wide.clear();
        }
    }

    pub(crate) fn set_compare_view(&mut self, view: CompareView) {
        if let Some(pair) = &mut self.pair {
            if pair.view == CompareView::Difference && view != CompareView::Difference {
                pair.difference.get_mut().take();
            }
            pair.view = view;
        }
    }

    pub(crate) fn compare_photos(&mut self, enabled: bool) {
        if enabled == self.pair.is_some() {
            return;
        }
        self.clear_previews();
        self.pair = enabled.then(Box::default);
    }

    pub(crate) fn set_compare_scale(&mut self, scale: CompareScale) {
        if let Some(pair) = &mut self.pair {
            pair.scale = scale;
        }
    }

    pub(super) fn view_size(&self) -> (u32, u32) {
        if self
            .pair
            .as_ref()
            .is_some_and(|p| p.view == CompareView::Side)
        {
            ((self.size.0 / 2).max(1), self.size.1)
        } else {
            self.size
        }
    }

    // Recompute Fit and Fill per pane. A manual percentage always means the
    // same source-to-screen pixel ratio, including the 100% inspection mode.
    fn reference_scale(&self, pair: &Pair, texture: &Texture, scale: f32) -> f32 {
        let size = self.view_size();
        let x = size.0 as f32 / texture.width;
        let y = size.1 as f32 / texture.height;
        match pair.scale {
            CompareScale::Fit => x.min(y),
            CompareScale::Fill => x.max(y),
            CompareScale::Pixels => scale,
        }
    }

    pub(crate) fn view_anchor(&self, scale: f32) -> Point {
        let Some(image) = self.image_size() else {
            return (0., 0.);
        };
        let (w, h) = extent(self.view_size(), image, scale);
        (self.pan.0 / w, self.pan.1 / h)
    }

    pub(crate) fn restore_anchor(&mut self, anchor: Point, scale: f32) {
        if let Some(image) = self.image_size() {
            let (w, h) = extent(self.view_size(), image, scale);
            self.pan = (anchor.0 * w, anchor.1 * h);
        }
    }

    // Transform a drag on A to B's viewport units. Also used twice for a
    // moving pinch so that its anchor stays fixed across Fit -> manual zoom.
    pub(crate) fn reference_delta(&self, delta: Point, scale: f32, manual: bool) -> Point {
        let (Some(pair), Some(image)) = (&self.pair, self.image_size()) else {
            return delta;
        };
        let Some(reference) = &pair.reference else {
            return delta;
        };
        let other = if manual {
            scale
        } else {
            self.reference_scale(pair, reference, scale)
        };
        (
            delta.0 * (image.0 as f32 * scale) / (reference.width * other),
            delta.1 * (image.1 as f32 * scale) / (reference.height * other),
        )
    }

    pub(crate) fn reference_can_pan(&self, zoom: f32) -> bool {
        let (Some(pair), Some((fit, _))) = (&self.pair, self.scales()) else {
            return false;
        };
        let Some(reference) = pair.reference.as_ref() else {
            return false;
        };
        let (w, h) = extent(
            self.view_size(),
            reference.dimensions(),
            self.reference_scale(pair, reference, zoom * fit),
        );
        w > 1.00001 || h > 1.00001
    }

    pub(super) fn clamp_pair_pan(&mut self, zoom: f32) {
        let (Some(pair), Some(current), Some((fit, _))) = (&self.pair, self.still(), self.scales())
        else {
            return;
        };
        let reference = pair.reference.as_ref().unwrap_or(current);
        let size = self.view_size();
        let scale = zoom * fit;
        let a = extent(
            size,
            reference.dimensions(),
            self.reference_scale(pair, reference, scale),
        );
        let b = extent(size, current.dimensions(), scale);
        let limit = |p: f32, a: f32, b: f32| {
            let outer = a.max(b);
            clamp_pan(outer, p * outer / b) * b / outer
        };
        self.pan = (limit(self.pan.0, a.0, b.0), limit(self.pan.1, a.1, b.1));
    }

    pub(super) fn current_pane_layout(&self, zoom: f32) -> Option<[f32; 4]> {
        let scale = zoom * self.scales()?.0;
        Some(self.pane_layout(
            self.pair.as_ref()?,
            self.still()?,
            scale,
            self.view_anchor(scale),
        ))
    }

    pub(super) fn view_pixels(&self) -> (f64, f64) {
        if self.pair.is_some() {
            let (w, h) = self.view_size();
            (f64::from(w), f64::from(h))
        } else {
            self.panel_pixels
        }
    }

    fn pane_layout(&self, pair: &Pair, texture: &Texture, scale: f32, anchor: Point) -> [f32; 4] {
        let size = self.view_size();
        if matches!(pair.scale, CompareScale::Fit) {
            fit_rect(size, self.view_pixels(), texture.dimensions())
        } else {
            projection(size, texture.dimensions(), scale, anchor)
        }
    }

    fn panes<'a>(
        &self,
        pair: &'a Pair,
        current: &'a Texture,
        zoom: f32,
    ) -> WinResult<[Pane<'a>; 2]> {
        let scale = self.scales().ok_or(E_POINTER)?.0 * zoom;
        let anchor = self.view_anchor(scale);
        let reference = pair.reference.as_ref().unwrap_or(current);
        Ok([
            (reference, self.reference_scale(pair, reference, scale)),
            (current, scale),
        ]
        .map(|(texture, scale)| Pane {
            texture,
            layout: self.pane_layout(pair, texture, scale, anchor),
        }))
    }

    fn pane_scene(&self, pane: Pane<'_>, clean: bool) -> Scene {
        Scene {
            size: self.view_size(),
            layout: pane.layout,
            controls: self.controls,
            split: None,
            clean,
            export: None,
        }
    }

    pub(crate) fn capture_comparison(
        &self,
        zoom: f32,
        point: (f64, f64),
        scale: (f32, f32),
    ) -> WinResult<Option<[analysis::Pending; 2]>> {
        let (Some(pair), Some(current)) = (&self.pair, self.still()) else {
            return Ok(None);
        };
        if pair.view == CompareView::Reference {
            return Ok(None);
        }
        let panes = self.panes(pair, current, zoom)?;
        let (width, height) = self.view_size();
        let x = (point.0 * f64::from(scale.0)).floor() + 0.5;
        let y = (point.1 * f64::from(scale.1)).floor() + 0.5;
        let mut points = [(x, y); 2];
        if pair.view == CompareView::Side {
            // Match relative source coordinates across unequal images. In
            // wipe/heat mode both probes instead address the same screen pixel.
            let offset = f64::from(self.size.0 - width);
            let index = usize::from(x >= offset);
            let x = if index == 1 { x - offset } else { x };
            if x >= f64::from(width) {
                return Ok(None);
            }
            let [w, h, left, top] = panes[index].layout.map(f64::from);
            let [u, v, ox, oy] = panes[1 - index].layout.map(f64::from);
            let (width, height) = (f64::from(width), f64::from(height));
            points[index] = (x, y);
            points[1 - index] = (
                (x - left * width) * u / w + ox * width,
                (y - top * height) * v / h + oy * height,
            );
        }
        let capture = |i: usize| {
            let pane = panes[i];
            self.capture_pane_pixel(pane.texture, self.pane_scene(pane, true), points[i])
        };
        let Some(a) = capture(0)? else {
            return Ok(None);
        };
        Ok(capture(1)?.map(|b| [a, b]))
    }

    pub(super) fn draw_pair(
        &self,
        pair: &Pair,
        current: &Texture,
        target: &ID3D11RenderTargetView,
        zoom: f32,
    ) -> WinResult<()> {
        let size = self.view_size();
        let panes = self.panes(pair, current, zoom)?;
        if pair.view == CompareView::Difference {
            return self.draw_difference(pair, panes, target);
        }
        // SAFETY: both scissored draws target the current back buffer.
        unsafe { self.context.ClearRenderTargetView(target, &[0.; 4]) };
        for (i, pane) in panes.into_iter().enumerate() {
            let (left, right, offset) = match pair.view {
                CompareView::Side => (0, size.0, if i == 0 { 0 } else { self.size.0 - size.0 }),
                CompareView::Wipe(position) => {
                    let edge = (position.clamp(0., 1.) * size.0 as f32).round() as u32;
                    if i == 0 {
                        (0, edge, 0)
                    } else {
                        (edge, size.0, 0)
                    }
                }
                CompareView::Reference if i == 0 => (0, size.0, 0),
                _ => continue,
            };
            if right <= left {
                continue;
            }
            self.render_clipped(
                target,
                pane.texture,
                self.pane_scene(pane, false),
                RECT {
                    left: left as i32,
                    top: 0,
                    right: right as i32,
                    bottom: size.1 as i32,
                },
                Some((-(offset as i32), 0)),
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::renderer::tests::{readback, readback_at};

    fn solid(width: u32, height: u32, rgb: [u8; 4]) -> Image {
        Image {
            width,
            height,
            has_alpha: false,
            pixels: Pixels::Rgba8(rgb.repeat((width * height) as usize)),
        }
    }

    // Output dither depends on the physical swap-chain coordinate.
    fn matches(pixel: [u16; 4], expected: [f32; 3]) -> bool {
        pixel[3] == 0x3c00
            && pixel[..3]
                .iter()
                .zip(expected)
                .all(|(&bits, value)| (samples::half(bits) - value).abs() <= 0.002 * value.max(1.))
    }

    #[test]
    fn compare_keeps_a_pinned_scissors_b_and_only_exports_the_selected_image() {
        let mut r = Renderer::new(81, 40).unwrap();
        r.controls.prefs.mode = crate::settings::Mode::Alternate;
        r.controls.display.white = 1.;
        let red = [1., 0., 0.];
        let green = [0., 1., 0.];
        let blue = [0., 0., 1.];
        r.load(&solid(80, 40, [255, 0, 0, 255])).unwrap();
        r.compare_photos(true);
        assert_eq!(r.scales(), Some((0.5, 1.)));
        let same = readback(&r).unwrap();
        assert!(matches(same[20 * 81 + 20], red));
        assert!(matches(same[20 * 81 + 61], red));
        r.load(&solid(40, 80, [0, 255, 0, 255])).unwrap();
        let fit = readback(&r).unwrap();
        assert_eq!(fit[20 * 81 + 20], same[20 * 81 + 20]);
        assert!(matches(fit[20 * 81 + 61], green));
        assert_eq!(fit[20 * 81 + 40], [0; 4]);
        assert_eq!(fit[20 * 81 + 41], [0; 4]);
        assert_eq!(fit[20], [0; 4]);
        r.set_compare_scale(CompareScale::Pixels);
        let enlarged = readback_at(&r, 3.).unwrap();
        for row in enlarged.as_chunks::<81>().0 {
            assert!(row[..40].iter().all(|&p| matches(p, red)));
            assert!(row[41..].iter().all(|&p| matches(p, green)));
        }
        r.load(&solid(32, 32, [0, 0, 255, 255])).unwrap();
        let next = readback(&r).unwrap();
        assert!(matches(next[20 * 81 + 20], red));
        assert!(matches(next[20 * 81 + 61], blue));
        let exported = r.sdr_bitmap().unwrap();
        assert_eq!((exported.width, exported.height), (32, 32));
        assert_eq!(&exported.pixels[..4], &[255, 0, 0, 255]);
        r.compare_photos(false);
        assert_eq!(r.scales(), Some((1.25, 81. / 32.)));
        let out = readback(&r).unwrap();
        assert!(matches(out[20 * 81 + 40], blue));
    }

    #[test]
    fn preserves_scrgb_on_a_and_sdr_on_b_in_the_same_frame() {
        let mut r = Renderer::new(70, 18).unwrap();
        r.controls.prefs.mode = crate::settings::Mode::Alternate;
        r.controls.display.white = 1.;
        r.load(&Image {
            width: 17,
            height: 9,
            has_alpha: false,
            pixels: Pixels::ScRgb(vec![[2., 4., 8., 1.]; 17 * 9]),
        })
        .unwrap();
        r.compare_photos(true);
        r.load(&solid(20, 11, [255; 4])).unwrap();
        let out = readback(&r).unwrap();
        let highlights = out[9 * 70 + 17];
        assert!(matches(highlights, [2., 4., 8.]), "{highlights:x?}");
        assert!(matches(out[9 * 70 + 52], [1.; 3]));
    }

    #[test]
    fn keep_relative_centre_across_photo_sizes_and_pan_a_when_b_fits() {
        let mut r = Renderer::new(120, 80).unwrap();
        r.load(&solid(300, 160, [255, 0, 0, 255])).unwrap();
        r.set_pan((0.5, -0.25));
        let center = r.view_anchor(1.);
        assert_eq!(center, (0.2, -0.125));
        r.load(&solid(600, 320, [0, 255, 0, 255])).unwrap();
        r.restore_anchor(center, 1.);
        assert_eq!(r.pan(), (1., -0.5));
        r.compare_photos(true);
        r.load(&solid(30, 40, [0, 0, 255, 255])).unwrap();
        r.set_compare_scale(CompareScale::Pixels);
        let p = r.reference_delta((0.5, 0.5), 1., false);
        r.set_pan(p);
        r.clamp_pair_pan(0.5);
        assert_eq!(r.pan(), p);
        assert_eq!(r.current_pane_layout(0.5).unwrap(), [0.5, 0.5, 0.25, 0.25]);
    }

    fn pair(w: u32, h: u32, a: &Image, b: &Image) -> Renderer {
        let mut r = Renderer::new(w, h).unwrap();
        r.controls.prefs.mode = crate::settings::Mode::Alternate;
        r.controls.display.white = 1.;
        r.load(a).unwrap();
        r.compare_photos(true);
        r.load(b).unwrap();
        r
    }

    #[test]
    fn wipe_scissors_physical_edges_and_peek_preserves_b_and_export() {
        let red = solid(60, 30, [255, 0, 0, 255]);
        let blue = solid(60, 30, [0, 0, 255, 255]);
        let mut r = pair(60, 30, &red, &blue);
        for position in [0., 0.25, 0.7, 1.] {
            let view = CompareView::Wipe(position);
            r.set_compare_view(view);
            assert_eq!(r.scales(), Some((1., 1.)));
            let edge = (60. * position).round() as usize;
            let frame = readback(&r).unwrap();
            for row in frame.as_chunks::<60>().0 {
                assert!(row[..edge].iter().all(|&p| matches(p, [1., 0., 0.])));
                assert!(row[edge..].iter().all(|&p| matches(p, [0., 0., 1.])));
            }
            r.set_compare_view(CompareView::Reference);
            assert!(
                readback(&r)
                    .unwrap()
                    .into_iter()
                    .all(|p| matches(p, [1., 0., 0.]))
            );
            assert_eq!(&r.sdr_bitmap().unwrap().pixels[..4], &[255, 0, 0, 255]);
            r.set_compare_view(view);
            assert_eq!(readback(&r).unwrap(), frame);
        }
        // Selecting the pinned file reuses the same immutable texture. A
        // later switch must pin that texture again, never the previous B.
        let a = r.take_reference().unwrap();
        let source = a.view.clone();
        let b = r.select_shared_reference(a).unwrap();
        assert_eq!(r.texture.as_ref().unwrap().view, source);
        assert!(r.select(b).is_none());
        assert_eq!(r.take_reference().unwrap().view, source);
    }

    #[test]
    fn difference_is_signed_equal_is_neutral_and_letterboxing_is_excluded() {
        let mut r = pair(
            64,
            48,
            &solid(64, 32, [0, 0, 0, 255]),
            &solid(32, 32, [255; 4]),
        );
        r.set_compare_view(CompareView::Difference);
        let frame = readback(&r).unwrap();
        let center = 24 * 64 + 32;
        assert_eq!(frame[32], [0; 4]);
        assert_eq!(frame[24 * 64], [0; 4]);
        let warm = frame[center].map(samples::half);
        assert!(warm[0] > warm[1] && warm[1] > warm[2], "{warm:?}");
        r.load(&solid(32, 32, [0, 0, 0, 255])).unwrap();
        let equal = readback(&r).unwrap()[center];
        assert_ne!(equal[3], 0);
        assert_eq!(&equal[..3], &[equal[0]; 3]);
        r.compare_photos(false);
        r.load(&solid(40, 40, [255; 4])).unwrap();
        r.compare_photos(true);
        r.load(&solid(40, 40, [0, 0, 0, 255])).unwrap();
        r.set_compare_view(CompareView::Difference);
        let cool = readback(&r).unwrap()[center].map(samples::half);
        assert!(cool[2] > cool[1] && cool[1] > cool[0], "{cool:?}");
        let saved = r.sdr_bitmap().unwrap();
        assert_eq!(&saved.pixels[..4], &[0, 0, 0, 255]);
        r.set_compare_view(CompareView::Side);
        assert!(r.pair.as_ref().unwrap().difference.borrow().is_none());
    }

    #[test]
    fn difference_covers_last_band_and_shares_preview_budget_between_panes() {
        // The final two rows require a second band. Both square source images
        // extend across the seam but leave a vertical border at each side.
        let mut r = pair(
            2048,
            1026,
            &solid(4, 4, [0, 0, 0, 255]),
            &solid(4, 4, [255; 4]),
        );
        r.set_compare_view(CompareView::Difference);
        let s = readback(&r).unwrap();
        let rows = s.as_chunks::<2048>().0;
        let expected = rows[0][1024];
        assert!(samples::half(expected[0]) > 0.5);
        for row in &rows[1023..] {
            assert_eq!(row[1024], expected);
            assert_eq!(row[0], [0; 4]);
        }
        let a = &r.pair.as_ref().unwrap().linear;
        assert!(a.cached_bytes() > 0 && r.linear.cached_bytes() > 0);
        assert!(a.cached_bytes() + r.linear.cached_bytes() <= PREVIEW_BUDGET);
        r.reserve_pair_preview(true, PREVIEW_BUDGET);
        assert_eq!(a.cached_bytes(), 0);
        assert!(r.linear.cached_bytes() > 0);
    }

    fn resolve(r: &Renderer, p: analysis::Pending) -> analysis::Sample {
        let start = std::time::Instant::now();
        loop {
            if let Some(frame) = r.poll_analysis(&p).unwrap() {
                return frame.pixel().unwrap();
            }
            assert!(start.elapsed().as_secs() < 5);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    #[test]
    fn pair_probe_matches_both_panes_at_fractional_dpi_and_ignores_heat_colors() {
        let source = Image {
            width: 32,
            height: 32,
            has_alpha: false,
            pixels: Pixels::ScRgb(vec![[4., 4., 4., 1.]; 32 * 32]),
        };
        let mut r = pair(128, 64, &source, &solid(64, 64, [255; 4]));
        for x in [8., 40.] {
            let requests = r
                .capture_comparison(1., (x, 12.), (2., 1.5))
                .unwrap()
                .unwrap();
            let [a, b] = requests.map(|p| resolve(&r, p));
            assert_eq!(a.0, [8, 9]);
            assert_eq!(b.0, [16, 18]);
            assert!((a.2 - 320.).abs() < 0.01, "{a:?}");
            assert!((b.2 - 80.).abs() < 0.01, "{b:?}");
        }
        for mode in [CompareView::Difference, CompareView::Wipe(0.3)] {
            r.set_compare_view(mode);
            readback(&r).unwrap();
            assert!(
                r.capture_comparison(1., (4., 12.), (2., 1.5))
                    .unwrap()
                    .is_none()
            );
            let [a, b] = r
                .capture_comparison(1., (24., 12.), (2., 1.5))
                .unwrap()
                .unwrap()
                .map(|p| resolve(&r, p));
            assert_eq!((a.0, b.0), ([8, 9], [16, 18]));
            assert!((b.2 - a.2 + 240.).abs() < 0.01);
        }
    }
}
