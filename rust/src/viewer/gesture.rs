//! Coordinates are in canvas DIPs. Keep a pinch anchored to its moving
//! midpoint, even when the two pointer updates arrive in separate messages.
use super::*;
type Point = (f64, f64);
const PAN_THRESHOLD: f64 = 3.;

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
                if self.points.is_empty() {
                    self.pan_origin = None;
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

impl Viewer {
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
        if let Some(scale) = motion.scale {
            self.zoom_around(scale as f32, motion.from, motion.to)?;
        } else if self.zoom() > 1.
            && let Some(renderer) = &mut self.renderer
        {
            renderer.pan_by(
                ((motion.to.0 - motion.from.0) / self.viewport.0) as f32,
                ((motion.to.1 - motion.from.1) / self.viewport.1) as f32,
            );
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
}
