//! The list above the message to the agent: models, permissions, skills or paths.
//! The caret stays in the message, whose arrow keys then move in the list.

use crate::agent::{AgentPane, CLEAR, action_button};
use crate::command::Command;
use crate::paths::{Completion, Search, being_written};
use crate::theme::{self, rgb, ui};
use crate::window::{ellipsis, file_icon, icon, list_row, muted};
use gpui::{
    App, Context, KeyBinding, ScrollHandle, SharedString, Task, Window, actions, div, prelude::*,
    px,
};
use gpui_component::input::InputEvent;
use verso_agent::{Event, Offer, Pick, Skill};

const ROW_HEIGHT: f32 = 26.;
const MAX_HEIGHT: f32 = 380.;

actions!(choices, [ChooseNext, ChoosePrevious, Accept, Dismiss]);

pub fn bind_keys(cx: &mut App) {
    let context = Some("Choices > Input");
    cx.bind_keys([
        KeyBinding::new("down", ChooseNext, context),
        KeyBinding::new("up", ChoosePrevious, context),
        KeyBinding::new("tab", Accept, context),
        KeyBinding::new("escape", Dismiss, context),
    ]);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Panel {
    /// With the effort, as each model has its own levels.
    Model,
    Permissions,
    Skills,
    /// Those that the one being written may become.
    Paths,
}

/// What the agent offers, and the part of it that is shown.
#[derive(Default)]
pub(crate) struct Choices {
    pub offer: Option<Offer>,
    pub panel: Option<Panel>,
    selected: usize,
    scroll: ScrollHandle,
    /// The list was closed for the skill or path being written.
    dismissed: bool,
    paths: Completion,
    finding: Option<Task<()>>,
    /// Why the agent did not start.
    pub problem: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
struct Row {
    /// Shown above the first of a group.
    heading: Option<&'static str>,
    name: String,
    about: String,
    on: bool,
    choice: Choice,
}

#[derive(Clone, Debug, PartialEq)]
enum Choice {
    Pick(Pick, String),
    Skill(String),
    /// Which of those that were found.
    Path(usize),
}

/// `/name`, as long as nothing follows it.
fn skill_being_written(draft: &str) -> Option<&str> {
    let name = draft.strip_prefix('/')?;
    // A path is not a skill.
    let plain = !name.contains(|c: char| c.is_whitespace() || c == '/');
    plain.then_some(name)
}

/// Those with the text in their name, before those only described with it.
fn find_skills<'a>(skills: &'a [Skill], text: &str) -> Vec<&'a Skill> {
    let text = text.to_lowercase();
    let rank = |skill: &Skill| {
        let name = skill.name.to_lowercase();
        match name.find(&text) {
            Some(0) => Some(0),
            Some(_) => Some(1),
            None if text.len() > 2 && skill.about.to_lowercase().contains(&text) => Some(2),
            None => None,
        }
    };
    let mut found: Vec<_> = skills
        .iter()
        .filter_map(|skill| Some((rank(skill)?, skill)))
        .collect();
    found.sort_by_key(|(rank, _)| *rank);
    found.into_iter().map(|(_, skill)| skill).collect()
}

fn capitalized(word: &str) -> String {
    match word {
        "xhigh" => "Extra high".into(),
        _ => {
            let mut letters = word.chars();
            let first = letters.next().map(|c| c.to_uppercase().to_string());
            first.unwrap_or_default() + letters.as_str()
        }
    }
}

impl AgentPane {
    fn path_rows(&self) -> Vec<Row> {
        let found = self.choices.paths.found.iter().enumerate();
        let rows = found.map(|(index, found)| {
            let path = found.path.trim_end_matches(['/', '\\']);
            let start = path.rfind(['/', '\\']).map_or(0, |slash| slash + 1);
            Row {
                heading: None,
                name: found.path[start..].to_owned(),
                about: match found.by_name {
                    true => path[..start].to_owned(),
                    false => String::new(),
                },
                on: false,
                choice: Choice::Path(index),
            }
        });
        rows.collect()
    }

    fn rows(&self) -> Vec<Row> {
        if self.choices.panel == Some(Panel::Paths) {
            return self.path_rows();
        }
        let (Some(panel), Some(offer)) = (self.choices.panel, &self.choices.offer) else {
            return Vec::new();
        };
        let talk = &self.talk;
        match panel {
            Panel::Model => {
                let current = offer.model(&talk.model);
                let picked = talk.picks.model.as_deref();
                let mut models: Vec<_> = offer.models.iter().collect();
                models.sort_by_key(|model| model.older);
                let mut older = false;
                let models = models.into_iter().enumerate().map(|(index, model)| {
                    let heading = match (index, model.older && !older) {
                        (0, _) => Some("Model"),
                        (_, true) => Some("Older models"),
                        _ => None,
                    };
                    older |= model.older;
                    Row {
                        heading,
                        name: model.name.clone(),
                        about: model.about.clone(),
                        on: match picked {
                            Some(picked) => model.id == picked,
                            None => current == Some(model),
                        },
                        choice: Choice::Pick(Pick::Model, model.id.clone()),
                    }
                });
                let efforts = current.map_or(&[][..], |model| &model.efforts);
                let efforts = efforts.iter().enumerate().map(|(index, effort)| Row {
                    heading: (index == 0).then_some("Effort"),
                    name: capitalized(effort),
                    about: String::new(),
                    on: *effort == talk.effort,
                    choice: Choice::Pick(Pick::Effort, effort.clone()),
                });
                // Few levels and many models, so the levels come first.
                efforts.chain(models).collect()
            }
            Panel::Permissions => offer
                .modes
                .iter()
                .enumerate()
                .map(|(index, mode)| Row {
                    heading: (index == 0).then_some("What the agent may do"),
                    name: mode.name.into(),
                    about: mode.about.into(),
                    on: mode.id == talk.mode,
                    choice: Choice::Pick(Pick::Mode, mode.id.into()),
                })
                .collect(),
            Panel::Paths => Vec::new(),
            Panel::Skills => {
                let text = skill_being_written(&talk.draft).unwrap_or_default();
                let mut skills = offer.skills.clone();
                let clear = CLEAR.trim_start_matches('/');
                skills.retain(|skill| skill.name != clear);
                // With the others that come with the agent.
                let at = skills.iter().position(|skill| skill.builtin);
                let clear = Skill {
                    name: clear.into(),
                    hint: String::new(),
                    about: "Begins anew in this tab. The chat stays among the earlier ones.".into(),
                    builtin: true,
                };
                skills.insert(at.unwrap_or(skills.len()), clear);
                let found = find_skills(&skills, text);
                let grouped = text.is_empty();
                let mut last = None;
                let rows = found.into_iter().map(|skill| {
                    let first = grouped && last.replace(skill.builtin) != Some(skill.builtin);
                    let heading = match skill.builtin {
                        true => "Built in",
                        false => "Your skills",
                    };
                    Row {
                        heading: first.then_some(heading),
                        name: format!("/{}", skill.name),
                        about: skill.about.clone(),
                        on: false,
                        choice: Choice::Skill(skill.name.clone()),
                    }
                });
                rows.collect()
            }
        }
    }

    /// Notes what the agent offers, and what became of the program.
    pub(crate) fn note_offer(&mut self, event: &Event) {
        match event {
            Event::Offer(offer) => {
                self.choices.offer = Some(offer.clone());
                self.choices.problem = None;
            }
            Event::Skills(skills) => {
                if let Some(offer) = &mut self.choices.offer {
                    offer.skills.clone_from(skills);
                }
                let last = self.rows().len().saturating_sub(1);
                self.choices.selected = self.choices.selected.min(last);
            }
            Event::Exited(problem) => self.choices.problem.clone_from(problem),
            _ => {}
        }
    }

    /// Another agent offers other things.
    pub(crate) fn forget_offer(&mut self) {
        self.choices.offer = None;
        self.choices.problem = None;
        self.set_panel(None);
    }

    /// Shows a list, or hides it if it is shown.
    pub fn toggle_panel(&mut self, panel: Panel, window: &mut Window, cx: &mut Context<Self>) {
        let panel = (self.choices.panel != Some(panel)).then_some(panel);
        self.set_panel(panel);
        if panel.is_some() {
            self.prepare(cx);
        }
        self.focus(window, cx);
        cx.notify();
    }

    fn set_panel(&mut self, panel: Option<Panel>) {
        self.choices.panel = panel;
        self.choices.selected = 0;
        self.select_current();
    }

    /// Selects what is in force, so that confirming at once changes nothing.
    pub(crate) fn select_current(&mut self) {
        if self.choices.panel == Some(Panel::Skills) && self.choices.selected > 0 {
            // The reader is choosing, and nothing here is in force.
            return;
        }
        let current = self.rows().iter().position(|row| row.on);
        self.select(current.unwrap_or(0));
    }

    fn select(&mut self, index: usize) {
        self.choices.selected = index;
        self.choices.scroll.scroll_to_item(index);
    }

    /// Shows the skills, or hides them. What is already written becomes what the chosen one
    /// is given.
    pub fn use_skill(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.choices.panel == Some(Panel::Skills) {
            self.dismiss(cx);
            return;
        }
        if self.talk.draft.trim().is_empty() {
            self.set_message("/".into(), window, cx);
        }
        self.choices.dismissed = false;
        self.set_panel(Some(Panel::Skills));
        self.prepare(cx);
        self.focus(window, cx);
        cx.notify();
    }

    /// Changes the mode as Claude Code does in a terminal, but never to one
    /// that checks nothing.
    pub fn next_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(offer) = &self.choices.offer else {
            // Nothing is known yet, and this shows when it is.
            self.toggle_panel(Panel::Permissions, window, cx);
            return;
        };
        let modes: Vec<_> = offer.modes.iter().filter(|mode| !mode.unchecked).collect();
        let current = modes.iter().position(|mode| mode.id == self.talk.mode);
        let next = current.map_or(0, |current| (current + 1) % modes.len().max(1));
        if let Some(mode) = modes.get(next) {
            let mode = mode.id.to_owned();
            self.pick(Pick::Mode, mode, cx);
        }
    }

    fn pick(&mut self, pick: Pick, value: String, cx: &mut Context<Self>) {
        if let Some(session) = &self.session {
            session.pick(pick, &value);
        }
        let picks = &mut self.talk.picks;
        match pick {
            Pick::Model => picks.model = Some(value),
            Pick::Effort => picks.effort = Some(value),
            Pick::Mode => {
                // Shown at once, so that pressing the key again goes on.
                self.talk.mode.clone_from(&value);
                picks.mode = Some(value);
            }
        }
        self.save_soon(cx);
        cx.notify();
    }

    fn choose_row(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.rows().into_iter().nth(index) else {
            return;
        };
        if let Choice::Path(index) = row.choice {
            self.choose_path(index, window, cx);
            return;
        }
        self.set_panel(None);
        match row.choice {
            Choice::Path(_) => {}
            Choice::Pick(pick, value) => self.pick(pick, value, cx),
            Choice::Skill(name) => {
                let rest = match skill_being_written(&self.talk.draft) {
                    Some(_) => "",
                    None => self.talk.draft.trim_start(),
                };
                let text = format!("/{name} {rest}");
                self.set_message(String::new(), window, cx);
                // Inserting leaves the caret behind it.
                self.message
                    .update(cx, |message, cx| message.insert(text, window, cx));
                self.talk.draft = self.message.read(cx).value().to_string();
            }
        }
        self.focus(window, cx);
        cx.notify();
    }

    fn choose_path(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let message = self.message.read(cx);
        let now = being_written(&message.value(), message.cursor());
        if now != self.choices.paths.writing {
            // More was typed since these were found, and others are on their
            // way, unless the caret went elsewhere.
            if self.choices.finding.is_none() {
                self.set_panel(None);
                cx.notify();
            }
            return;
        }
        self.set_panel(None);
        let paths = std::mem::take(&mut self.choices.paths);
        if let Some((writing, found)) = paths.writing.zip(paths.found.get(index)) {
            let text = writing.replacement(found);
            self.message.update(cx, |message, cx| {
                message.set_selected_range(writing.range, cx);
                message.replace(text, window, cx);
            });
        }
        self.focus(window, cx);
        cx.notify();
    }

    /// Looks for what the path in front of the caret may become. Returns
    /// whether there is one.
    fn find_paths(&mut self, cx: &mut Context<Self>) -> bool {
        let message = self.message.read(cx);
        let Some(writing) = being_written(&message.value(), message.cursor()) else {
            self.choices.finding = None;
            return false;
        };
        let search = Search {
            writing,
            root: self.root.clone(),
            files: self.files.clone(),
        };
        let found = cx.background_executor().spawn(async move { search.run() });
        self.choices.finding = Some(cx.spawn(async move |this, cx| {
            let paths = found.await;
            // Fails only if the chat has closed.
            let _ = this.update(cx, |this, cx| {
                this.choices.finding = None;
                let any = !paths.found.is_empty();
                this.choices.paths = paths;
                if !this.choices.dismissed {
                    this.set_panel(any.then_some(Panel::Paths));
                }
                cx.notify();
            });
        }));
        true
    }

    /// Reacts to the message, and returns whether it can still be sent.
    pub(crate) fn follow_message(
        &mut self,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match event {
            InputEvent::Focus => self.prepare(cx),
            InputEvent::Change => {
                let writing = skill_being_written(&self.talk.draft).is_some();
                let path = !writing && self.find_paths(cx);
                self.choices.dismissed &= writing || path;
                if writing && !self.choices.dismissed {
                    self.choices.finding = None;
                    self.set_panel(Some(Panel::Skills));
                    self.prepare(cx);
                } else if self.choices.panel == Some(Panel::Skills)
                    || self.choices.panel == Some(Panel::Paths) && !path
                {
                    self.set_panel(None);
                }
                cx.notify();
            }
            InputEvent::PressEnter { shift: false, .. }
                if self.choices.panel == Some(Panel::Paths) && !self.choices.paths.marked =>
            {
                self.choices.finding = None;
                self.set_panel(None);
            }
            InputEvent::PressEnter { shift: false, .. } if self.choices.panel.is_some() => {
                let rows = self.rows();
                let row = rows.get(self.choices.selected);
                let complete = row.is_none_or(|row| {
                    matches!(row.choice, Choice::Skill(_)) && row.name == self.talk.draft.trim()
                });
                let skills = self.choices.panel == Some(Panel::Skills);
                if skills && complete {
                    self.set_panel(None);
                    return true;
                }
                self.choose_row(self.choices.selected, window, cx);
                return false;
            }
            _ => {}
        }
        true
    }

    fn step_choice(&mut self, forward: bool, cx: &mut Context<Self>) {
        let count = self.rows().len();
        let paths = self.choices.panel == Some(Panel::Paths);
        if paths && !self.choices.paths.marked {
            self.choices.paths.marked = true;
            self.select(if forward { 0 } else { count.saturating_sub(1) });
        } else if count > 0 {
            let step = if forward { 1 } else { count - 1 };
            self.select((self.choices.selected + step) % count);
        }
        cx.notify();
    }

    pub(crate) fn dismiss(&mut self, cx: &mut Context<Self>) {
        let written = [Panel::Skills, Panel::Paths].map(Some);
        self.choices.dismissed = written.contains(&self.choices.panel);
        self.set_panel(None);
        cx.notify();
    }

    /// Lets the keys of the list work in everything inside.
    pub(crate) fn with_choice_keys(&self, content: gpui::Div, cx: &mut Context<Self>) -> gpui::Div {
        content.when(self.choices.panel.is_some(), |content| {
            content
                .key_context("Choices")
                .on_action(cx.listener(|this, _: &ChooseNext, _, cx| this.step_choice(true, cx)))
                .on_action(
                    cx.listener(|this, _: &ChoosePrevious, _, cx| this.step_choice(false, cx)),
                )
                .on_action(cx.listener(|this, _: &Accept, window, cx| {
                    this.choose_row(this.choices.selected, window, cx);
                }))
                .on_action(cx.listener(|this, _: &Dismiss, _, cx| this.dismiss(cx)))
                // The buttons are inside as well, so they can close it.
                .on_mouse_down_out(cx.listener(|this, _, _, cx| this.dismiss(cx)))
        })
    }

    pub(crate) fn panel(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let panel = self.choices.panel?;
        let rows = self.rows();
        let note = match (&self.choices.offer, &self.choices.problem) {
            _ if panel == Panel::Paths => None,
            (None, Some(problem)) => Some(problem.clone()),
            (None, None) => Some("Asking the agent what it offers\u{2026}".into()),
            (Some(_), _) if rows.is_empty() => Some("No skill has this name".into()),
            _ => None,
        };
        let selected = self.choices.selected;
        let marked = panel != Panel::Paths || self.choices.paths.marked;
        let about = rows.get(selected).filter(|_| panel == Panel::Skills);
        let about = about.map(|row| {
            // One line is too short for what many skills say about themselves.
            div()
                .flex_none()
                .max_h(ui(66.))
                .overflow_hidden()
                .px_3()
                .py_1()
                .border_t_1()
                .border_color(rgb(theme::BORDER))
                .text_color(rgb(theme::MUTED))
                .child(SharedString::from(row.about.clone()))
        });
        let rows = rows.into_iter().enumerate().map(|(index, row)| {
            let code = !matches!(row.choice, Choice::Pick(..));
            let kind = matches!(row.choice, Choice::Path(_)).then(|| {
                match row.name.ends_with(['/', '\\']) {
                    true => icon("folder", 14., theme::MUTED),
                    false => file_icon(&row.name),
                }
            });
            let mark = matches!(row.choice, Choice::Pick(..))
                .then(|| icon("check", 14., theme::ACCENT).when(!row.on, |mark| mark.opacity(0.)));
            let line = list_row(("choice", index), marked && index == selected)
                .h(ui(ROW_HEIGHT))
                .children(mark)
                .children(kind)
                .child(
                    div()
                        .flex_none()
                        .when(code, |name| {
                            name.font_family(theme::code_font()).text_size(ui(12.))
                        })
                        .child(SharedString::from(row.name)),
                )
                .child(ellipsis(row.about).text_color(rgb(theme::MUTED)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.choose_row(index, window, cx);
                }));
            let heading = row.heading.map(|heading| {
                muted(heading)
                    .px_3()
                    .pt(ui(6.))
                    .pb(ui(2.))
                    .text_size(ui(12.))
            });
            div().flex_none().children(heading).child(line)
        });
        let rows: Vec<_> = rows.collect();
        Some(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .border_t_1()
                .border_color(rgb(theme::CONTROL_LINE))
                .bg(rgb(theme::CHROME))
                .text_size(ui(13.))
                .child(
                    div()
                        .id("choices")
                        .max_h(ui(MAX_HEIGHT))
                        .overflow_y_scroll()
                        .track_scroll(&self.choices.scroll)
                        .flex()
                        .flex_col()
                        .py_1()
                        .children(note.map(|note| muted(note).px_3().py_1()))
                        .children(rows),
                )
                .children(about),
        )
    }

    /// The buttons that say what is in force and open the lists.
    pub(crate) fn choice_buttons(&self) -> impl IntoElement + use<> {
        let talk = &self.talk;
        let offer = self.choices.offer.as_ref();
        let model = offer.and_then(|offer| offer.model(&talk.model));
        let mut model = model.map_or(talk.model.clone(), |model| model.name.clone());
        if model.is_empty() {
            model = "Model".into();
        } else if !talk.effort.is_empty() {
            model = format!("{model}, {}", capitalized(&talk.effort));
        }
        let mode = offer.and_then(|offer| offer.mode(&talk.mode));
        let unchecked = mode.is_some_and(|mode| mode.unchecked);
        let mode = match mode {
            Some(mode) => mode.name.to_owned(),
            None if talk.mode.is_empty() => "Permissions".into(),
            None => talk.mode.clone(),
        };
        let button = |label: String, panel: Panel, command: Command| {
            let on = self.choices.panel == Some(panel);
            action_button(label, on, command).rounded(px(4.)).px(ui(6.))
        };
        div()
            .flex()
            .min_w_0()
            .overflow_hidden()
            .gap_1()
            .child(button(model, Panel::Model, Command::ChooseModel))
            // A side chat only reads, whatever is chosen.
            .children(talk.side.is_none().then(|| {
                button(mode, Panel::Permissions, Command::ChoosePermissions)
                    .when(unchecked, |button| button.text_color(rgb(theme::REMOVED)))
            }))
            .child(button("Skills".into(), Panel::Skills, Command::UseSkill))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::tests::{open, settle};
    use crate::window::VersoWindow;
    use gpui::{TestAppContext, VisualTestContext};
    use verso_agent::{Agent, Mode, Model};

    #[gpui::test]
    fn paths_are_completed_while_typing(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(directory.path().join("src/deep")).unwrap();
        std::fs::write(directory.path().join("src/deep/one.rs"), "").unwrap();
        std::fs::write(directory.path().join("src/two.rs"), "").unwrap();
        let (view, cx) = open(directory.path(), ["a\n", "b\n"], cx);
        let agent = view.read_with(cx, |view: &VersoWindow, _| view.agent().clone());
        view.update_in(cx, |view, window, cx| {
            view.run(Command::WriteToAgent, window, cx);
        });
        settle(cx);
        let press = |keys: &str, cx: &mut VisualTestContext| {
            cx.simulate_keystrokes(keys);
            settle(cx);
        };
        let write = |text: &str, cx: &mut VisualTestContext| {
            cx.simulate_input(text);
            settle(cx);
        };
        let state = |cx: &mut VisualTestContext| {
            agent.read_with(cx, |agent, _| {
                (agent.talk.draft.clone(), agent.choices.panel)
            })
        };
        write("see @one", cx);
        assert_eq!(state(cx).1, Some(Panel::Paths));
        press("enter", cx);
        assert_eq!(state(cx), ("see src/deep/one.rs ".into(), None));

        // A folder goes on with what is in it.
        write("and src/de", cx);
        press("tab", cx);
        let folder = "see src/deep/one.rs and src/deep/";
        assert_eq!(state(cx), (folder.into(), Some(Panel::Paths)));
        press("down tab", cx);
        assert_eq!(state(cx), (format!("{folder}one.rs "), None));

        // Escape keeps the list away from this path only.
        write("./sr", cx);
        press("escape", cx);
        write("c", cx);
        assert_eq!(state(cx).1, None);
        write(" ./sr", cx);
        assert_eq!(state(cx).1, Some(Panel::Paths));

        // What is typed is sent as it is.
        press("ctrl-a backspace", cx);
        write("list src/", cx);
        assert_eq!(state(cx).1, Some(Panel::Paths));
        press("enter", cx);
        assert_eq!(state(cx), (String::new(), None));
        agent.read_with(cx, |agent, _| {
            assert_eq!(agent.talk.title(), Some("list src/"));
        });
    }

    fn offer() -> Offer {
        let model = |id: &str, older: bool| Model {
            id: id.into(),
            full_id: format!("{id}-full"),
            name: id.to_uppercase(),
            about: String::new(),
            older,
            default: false,
            efforts: vec!["low".into(), "high".into()],
        };
        let mode = |id: &'static str, unchecked: bool| Mode {
            id,
            name: id,
            about: "",
            unchecked,
        };
        let skill = |name: &str, about: &str| Skill {
            name: name.into(),
            hint: String::new(),
            about: about.into(),
            builtin: false,
        };
        Offer {
            models: vec![
                model("old", true),
                model("big", false),
                model("small", false),
            ],
            modes: vec![mode("ask", false), mode("plan", false), mode("all", true)],
            skills: vec![
                skill("deploy", "Ships a review"),
                skill("review", "Looks at code"),
                skill("code-review", ""),
            ],
        }
    }

    #[test]
    fn skills_are_found_by_name_before_description() {
        let offer = offer();
        let found = |text: &str| -> Vec<_> {
            let found = find_skills(&offer.skills, text).into_iter();
            found.map(|skill| skill.name.clone()).collect()
        };
        assert_eq!(found("rev"), ["review", "code-review", "deploy"]);
        assert_eq!(found("DE"), ["deploy", "code-review"]);
        assert_eq!(found("").len(), 3);
        assert_eq!(skill_being_written("/re"), Some("re"));
        for text in ["/usr/bin", "/review now", "re", ""] {
            assert_eq!(skill_being_written(text), None);
        }
    }

    #[gpui::test]
    fn a_new_chat_can_be_with_another_agent(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (view, cx) = open(directory.path(), ["a\n", "b\n"], cx);
        let agent = view.read_with(cx, |view, _| view.agent().clone());
        agent.update_in(cx, |agent, window, cx| {
            agent.apply(vec![Event::Offer(offer())], cx);
            agent.pick(Pick::Model, "big".into(), cx);
            agent.pick(Pick::Mode, "plan".into(), cx);
            agent.switch_to(Agent::Codex, window, cx);
            assert_eq!(agent.talk.agent, Agent::Codex);
            // The other one has other models, but may do as much.
            assert_eq!(agent.choices.offer, None);
            assert_eq!(agent.talk.picks.model, None);
            assert_eq!(agent.talk.picks.mode.as_deref(), Some("plan"));
            agent.send_text("Hello".into(), cx);
            assert!(!agent.can_switch());
            agent.switch_to(Agent::Claude, window, cx);
            assert_eq!(agent.talk.agent, Agent::Codex);
        });
        // The next one is with the same.
        view.update_in(cx, |view, window, cx| {
            view.new_chat(None, window, cx);
            let talk = &view.agent().read(cx).talk;
            assert!(talk.is_blank() && talk.agent == Agent::Codex);
            // One that is empty is handed over instead of adding another.
            let chats = view.chats.len();
            view.run(Command::NewClaudeChat, window, cx);
            assert_eq!(view.agent().read(cx).talk.agent, Agent::Claude);
            assert_eq!(view.chats.len(), chats);
        });
    }

    #[gpui::test]
    fn models_permissions_and_skills_are_chosen_with_the_keyboard(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (view, cx) = open(directory.path(), ["a\n", "b\n"], cx);
        let agent = view.read_with(cx, |view, _| view.agent().clone());
        let using = Event::Using {
            model: Some("small-full".into()),
            effort: Some("high".into()),
            mode: Some("ask".into()),
        };
        agent.update(cx, |agent, cx| {
            agent.apply(vec![Event::Offer(offer()), using], cx);
        });
        let draft = |cx: &mut VisualTestContext| {
            agent.read_with(cx, |agent, cx| {
                let shown = agent.message.read(cx).value().to_string();
                assert_eq!(agent.talk.draft, shown);
                shown
            })
        };

        // Levels, then newer models, then older ones. The current one is
        // selected, so up from the effort in use is the level before it.
        cx.simulate_keystrokes("alt-p");
        settle(cx);
        cx.simulate_keystrokes("up enter");
        agent.read_with(cx, |agent, _| {
            assert_eq!(agent.talk.picks.effort.as_deref(), Some("low"));
            assert_eq!(agent.choices.panel, None);
        });
        cx.simulate_keystrokes("alt-p");
        settle(cx);
        cx.simulate_keystrokes("down enter");
        agent.read_with(cx, |agent, _| {
            assert_eq!(agent.talk.picks.model.as_deref(), Some("big"));
        });

        // Two steps come back to the start and pass by the dangerous one.
        for expected in ["plan", "ask"] {
            cx.simulate_keystrokes("shift-tab");
            agent.read_with(cx, |agent, _| assert_eq!(agent.talk.mode, expected));
        }

        cx.simulate_input("/re");
        settle(cx);
        cx.simulate_keystrokes("down tab");
        settle(cx);
        assert_eq!(draft(cx), "/code-review ");
        cx.simulate_input("it");
        cx.simulate_keystrokes("enter");
        settle(cx);
        assert_eq!(draft(cx), "");
        agent.read_with(cx, |agent, _| {
            assert_eq!(agent.talk.title(), Some("/code-review it"));
        });

        // Escape leaves the text alone, and the list stays away.
        cx.simulate_input("/d");
        cx.simulate_keystrokes("escape");
        cx.simulate_input("e");
        settle(cx);
        agent.read_with(cx, |agent, _| assert_eq!(agent.choices.panel, None));
        assert_eq!(draft(cx), "/de");

        // A complete name is sent at once. The agent is busy, so it waits.
        cx.simulate_keystrokes("ctrl-a backspace");
        cx.simulate_input("/deploy");
        settle(cx);
        cx.simulate_keystrokes("enter");
        settle(cx);
        cx.simulate_input("now");
        view.update_in(cx, |view, window, cx| {
            view.run(Command::UseSkill, window, cx)
        });
        cx.simulate_keystrokes("enter");
        settle(cx);
        assert_eq!(draft(cx), "/deploy now");
        agent.read_with(cx, |agent, _| {
            assert_eq!(agent.talk.queue()[0].text, "/deploy");
            assert!(!agent.talk.queue().is_empty());
        });
    }
}
