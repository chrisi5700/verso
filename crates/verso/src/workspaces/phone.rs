//! What a paired phone sees of the chats, and what it does in them.

use super::Workspaces;
use super::calls::file_name;
use crate::agent::{AgentPane, News};
use gpui::{App, Context, Window};
use std::path::Path;
use verso_agent::Reply;
use verso_remote::{Act, Answer, Call, Line, Look, Open};

const CLOSED: &str = "This chat is not open any more";
const ANSWERED: &str = "This question is not open any more";

fn open(pane: &AgentPane, count: usize) -> Open {
    let items = pane.talk.items();
    let first = items.len().saturating_sub(count);
    Open {
        total: items.len(),
        items: items[first..].to_vec(),
        times: (first..items.len())
            .map(|index| pane.talk.time(index))
            .collect(),
        queue: pane.talk.queue().to_vec(),
        paused: pane.talk.is_paused(),
        ask: pane.talk.ask().cloned(),
    }
}

impl Workspaces {
    pub(super) fn phone_called(&mut self, call: Call, window: &mut Window, cx: &mut Context<Self>) {
        // The answers only fail if the phone does not wait any more.
        match call {
            Call::Look {
                chat,
                count,
                answer,
            } => {
                let _ = answer.send(self.look(chat.as_deref(), count, cx));
            }
            Call::Seen { chat } => {
                let Some((_, pane)) = self.at(&chat, cx) else {
                    return;
                };
                // What asks is only seen once it is answered.
                pane.update(cx, |pane, cx| {
                    if matches!(pane.news(), Some(News::Stopped | News::Failed)) {
                        pane.seen(cx);
                    }
                });
            }
            Call::Item {
                chat,
                index,
                answer,
            } => {
                let pane = self.at(&chat, cx).map(|(_, pane)| pane);
                let item = pane.and_then(|pane| pane.read(cx).talk.items().get(index).cloned());
                let _ = answer.send(item);
            }
            Call::Act { act, answer } => {
                let _ = answer.send(self.act(act, window, cx));
            }
            Call::Paired => crate::remote::paired(cx),
        }
    }

    fn look(&self, chat: Option<&str>, count: usize, cx: &App) -> Look {
        let shown = chat
            .and_then(|chat| self.at(chat, cx))
            .map(|(_, pane)| pane);
        let panes = self.panes(cx);
        let place = |root: &Path| {
            let name = file_name(root);
            let mut others = panes.iter().filter(|(other, _)| other != root);
            match others.any(|(other, _)| file_name(other) == name) {
                // Otherwise a new chat could begin in the wrong one.
                true => root.display().to_string(),
                false => name,
            }
        };
        let chats = panes.iter().map(|(root, pane)| {
            let pane = pane.read(cx);
            Line {
                address: pane.talk.address.clone(),
                title: pane
                    .talk
                    .title()
                    .map(|title| title.chars().take(200).collect()),
                place: place(root),
                agent: pane.talk.agent,
                state: pane.state(),
                works: pane.is_working(),
                asks: pane.talk.ask().is_some(),
            }
        });
        Look {
            chats: chats.collect(),
            open: shown.map(|pane| open(pane.read(cx), count)),
        }
    }

    fn act(
        &mut self,
        act: Act,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Option<String>, String> {
        let find = |chat: &str, cx: &App| self.at(chat, cx).ok_or_else(|| CLOSED.to_owned());
        match act {
            Act::Send { chat, text } => {
                let (_, pane) = find(&chat, cx)?;
                pane.update(cx, |pane, cx| pane.send_text(text, cx));
            }
            Act::Stop { chat } => {
                let (_, pane) = find(&chat, cx)?;
                // It may have stopped by itself just now.
                pane.update(cx, |pane, cx| {
                    if pane.is_working() {
                        pane.stop(cx);
                    }
                });
            }
            Act::Resume { chat } => {
                let (_, pane) = find(&chat, cx)?;
                pane.update(cx, |pane, cx| pane.resume(cx));
            }
            Act::Unqueue { chat, id } => {
                let (_, pane) = find(&chat, cx)?;
                pane.update(cx, |pane, cx| pane.unqueue(id, cx));
            }
            Act::Answer { chat, ask, answer } => {
                let (_, pane) = find(&chat, cx)?;
                let reply = match answer {
                    Answer::Allow => Reply::Allow,
                    Answer::Deny => Reply::Deny,
                    Answer::Options(options) => Reply::Answers(options),
                };
                // It may have come late, and something else is asked by now.
                let mut asked = pane.read(cx).talk.asks().iter();
                let id = asked
                    .find(|open| open.token == ask)
                    .map(|ask| ask.id.clone());
                let id = id.ok_or(ANSWERED)?;
                pane.update(cx, |pane, cx| pane.reply(&id, reply, cx));
            }
            Act::New {
                beside,
                agent,
                text,
            } => {
                let (root, _) = find(&beside, cx)?;
                let mut open = self.open.iter();
                let open = open.find(|open| open.root == root).ok_or(CLOSED)?;
                let chat = open
                    .view
                    .update(cx, |view, cx| view.begin_chat(agent, text, window, cx));
                return Ok(Some(chat));
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::branches::tests::sample;
    use crate::code::tests::settle;
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use std::sync::mpsc;
    use verso_agent::{Agent, Ask, Event, Item};
    use verso_git::Repository;

    fn act(
        this: &Entity<Workspaces>,
        act: Act,
        cx: &mut VisualTestContext,
    ) -> Result<Option<String>, String> {
        let (answer, outcome) = mpsc::channel();
        this.update_in(cx, |this, window, cx| {
            this.phone_called(Call::Act { act, answer }, window, cx);
        });
        settle(cx);
        outcome.try_recv().unwrap()
    }

    fn look(
        this: &Entity<Workspaces>,
        chat: &str,
        count: usize,
        cx: &mut VisualTestContext,
    ) -> Look {
        let (answer, look) = mpsc::channel();
        let chat = Some(chat.to_owned());
        this.update_in(cx, |this, window, cx| {
            let call = Call::Look {
                chat,
                count,
                answer,
            };
            this.phone_called(call, window, cx);
        });
        look.try_recv().unwrap()
    }

    #[gpui::test]
    fn a_phone_writes_to_agents_and_begins_chats(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let root = sample(directory.path());
        cx.update(|cx| crate::init(None, cx));
        let repository = Repository::discover(&root).unwrap();
        let (this, cx) = cx.add_window_view(|window, cx| Workspaces::new(repository, window, cx));
        settle(cx);
        let main = this.read_with(cx, |this, cx| this.panes(cx)[0].1.clone());
        main.update_in(cx, |pane, window, cx| {
            pane.set_message("Half written".into(), window, cx);
        });
        let chat = main.read_with(cx, |pane, _| pane.talk.address.clone());
        let send = |text: &str| Act::Send {
            chat: chat.clone(),
            text: text.into(),
        };
        assert_eq!(act(&this, send("Hello"), cx), Ok(None));
        assert_eq!(act(&this, send("And then"), cx), Ok(None));
        // What is written at the computer stays there.
        main.read_with(cx, |pane, _| assert_eq!(pane.talk.draft, "Half written"));

        let seen = look(&this, &chat, 1, cx);
        assert!(seen.chats[0].works && seen.chats.len() == 1);
        let open = seen.open.unwrap();
        assert_eq!((open.total, open.queue.len()), (1, 1));
        assert_eq!(open.items, [Item::User("Hello".into())]);
        let unqueue = Act::Unqueue {
            chat: chat.clone(),
            id: open.queue[0].id,
        };
        assert_eq!(act(&this, unqueue, cx), Ok(None));
        main.update(cx, |pane, cx| {
            pane.apply(vec![Event::TextDone("Hi".into())], cx);
        });
        let open = look(&this, &chat, 1, cx).open.unwrap();
        assert_eq!((open.total, open.queue.len()), (2, 0));
        assert_eq!(open.items, [Item::Agent("Hi".into())]);

        // The program counts its questions from 0 whenever it starts.
        let mut tokens = Vec::new();
        for _ in 0..2 {
            let mut ask = Ask::default();
            ask.id = "0".into();
            main.update(cx, |pane, cx| pane.apply(vec![Event::Ask(ask)], cx));
            tokens.push(look(&this, &chat, 1, cx).open.unwrap().ask.unwrap().token);
            let answer = |ask: &String| Act::Answer {
                chat: chat.clone(),
                ask: ask.clone(),
                answer: Answer::Allow,
            };
            if let [old, _] = &tokens[..] {
                assert_eq!(act(&this, answer(old), cx), Err(ANSWERED.into()));
                assert!(look(&this, &chat, 1, cx).open.unwrap().ask.is_some());
            }
            assert_eq!(act(&this, answer(tokens.last().unwrap()), cx), Ok(None));
            assert!(look(&this, &chat, 1, cx).open.unwrap().ask.is_none());
        }

        let new = Act::New {
            beside: chat.clone(),
            agent: Agent::Codex,
            text: "Another task".into(),
        };
        let begun = act(&this, new, cx).unwrap().unwrap();
        let seen = look(&this, &begun, 9, cx);
        assert_eq!((seen.chats.len(), seen.chats[1].agent), (2, Agent::Codex));
        assert_eq!(seen.chats[1].title.as_deref(), Some("Another task"));
        this.read_with(cx, |this, cx| {
            assert_eq!(this.current().read(cx).agent(), &main);
        });

        let gone = Act::Stop {
            chat: "gone".into(),
        };
        assert_eq!(act(&this, gone, cx), Err(CLOSED.into()));
        assert!(look(&this, "gone", 9, cx).open.is_none());
    }

    #[gpui::test]
    fn remote_control_has_a_page_and_is_off_at_first(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let root = sample(directory.path());
        cx.update(|cx| crate::init(None, cx));
        let repository = Repository::discover(&root).unwrap();
        let (this, cx) = cx.add_window_view(|window, cx| Workspaces::new(repository, window, cx));
        settle(cx);
        let run = |command, cx: &mut VisualTestContext| {
            this.update_in(cx, |this, window, cx| {
                let view = this.current().clone();
                view.update(cx, |view, cx| view.run(command, window, cx));
            });
            settle(cx);
        };
        let tab =
            |cx: &mut VisualTestContext| this.read_with(cx, |this, cx| this.current().read(cx).tab);
        run(crate::Command::ShowRemote, cx);
        assert!(tab(cx) == crate::window::Tab::Remote);
        cx.update(|_, cx| assert!(!crate::remote::is_on(cx)));
        run(crate::Command::CloseTab, cx);
        assert!(tab(cx) == crate::window::Tab::Code);
    }
}
