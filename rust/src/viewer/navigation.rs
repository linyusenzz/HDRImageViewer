use super::*;
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

const IDLE: Duration = Duration::from_millis(2200);
const FADE: Duration = Duration::from_millis(160);

#[derive(PartialEq, Debug)]
pub(super) enum Wheel {
    Step(i32),
    Zoom,
    Pending,
}

#[derive(Default)]
pub(super) struct Navigation {
    wheel_delta: i32,
    origin: Rc<Cell<Option<(f64, f64)>>>,
    pub available: [bool; 2],
    pub visible: bool,
    pub immersive: bool,
    pub hover: bool,
    pub focused: bool,
    fading: bool,
    keyboard: bool,
    pressed: Rc<Cell<bool>>,
    timer: Option<ComponentTimer>,
    pointer: Rc<Cell<Option<(f64, f64)>>>,
    last_move: Rc<Cell<Option<Instant>>>,
}

impl Navigation {
    pub fn reset_wheel(&mut self) {
        self.wheel_delta = 0;
    }
    pub fn wheel(&mut self, delta: i32, ctrl: bool, zoom: bool) -> Wheel {
        if delta == 0 {
            return Wheel::Pending;
        }
        if ctrl || zoom {
            return Wheel::Zoom;
        }
        self.wheel_delta = self.wheel_delta.saturating_add(delta);
        if self.wheel_delta.unsigned_abs() < 120 {
            return Wheel::Pending;
        }
        // HomePage consumes the whole event, including any excess, for one step.
        let direction = -self.wheel_delta.signum();
        self.reset_wheel();
        Wheel::Step(direction)
    }
    pub fn set_top(&self, top: f64) {
        self.origin.set(Some((0., top)));
    }
    pub fn local_point(
        &self,
        position: windows::Foundation::Point,
        viewport: (f64, f64),
    ) -> Option<(f64, f64)> {
        // Wheel positions refer to the XAML island, including the title
        // bar. Until the first move use Reactor's 48 DIP title bar.
        let (x, y) = self.origin.get().unwrap_or((0., 48.));
        let point = (f64::from(position.X) - x, f64::from(position.Y) - y);
        ((0.0..viewport.0).contains(&point.0) && (0.0..viewport.1).contains(&point.1))
            .then_some(point)
    }

    pub fn update(&mut self, ctx: &ComponentContext<Viewer>, available: [bool; 2]) {
        let had_neighbour = self.available.iter().any(|&v| v);
        self.available = available;
        if available == [false; 2] && !self.immersive {
            self.pressed.set(false);
            self.visible = false;
            self.keyboard = false;
            self.fading = false;
            self.timer = None;
        } else if self.visible || !had_neighbour {
            self.show(ctx);
        }
    }

    pub fn show(&mut self, ctx: &ComponentContext<Viewer>) {
        if self.available == [false; 2] && !self.immersive {
            return;
        }
        self.visible = true;
        self.fading = false;
        self.last_move.set(Some(Instant::now()));
        self.timer = Some(ctx.set_timeout(IDLE, Message::HideArrows));
    }

    pub fn focus(&mut self, ctx: &ComponentContext<Viewer>, keyboard: bool) {
        self.keyboard = keyboard;
        if keyboard {
            self.timer = None;
        } else if self.visible {
            self.show(ctx);
        }
    }

    pub fn expire(&mut self, ctx: &ComponentContext<Viewer>) {
        if self.pressed.get() || self.keyboard || (self.immersive && (self.hover || self.focused)) {
            // Keep navigation visible while a mouse click is in flight. The
            // release can arrive after the idle timer on slow or remote input.
            // Reuse the normal idle interval instead of retrying every fade
            // frame. This matches the desktop viewer and avoids a timer loop
            // while a button is held down.
            self.timer = Some(ctx.set_timeout(IDLE, Message::HideArrows));
            return;
        }
        if self.fading {
            self.fading = false;
            self.timer = None;
        } else if let Some(last) = self.last_move.get()
            && last.elapsed() < IDLE
        {
            self.timer =
                Some(ctx.set_timeout(IDLE.saturating_sub(last.elapsed()), Message::HideArrows));
        } else {
            self.visible = false;
            self.fading = true;
            self.timer = Some(ctx.set_timeout(FADE, Message::HideArrows));
        }
    }

    pub fn overlay(
        &self,
        canvas: Border,
        ctx: &ViewContext<Viewer>,
        enabled: bool,
        light: bool,
        animate: bool,
    ) -> View {
        let mut content = vec![View::from(canvas)];
        let (bg, border, fg) = if light {
            (
                Color::argb(215, 249, 249, 249),
                Color::argb(28, 0, 0, 0),
                Color::argb(228, 0, 0, 0),
            )
        } else {
            (
                Color::argb(205, 38, 38, 40),
                Color::argb(32, 255, 255, 255),
                Color::argb(255, 255, 255, 255),
            )
        };
        for (i, alignment, icon, label, id) in [
            (
                0,
                HorizontalAlignment::Left,
                "\u{e76b}",
                tr!(NavPrevious),
                "SidePreviousImageButton",
            ),
            (
                1,
                HorizontalAlignment::Right,
                "\u{e76c}",
                tr!(NavNext),
                "SideNextImageButton",
            ),
        ] {
            if !enabled || !self.available[i] || (!self.visible && !self.fading) {
                continue;
            }
            let step = if i == 0 { -1 } else { 1 };
            let button = Button::new()
                .width(40.)
                .height(48.)
                .padding(0.)
                .is_enabled(self.visible)
                .background(bg)
                .automation_id(id)
                .automation_name(label)
                .content(FontIcon::new().glyph(icon).foreground(fg).font_size(16.))
                .on_click(ctx.callback(move |()| Message::Action(Action::Step(step))))
                .tooltip(label);
            let mut holder = Border::new()
                .margin(Thickness::xy(20., 0.))
                .horizontal_alignment(alignment)
                .vertical_alignment(VerticalAlignment::Center)
                .corner_radius(4.)
                .border_brush(border)
                .border_thickness(1.)
                .opacity(if self.visible { 1. } else { 0. })
                .is_hit_test_visible(self.visible)
                .capture_pointer_on_press(true)
                .on_got_focus(ctx.callback(|e: FocusEventInfo| {
                    Message::ArrowFocus(e.state == ElementFocusState::Keyboard)
                }))
                .on_lost_focus(ctx.callback(|_: FocusEventInfo| Message::ArrowFocus(false)))
                .content(button);
            let pressed = self.pressed.clone();
            let released = pressed.clone();
            let canceled = pressed.clone();
            let lost = pressed.clone();
            holder = holder
                .on_pointer_pressed(RoutedCallback::new(move |p: PointerEventInfo| {
                    if p.is_left_button_pressed {
                        pressed.set(true);
                    }
                    false
                }))
                .on_pointer_released(RoutedCallback::new(move |_: PointerEventInfo| {
                    released.set(false);
                    false
                }))
                .on_pointer_canceled(move || canceled.set(false))
                .on_pointer_capture_lost(move || lost.set(false));
            if animate {
                holder = holder.opacity_transition(FADE);
            }
            content.push(holder.into());
        }

        // Pointer events may arrive hundreds of times a second. Record the
        // time in place and let a single idle timer decide when to fade.
        let origin = self.origin.clone();
        let pointer = self.pointer.clone();
        let last = self.last_move.clone();
        let wake = !self.visible && (self.immersive || self.available != [false; 2]);
        let sender = ctx.sender();
        Border::new()
            .automation_id("CanvasContextMenuOwner")
            .on_pointer_moved(move |p: PointerEventInfo| {
                origin.set(Some((p.window_x - p.x, p.window_y - p.y)));
                let point = Some((p.window_x, p.window_y));
                if pointer.replace(point) != point {
                    last.set(Some(Instant::now()));
                    if wake {
                        _ = sender.send(Message::ShowArrows);
                    }
                }
            })
            .content(Grid::new().children(content))
            .into()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use windows::Foundation::Point;
    #[test]
    fn wheel_accumulates_partial_notches_and_control_zooms() {
        let mut nav = Navigation::default();
        assert_eq!(nav.wheel(30, false, false), Wheel::Pending);
        assert_eq!(nav.wheel(90, false, false), Wheel::Step(-1));
        assert_eq!(nav.wheel(-90, false, false), Wheel::Pending);
        assert_eq!(nav.wheel(120, true, false), Wheel::Zoom);
        assert_eq!(nav.wheel(-30, false, false), Wheel::Step(1));
        assert_eq!(nav.wheel(-120, false, true), Wheel::Zoom);
        assert_eq!(nav.wheel(0, true, true), Wheel::Pending);
    }

    #[test]
    fn a_single_wheel_event_cannot_skip_images_or_leave_a_remainder() {
        let mut nav = Navigation::default();
        assert_eq!(nav.wheel(-240, false, false), Wheel::Step(1));
        assert_eq!(nav.wheel(180, false, false), Wheel::Step(-1));
        assert_eq!(nav.wheel(60, false, false), Wheel::Pending);
        assert_eq!(nav.wheel(-60, false, false), Wheel::Pending);
        assert_eq!(nav.wheel(i32::MIN, false, false), Wheel::Step(1));
    }

    #[test]
    fn wheel_excludes_inspector_toolbar_and_title() {
        let nav = Navigation::default();
        let local = |x, y| nav.local_point(Point { X: x, Y: y }, (816., 655.));
        assert_eq!(local(408., 359.), Some((408., 311.)));
        assert_eq!(local(968., 201.), None);
        assert_eq!(local(398., 707.), None);
        assert_eq!(local(408., 24.), None);
        nav.origin.set(Some((20., 0.)));
        assert_eq!(local(408., 24.), Some((388., 24.)));
    }
}
