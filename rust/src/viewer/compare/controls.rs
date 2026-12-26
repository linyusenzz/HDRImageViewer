use super::*;
use windows::Win32::UI::{
    Input::KeyboardAndMouse::GetAsyncKeyState, WindowsAndMessaging::GetForegroundWindow,
};

pub(in crate::viewer) const PEEK_KEY: u32 = 0xdc; // VK_OEM_5

pub(in crate::viewer) fn peek_key(key: KeyEventInfo) -> bool {
    key.key.0 == PEEK_KEY && key.modifiers == InputModifiers::NONE
}

pub enum Update {
    View(CompareView),
    Divider(f32),
    Peek(bool),
    CheckKey,
    Probe,
    Sample,
    Leave,
}

struct Peek {
    anchor: (f32, f32),
    timer: ComponentTimer,
}

#[derive(Default)]
pub(super) struct PairTools {
    view: CompareView,
    peek: Option<Peek>,
    divider: Rc<Cell<Option<u32>>>,
    pub(super) probe: Option<probe::Probe>,
}

fn key_still_down(window: isize) -> bool {
    // KeyUp is normally immediate. A window switch, modal dialog or a
    // handled key-up in a child control must not leave A stuck on screen.
    // SAFETY: read-only calls, no input injection or changes to activation.
    unsafe {
        window != 0
            && GetForegroundWindow().0 as isize == window
            && GetAsyncKeyState(PEEK_KEY as i32) < 0
    }
}

impl Viewer {
    pub(super) fn pair_view(&self) -> Option<CompareView> {
        self.comparison.as_ref().map(|pair| {
            if pair.tools.peek.is_some() {
                CompareView::Reference
            } else {
                pair.tools.view
            }
        })
    }

    pub(in crate::viewer) fn peeking(&self) -> bool {
        self.pair_view() == Some(CompareView::Reference)
    }

    pub(in crate::viewer) fn can_fallback_from_difference(&self) -> bool {
        self.pair_view() == Some(CompareView::Difference)
            && self.renderer.as_ref().is_some_and(|r| !r.device_lost())
    }

    pub(in crate::viewer) fn fallback_from_difference(&mut self) -> Result<(), String> {
        let anchor = self.view_anchor().unwrap_or_default();
        self.comparison.as_mut().unwrap().tools.view = CompareView::Side;
        self.project_pair(CompareView::Side, anchor)?;
        self.error = Some(tr!(PairHeatFailed).into());
        Ok(())
    }

    fn project_pair(&mut self, view: CompareView, anchor: (f32, f32)) -> Result<(), String> {
        self.moves.pair_divider.take();
        if let Some(r) = &mut self.renderer {
            r.set_compare_view(view);
        }
        self.restore_view_anchor(anchor);
        self.draw()
    }

    pub(in crate::viewer) fn update_pair(
        &mut self,
        ctx: &ComponentContext<Self>,
        update: Update,
    ) -> Result<(), String> {
        let Some(pair) = &mut self.comparison else {
            return Ok(());
        };
        let tools = &mut pair.tools;
        let timer = || ctx.set_timeout(Duration::from_millis(50), Message::Pair(Update::CheckKey));
        let (mode, restore) = match update {
            Update::Peek(true)
                if tools.peek.is_none()
                    && self.page == Page::Image
                    && !self.loading
                    && !self.file_actions.busy()
                    && !self.file_actions.modal() =>
            {
                let Some(anchor) = self.view_anchor() else {
                    return Ok(());
                };
                self.comparison.as_mut().unwrap().tools.peek = Some(Peek {
                    anchor,
                    timer: timer(),
                });
                (CompareView::Reference, Some(anchor))
            }
            Update::CheckKey if key_still_down(self.window) => {
                if let Some(peek) = &mut tools.peek {
                    peek.timer = timer();
                }
                return Ok(());
            }
            Update::CheckKey | Update::Peek(false) => {
                let Some(peek) = tools.peek.take() else {
                    return Ok(());
                };
                (tools.view, Some(peek.anchor))
            }
            Update::Peek(true) => return Ok(()),
            _ if tools.peek.is_some() => return Ok(()),
            Update::View(view) => {
                tools.view = view;
                tools.divider.take();
                self.error = None;
                _ = self.canvas.request_focus();
                (view, None)
            }
            Update::Divider(x) if matches!(tools.view, CompareView::Wipe(_)) => {
                tools.view = CompareView::Wipe(x.clamp(0., 1.));
                (tools.view, None)
            }
            Update::Divider(_) => return Ok(()),
            Update::Probe => {
                tools.probe = if tools.probe.is_none() {
                    Some(probe::Probe::default())
                } else {
                    None
                };
                _ = self.canvas.request_focus();
                return Ok(());
            }
            Update::Sample | Update::Leave => {
                self.update_pair_probe(ctx, matches!(update, Update::Leave));
                return Ok(());
            }
        };
        let anchor = restore.or_else(|| self.view_anchor()).unwrap_or_default();
        self.project_pair(mode, anchor)
    }

    pub(super) fn pair_separator(
        &self,
        ctx: &ViewContext<Self>,
        pair: &Comparison,
        mode: CompareView,
    ) -> View {
        let CompareView::Wipe(x) = mode else {
            return Border::new()
                .width(if mode == CompareView::Side { 1. } else { 0. })
                .horizontal_alignment(HorizontalAlignment::Center)
                .is_hit_test_visible(false)
                .background(ThemeBrush::CardStroke)
                .into();
        };
        let width = self.viewport.0.max(1.);
        let id = pair.tools.divider.clone();
        let pressed = id.clone();
        let released = id.clone();
        let lost = id.clone();
        let canceled = id.clone();
        let moves = self.moves.clone();
        let sender = ctx.sender();
        Border::new()
            .automation_id("PairDivider")
            .automation_name(tr!(PairWipe))
            .horizontal_alignment(HorizontalAlignment::Left)
            .width(32.)
            .margin(Thickness::new(f64::from(x) * width - 16., 0., 0., 0.))
            .capture_pointer_on_press(true)
            .background(Color::argb(1, 0, 0, 0))
            .on_double_tapped(ctx.callback(|()| Message::Pair(Update::Divider(0.5))))
            .on_pointer_pressed(RoutedCallback::new(move |p: PointerEventInfo| {
                if p.is_left_button_pressed && p.capture_succeeded == Some(true) {
                    pressed.set(Some(p.pointer_id));
                    return true;
                }
                false
            }))
            .on_pointer_released(RoutedCallback::new(move |p: PointerEventInfo| {
                if released.get() == Some(p.pointer_id) {
                    released.take();
                    return true;
                }
                false
            }))
            .on_pointer_capture_lost(move || {
                lost.take();
            })
            .on_pointer_canceled(move || {
                canceled.take();
            })
            .on_pointer_moved(move |p: PointerEventInfo| {
                if id.get() == Some(p.pointer_id) && p.is_left_button_pressed {
                    let pos = (p.window_x / width).clamp(0., 1.) as f32;
                    if moves.pair_divider.replace(Some(pos)).is_none() && !moves.observing.get() {
                        _ = sender.send(Message::RequestFrame);
                    }
                }
            })
            .content(
                Grid::new().children((
                    Border::new()
                        .horizontal_alignment(HorizontalAlignment::Center)
                        .width(3.)
                        .background(Color::argb(145, 0, 0, 0)),
                    Border::new()
                        .horizontal_alignment(HorizontalAlignment::Center)
                        .width(1.)
                        .background(Color::argb(235, 255, 255, 255)),
                    Border::new()
                        .height(32.)
                        .corner_radius(16.)
                        .vertical_alignment(VerticalAlignment::Center)
                        .border_brush(Color::argb(223, 255, 255, 255))
                        .border_thickness(1.)
                        .background(Color::argb(236, 30, 30, 32))
                        .content(
                            TextBlock::new()
                                .text("‹  ›")
                                .font_size(19.)
                                .foreground(Color::argb(255, 255, 255, 255))
                                .vertical_alignment(VerticalAlignment::Center)
                                .horizontal_alignment(HorizontalAlignment::Center),
                        ),
                )),
            )
            .into()
    }

    pub(super) fn pair_buttons(
        &self,
        ctx: &ViewContext<Self>,
        pair: &Comparison,
        mode: CompareView,
    ) -> StackPanel {
        let wide = self.viewport.0 >= 820.;
        let button = |id: &'static str,
                      title: &'static str,
                      short: &'static str,
                      active: bool,
                      view: Option<CompareView>| {
            Button::new()
                .automation_id(id)
                .automation_name(title)
                .style(if active {
                    ButtonStyle::Accent
                } else {
                    ButtonStyle::Subtle
                })
                .height(32.)
                .min_width(36.)
                .padding(Thickness::xy(6., 0.))
                .content(short)
                .on_click(
                    ctx.callback(move |()| Message::Pair(view.map_or(Update::Probe, Update::View))),
                )
                .tooltip(title)
        };
        StackPanel::new()
            .orientation(Orientation::Horizontal)
            .horizontal_alignment(HorizontalAlignment::Center)
            .spacing(3.)
            .children((
                button(
                    "PairSideButton",
                    tr!(PairSide),
                    if wide { tr!(PairSide) } else { "A B" },
                    mode == CompareView::Side,
                    Some(CompareView::Side),
                ),
                button(
                    "PairWipeButton",
                    tr!(PairWipe),
                    if wide { tr!(PairWipeShort) } else { "A│B" },
                    matches!(mode, CompareView::Wipe(_)),
                    Some(CompareView::Wipe(0.5)),
                ),
                button(
                    "PairHeatButton",
                    tr!(PairDifference),
                    if wide { tr!(PairHeatShort) } else { "ΔY" },
                    mode == CompareView::Difference,
                    Some(CompareView::Difference),
                ),
                button(
                    "PairProbeButton",
                    tr!(PairProbe),
                    if wide { tr!(PairProbeShort) } else { "⊕" },
                    pair.tools.probe.is_some(),
                    None,
                ),
            ))
    }
}
