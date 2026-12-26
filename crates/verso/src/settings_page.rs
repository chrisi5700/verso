//! The page that edits the settings file.

use crate::command::{self, Command};
use crate::model_settings::ModelSettings;
use crate::settings::{self, CHANGES, FONT_SIZES, NOTIFY, OLD_CODE, THEMES, ThemeChoice};
use crate::theme::{self, rgb, ui};
use crate::window::{icon_segment, list_row, muted, segment, segments};
use gpui::{
    AnyElement, AppContext, Context, Entity, FontWeight, SharedString, Subscription, Window, div,
    prelude::*, px,
};
use gpui_component::input::{Input, InputEvent, InputState};

pub struct SettingsPage {
    ui_font: Entity<InputState>,
    code_font: Entity<InputState>,
    /// The command whose next shortcut is being listened for.
    recording: Option<(Command, Subscription)>,
    fonts: Vec<String>,
    pub(crate) models: Entity<ModelSettings>,
    _inputs: [Subscription; 2],
}

impl SettingsPage {
    pub fn new(root: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let values = settings::get(cx).clone();
        let mut font = |value: String, key: &'static str| {
            let input = cx.new(|cx| {
                let mut input = InputState::new(window, cx);
                input.set_value(value, window, cx);
                input
            });
            let events = cx.subscribe(&input, move |_, input, event, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    let name = input.read(cx).value().trim().to_owned();
                    let value = (!name.is_empty()).then(|| name.into());
                    settings::set(Some("font"), key, value, cx);
                }
            });
            (input, events)
        };
        let (ui_font, ui_events) = font(values.ui_font, "interface");
        let (code_font, code_events) = font(values.code_font, "code");
        settings::observe(cx, window, |_, _, cx| cx.notify());
        Self {
            ui_font,
            code_font,
            recording: None,
            models: cx.new(|cx| ModelSettings::new(root, window, cx)),
            fonts: cx.text_system().all_font_names(),
            _inputs: [ui_events, code_events],
        }
    }

    fn record(&mut self, command: Command, cx: &mut Context<Self>) {
        let page = cx.weak_entity();
        // This sees keys before any shortcut acts on them.
        let events = cx.intercept_keystrokes(move |event, _, cx| {
            cx.stop_propagation();
            let key = event.keystroke.clone();
            // Fails only if the page has closed.
            let _ = page.update(cx, |page, cx| {
                page.recording = None;
                cx.notify();
            });
            if key.key != "escape" || key.modifiers.modified() {
                let os = command::current_os();
                let keys = key.unparse(os);
                settings::set(Some("shortcuts"), command.id(), Some(keys.into()), cx);
            }
        });
        self.recording = Some((command, events));
        cx.notify();
    }

    fn choices<T: PartialEq + Copy + 'static>(
        &self,
        key: &'static str,
        choices: &[(&'static str, T)],
        current: T,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let buttons = choices.iter().map(|&(name, value)| {
            let mut label = name.replace('-', " ");
            label[..1].make_ascii_uppercase();
            segment(label, value == current).on_click(cx.listener(move |_, _, _, cx| {
                settings::set(None, key, Some(name.into()), cx);
            }))
        });
        segments().children(buttons).into_any_element()
    }

    /// The built-in themes and those from files, and where files belong.
    fn themes(&self, current: &ThemeChoice, cx: &mut Context<Self>) -> AnyElement {
        let button = |label: String, name: String, on: bool| {
            segment(label, on).on_click(move |_, _, cx| {
                settings::set(None, "theme", Some(name.clone().into()), cx);
            })
        };
        let own = THEMES.iter().map(|(name, theme)| {
            let mut label = (*name).to_owned();
            label[..1].make_ascii_uppercase();
            button(label, (*name).to_owned(), theme == current)
        });
        let files = settings::themes(cx).iter().map(|theme| {
            let on = matches!(current, ThemeChoice::File(name) if *name == theme.name);
            let button = button(theme.name.clone(), theme.name.clone(), on);
            button
                .rounded(px(4.))
                .border_1()
                .border_color(rgb(theme::CONTROL_LINE))
        });
        let files: Vec<_> = files.collect();
        let folder = settings::themes_folder(cx).map(|folder| {
            let note = "Visual Studio Code themes (.json) are read from";
            muted(format!("{note} {}", folder.display())).text_size(ui(12.))
        });
        div()
            .flex_1()
            .min_w_0()
            .py_2()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(segments().children(own))
                    .children(files),
            )
            .children(folder)
            .into_any_element()
    }

    fn size(&self, key: &'static str, size: f32, cx: &mut Context<Self>) -> AnyElement {
        let step = |icon: &'static str, to: f32, cx: &mut Context<Self>| {
            icon_segment(icon, icon, false).on_click(cx.listener(move |_, _, _, cx| {
                if FONT_SIZES.contains(&to) {
                    settings::set(Some("font"), key, Some(f64::from(to).into()), cx);
                }
            }))
        };
        div()
            .id(key)
            .flex()
            .items_center()
            .gap_2()
            .child(segments().child(step("minus", size - 1., cx)))
            .child(div().min_w(ui(18.)).text_center().child(format!("{size}")))
            .child(segments().child(step("plus", size + 1., cx)))
            .into_any_element()
    }

    fn font(&self, input: &Entity<InputState>, name: &str) -> AnyElement {
        let known = self
            .fonts
            .iter()
            .any(|font| font.eq_ignore_ascii_case(name));
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(div().w(ui(220.)).child(Input::new(input)))
            .children(
                (!known)
                    .then(|| muted("This font is not installed").text_color(rgb(theme::REMOVED))),
            )
            .into_any_element()
    }

    fn shortcut_row(&self, command: Command, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let recording = self.recording.as_ref().is_some_and(|(c, _)| *c == command);
        let changed = settings::get(cx).shortcuts.contains_key(command.id());
        let keys = command.shortcut(cx);
        let has_keys = keys.is_some();
        let shortcut = match keys {
            _ if recording => muted("Press the new shortcut, or Escape"),
            Some(keys) => div().child(keys),
            None => muted("None"),
        };
        let action = |label: &'static str| {
            div()
                .id(label)
                .text_color(rgb(theme::LINK))
                .cursor_pointer()
                .child(label)
        };
        list_row(command.id(), recording)
            .child(div().w(ui(260.)).child(command.name()))
            .child(div().w(ui(220.)).child(shortcut))
            .children((!recording).then(|| {
                action("Change").on_click(cx.listener(move |this, _, _, cx| {
                    this.record(command, cx);
                }))
            }))
            .children((!recording && has_keys).then(|| {
                action("Remove").on_click(move |_, _, cx| {
                    settings::set(Some("shortcuts"), command.id(), Some("".into()), cx);
                })
            }))
            .children((!recording && changed).then(|| {
                action("Reset").on_click(move |_, _, cx| {
                    settings::set(Some("shortcuts"), command.id(), None, cx);
                })
            }))
    }
}

pub(crate) fn setting(label: &'static str, control: AnyElement) -> impl IntoElement {
    div()
        .px_3()
        .min_h(ui(38.))
        .flex()
        .items_center()
        .child(div().w(ui(260.)).flex_none().child(label))
        .child(control)
}

pub(crate) fn heading(title: &'static str) -> impl IntoElement {
    div()
        .px_3()
        .pt_5()
        .pb_1()
        .text_size(ui(16.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(title)
}

impl Render for SettingsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let values = settings::get(cx).clone();
        let problems = settings::problems(cx).to_vec();
        let shortcuts = Command::ALL.iter();
        let shortcuts: Vec<_> = shortcuts
            .map(|&command| self.shortcut_row(command, cx))
            .collect();
        div()
            .id("settings")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .pb_5()
            .children(problems.into_iter().map(|problem| {
                div()
                    .px_3()
                    .pt_2()
                    .text_color(rgb(theme::REMOVED))
                    .child(SharedString::from(problem))
            }))
            .child(heading("Look"))
            .child(setting("Theme", self.themes(&values.theme, cx)))
            .child(setting(
                "Interface font",
                self.font(&self.ui_font, &values.ui_font),
            ))
            .child(setting(
                "Interface font size",
                self.size("interface-size", values.ui_size, cx),
            ))
            .child(setting(
                "Code font",
                self.font(&self.code_font, &values.code_font),
            ))
            .child(setting(
                "Code font size",
                self.size("code-size", values.code_size, cx),
            ))
            .child(heading("Changes"))
            .child(setting(
                "Old code",
                self.choices("old-code", &OLD_CODE, values.old_code, cx),
            ))
            .child(setting(
                "Changed files",
                self.choices("changes", &CHANGES, values.changes, cx),
            ))
            .child(heading("Agent"))
            .child(setting(
                "Notify when it stops out of view",
                self.choices("notifications", &NOTIFY, values.notify, cx),
            ))
            .child(self.models.clone())
            .child(heading("Shortcuts"))
            .children(shortcuts)
    }
}

#[cfg(test)]
mod tests {
    use crate::code::tests::{open, settle};
    use crate::command::Command;
    use crate::settings;
    use gpui::TestAppContext;

    #[gpui::test]
    fn shortcuts_for_text_are_recorded_and_shown(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (view, cx) = open(directory.path(), ["old\n", "new\n"], cx);
        view.update_in(cx, |view, window, cx| {
            view.run(Command::OpenSettings, window, cx);
        });
        settle(cx);
        let page = view.read_with(cx, |view, _| view.settings_page().unwrap());
        // This one only works in code, where the focus is not now.
        for (keys, shown) in [("ctrl-shift-y", "Ctrl+Shift+Y"), ("ctrl-z", "Ctrl+Z")] {
            page.update(cx, |page, cx| page.record(Command::Undo, cx));
            cx.simulate_keystrokes(keys);
            settle(cx);
            cx.update(|_, cx| {
                assert_eq!(settings::get(cx).shortcuts["undo"], keys);
                assert_eq!(Command::Undo.shortcut(cx).as_deref(), Some(shown));
            });
        }
        cx.update(|_, cx| {
            settings::set(Some("shortcuts"), "undo", Some("".into()), cx);
            assert_eq!(Command::Undo.shortcut(cx), None);
        });
    }
}
