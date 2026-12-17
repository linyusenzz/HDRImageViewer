//! Coordinates are in canvas DIPs. Keep a pinch anchored to its moving
//! midpoint, even when the two pointer updates arrive in separate messages.
use super::*;
type Point = (f64, f64);
pub enum Contact {
    Down(u32, Point),
    Move(u32, Point),
    Up(u32),
    Cancel,
}

#[derive(Default)]
pub(super) struct Contacts(Vec<(u32, Point)>);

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
                self.0.retain(|v| v.0 != id);
                if self.0.len() < 2 {
                    self.0.push((id, p));
                }
            }
            Contact::Move(id, to) => {
                let i = self.0.iter().position(|v| v.0 == id)?;
                let from = std::mem::replace(&mut self.0[i].1, to);
                if to == from {
                    return None;
                }
                if self.0.len() == 1 {
                    return Some(Motion {
                        from,
                        to,
                        scale: None,
                    });
                }
                let other = self.0[1 - i].1;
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
            Contact::Up(id) => self.0.retain(|v| v.0 != id),
            Contact::Cancel => self.0.clear(),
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
