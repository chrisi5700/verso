//! What agents ask Verso to do: seeing, writing to and starting each other.

use super::{What, Workspaces};
use crate::agent::AgentPane;
use crate::window::{title, warn};
use gpui::{App, Context, Entity, EntityId, Global, Window, prelude::*};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use verso_agent::{Agent, Call, Conversation, Letter, Offer, Received, Sender, Wish, welcome};
use verso_git::{Repository, Worktree};

/// More agents that were started by others do not work at the same time.
const MOST_STARTED: usize = 8;

/// An agent as others know it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Known {
    pub title: String,
    /// The name of its worktree.
    pub tree: String,
}

/// The agents of all open worktrees, by their address.
#[derive(Default)]
struct Agents(BTreeMap<String, Known>);

impl Global for Agents {}

pub(crate) fn agent_called<'a>(address: &str, cx: &'a App) -> Option<&'a Known> {
    cx.try_global::<Agents>()?.0.get(address)
}

pub(super) fn chat_title(pane: &AgentPane) -> String {
    let title: String = pane.talk.title().unwrap_or("New chat").into();
    title.chars().take(80).collect()
}

pub(super) fn file_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    name.to_string_lossy().into_owned()
}

/// The worktree that an agent means.
fn tree_called<'a>(trees: &'a [Worktree], name: &str) -> Result<&'a Worktree, String> {
    let here = || trees.iter().filter(|tree| !tree.missing);
    let path = here().find(|tree| tree.path == Path::new(name));
    let named = || here().find(|tree| file_name(&tree.path) == name);
    let branch = || here().find(|tree| tree.branch.as_deref() == Some(name));
    path.or_else(named).or_else(branch).ok_or_else(|| {
        let names: Vec<_> = here().map(|tree| file_name(&tree.path)).collect();
        format!(
            "There is no worktree \"{name}\". There are: {}. A new one has to be made with Git \
             first, if the user wants that.",
            names.join(", ")
        )
    })
}

/// The models of an agent with their levels of effort, for an agent to read.
fn models(offer: &Offer) -> String {
    let models = offer.models.iter().map(|model| match &model.efforts[..] {
        [] => model.id.clone(),
        efforts => format!("{} ({})", model.id, efforts.join(", ")),
    });
    models.collect::<Vec<_>>().join(", ")
}

/// Gives a new chat the model and effort that were asked for. Without an offer
/// they cannot be checked, and the agent says it if there is no such model.
fn choose(
    talk: &mut Conversation,
    offer: Option<&Offer>,
    model: Option<String>,
    effort: Option<String>,
) -> Result<(), String> {
    if let Some(name) = model {
        let id = match offer {
            None => name,
            Some(offer) => {
                let known = offer.model_meant(&name).ok_or_else(|| {
                    let agent = talk.agent.name();
                    format!(
                        "{agent} has no single model \"{name}\". It has: {}.",
                        models(offer)
                    )
                })?;
                known.id.clone()
            }
        };
        talk.model.clone_from(&id);
        talk.picks.model = Some(id);
        // The effort was chosen for another model, which may have other levels.
        let known = offer.and_then(|offer| offer.model(&talk.model));
        let fits = |effort: &String| known.is_some_and(|known| known.efforts.contains(effort));
        talk.picks.effort = talk.picks.effort.take().filter(fits);
        talk.effort = talk.picks.effort.clone().unwrap_or_default();
    }
    if let Some(effort) = effort {
        let effort = effort.to_lowercase();
        let current = talk.picks.model.as_ref().unwrap_or(&talk.model);
        let known = offer.and_then(|offer| offer.model(current));
        if let Some(known) = known.filter(|known| !known.efforts.contains(&effort)) {
            return Err(match &known.efforts[..] {
                [] => format!("{} has no levels of effort.", known.name),
                efforts => format!(
                    "{} has no effort \"{effort}\". It has: {}.",
                    known.name,
                    efforts.join(", ")
                ),
            });
        }
        talk.effort.clone_from(&effort);
        talk.picks.effort = Some(effort);
    }
    Ok(())
}

/// What a new agent is to do.
struct Order {
    /// Which model and effort, unless it is left to the agent.
    model: Option<String>,
    effort: Option<String>,
    /// The same as the one that starts it, unless it says so.
    agent: Option<Agent>,
    task: String,
    title: String,
}

impl Workspaces {
    pub(super) fn panes(&self, cx: &App) -> Vec<(PathBuf, Entity<AgentPane>)> {
        let panes = self.open.iter().flat_map(|open| {
            let chats = &open.view.read(cx).chats;
            (0..chats.len()).map(|index| (open.root.clone(), chats.pane(index).clone()))
        });
        // Subagents have no address of their own.
        let panes = panes.filter(|(_, pane)| pane.read(cx).helper_of().is_none());
        panes.collect()
    }

    /// Keeps what the chats show about each other up to date.
    pub(super) fn note_agents(&self, cx: &mut Context<Self>) {
        let agents = self.panes(cx).into_iter().map(|(root, pane)| {
            let pane = pane.read(cx);
            let known = Known {
                title: chat_title(pane),
                tree: file_name(&root),
            };
            (pane.talk.address.clone(), known)
        });
        let agents = agents.collect();
        if cx.try_global::<Agents>().map(|known| &known.0) != Some(&agents) {
            cx.set_global(Agents(agents));
        }
    }

    pub(super) fn at(&self, address: &str, cx: &App) -> Option<(PathBuf, Entity<AgentPane>)> {
        let mut panes = self.panes(cx).into_iter();
        panes.find(|(_, pane)| pane.read(cx).talk.address == address)
    }

    fn with_id(&self, chat: EntityId, cx: &App) -> Option<(PathBuf, Entity<AgentPane>)> {
        let mut panes = self.panes(cx).into_iter();
        panes.find(|(_, pane)| pane.entity_id() == chat)
    }

    pub(super) fn go_to_address(
        &mut self,
        address: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.at(address, cx) {
            Some((root, pane)) => {
                self.go(&root, What::Chat(pane.entity_id()), window, cx);
            }
            None => warn(
                "This chat is not open",
                "It was closed, or its worktree is not open any more.",
                window,
                cx,
            ),
        }
    }

    /// Does what an agent asks for, and answers it.
    pub(super) fn call(
        &mut self,
        chat: EntityId,
        call: Call,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((root, pane)) = self.with_id(chat, cx) else {
            return;
        };
        let trees = self.trees(cx);
        let map = self.map.entity_id();
        match call.wish.clone() {
            Wish::Message { to, text } => {
                let outcome = self.pass_on(&pane, &to, text, cx);
                pane.read(cx).answer_call(&call, outcome);
            }
            Wish::List => cx
                .spawn(async move |this, cx| {
                    let trees = trees.await;
                    // Fails only if the window has closed.
                    let _ = this.update(cx, |this, cx| {
                        let list = this.list(&pane, &trees.unwrap_or_default(), cx);
                        pane.read(cx).answer_call(&call, Ok(list));
                    });
                })
                .detach(),
            Wish::Start {
                task,
                title,
                worktree,
                agent,
                model,
                effort,
            } => cx
                .spawn_in(window, async move |this, cx| {
                    let order = Order {
                        agent,
                        model,
                        effort,
                        task,
                        title,
                    };
                    let place = match worktree {
                        None => Ok(root),
                        Some(name) => trees.await.and_then(|trees| {
                            tree_called(&trees, &name).map(|tree| tree.path.clone())
                        }),
                    };
                    let place = match place {
                        Ok(place) => Self::open_quietly(this.clone(), place, map, cx).await,
                        problem => problem,
                    };
                    // Fails only if the window has closed.
                    let _ = this.update_in(cx, |this, window, cx| {
                        let started = place
                            .and_then(|place| this.start_agent(&pane, &place, order, window, cx));
                        pane.read(cx).answer_call(&call, started);
                    });
                })
                .detach(),
        }
    }

    fn trees(&self, cx: &App) -> gpui::Task<Result<Vec<Worktree>, String>> {
        let repository = self.current().read(cx).repository.clone();
        cx.background_executor().spawn(async move {
            if repository.no_git().is_some() {
                return Ok(vec![Worktree {
                    path: repository.root().to_owned(),
                    head: None,
                    branch: None,
                    locked: false,
                    missing: false,
                }]);
            }
            repository.worktrees().map_err(|error| error.to_string())
        })
    }

    /// Everyone there is, for an agent to read.
    fn list(&self, own: &Entity<AgentPane>, trees: &[Worktree], cx: &App) -> String {
        let mut text = String::new();
        let panes = self.panes(cx);
        for tree in trees.iter().filter(|tree| !tree.missing) {
            let branch = tree.branch.as_deref().unwrap_or("no branch");
            let name = file_name(&tree.path);
            text += &format!("Worktree {name} ({branch}) at {}\n", tree.path.display());
            for (_, pane) in panes.iter().filter(|(root, _)| *root == tree.path) {
                let you = if pane == own { " (you)" } else { "" };
                let pane = pane.read(cx);
                if you.is_empty() && pane.is_empty() {
                    continue;
                }
                let state = match (pane.talk.ask(), pane.is_working()) {
                    (Some(_), _) => "waits for an answer from the user",
                    (None, true) => "is working",
                    (None, false) => "is idle",
                };
                let title = chat_title(pane);
                let agent = pane.talk.agent.name();
                text += &format!(
                    "- {}{you}: \"{title}\" ({agent}), {state}\n",
                    pane.talk.address
                );
            }
        }
        for agent in Agent::ALL {
            if let Some(offer) = self.offer(agent, cx) {
                text += &format!("Models of {}: {}\n", agent.name(), models(&offer));
            }
        }
        text
    }

    /// What this kind of agent offers, if one is open that has said so.
    fn offer(&self, agent: Agent, cx: &App) -> Option<Offer> {
        self.panes(cx).iter().find_map(|(_, pane)| {
            let pane = pane.read(cx);
            let offer = pane.choices.offer.clone();
            offer.filter(|offer| pane.talk.agent == agent && !offer.models.is_empty())
        })
    }

    /// Sends a message from one agent to another.
    fn pass_on(
        &mut self,
        from: &Entity<AgentPane>,
        to: &str,
        text: String,
        cx: &mut Context<Self>,
    ) -> Result<String, String> {
        let Some((root, target)) = self.at(to, cx) else {
            return Err(format!(
                "There is no agent {to} any more. list_agents shows who is there."
            ));
        };
        if target == *from {
            return Err("This is your own address.".into());
        }
        let (letter, alone) = Self::letter(from, text, cx);
        let received = target.update(cx, |pane, cx| pane.receive(letter, alone, cx));
        let title = chat_title(target.read(cx));
        let whom = format!("\"{title}\" in {}", file_name(&root));
        Ok(match received {
            Received::Now(_) => format!("Delivered to {whom}."),
            Received::Later => {
                format!("Delivered to {whom}, which reads it after its current turn.")
            }
            Received::Held => format!(
                "Kept for {whom}. The user has to let it through first, because they stopped \
                 that agent or because agents went on for long without them."
            ),
        })
    }

    /// A message by an agent, and how many turns agents have caused with it.
    fn letter(from: &Entity<AgentPane>, text: String, cx: &App) -> (Letter, u32) {
        let pane = from.read(cx);
        let from = Sender {
            address: pane.talk.address.clone(),
            name: chat_title(pane),
            maker: pane.talk.agent.maker(),
        };
        (Letter { from, text }, pane.talk.alone() + 1)
    }

    /// Tells an agent how the task ended that it gave.
    pub(super) fn report(&mut self, chat: EntityId, to: &str, text: &str, cx: &mut Context<Self>) {
        if let Some((_, pane)) = self.with_id(chat, cx) {
            // Nobody needs to know if the other one is gone.
            let _ = self.pass_on(&pane, to, text.to_owned(), cx);
        }
    }

    fn start_agent(
        &mut self,
        from: &Entity<AgentPane>,
        root: &Path,
        order: Order,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<String, String> {
        let panes = self.panes(cx).into_iter();
        let started = panes.filter(|(_, pane)| {
            let pane = pane.read(cx);
            pane.talk.reports_to.is_some() && pane.is_working()
        });
        if started.count() >= MOST_STARTED {
            return Err(format!(
                "{MOST_STARTED} agents that others started are working already. Wait until one of \
                 them is done."
            ));
        }
        let open = self.open.iter().find(|open| open.root == root);
        let view = open
            .ok_or("The worktree could not be opened.")?
            .view
            .clone();
        let Order {
            agent,
            model,
            effort,
            task,
            title,
        } = order;
        let (letter, alone) = Self::letter(from, task, cx);
        let talk = &from.read(cx).talk;
        let mut new = talk.with_same_choices();
        new.switch(agent.unwrap_or(talk.agent));
        let offer = self.offer(new.agent, cx);
        choose(&mut new, offer.as_ref(), model, effort)?;
        if !talk.mode.is_empty() {
            // It must not be allowed more than the one that starts it.
            new.picks.mode = Some(talk.mode.clone());
        }
        new.title = Some(title.clone());
        new.reports_to = Some(talk.address.clone());
        let pane = view.update(cx, |view, cx| {
            view.start_chat(new, letter, alone, window, cx)
        });
        self.note_agents(cx);
        let talk = &pane.read(cx).talk;
        let waits = match talk.is_working() {
            true => "works on it now",
            false => {
                "waits until the user lets it begin, because agents went on for long without them"
            }
        };
        let rest = format!(
            "(\"{title}\" in {}) {waits}. It sends you a message when it is done, so do not wait \
             for it.",
            root.display()
        );
        Ok(welcome(&talk.address, &rest))
    }

    /// Opens a worktree without showing it. `map` is of the repository that was
    /// open when an agent asked for this.
    async fn open_quietly(
        this: gpui::WeakEntity<Self>,
        root: PathBuf,
        map: EntityId,
        cx: &mut gpui::AsyncWindowContext,
    ) -> Result<PathBuf, String> {
        let is_open = |this: &Self| this.open.iter().any(|open| open.root == root);
        let gone = || "Verso is closing.".to_owned();
        if this
            .read_with(cx, |this, _| is_open(this))
            .map_err(|_| gone())?
        {
            return Ok(root);
        }
        let path = root.clone();
        let found = cx
            .background_executor()
            .spawn(async move { Repository::open(&path) });
        let repository = found.await.map_err(|error| error.to_string())?;
        let root = repository.root().to_owned();
        this.update_in(cx, |this, window, cx| {
            if this.map.entity_id() != map {
                return Err("The user has opened another repository.".to_owned());
            }
            // The reader may have opened it in the meantime.
            if this.open.iter().any(|open| open.root == root) {
                return Ok(());
            }
            let focused = window.focused(cx);
            let map = this.map.clone();
            let new = Self::workspace(repository, &map, window, cx);
            new.view.update(cx, |view, cx| view.set_active(false, cx));
            this.open.push(new);
            // It took these when it was made.
            window.set_window_title(&title(&this.current().read(cx).repository));
            if let Some(focused) = focused {
                focused.focus(window, cx);
            }
            Ok(())
        })
        .map_err(|_| gone())??;
        Ok(root)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::branches::tests::sample;
    use crate::code::tests::settle;
    use gpui::TestAppContext;
    use verso_agent::{Event, Item, Model, Tool, ToolState};

    fn done(answer: &str) -> Vec<Event> {
        vec![
            Event::TextDone(answer.into()),
            Event::Ended {
                error: None,
                result: String::new(),
                cost: None,
                window: None,
            },
        ]
    }

    #[test]
    fn a_model_is_found_by_what_people_call_it() {
        let model = |id: &str, name: &str, older: bool, efforts: &[&str]| Model {
            id: id.into(),
            full_id: id.into(),
            name: name.into(),
            about: String::new(),
            older,
            default: false,
            efforts: efforts.iter().map(|effort| effort.to_string()).collect(),
        };
        let offer = Offer {
            models: vec![
                model("gpt-6.3-astra", "GPT-6.3-Astra", false, &["low", "high"]),
                model("gpt-6.3", "GPT-6.3", false, &["low", "max"]),
                model("gpt-6.2-astra", "GPT-6.2-Astra", true, &[]),
            ],
            ..Offer::default()
        };
        let mut talk = Conversation::default();
        talk.picks.effort = Some("high".into());
        let mut pick = |model: &str, effort: Option<&str>| {
            let model = (!model.is_empty()).then(|| model.to_owned());
            let chosen = choose(&mut talk, Some(&offer), model, effort.map(String::from));
            chosen.map(|()| (talk.picks.model.clone().unwrap(), talk.picks.effort.clone()))
        };
        let high = Some("high".to_owned());
        // The effort stays if the model has it.
        assert_eq!(pick("Astra 6.3", None), Ok(("gpt-6.3-astra".into(), high)));
        assert_eq!(pick("GPT 6.3", None), Ok(("gpt-6.3".into(), None)));
        let max = Some("max".to_owned());
        assert_eq!(pick("", Some("Max")), Ok(("gpt-6.3".into(), max)));
        assert_eq!(pick("astra 6.2", None), Ok(("gpt-6.2-astra".into(), None)));
        // The newer one is meant.
        assert_eq!(pick("astra", None), Ok(("gpt-6.3-astra".into(), None)));
        assert!(
            pick("astra", Some("max"))
                .unwrap_err()
                .contains("low, high")
        );
        let unknown = pick("Opus", None).unwrap_err();
        assert!(unknown.contains("gpt-6.3-astra (low, high)"), "{unknown}");
    }

    #[gpui::test]
    fn an_agent_works_in_another_worktree_and_reports(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let root = sample(directory.path());
        cx.update(|cx| crate::init(None, cx));
        let repository = Repository::discover(&root).unwrap();
        let trees = repository.worktrees().unwrap();
        let other = tree_called(&trees, "feat/one").unwrap().path.clone();
        assert!(tree_called(&trees, "nowhere").is_err());
        let (this, cx) = cx.add_window_view(|window, cx| Workspaces::new(repository, window, cx));
        settle(cx);
        let main = this.read_with(cx, |this, cx| this.panes(cx)[0].1.clone());
        main.update(cx, |pane, cx| pane.send_text("Hello".into(), cx));
        main.update(cx, |pane, cx| {
            pane.apply(done("Hi"), cx);
            pane.talk.model = "opus".into();
            pane.talk.mode = "auto".into();
        });

        let opened = this.update_in(cx, |this, window, cx| {
            let (other, map) = (other.clone(), this.map.entity_id());
            cx.spawn_in(window, async move |this, cx| {
                Workspaces::open_quietly(this, other, map, cx).await
            })
        });
        settle(cx);
        settle(cx);
        assert_eq!(cx.foreground_executor().block_on(opened), Ok(other.clone()));
        let answer = this.update_in(cx, |this, window, cx| {
            assert_eq!((this.open.len(), this.current), (2, 0));
            let (task, title) = ("Fix the button".into(), "Button".into());
            let agent = Some(Agent::Codex);
            let order = Order {
                agent,
                model: Some("astra 6.3".into()),
                effort: None,
                task,
                title,
            };
            this.start_agent(&main, &other, order, window, cx)
        });
        assert!(answer.unwrap().starts_with("Agent "));
        settle(cx);
        let helper = this.read_with(cx, |this, cx| {
            // The reader stays where they are, and finds it on the way there.
            let view = this.open[1].view.read(cx);
            assert_eq!(this.current, 0);
            let pane = view.agent().clone();
            let talk = &pane.read(cx).talk;
            assert_eq!((talk.title(), talk.alone()), (Some("Button"), 1));
            assert!(talk.is_working());
            // It may do the same, but has models of its own. No other Codex has
            // said yet what they are called.
            assert_eq!(talk.agent, Agent::Codex);
            assert_eq!(talk.picks.mode.as_deref(), Some("auto"));
            assert_eq!(talk.picks.model.as_deref(), Some("astra 6.3"));
            let list = this.list(&main, &trees, cx);
            assert!(
                list.contains("(you): \"Hello\" (Claude), is idle"),
                "{list}"
            );
            assert!(list.contains("\"Button\" (Codex), is working"), "{list}");
            pane
        });

        helper.update(cx, |pane, cx| pane.apply(done("Ready to merge"), cx));
        settle(cx);
        let address = main.read_with(cx, |pane, _| {
            assert_eq!(pane.talk.alone(), 2);
            let Some(Item::From(letter)) = pane.talk.items().last() else {
                panic!("{:?}", pane.talk.items());
            };
            assert_eq!(letter.text, "Ready to merge");
            assert_eq!(letter.from.name, "Button");
            assert_eq!(letter.from.maker, Agent::Codex.maker());
            letter.from.address.clone()
        });
        // It is told once, and its name leads to it.
        helper.update(cx, |pane, cx| {
            pane.send_text("Thanks".into(), cx);
            pane.apply(done("Fine"), cx);
        });
        this.update_in(cx, |this, window, cx| {
            assert_eq!(main.read(cx).talk.items().len(), 3);
            assert!(this.pass_on(&main, &address, "And?".into(), cx).is_ok());
            assert!(this.pass_on(&main, "nobody", "And?".into(), cx).is_err());
            this.go_to_address(&address, window, cx);
        });
        settle(cx);
        this.read_with(cx, |this, _| assert_eq!(this.current, 1));
    }

    #[gpui::test]
    fn a_worktree_opened_twice_at_once_is_there_once(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let root = sample(directory.path());
        cx.update(|cx| crate::init(None, cx));
        let repository = Repository::discover(&root).unwrap();
        let trees = repository.worktrees().unwrap();
        let other = tree_called(&trees, "feat/one").unwrap().path.clone();
        let (this, cx) = cx.add_window_view(|window, cx| Workspaces::new(repository, window, cx));
        settle(cx);
        this.update_in(cx, |this, window, cx| {
            let (path, map) = (other.clone(), this.map.entity_id());
            cx.spawn_in(window, async move |this, cx| {
                Workspaces::open_quietly(this, path, map, cx).await
            })
            .detach();
            this.go(&other, What::Nothing, window, cx);
        });
        settle(cx);
        settle(cx);
        this.read_with(cx, |this, _| {
            assert_eq!((this.open.len(), this.current), (2, 1));
        });

        // One of a repository that was left in the meantime does not come along.
        let folder = tempfile::tempdir().unwrap();
        let folder = Repository::open(folder.path()).unwrap();
        let (third, opened) = this.update_in(cx, |this, window, cx| {
            this.forget(&root, window, cx);
            this.go(&root, What::Nothing, window, cx);
            let (path, map) = (root.clone(), this.map.entity_id());
            let opened = cx.spawn_in(window, async move |this, cx| {
                Workspaces::open_quietly(this, path, map, cx).await
            });
            this.open_folder(&folder, window, cx);
            (folder.root().to_owned(), opened)
        });
        settle(cx);
        settle(cx);
        assert!(cx.foreground_executor().block_on(opened).is_err());
        this.read_with(cx, |this, _| {
            let roots: Vec<_> = this.open.iter().map(|open| open.root.clone()).collect();
            assert_eq!(roots, [third]);
        });
    }

    #[gpui::test]
    fn a_subagent_can_be_read_in_a_tab(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (view, cx) = crate::code::tests::open(directory.path(), ["a\n", "b\n"], cx);
        let main = view.read_with(cx, |view, _| view.agent().clone());
        let tool = |id: &str, name: &str| {
            Event::Tool(Tool {
                id: id.into(),
                name: name.into(),
                summary: "x".into(),
                path: None,
                sends: None,
                detail: String::new(),
                output: String::new(),
                state: ToolState::Running,
                explanation: None,
            })
        };
        let within = |event| Event::Helper {
            step: "s".into(),
            event: Box::new(event),
        };
        main.update(cx, |pane, cx| {
            pane.send_text("Look".into(), cx);
            let started = Event::HelperStarted {
                step: "s".into(),
                about: "Find it".into(),
                kind: "Explore".into(),
                task: "Find the thing".into(),
                background: false,
            };
            pane.apply(
                vec![tool("s", "Agent"), started, within(tool("t", "Read"))],
                cx,
            );
            assert_eq!(pane.talk.items().len(), 2);
            cx.emit(crate::agent::AgentEvent::Helper("s".into()));
        });
        settle(cx);
        view.read_with(cx, |view, cx| {
            let shown = view.chats.current().read(cx);
            assert_eq!(shown.talk.items().len(), 2);
            assert!(shown.is_helping(cx));
            // Commands are still about the chat.
            assert_eq!(*view.agent(), main);
        });
        main.update(cx, |pane, cx| {
            let over = Event::ToolDone {
                id: "s".into(),
                failed: false,
                output: "Here".into(),
            };
            pane.apply(vec![within(Event::TextDone("Here".into())), over], cx);
        });
        settle(cx);
        view.update_in(cx, |view, window, cx| {
            let shown = view.chats.current().read(cx);
            assert_eq!(shown.talk.items().len(), 3);
            assert!(!shown.is_helping(cx));
            // What is written goes to the chat and not to the subagent.
            view.run(crate::Command::WriteToAgent, window, cx);
            assert_eq!(*view.chats.current(), main);
            // Opening it again finds the same tab, and closing it leads back.
            main.update(cx, |_, cx| {
                cx.emit(crate::agent::AgentEvent::Helper("s".into()))
            });
        });
        settle(cx);
        cx.simulate_keystrokes("ctrl-w");
        settle(cx);
        view.read_with(cx, |view, _| {
            assert_eq!(view.chats.len(), 1);
            assert_eq!(*view.chats.current(), main);
        });
    }
}
