//! User bindings are resolved once at the window and passed down the
//! existing focus filter. Fixed file, accessibility and navigation keys
//! are independent of the optional aliases.
use super::*;
use crate::settings::Shortcuts;

fn commands() -> [(&'static str, Action); 12] {
    [
        (tr!(ComparePhotos), Action::ComparePhotos),
        (tr!(LockView), Action::LockView),
        (tr!(Strip), Action::Filmstrip(None)),
        (tr!(ViewerSidebar), Action::Inspector),
        (tr!(InspectorHdrDisplayMode), Action::GainMode),
        (tr!(ToolbarFullScreen), Action::Fullscreen),
        (tr!(ViewerCommandAnalysis), Action::Analysis),
        (tr!(ViewerCommandCrop), Action::Crop),
        (
            tr!(ViewerCommandExport),
            Action::File(actions::Command::Export),
        ),
        (tr!(ViewerCommandBatch), Action::Batch),
        (tr!(NavPrevious), Action::Step(-1)),
        (tr!(NavNext), Action::Step(1)),
    ]
}

pub(super) fn resolve(bindings: Shortcuts, key: KeyEventInfo) -> Option<Action> {
    fixed_shortcut(key).or_else(|| {
        let chord = Shortcuts::chord(key)?;
        let index = bindings.0.iter().position(|&v| v == chord)?;
        let action = commands()[index].1;
        (!key.status.was_down || matches!(action, Action::Step(_))).then_some(action)
    })
}

pub(super) fn hint(bindings: Shortcuts, index: usize, label: &str) -> String {
    let label = label.trim_end_matches(" (I)").trim_end_matches(" (B)");
    if bindings.0[index] == 0 {
        label.into()
    } else {
        format!("{label} ({})", bindings.label(index))
    }
}

pub enum Edit {
    Expand(bool),
    Select(usize),
    Press(usize, KeyEventInfo),
    Blur(usize),
    Reset,
}

#[derive(Default)]
pub(super) struct Editor {
    expanded: bool,
    pub recording: Option<usize>,
    error: Option<String>,
}

fn bind(mut bindings: Shortcuts, index: usize, key: KeyEventInfo) -> Result<Shortcuts, String> {
    let value = if key.key.0 == 8 {
        0
    } else {
        let chord = Shortcuts::chord(key).ok_or_else(|| tr!(ShortcutReserved).to_owned())?;
        if let Some(other) = bindings.0.iter().position(|&v| v == chord)
            && other != index
        {
            return Err(tr!(ShortcutConflict, commands()[other].0));
        }
        chord
    };
    bindings.0[index] = value;
    Ok(bindings)
}

impl Viewer {
    pub(super) fn edit_key(
        &mut self,
        edit: Edit,
        ctx: &ComponentContext<Self>,
    ) -> Result<(), String> {
        if self.page != Page::Settings {
            return Ok(());
        }
        let editor = &mut self.key_editor;
        let mut prefs = self.controls.prefs;
        match edit {
            Edit::Expand(v) => {
                editor.expanded = v;
                if !v {
                    *editor = Editor::default();
                }
                return Ok(());
            }
            Edit::Select(i) => {
                editor.recording = (editor.recording != Some(i)).then_some(i);
                editor.error = None;
                return Ok(());
            }
            Edit::Blur(i) => {
                if editor.recording == Some(i) {
                    editor.recording = None;
                    editor.error = None;
                }
                return Ok(());
            }
            Edit::Press(i, k) => {
                if editor.recording != Some(i) {
                    return Ok(());
                }
                if matches!(k.key.0, 9 | 27) {
                    editor.recording = None;
                    editor.error = None;
                    return Ok(());
                }
                match bind(prefs.shortcuts, i, k) {
                    Ok(keys) => prefs.shortcuts = keys,
                    Err(e) => {
                        editor.error = Some(e);
                        return Ok(());
                    }
                }
            }
            Edit::Reset => prefs.shortcuts = Default::default(),
        }
        editor.recording = None;
        editor.error = None;
        if prefs != self.controls.prefs {
            self.save_preferences(ctx, prefs)?;
            self.controls.prefs = prefs;
            self.error = None;
        }
        Ok(())
    }

    pub(super) fn key_settings(&self, ctx: &ViewContext<Self>) -> View {
        let editor = &self.key_editor;
        let keys = self.controls.prefs.shortcuts;
        let mut rows = vec![View::from(
            inspector::caption(tr!(ShortcutHint)).text_wrapping(TextWrapping::Wrap),
        )];
        if editor.expanded {
            for (i, (title, _)) in commands().into_iter().enumerate() {
                let active = editor.recording == Some(i);
                let name = if active {
                    tr!(ShortcutPress).into()
                } else {
                    keys.label(i)
                };
                let mut label = vec![View::from(
                    TextBlock::new()
                        .text(title)
                        .text_wrapping(TextWrapping::Wrap),
                )];
                if active && let Some(error) = &editor.error {
                    label.push(
                        inspector::caption(error.clone())
                            .text_wrapping(TextWrapping::Wrap)
                            .into(),
                    );
                }
                rows.push(
                    Grid::new()
                        .columns([GridLength::STAR, GridLength::Auto])
                        .column_spacing(8.)
                        .children((
                            StackPanel::new()
                                .vertical_alignment(VerticalAlignment::Center)
                                .spacing(4.)
                                .children(label),
                            Border::new()
                                .grid_column(1)
                                .on_lost_focus(ctx.callback(move |_: FocusEventInfo| {
                                    Message::KeyEdit(Edit::Blur(i))
                                }))
                                .content(
                                    Button::new()
                                        .min_width(108.)
                                        .max_width(166.)
                                        .horizontal_alignment(HorizontalAlignment::Right)
                                        .style(if active {
                                            ButtonStyle::Accent
                                        } else {
                                            ButtonStyle::Default
                                        })
                                        .automation_id(format!("ShortcutKey{i}"))
                                        .automation_name(format!("{title}  {name}"))
                                        .content(name)
                                        .on_click(
                                            ctx.callback(move |()| {
                                                Message::KeyEdit(Edit::Select(i))
                                            }),
                                        ),
                                ),
                        ))
                        .into(),
                );
            }
            rows.push(
                Button::new()
                    .content(tr!(ShortcutDefaults))
                    .automation_id("ResetShortcuts")
                    .on_click(ctx.callback(|()| Message::KeyEdit(Edit::Reset)))
                    .into(),
            );
        }
        Expander::new()
            .header(tr!(ShortcutSettings))
            .automation_id("ShortcutSettings")
            .automation_name(tr!(ShortcutSettings))
            .is_expanded(editor.expanded)
            .on_is_expanded_changed(ctx.callback(|v| Message::KeyEdit(Edit::Expand(v))))
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .horizontal_content_alignment(HorizontalAlignment::Stretch)
            .content(StackPanel::new().spacing(8.).children(rows))
            .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn key(vk: u32, modifiers: InputModifiers) -> KeyEventInfo {
        KeyEventInfo {
            key: VirtualKey(vk),
            original_key: VirtualKey(vk),
            modifiers,
            status: Default::default(),
        }
    }
    #[test]
    fn custom_keys_reject_conflicts_and_preserve_fixed_commands() {
        let base = Shortcuts::default();
        let c = key(67, InputModifiers::NONE);
        let ctrl_c = key(67, InputModifiers::CONTROL);
        let d = key(68, InputModifiers::SHIFT);
        assert!(matches!(resolve(base, c), Some(Action::ComparePhotos)));
        assert!(bind(base, 1, c).is_err());
        assert!(bind(base, 1, ctrl_c).is_err());
        let edited = bind(base, 0, d).unwrap();
        assert!(resolve(edited, c).is_none());
        assert!(matches!(resolve(edited, d), Some(Action::ComparePhotos)));
        assert!(matches!(
            resolve(edited, ctrl_c),
            Some(Action::File(actions::Command::Copy))
        ));
        let cleared = bind(edited, 0, key(8, InputModifiers::NONE)).unwrap();
        assert!(resolve(cleared, d).is_none());
        assert!(matches!(
            resolve(cleared, key(0x7a, InputModifiers::NONE)),
            Some(Action::Fullscreen)
        ));
    }
}
