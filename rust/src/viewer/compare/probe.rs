//! Sample the same registered point in both undithered previews. Only two
//! FP16 pixels leave the GPU; slow copies are polled without blocking input.
use super::*;
use crate::renderer::analysis::{Pending, Sample};

type Point = (f64, f64);

#[derive(Default)]
pub(super) struct Probe {
    pointer: Rc<Cell<Option<Point>>>,
    last: Option<Point>,
    readback: Option<(Point, [Pending; 2])>,
    timer: Option<ComponentTimer>,
    pub(super) text: Option<String>,
}

fn readout((a, _, left): Sample, (b, _, right): Sample) -> String {
    let delta = right - left;
    format!(
        "A ({}, {})  {left:.2} nits    ·    B ({}, {})  {right:.2} nits    ·    Δ (B − A)  {delta:+.2} nits",
        a[0], a[1], b[0], b[1]
    )
}

impl Probe {
    fn reset(&mut self) {
        self.text = None;
        self.timer = None;
        self.readback = None;
        self.last = None;
    }

    fn update(
        &mut self,
        ctx: &ComponentContext<Viewer>,
        renderer: &Renderer,
        zoom: f32,
        scale: (f32, f32),
    ) {
        let Some(point) = self.pointer.get() else {
            self.reset();
            return;
        };
        self.timer = None;
        let retry =
            |ms| Some(ctx.set_timeout(Duration::from_millis(ms), Message::Pair(Update::Sample)));
        if let Some((old, [a, b])) = &self.readback {
            let sample = match (renderer.poll_analysis(a), renderer.poll_analysis(b)) {
                (Ok(Some(a)), Ok(Some(b))) => a.pixel().zip(b.pixel()),
                (Err(_), _) | (_, Err(_)) => None,
                _ => {
                    self.timer = retry(12);
                    return;
                }
            };
            self.text = sample.map(|(a, b)| readout(a, b));
            self.last = Some(*old);
            self.readback = None;
        } else if let Ok(Some(samples)) = renderer.capture_comparison(zoom, point, scale) {
            self.readback = Some((point, samples));
            self.timer = retry(12);
            return;
        } else {
            self.text = None;
            self.last = Some(point);
        }
        if self.last != Some(point) {
            self.timer = retry(20);
        } else {
            self.pointer.take();
        }
    }
}

impl Viewer {
    fn pair_probe(&self) -> Option<&Probe> {
        self.comparison.as_ref()?.tools.probe.as_ref()
    }

    pub(in crate::viewer) fn pair_sampler(
        &self,
        ctx: &ViewContext<Self>,
    ) -> Option<impl Fn(f64, f64) + use<>> {
        if self.peeking() || self.loading || self.page != Page::Image {
            return None;
        }
        let pointer = self.pair_probe()?.pointer.clone();
        let sender = ctx.sender();
        Some(move |x, y| {
            if pointer.replace(Some((x, y))).is_none() {
                _ = sender.send(Message::Pair(Update::Sample));
            }
        })
    }

    pub(in crate::viewer) fn pair_leave(
        &self,
        ctx: &ViewContext<Self>,
    ) -> Option<impl Fn() + use<>> {
        let pointer = self.pair_probe()?.pointer.clone();
        let sender = ctx.sender();
        Some(move || {
            pointer.take();
            _ = sender.send(Message::Pair(Update::Leave));
        })
    }

    pub(in crate::viewer) fn invalidate_pair_probe(&mut self) {
        if let Some(p) = self
            .comparison
            .as_mut()
            .and_then(|c| c.tools.probe.as_mut())
        {
            // Keep a stationary cursor useful across zoom and image changes.
            if p.pointer.get().is_none() {
                p.pointer.set(p.last);
            }
            p.reset();
        }
    }

    pub(in crate::viewer) fn sync_pair_probe(&mut self, ctx: &ComponentContext<Self>) {
        if self.loading || self.peeking() || self.page != Page::Image {
            return;
        }
        if let Some(p) = self
            .comparison
            .as_mut()
            .and_then(|c| c.tools.probe.as_mut())
            && p.pointer.get().is_some()
            && p.timer.is_none()
        {
            p.timer =
                Some(ctx.set_timeout(Duration::from_millis(32), Message::Pair(Update::Sample)));
        }
    }

    pub(super) fn update_pair_probe(&mut self, ctx: &ComponentContext<Self>, leave: bool) {
        let zoom = self.zoom();
        let Some(p) = self
            .comparison
            .as_mut()
            .and_then(|c| c.tools.probe.as_mut())
        else {
            return;
        };
        if leave || self.loading || self.page != Page::Image {
            p.reset();
        } else if let Some(r) = &self.renderer {
            p.update(ctx, r, zoom, self.viewport_scale);
        }
    }
}

#[test]
fn readout_shows_coordinates_and_signed_b_minus_a() {
    let sample = |n| ([10, 20], [0.; 3], n);
    assert!(readout(sample(80.), sample(210.)).contains("+130.00 nits"));
    assert!(readout(sample(100.), sample(80.)).contains("-20.00 nits"));
}
