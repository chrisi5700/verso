//! How messages between agents look, and what is said about a subagent.

use crate::agent::{AgentEvent, AgentPane, framed};
use crate::theme::{self, Color, rgb, ui};
use crate::times;
use crate::window::{ellipsis, icon, muted, segment};
use crate::workspaces::agent_called;
use gpui::{AnyElement, Context, FontWeight, IntoElement, Rgba, div, prelude::*, px};
use verso_agent::{Letter, Maker, Sends, Tool, ToolState};

/// Longer messages are folded, as a task can take a page.
const MOST_LINES: usize = 12;
const MOST_LETTERS: usize = 1200;

/// The colour of whoever made the model that writes.
pub(crate) fn colour(maker: Maker) -> Color {
    match maker {
        Maker::Anthropic => theme::AGENT,
        Maker::OpenAi => theme::CODEX,
    }
}

/// The line above a message.
struct Heading {
    icon: &'static str,
    /// Such as "From".
    before: &'static str,
    name: String,
    after: String,
    /// The chat that the name leads to.
    address: Option<String>,
}

impl AgentPane {
    /// A message from another agent.
    pub(crate) fn letter(
        &self,
        index: usize,
        letter: &Letter,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let from = &letter.from;
        let (name, tree) = match agent_called(&from.address, cx) {
            Some(known) => (known.title.clone(), known.tree.clone()),
            None => (from.name.clone(), String::new()),
        };
        let heading = Heading {
            icon: "message-square",
            before: "From",
            name,
            after: self.elsewhere(tree),
            address: Some(from.address.clone()),
        };
        self.card(index, heading, colour(from.maker), &letter.text, cx)
    }

    /// A step that sends a message to another agent.
    pub(crate) fn sent(
        &self,
        index: usize,
        tool: &Tool,
        sends: &Sends,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let known = sends.to.as_ref().and_then(|to| agent_called(to, cx));
        let tree = known.map_or(String::new(), |known| self.elsewhere(known.tree.clone()));
        let name = match (known, &sends.to) {
            (Some(known), _) => known.title.clone(),
            (None, Some(to)) if !sends.starts => to.clone(),
            // The title it asked for.
            _ => tool.summary.clone(),
        };
        let state = match tool.state {
            ToolState::Running => "on its way",
            ToolState::Failed => "not delivered",
            ToolState::Stopped => "stopped",
            ToolState::Done => "",
        };
        let heading = Heading {
            icon: if sends.starts { "bot" } else { "send" },
            before: if sends.starts { "New agent" } else { "To" },
            name,
            after: match state {
                "" => tree,
                state => state.to_owned(),
            },
            address: sends.to.clone(),
        };
        // Everything else in this chat is by the agent that sends it.
        let card = self.card(
            index,
            heading,
            colour(self.talk.agent.maker()),
            &sends.text,
            cx,
        );
        let why = (tool.state == ToolState::Failed).then(|| {
            div()
                .pt_1()
                .text_color(rgb(theme::REMOVED))
                .child(tool.output.clone())
        });
        div().w_full().child(card).children(why).into_any_element()
    }

    /// The worktree of another agent, if it is not this one.
    fn elsewhere(&self, tree: String) -> String {
        let own = self.root.file_name().unwrap_or_default().to_string_lossy();
        match tree.is_empty() || tree == own {
            true => String::new(),
            false => format!("in {tree}"),
        }
    }

    fn card(
        &self,
        index: usize,
        heading: Heading,
        colour: Color,
        text: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let long = text.lines().count() > MOST_LINES || text.len() > MOST_LETTERS;
        let open = self.unfolded.contains(&index);
        let shown = match long && !open {
            true => start(text),
            false => text.to_owned(),
        };
        let more = long.then(|| {
            let label = if open { "Show less" } else { "Show all" };
            div()
                .id(("letter-more", index))
                .cursor_pointer()
                .text_size(ui(12.))
                .text_color(rgb(theme::LINK))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !this.unfolded.remove(&index) {
                        this.unfolded.insert(index);
                    }
                    this.step_changed(index, cx);
                }))
        });
        let address = heading.address;
        let name = div()
            .id(("letter-name", index))
            .min_w_0()
            .truncate()
            .font_weight(FontWeight::SEMIBOLD)
            .child(heading.name)
            .when_some(address, |name, address| {
                name.cursor_pointer()
                    .hover(|name| name.underline())
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(AgentEvent::GoTo(address.clone()));
                    }))
            });
        let heading = div()
            .flex()
            .items_center()
            .gap(ui(6.))
            .text_size(ui(12.5))
            .text_color(rgb(colour))
            .child(icon(heading.icon, 14., colour))
            .child(div().flex_none().child(heading.before))
            .child(name)
            .child(muted(heading.after))
            .child(div().flex_1())
            .children(times::stamp(index, self.talk.time(index)).map(|(stamp, _)| stamp));
        div()
            .w_full()
            .px_3()
            .py(ui(8.))
            .flex()
            .flex_col()
            .gap_1()
            .rounded(px(8.))
            .border_l_2()
            .border_color(rgb(colour))
            .bg(Rgba {
                a: 0.1,
                ..rgb(colour)
            })
            .child(heading)
            .child(self.markdown(index, &shown, cx))
            .children(more)
            .into_any_element()
    }

    /// Says below a subagent what it is, as nobody can write to it.
    pub(crate) fn about_helper(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (parent, step) = self.helper_of()?;
        let talk = &parent.read(cx).talk;
        let helper = talk.helper(step)?;
        let state = match helper.state {
            ToolState::Running => "working",
            ToolState::Done => "done",
            ToolState::Failed => "failed",
            ToolState::Stopped => "stopped",
        };
        let what = match helper.kind.is_empty() {
            true => "Subagent".to_owned(),
            false => format!("Subagent ({})", helper.kind),
        };
        let of = talk.title().unwrap_or("New chat");
        let about = format!("{what} of \u{201c}{of}\u{201d}, {state}");
        let address = talk.address.clone();
        let back =
            framed(segment("Go to its chat", false)).on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(AgentEvent::GoTo(address.clone()));
            }));
        let bar = div()
            .flex_none()
            .px(ui(12.))
            .py_2()
            .flex()
            .items_center()
            .gap_2()
            .border_t_1()
            .border_color(rgb(theme::BORDER))
            .text_size(ui(12.))
            .text_color(rgb(theme::MUTED))
            .child(ellipsis(about))
            .child(back);
        Some(bar.into_any_element())
    }
}

/// The first lines of a long message.
fn start(text: &str) -> String {
    let lines: Vec<_> = text.lines().take(MOST_LINES).collect();
    let mut start = lines.join("\n");
    if start.len() > MOST_LETTERS {
        start.truncate(start.floor_char_boundary(MOST_LETTERS));
    }
    // What is cut within a block of code would take the rest with it.
    let fences = start.lines().filter(|l| l.trim_start().starts_with("```"));
    if fences.count() % 2 == 1 {
        start += "\n```";
    }
    start + "\n\n\u{2026}"
}
