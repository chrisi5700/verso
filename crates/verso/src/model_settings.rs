//! The part of the settings page about models that are called over the network:
//! the key, the models, and which projects' code they may see.

use crate::keyring;
use crate::settings::{self, NAME_COMMANDS, QUEUE, SendCode};
use crate::settings_page::{heading, setting};
use crate::theme::{self, rgb, ui};
use crate::window::{count, muted, segment, segments};
use gpui::{
    AnyElement, App, Context, Entity, SharedString, Subscription, Task, Window, div, prelude::*,
};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::select::{SearchableVec, Select, SelectEvent, SelectItem, SelectState};
use toml_edit::{Array, Value};
use verso_model::{Account, Error, Key, Model, OpenRouter, Work};

/// Used while no key is saved, for systems without a keyring.
const VARIABLE: &str = "OPENROUTER_API_KEY";
const KEYS_PAGE: &str = "https://openrouter.ai/settings/keys";

type Choices = SelectState<SearchableVec<Choice>>;

pub(crate) struct ModelSettings {
    /// The project that is open.
    root: String,
    field: Entity<InputState>,
    key: KeyState,
    /// Why the last thing the user did with the key had no effect.
    problem: Option<SharedString>,
    writes: Entity<Choices>,
    decides: Entity<Choices>,
    /// Why there are no models to choose from.
    no_models: Option<SharedString>,
    /// Works on the key. A later task replaces an earlier one.
    working: Task<()>,
    _listing: Task<()>,
    _events: [Subscription; 3],
}

#[derive(Debug, PartialEq)]
enum KeyState {
    /// The keyring or OpenRouter was asked.
    Waiting,
    Missing,
    Present {
        saved: bool,
        /// What OpenRouter says about it.
        account: Result<Account, Error>,
    },
}

#[derive(Clone)]
struct Choice(Model);

impl SelectItem for Choice {
    type Value = String;

    fn title(&self) -> SharedString {
        self.0.name.clone().into()
    }

    fn render(&self, _: &mut Window, _: &mut App) -> impl IntoElement {
        div()
            .w_full()
            .flex()
            .gap_4()
            .child(div().flex_1().min_w_0().truncate().child(self.title()))
            .child(muted(price(&self.0)))
    }

    fn value(&self) -> &String {
        &self.0.id
    }

    fn matches(&self, query: &str) -> bool {
        let query = query.to_lowercase();
        let model = &self.0;
        model.name.to_lowercase().contains(&query) || model.id.to_lowercase().contains(&query)
    }
}

fn price(model: &Model) -> String {
    let dollars = |price: f64| match price {
        0.01.. => format!("${price:.2}"),
        _ => format!("${price:.3}"),
    };
    match model.price {
        None => String::new(),
        Some((0., 0.)) => "Free".into(),
        Some((read, 0.)) => dollars(read),
        Some((read, written)) => format!("{} / {}", dollars(read), dollars(written)),
    }
}

/// The models to choose from, with the chosen one even if it is not known.
fn choices(mut models: Vec<Model>, chosen: &str) -> SearchableVec<Choice> {
    if !models.iter().any(|model| model.id == chosen) {
        let model = Model {
            id: chosen.to_owned(),
            name: chosen.to_owned(),
            price: None,
        };
        models.insert(0, model);
    }
    let models: Vec<_> = models.into_iter().map(Choice).collect();
    models.into()
}

fn chosen(work: Work, cx: &App) -> String {
    let settings = settings::get(cx);
    match work {
        Work::Write => settings.write_model.clone(),
        Work::Decide => settings.decide_model.clone(),
    }
}

/// The key from the environment, unless a test is running.
fn key_from_environment() -> Option<Key> {
    let key = std::env::var(VARIABLE).ok().filter(|_| !cfg!(test))?;
    Key::new(&key)
}

/// The key to use, from the keyring or the environment.
pub(crate) async fn find_key() -> Result<Option<Key>, String> {
    let stored = keyring::read().await;
    let found = stored.as_ref().ok().cloned().flatten();
    match found
        .and_then(|key| Key::new(&key))
        .or_else(key_from_environment)
    {
        Some(key) => Ok(Some(key)),
        None => stored
            .map(|_| None)
            .map_err(|error| format!("The keyring could not be read: {error}")),
    }
}

impl ModelSettings {
    pub fn new(root: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = cx.new(|cx| {
            let mut field = InputState::new(window, cx).placeholder("Paste a key from OpenRouter");
            field.toggle_masked(window, cx);
            field
        });
        let entered = cx.subscribe_in(&field, window, |this, _, event, window, cx| match event {
            InputEvent::PressEnter { .. } => this.save(window, cx),
            InputEvent::Change => {
                this.problem = None;
                cx.notify();
            }
            _ => {}
        });
        let mut choice = |work| {
            let chosen = chosen(work, cx);
            let state = cx.new(|cx| {
                let mut state = SelectState::new(choices(Vec::new(), &chosen), None, window, cx)
                    .searchable(true);
                state.set_selected_value(&chosen, window, cx);
                state
            });
            let events = cx.subscribe(&state, move |_, _, event, cx| {
                let SelectEvent::Confirm(Some(id)) = event else {
                    return;
                };
                let name = match work {
                    Work::Write => "write",
                    Work::Decide => "decide",
                };
                settings::set(Some("models"), name, Some(id.as_str().into()), cx);
            });
            (state, events)
        };
        let (writes, write_events) = choice(Work::Write);
        let (decides, decide_events) = choice(Work::Decide);
        settings::observe(cx, window, |this, window, cx| {
            this.show_chosen(window, cx);
            cx.notify();
        });
        let mut this = Self {
            root,
            field,
            key: KeyState::Waiting,
            problem: None,
            writes,
            decides,
            no_models: None,
            working: Task::ready(()),
            _listing: Self::list(window, cx),
            _events: [entered, write_events, decide_events],
        };
        this.look_up(cx);
        this
    }

    /// Fetches the models to choose from.
    fn list(window: &mut Window, cx: &mut Context<Self>) -> Task<()> {
        if cfg!(test) {
            return Task::ready(());
        }
        let models = cx.background_executor().spawn(async {
            let service = OpenRouter::default();
            Ok((service.models(Work::Write)?, service.models(Work::Decide)?))
        });
        cx.spawn_in(window, async move |this, cx| {
            let models = models.await;
            // Fails only if the page has closed.
            let _ = this.update_in(cx, |this, window, cx| this.offer(models, window, cx));
        })
    }

    fn offer(
        &mut self,
        models: Result<(Vec<Model>, Vec<Model>), Error>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match models {
            Ok((writes, decides)) => {
                for (state, work, models) in [
                    (&self.writes, Work::Write, writes),
                    (&self.decides, Work::Decide, decides),
                ] {
                    let models = choices(models, &chosen(work, cx));
                    state.update(cx, |state, cx| state.set_items(models, window, cx));
                }
                self.show_chosen(window, cx);
            }
            Err(error) => {
                self.no_models = Some(format!("The models could not be listed: {error}").into());
            }
        }
        cx.notify();
    }

    /// Follows the settings, which may have been changed in the file.
    fn show_chosen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for (state, work) in [(&self.writes, Work::Write), (&self.decides, Work::Decide)] {
            let chosen = chosen(work, cx);
            state.update(cx, |state, cx| {
                if state.selected_value() != Some(&chosen) {
                    state.set_selected_value(&chosen, window, cx);
                }
            });
        }
    }

    /// Finds the key and asks OpenRouter about it.
    fn look_up(&mut self, cx: &mut Context<Self>) {
        self.key = KeyState::Waiting;
        let stored = cx.background_executor().spawn(keyring::read());
        self.working = cx.spawn(async move |this, cx| {
            let (stored, problem) = match stored.await {
                Ok(stored) => (stored, None),
                Err(error) => (
                    None,
                    Some(format!("The keyring could not be read: {error}")),
                ),
            };
            let stored = stored.and_then(|key| Key::new(&key));
            let saved = stored.is_some();
            let state = match stored.or_else(key_from_environment) {
                None => KeyState::Missing,
                Some(key) => {
                    let ask = async move { OpenRouter::default().account(&key) };
                    KeyState::Present {
                        saved,
                        account: cx.background_executor().spawn(ask).await,
                    }
                }
            };
            // Fails only if the page has closed.
            let _ = this.update(cx, |this, cx| {
                this.key = state;
                this.problem = problem.map(Into::into);
                cx.notify();
            });
        });
        cx.notify();
    }

    /// Keeps the key in the field, unless OpenRouter says that it is wrong.
    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.field.read(cx).value();
        if text.trim().is_empty() || self.key == KeyState::Waiting {
            return;
        }
        let Some(key) = Key::new(&text) else {
            self.problem = Some("This does not look like a key".into());
            cx.notify();
            return;
        };
        let before = std::mem::replace(&mut self.key, KeyState::Waiting);
        self.problem = None;
        self.working = cx.spawn_in(window, async move |this, cx| {
            let asked = key.clone();
            let ask = async move { OpenRouter::default().account(&asked) };
            let account = cx.background_executor().spawn(ask).await;
            let refused = match &account {
                Err(error @ (Error::Refused | Error::ManagementKey)) => Some(error.to_string()),
                // Without a connection it can still be right.
                _ => None,
            };
            let problem = match refused {
                Some(refused) => Some(refused),
                None => {
                    let write = async move { keyring::write(key.reveal()).await };
                    let written = cx.background_executor().spawn(write).await;
                    written.err().map(|error| {
                        format!(
                            "The keyring of this system did not take the key: {error}. \
                             You can set {VARIABLE} instead."
                        )
                    })
                }
            };
            // Fails only if the page has closed.
            let _ = this.update_in(cx, |this, window, cx| {
                if problem.is_none() {
                    this.field
                        .update(cx, |field, cx| field.set_value("", window, cx));
                }
                this.key = match problem {
                    Some(_) => before,
                    None => KeyState::Present {
                        saved: true,
                        account,
                    },
                };
                this.problem = problem.map(Into::into);
                cx.notify();
            });
        });
        cx.notify();
    }

    fn remove(&mut self, cx: &mut Context<Self>) {
        let removed = cx.background_executor().spawn(keyring::delete());
        self.working = cx.spawn(async move |this, cx| {
            let removed = removed.await;
            // Fails only if the page has closed.
            let _ = this.update(cx, |this, cx| match removed {
                Ok(()) => this.look_up(cx),
                Err(error) => {
                    this.problem = Some(format!("The key could not be removed: {error}").into());
                    cx.notify();
                }
            });
        });
    }

    fn key_field(&self, row: gpui::Div, cx: &mut Context<Self>) -> gpui::Div {
        let save = segment("Save", true)
            .on_click(cx.listener(|this, _, window, cx| this.save(window, cx)));
        row.child(div().w(ui(320.)).child(Input::new(&self.field)))
            .child(segments().child(save))
            .child(link("Get a key").on_click(|_, _, cx| cx.open_url(KEYS_PAGE)))
    }

    fn key_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let row = div().flex().items_center().gap_3();
        match &self.key {
            KeyState::Waiting => row.child(muted("Checking the key")),
            KeyState::Missing => self.key_field(row, cx),
            KeyState::Present { saved, account } => {
                let row = match account {
                    Ok(account) => {
                        let used = format!("${:.2} used this month", account.used_this_month);
                        let left = account.left.map(|left| muted(format!("${left:.2} left")));
                        row.child(account.label.clone())
                            .child(muted(used))
                            .children(left)
                    }
                    Err(Error::Failed(why)) => row
                        .child("Saved, but not checked")
                        .child(muted(why.clone())),
                    Err(error) => row.child(
                        div()
                            .text_color(rgb(theme::REMOVED))
                            .child(error.to_string()),
                    ),
                };
                match saved {
                    true => row.child(
                        link("Remove").on_click(cx.listener(|this, _, _, cx| this.remove(cx))),
                    ),
                    false => {
                        let other = div().flex().items_center().gap_3();
                        div()
                            .py_1()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(row.child(muted(format!("From {VARIABLE}"))))
                            .child(self.key_field(other, cx))
                    }
                }
            }
        }
        .into_any_element()
    }

    fn send_code_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let current = &settings::get(cx).send_code;
        let here = current.allows(&self.root);
        let (all, others) = match current {
            SendCode::Everywhere => (true, 0),
            SendCode::From(roots) => (false, roots.iter().filter(|r| **r != self.root).count()),
        };
        let option = |label, on, send: SendCode| {
            segment(label, on).on_click(move |_, _, cx| {
                settings::set(Some("models"), "send-code", Some(value(&send)), cx);
            })
        };
        let others = (others > 0).then(|| {
            muted(format!(
                "Also allowed for {}",
                count(others, "other project")
            ))
        });
        div()
            .flex()
            .items_center()
            .gap_3()
            .child(
                segments()
                    .child(option("Not allowed", !here, current.without(&self.root)))
                    .child(option(
                        "This project",
                        here && !all,
                        current.with(&self.root),
                    ))
                    .child(option("All projects", all, SendCode::Everywhere)),
            )
            .children(others)
            .into_any_element()
    }
}

fn link(label: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(label)
        .text_color(rgb(theme::LINK))
        .cursor_pointer()
        .child(label)
}

fn value(send: &SendCode) -> Value {
    match send {
        SendCode::Everywhere => true.into(),
        SendCode::From(roots) => roots.iter().collect::<Array>().into(),
    }
}

impl Render for ModelSettings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let select = |state: &Entity<Choices>, about: &'static str| {
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(div().debug_selector(|| about.into()).w(ui(320.)).child(
                    Select::new(state).menu_width(ui(480.)).search_placeholder(
                        "Search models (prices per million tokens, read / written)",
                    ),
                ))
                .child(muted(about))
                .into_any_element()
        };
        let problem = |text: SharedString| {
            div()
                .px_3()
                .pl(ui(272.))
                .text_color(rgb(theme::REMOVED))
                .child(text)
        };
        let note = "Sorting changes by purpose, when you ask for it, sends the changes and what was \
                    said in the open chats to models through OpenRouter. Explaining a step sends the \
                    step and the scripts and project files it names. The queue sends commands \
                    that Verso does not know, but only while another one waits. Naming commands sends those in the queue. The agent \
                    has its own connection, which nothing here affects.";
        let switch = |key: &'static str, on: bool, choices: &[(&'static str, bool)], about| {
            let choices = choices.iter().map(|&(name, value)| {
                let label = if value { "On" } else { "Off" };
                segment(label, on == value).on_click(move |_, _, cx| {
                    settings::set(Some("models"), key, Some(name.into()), cx);
                })
            });
            // Otherwise a click on one is taken for one on the other.
            let choices = segments().id(key).children(choices);
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(choices)
                .child(muted(about))
                .into_any_element()
        };
        let queue = switch(
            "queue",
            settings::get(cx).queue,
            &QUEUE,
            "Builds and tests of all agents run one after the other",
        );
        let names = switch(
            "name-commands",
            settings::get(cx).name_commands,
            &NAME_COMMANDS,
            "Short names for commands in the queue, such as \"Build and test\". Costs a little",
        );
        div()
            .child(heading("Models"))
            .child(
                div()
                    .px_3()
                    .pb_1()
                    .max_w(ui(760.))
                    .text_color(rgb(theme::MUTED))
                    .child(note),
            )
            .child(setting("OpenRouter key", self.key_row(cx)))
            .children(self.problem.clone().map(problem))
            .child(setting("Send code to models", self.send_code_row(cx)))
            .child(setting(
                "Model that writes",
                select(&self.writes, "Text, such as names for purposes"),
            ))
            .child(setting(
                "Model that decides",
                select(&self.decides, "Quick choices, such as what a change is for"),
            ))
            .children(self.no_models.clone().map(problem))
            .child(setting("Queue for agents", queue))
            .child(setting("Name commands", names))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::tests::{open, settle};
    use gpui::TestAppContext;

    fn model(id: &str, price: Option<(f64, f64)>) -> Model {
        Model {
            id: id.into(),
            name: id.to_uppercase(),
            price,
        }
    }

    #[test]
    fn prices_are_short() {
        let shown = |read, written| price(&model("a", Some((read, written))));
        assert_eq!(shown(0.1, 0.5), "$0.10 / $0.50");
        assert_eq!(shown(0.021, 0.), "$0.02");
        assert_eq!(shown(0.004, 0.), "$0.004");
        assert_eq!(shown(0., 0.), "Free");
    }

    #[gpui::test]
    fn the_chosen_model_is_shown_and_followed(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (_, cx) = open(directory.path(), ["a\n", "b\n"], cx);
        let page =
            cx.update(|window, cx| cx.new(|cx| ModelSettings::new("/project".into(), window, cx)));
        settle(cx);
        let shown = |cx: &mut gpui::VisualTestContext| {
            page.read_with(cx, |page, cx| {
                let value = |state: &Entity<Choices>| state.read(cx).selected_value().cloned();
                (value(&page.writes).unwrap(), value(&page.decides).unwrap())
            })
        };
        page.read_with(cx, |page, _| assert_eq!(page.key, KeyState::Missing));
        // The chosen one is there even if the service does not list it.
        let lists = (vec![model("x/y", None)], vec![model("d/e", None)]);
        page.update_in(cx, |page, window, cx| page.offer(Ok(lists), window, cx));
        let (writes, decides) = (OpenRouter::WRITES.into(), OpenRouter::DECIDES.into());
        assert_eq!(shown(cx), (writes, decides));

        cx.update(|_, cx| settings::set(Some("models"), "write", Some("x/y".into()), cx));
        settle(cx);
        assert_eq!(shown(cx).0, "x/y");

        // Something that is no key never leaves this program.
        page.update_in(cx, |page, window, cx| {
            page.field
                .update(cx, |field, cx| field.set_value("not a key", window, cx));
            page.save(window, cx);
            assert_eq!(page.key, KeyState::Missing);
            assert!(page.problem.is_some());
        });
    }

    #[gpui::test]
    fn a_model_is_chosen_from_the_list(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (view, cx) = open(directory.path(), ["a\n", "b\n"], cx);
        view.update_in(cx, |view, window, cx| {
            view.run(crate::Command::OpenSettings, window, cx);
        });
        settle(cx);
        let page = view.read_with(cx, |view, cx| view.model_settings(cx).unwrap());
        let lists = (vec![model("x/y", None)], vec![model("d/e", None)]);
        page.update_in(cx, |page, window, cx| page.offer(Ok(lists), window, cx));
        settle(cx);
        let at = cx
            .debug_bounds("Text, such as names for purposes")
            .unwrap()
            .center();
        cx.simulate_click(at, gpui::Modifiers::default());
        settle(cx);
        cx.simulate_input("x/");
        settle(cx);
        cx.simulate_keystrokes("enter");
        settle(cx);
        let chosen = cx.update(|_, cx| settings::get(cx).write_model.clone());
        assert_eq!(chosen, "x/y");
    }
}
