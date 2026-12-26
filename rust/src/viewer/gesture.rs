//! Coordinates are in canvas DIPs. Keep a pinch anchored to its moving
//! midpoint, even when the two pointer updates arrive in separate messages.
use super::*;
type Point = (f64, f64);
const PAN_THRESHOLD: f64 = 3.;

// Store the latest sample for each of the two contacts supported by
// Contacts. Crop and divider drags are absolute and only need one slot.
type Sample = (u32, Point);

#[derive(Default)]
pub(super) struct Moves {
    active: Cell<[Option<u32>; 2]>,
    contacts: [Cell<Option<Sample>>; 2],
    pub observing: Cell<bool>,
    pub sampled: Cell<bool>,
    pub crop: Cell<Option<Point>>,
    pub split: Cell<Option<f32>>,
    pub pair_divider: Cell<Option<f32>>,
}

impl Moves {
    pub fn pending(&self) -> bool {
        self.crop.get().is_some()
            || self.split.get().is_some()
            || self.pair_divider.get().is_some()
            || self.contacts.iter().any(|p| p.get().is_some())
    }

    // Snapshot moves in the event callback. By the time the message is
    // dispatched, a newer sample may already belong to a different gesture.
    pub fn transition(&self, contact: Contact) -> impl Iterator<Item = Contact> + use<> {
        let mut active = self.active.get();
        match contact {
            Contact::Down(id, _) if !active.contains(&Some(id)) => {
                if let Some(slot) = active.iter_mut().find(|slot| slot.is_none()) {
                    *slot = Some(id);
                }
            }
            Contact::Up(id) => {
                if let Some(i) = active.iter().position(|&p| p == Some(id)) {
                    active[i] = None;
                }
            }
            Contact::Cancel => active = [None; 2],
            _ => {}
        }
        self.active.set(active);
        self.take().chain(std::iter::once(contact))
    }

    pub fn record(&self, id: u32, point: Point) -> bool {
        let Some(i) = self.active.get().iter().position(|&p| p == Some(id)) else {
            return false;
        };
        let wake = !self.observing.get() && !self.pending();
        self.contacts[i].set(Some((id, point)));
        wake
    }

    pub fn take(&self) -> impl Iterator<Item = Contact> + use<> {
        let points = self.contacts.each_ref().map(Cell::take);
        points
            .into_iter()
            .flatten()
            .map(|(id, point)| Contact::Move(id, point))
    }
}

pub enum Contact {
    Down(u32, Point),
    Move(u32, Point),
    Up(u32),
    Cancel,
}

#[derive(Default)]
pub(super) struct Contacts {
    points: Vec<(u32, Point)>,
    pan_origin: Option<Point>,
    // Keep a drag/pinch in its starting pane if it crosses the divider.
    origin_x: f64,
}

#[derive(Debug, PartialEq)]
struct Motion {
    from: Point,
    to: Point,
    scale: Option<f64>,
}

fn midpoint(a: Point, b: Point) -> Point {
    ((a.0 + b.0) / 2., (a.1 + b.1) / 2.)
}
fn distance(a: Point, b: Point) -> f64 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

impl Contacts {
    fn update(&mut self, contact: Contact, pinch: bool) -> Option<Motion> {
        match contact {
            Contact::Down(id, p) => {
                self.points.retain(|v| v.0 != id);
                if self.points.len() < 2 {
                    self.pan_origin = self.points.is_empty().then_some(p);
                    self.origin_x = self.points.first().map_or(p.0, |&(_, q)| midpoint(p, q).0);
                    self.points.push((id, p));
                }
            }
            Contact::Move(id, to) => {
                let i = self.points.iter().position(|v| v.0 == id)?;
                // Even a sub-threshold move changes the anchor for a second finger.
                let mut from = std::mem::replace(&mut self.points[i].1, to);
                if to == from {
                    return None;
                }
                if self.points.len() == 1 {
                    if let Some(origin) = self.pan_origin {
                        if (to.0 - origin.0).abs() < PAN_THRESHOLD
                            && (to.1 - origin.1).abs() < PAN_THRESHOLD
                        {
                            return None;
                        }
                        from = origin;
                        self.pan_origin = None;
                    }
                    return Some(Motion {
                        from,
                        to,
                        scale: None,
                    });
                }
                let other = self.points[1 - i].1;
                let old = distance(from, other);
                let new = distance(to, other);
                // Crossing fingers must not cause an unbounded zoom jump.
                if pinch && old >= 4. && new >= 4. {
                    return Some(Motion {
                        from: midpoint(from, other),
                        to: midpoint(to, other),
                        scale: Some(new / old),
                    });
                }
            }
            Contact::Up(id) => {
                self.points.retain(|v| v.0 != id);
                match self.points.as_slice() {
                    [] => self.pan_origin = None,
                    [(_, p)] => self.origin_x = p.0,
                    _ => {}
                }
            }
            Contact::Cancel => {
                self.points.clear();
                self.pan_origin = None;
            }
        }
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum TouchpadAction {
    Ignore,
    Pinch(i32),
    Pan(f64, f64),
    MouseWheel,
    RightWheelZoom(i32),
}

/// Classify a wheel event when precision touchpad gestures are enabled or disabled.
/// - A held right button zooms independently of the mouse wheel preference.
/// - Precision touchpad pinch (`ctrl == true`) is gated by `pinch_enabled`.
/// - Precision touchpad 2-finger scroll pans the image when zoomed (`zoom > 1.0`) and
///   `pinch_enabled` is true; otherwise vertical scroll falls through to normal wheel behavior.
pub(super) fn classify_wheel(
    event: crate::wheel::WheelEvent,
    pinch_enabled: bool,
    zoomed: bool,
) -> TouchpadAction {
    if event.delta == 0 {
        return TouchpadAction::Ignore;
    }
    if event.touchpad {
        if event.ctrl {
            return if pinch_enabled {
                TouchpadAction::Pinch(event.delta)
            } else {
                TouchpadAction::Ignore
            };
        }
        if zoomed && pinch_enabled {
            let dips = f64::from(event.delta) * 0.6;
            return if event.horizontal {
                TouchpadAction::Pan(-dips, 0.)
            } else {
                TouchpadAction::Pan(0., dips)
            };
        }
        if event.horizontal {
            return TouchpadAction::Ignore;
        }
        return TouchpadAction::MouseWheel;
    }
    if event.horizontal {
        return TouchpadAction::Ignore;
    }
    if event.right_zoom() {
        return TouchpadAction::RightWheelZoom(event.delta);
    }
    TouchpadAction::MouseWheel
}

impl Viewer {
    pub(super) fn pan_touchpad(&mut self, dx: f64, dy: f64, x: f64) -> Result<(), String> {
        if self.current.is_none() || self.viewport.0 <= 0. || self.viewport.1 <= 0. {
            return Ok(());
        }
        self.interrupt_zoom();
        let (dx, dy) = self.drag_delta(dx, dy, x < self.viewport.0 / 2.);
        if self.can_pan()
            && let Some(renderer) = &mut self.renderer
        {
            self.locked_anchor = None;
            renderer.pan_by(dx, dy);
            self.draw()?;
        }
        Ok(())
    }

    pub(super) fn contact(
        &mut self,
        ctx: &ComponentContext<Self>,
        contact: Contact,
    ) -> Result<(), String> {
        if matches!(contact, Contact::Down(..)) {
            self.navigation.show(ctx);
        }
        let Some(motion) = self.contacts.update(contact, self.controls.prefs.pinch) else {
            return Ok(());
        };
        if self.current.is_none() || self.viewport.0 <= 0. || self.viewport.1 <= 0. {
            return Ok(());
        }
        self.interrupt_zoom();
        let left = self.contacts.origin_x < self.viewport.0 / 2.;
        if let Some(scale) = motion.scale {
            self.zoom_around(scale as f32, motion.from, motion.to, left)?;
        } else if self.can_pan() {
            let (dx, dy) = self.drag_delta(
                motion.to.0 - motion.from.0,
                motion.to.1 - motion.from.1,
                left,
            );
            if let Some(renderer) = &mut self.renderer {
                self.locked_anchor = None;
                renderer.pan_by(dx, dy);
            }
            self.draw()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Contact::*;

    #[test]
    fn compare_drag_and_pinch_stay_in_the_starting_pane() {
        let mut c = Contacts::default();
        c.update(Down(1, (30., 50.)), true);
        c.update(Move(1, (80., 50.)), true);
        assert_eq!(c.origin_x, 30.);
        c.update(Down(2, (70., 50.)), true);
        c.update(Move(1, (10., 50.)), true);
        assert_eq!(c.origin_x, 75.);
        c.update(Up(2), true);
        assert_eq!(c.origin_x, 10.);
    }

    #[test]
    fn high_rate_moves_keep_both_contacts_and_wake_only_once() {
        let moves = Moves::default();
        for id in [42, 7, 3] {
            assert_eq!(moves.transition(Down(id, (0., 0.))).count(), 1);
        }
        assert!(!moves.record(3, (0., 0.)));
        assert!(moves.record(42, (0., 0.)));
        for i in 1..1000 {
            assert!(!moves.record(42, (i as f64, 1.)));
            assert!(!moves.record(7, (2., i as f64)));
        }
        let mut samples = moves.take();
        assert!(matches!(samples.next(), Some(Move(42, (999., 1.)))));
        assert!(matches!(samples.next(), Some(Move(7, (2., 999.)))));
        assert!(samples.next().is_none());
        assert!(!moves.pending());
        moves.observing.set(true);
        assert!(!moves.record(7, (3., 4.)));
        assert!(moves.pending());
    }

    #[test]
    fn pending_pan_precedes_pinch_even_if_events_queue_before_dispatch() {
        let moves = Moves::default();
        let mut c = Contacts::default();
        let down = moves.transition(Down(1, (0., 0.)));
        assert!(moves.record(1, (30., 0.)));
        let pinch = moves.transition(Down(2, (100., 0.)));
        assert!(moves.record(2, (170., 0.)));
        let up = moves.transition(Up(2));
        let mut motions = down
            .chain(pinch)
            .chain(up)
            .filter_map(|p| c.update(p, true));
        let pan = motions.next().unwrap();
        assert_eq!((pan.to, pan.scale), ((30., 0.), None));
        assert_eq!(motions.next().unwrap().scale, Some(2.));
        assert!(motions.next().is_none());
        assert!(!moves.record(2, (10., 0.)));
        assert!(!moves.pending());
    }

    #[test]
    fn pan_starts_at_three_dips_on_either_axis_and_includes_the_first_move() {
        let mut c = Contacts::default();
        for to in [(23., 22.), (20., 17.)] {
            c.update(Down(1, (20., 20.)), true);
            assert_eq!(c.update(Move(1, (21., 20.)), true), None);
            assert_eq!(c.update(Move(1, (22.5, 17.5)), true), None);
            assert_eq!(
                c.update(Move(1, to), true),
                Some(Motion {
                    from: (20., 20.),
                    to,
                    scale: None
                })
            );
            let next = (to.0 + 0.5, to.1);
            assert_eq!(c.update(Move(1, next), true).unwrap().from, to);
            c.update(Up(1), true);
        }
    }

    #[test]
    fn pinch_uses_latest_contact_and_continues_panning_after_release() {
        let mut c = Contacts::default();
        c.update(Down(1, (10., 10.)), true);
        assert_eq!(c.update(Move(1, (12., 10.)), true), None);
        c.update(Down(2, (32., 10.)), true);
        assert_eq!(
            c.update(Move(2, (33., 10.)), true),
            Some(Motion {
                from: (22., 10.),
                to: (22.5, 10.),
                scale: Some(1.05)
            })
        );
        c.update(Up(2), true);
        assert_eq!(
            c.update(Move(1, (13., 10.)), true).unwrap().from,
            (12., 10.)
        );
    }

    #[test]
    fn translate_zoom_release_and_cancel() {
        let mut c = Contacts::default();
        c.update(Down(1, (100., 200.)), true);
        assert_eq!(c.update(Move(1, (120., 200.)), true).unwrap().scale, None);
        c.update(Down(2, (220., 200.)), true);
        assert_eq!(
            c.update(Move(2, (320., 200.)), true),
            Some(Motion {
                from: (170., 200.),
                to: (220., 200.),
                scale: Some(2.)
            })
        );
        assert_eq!(
            c.update(Move(1, (220., 200.)), true).unwrap().scale,
            Some(0.5)
        );
        c.update(Up(1), true);
        assert_eq!(c.update(Move(2, (290., 200.)), true).unwrap().scale, None);
        c.update(Cancel, true);
        assert_eq!(c.update(Move(2, (280., 200.)), true), None);
    }
    #[test]
    fn disabled_pinching_extra_contacts_and_crossing_are_ignored() {
        let mut c = Contacts::default();
        c.update(Down(1, (10., 10.)), false);
        c.update(Down(2, (40., 10.)), false);
        c.update(Down(3, (60., 10.)), false);
        assert_eq!(c.update(Move(2, (30., 10.)), false), None);
        assert_eq!(c.update(Move(3, (25., 10.)), true), None);
        assert_eq!(c.update(Move(2, (10., 10.)), true), None);
        assert_eq!(c.update(Move(2, (70., 10.)), true), None);
    }

    #[test]
    fn right_wheel_zooms_without_reclassifying_touchpad_or_tilt() {
        use crate::wheel::WheelEvent;
        let wheel = WheelEvent {
            delta: -30,
            horizontal: false,
            ctrl: false,
            right_pressed: true,
            touchpad: false,
            position: Default::default(),
        };
        for pinch in [false, true] {
            assert_eq!(
                classify_wheel(wheel, pinch, false),
                TouchpadAction::RightWheelZoom(-30)
            );
            let up = WheelEvent {
                delta: 120,
                ctrl: true,
                ..wheel
            };
            assert_eq!(
                classify_wheel(up, pinch, true),
                TouchpadAction::RightWheelZoom(120)
            );
        }
        for ignored in [
            WheelEvent {
                horizontal: true,
                ..wheel
            },
            WheelEvent { delta: 0, ..wheel },
        ] {
            assert_eq!(classify_wheel(ignored, true, true), TouchpadAction::Ignore);
        }
        let pad = WheelEvent {
            touchpad: true,
            ctrl: true,
            ..wheel
        };
        assert_eq!(classify_wheel(pad, true, true), TouchpadAction::Pinch(-30));
        assert_eq!(classify_wheel(pad, false, true), TouchpadAction::Ignore);
    }

    #[test]
    fn touchpad_pinch_and_two_finger_pan_respect_setting_without_breaking_mouse() {
        use crate::wheel::WheelEvent;
        let pt = windows::Foundation::Point { X: 100., Y: 100. };
        let pinch = WheelEvent {
            delta: 30,
            horizontal: false,
            ctrl: true,
            touchpad: true,
            right_pressed: false,
            position: pt,
        };
        assert_eq!(
            classify_wheel(pinch, true, false),
            TouchpadAction::Pinch(30)
        );
        assert_eq!(classify_wheel(pinch, false, false), TouchpadAction::Ignore);

        let mouse_ctrl = WheelEvent {
            delta: 120,
            horizontal: false,
            ctrl: true,
            touchpad: false,
            right_pressed: false,
            position: pt,
        };
        assert_eq!(
            classify_wheel(mouse_ctrl, false, false),
            TouchpadAction::MouseWheel
        );

        let h_pan = WheelEvent {
            delta: 40,
            horizontal: true,
            ctrl: false,
            touchpad: true,
            right_pressed: false,
            position: pt,
        };
        assert_eq!(
            classify_wheel(h_pan, true, true),
            TouchpadAction::Pan(-24., 0.)
        );
        assert_eq!(classify_wheel(h_pan, false, true), TouchpadAction::Ignore);
        assert_eq!(classify_wheel(h_pan, true, false), TouchpadAction::Ignore);
    }
}
