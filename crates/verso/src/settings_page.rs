//! The page that edits the settings file.

use crate::command::{self, Command, Run};
use crate::model_settings::ModelSettings;
use crate::settings::{
    self, AGENT_TURNS, CHANGES, FONT_SIZES, NOTIFY, OLD_CODE, THEMES, ThemeChoice,
};
use crate::theme::{self, rgb, ui};
use crate::vers;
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
    /// Whether all built-in themes are listed, or only the one in use.
    all_themes: bool,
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
            all_themes: false,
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

    /// The themes, drawn in their own colours, and where files belong.
    fn themes(&self, current: &ThemeChoice, cx: &mut Context<Self>) -> AnyElement {
        let choose = |name: String| {
            move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut gpui::App| {
                settings::set(None, "theme", Some(name.clone().into()), cx);
            }
        };
        let own = THEMES.iter().map(|(name, theme)| {
            let mut label = (*name).to_owned();
            label[..1].make_ascii_uppercase();
            segment(label, theme == current).on_click(choose((*name).to_owned()))
        });
        let files = settings::themes(cx);
        let built_in = theme::built_in::all().iter();
        // A file takes the place of a built-in theme of the same name.
        let built_in = built_in.filter(|own| files.iter().all(|theme| theme.name != own.name));
        let is_current = |theme: &theme::file::Theme| matches!(current, ThemeChoice::Named(name) if *name == theme.name);
        let built_in = built_in.filter(|theme| self.all_themes || is_current(theme));
        let (dark, light): (Vec<_>, Vec<_>) = built_in.partition(|theme| theme.dark);
        let groups = [
            ("From files", files.iter().collect()),
            ("Dark", dark),
            ("Light", light),
        ];
        let groups = groups.into_iter().filter(|(_, themes)| !themes.is_empty());
        let groups = groups.map(|(title, themes)| {
            let cards = themes.into_iter().map(|theme| {
                theme_card(theme, is_current(theme)).on_click(choose(theme.name.clone()))
            });
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(muted(title).text_size(ui(12.)))
                .child(div().flex().flex_wrap().gap_2().children(cards))
        });
        let groups: Vec<_> = groups.collect();
        let label = if self.all_themes {
            "Fewer themes"
        } else {
            "More themes"
        };
        let more = segment(label, self.all_themes).on_click(cx.listener(|page, _, _, cx| {
            page.all_themes = !page.all_themes;
            cx.notify();
        }));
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
            .gap_3()
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(segments().children(own))
                    .child(segments().child(more)),
            )
            .children(groups)
            .children(folder)
            .into_any_element()
    }

    /// The file of the user's world in Vers.
    fn world(&self, cx: &mut Context<Self>) -> AnyElement {
        let file = vers::own_file(cx);
        let has_one = file.is_some();
        let path = match file {
            Some(file) => div().child(file.display().to_string()),
            None => muted("None. It collects what you and your agents do."),
        };
        let buttons = segments()
            .child(segment("New", false).on_click(|_, window, cx| {
                vers::new_world(window, cx).detach();
            }))
            .child(segment("Choose", false).on_click(|_, _, cx| vers::choose_world(cx)))
            .when(has_one, |buttons| {
                let forget = segment("Forget", false);
                buttons
                    .child(segment("Open", false).on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(Run(Command::OpenVers)), cx);
                    }))
                    .child(forget.on_click(|_, _, cx| settings::set(None, "vers-file", None, cx)))
            });
        div()
            .flex()
            .items_center()
            .gap_3()
            .child(buttons)
            .child(path)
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
            .child(setting(
                "Turns agents may cause each other without you",
                self.choices("agent-turns", &AGENT_TURNS, values.agent_turns, cx),
            ))
            .child(self.models.clone())
            .child(heading("Vers"))
            .child(setting("World", self.world(cx)))
            .child(heading("Shortcuts"))
            .children(shortcuts)
    }
}

/// The name of a theme on its background, with some of its colours.
fn theme_card(theme: &theme::file::Theme, on: bool) -> gpui::Stateful<gpui::Div> {
    let colour = |colour: theme::Color| gpui::rgb(theme.colour(colour));
    let code = [
        theme::KEYWORD,
        theme::FUNCTION,
        theme::TYPE,
        theme::LITERAL,
        theme::NUMBER,
    ];
    let dots = code.map(|token| div().size(ui(8.)).rounded_full().bg(colour(token)));
    let edge = if on {
        theme::ACCENT
    } else {
        theme::CONTROL_LINE
    };
    div()
        .id(SharedString::from(format!("theme-{}", theme.name)))
        .w(ui(196.))
        .px(ui(10.))
        .py(ui(7.))
        .flex()
        .flex_col()
        .gap(ui(6.))
        .rounded(px(6.))
        .border_2()
        .border_color(rgb(edge))
        .bg(colour(theme::EDITOR))
        .text_color(colour(theme::TEXT))
        .text_size(ui(12.))
        .cursor_pointer()
        .when(!on, |card| {
            card.hover(|style| style.border_color(rgb(theme::MUTED)))
        })
        .child(SharedString::from(theme.name.clone()))
        .child(div().flex().gap(ui(5.)).children(dots))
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
