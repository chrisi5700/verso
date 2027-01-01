//! The list of what agents and the reader run: what runs, what waits, and who
//! needs the reader. Commands can be moved there, and worktrees preferred.

use crate::builds;
use crate::jobs::{self, keep};
use crate::map::DraggedLabel;
use crate::settings;
use crate::theme::{self, rgb, ui};
use crate::times;
use crate::window::{Elsewhere, VersoWindow, WindowEvent, ellipsis, icon, list_row};
use gpui::prelude::*;
use gpui::{AnyElement, App, Context, FontWeight, Global, SharedString, Stateful, div};
use gpui_component::tooltip::Tooltip;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use verso_agent::{Entry, READER};

const ROW: &str = "queue-row";

/// An agent that commands in the queue may belong to.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Who {
    pub title: String,
    /// Only what works can be stopped.
    pub works: bool,
}

/// What an agent wants from the reader.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Need {
    Answer,
    Failed,
    Stopped,
}

/// What the list shows beside the queue itself.
#[derive(Default)]
struct Desk {
    agents: HashMap<u64, Who>,
    /// Where the chat is, with its title, and what it needs.
    needs: Vec<(Elsewhere, Need)>,
    /// Worktrees whose commands go first.
    stars: HashSet<PathBuf>,
    /// `None` keeps the stars in memory, for tests.
    file: Option<PathBuf>,
}

impl Global for Desk {}

/// Must be called once the queue is there.
pub(crate) fn init(cx: &mut App) {
    // Tests keep nothing.
    let directory = settings::path(cx).and(dirs::data_local_dir());
    let file = directory.map(|directory| directory.join("verso").join("starred.json"));
    let mut desk = Desk {
        file,
        ..Desk::default()
    };
    desk.read_stars();
    builds::queue(cx).prefer(desk.stars.clone());
    cx.set_global(desk);
}

impl Desk {
    /// Takes in what other windows of Verso changed.
    fn read_stars(&mut self) {
        let text = self.file.as_ref().and_then(|file| std::fs::read(file).ok());
        if let Some(stars) = text.and_then(|text| serde_json::from_slice(&text).ok()) {
            self.stars = stars;
        }
    }
}

pub(crate) fn has_star(root: &Path, cx: &App) -> bool {
    cx.global::<Desk>().stars.contains(root)
}

/// Has the commands of a worktree go before others, or no longer.
pub(crate) fn set_star(root: &Path, star: bool, cx: &mut App) {
    let desk = cx.global_mut::<Desk>();
    desk.read_stars();
    let changed = match star {
        // The file can only hold paths that are text.
        true => root.to_str().is_some() && desk.stars.insert(root.to_owned()),
        false => desk.stars.remove(root),
    };
    if !changed {
        return;
    }
    if let Some(file) = &desk.file {
        // Without it, the star is gone next time.
        let _ = keep(file, &desk.stars);
    }
    let stars = desk.stars.clone();
    builds::queue(cx).prefer(stars);
    cx.refresh_windows();
}

/// The star of a worktree, which a click sets or removes.
pub(crate) fn star(root: &Path, group: &'static str, cx: &App) -> Stateful<gpui::Div> {
    let on = has_star(root, cx);
    let (name, colour) = match on {
        true => ("star-fill", theme::PARTIAL),
        false => ("star", theme::MUTED),
    };
    let root = root.to_owned();
    button("star", name, colour)
        .when(!on, |star| {
            star.opacity(0.)
                .group_hover(group, |style| style.opacity(1.))
        })
        .tooltip(move |window, cx| {
            let text = match on {
                true => "Builds of this worktree go first. Click to end that",
                false => "Let builds of this worktree go first",
            };
            Tooltip::new(text).build(window, cx)
        })
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            set_star(&root, !on, cx);
        })
}

fn button(id: &'static str, name: &str, colour: theme::Color) -> Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .flex_none()
        .p(ui(3.))
        .rounded(ui(3.))
        .hover(|button| button.bg(rgb(theme::PRESSED)))
        .child(icon(name, 13., colour))
}

/// Notes what the open chats do. Returns whether that changed.
pub(crate) fn note(agents: HashMap<u64, Who>, needs: Vec<(Elsewhere, Need)>, cx: &mut App) -> bool {
    let desk = cx.global::<Desk>();
    if desk.agents == agents && desk.needs == needs {
        return false;
    }
    let desk = cx.global_mut::<Desk>();
    desk.agents = agents;
    desk.needs = needs;
    true
}

pub(crate) fn someone_needs_reader(cx: &App) -> bool {
    !cx.global::<Desk>().needs.is_empty()
}

fn tree_name(root: &Path) -> String {
    let name = root.file_name().unwrap_or(root.as_os_str());
    name.to_string_lossy().into_owned()
}

/// The command as a hint shows it, and whose it is.
fn full(entry: &Entry, who: Option<&Who>) -> SharedString {
    let mut lines: Vec<String> = Vec::new();
    lines.extend(who.map(|who| who.title.clone()));
    let mut command = entry.step.command.lines();
    for line in command.by_ref().take(12) {
        let mut short: String = line.chars().take(100).collect();
        if short.len() < line.len() {
            short.push('\u{2026}');
        }
        lines.push(short);
    }
    if command.next().is_some() {
        lines.push("\u{2026}".into());
    }
    lines.join("\n").into()
}

/// A command while it is dragged.
struct Dragged {
    session: u64,
    id: String,
}

impl VersoWindow {
    pub(crate) fn queue_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let queue = builds::queue(cx);
        let (running, waiting): (Vec<_>, Vec<_>) =
            queue.entries().into_iter().partition(|entry| entry.runs);
        let blocked = running.is_empty() && !waiting.is_empty();
        let running: Vec<_> = running.into_iter().chain(queue.beside()).collect();
        let needs = cx.global::<Desk>().needs.clone();
        let heading = |text: &str, count: usize| {
            (count > 0).then(|| {
                div()
                    .px_3()
                    .pt_2()
                    .pb_1()
                    .text_color(rgb(theme::MUTED))
                    .child(text.to_owned())
            })
        };
        let empty = (running.is_empty() && waiting.is_empty()).then(|| {
            let text = match settings::get(cx).queue {
                true => "No builds or tests are running.",
                false => {
                    "The queue is off, so builds of all agents run at once. It can be turned on \
                     in the settings, under Models."
                }
            };
            div()
                .px_3()
                .py_2()
                .text_color(rgb(theme::MUTED))
                .child(text)
        });
        let order: Vec<_> = waiting
            .iter()
            .map(|entry| (entry.step.session, entry.step.id.clone()))
            .collect();
        let needs_heading = heading("Needs you", needs.len());
        let needs = needs.into_iter().enumerate();
        let needs: Vec<_> = needs
            .map(|(index, (place, need))| self.need_row(index, place, need, cx))
            .collect();
        let running_heading = heading("Running", running.len());
        let running: Vec<_> = running
            .iter()
            .enumerate()
            .map(|(index, entry)| self.entry_row(index, entry, cx))
            .collect();
        let count = waiting.len();
        let waiting_heading = heading(
            &match blocked {
                true => format!("{count} waiting for another Verso"),
                false => format!("{count} waiting"),
            },
            count,
        );
        let waiting: Vec<_> = waiting
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let row = self.entry_row(running.len() + index, entry, cx);
                self.movable(row, index, entry, order.clone(), cx)
            })
            .collect();
        div()
            .id("queue-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .pb_2()
            .children(needs_heading)
            .children(needs)
            .children(running_heading)
            .children(running)
            .children(waiting_heading)
            .children(waiting)
            .children(empty)
            .into_any_element()
    }

    fn need_row(
        &self,
        index: usize,
        (root, chat, title): Elsewhere,
        need: Need,
        cx: &mut Context<Self>,
    ) -> Stateful<gpui::Div> {
        let (name, colour, what) = match need {
            Need::Answer => ("hand", theme::PARTIAL, "asks for an answer"),
            Need::Failed => ("triangle-alert", theme::REMOVED, "has failed"),
            Need::Stopped => ("circle-check", theme::ADDED, "has stopped"),
        };
        let detail = format!("{} \u{b7} {what}", tree_name(&root));
        row(
            ("need", index),
            icon(name, 14., colour),
            title,
            detail,
            None,
        )
        .debug_selector(|| "need".into())
        .on_click(cx.listener(move |_, _, _, cx| {
            cx.emit(WindowEvent::Go(root.clone(), chat));
        }))
    }

    fn entry_row(
        &self,
        index: usize,
        entry: &Entry,
        cx: &mut Context<Self>,
    ) -> Stateful<gpui::Div> {
        let step = &entry.step;
        let reader = step.session == READER;
        let who = cx.global::<Desk>().agents.get(&step.session).cloned();
        let name = jobs::name(step, cx);
        let about = Some(step.about.trim()).filter(|about| !about.is_empty());
        // What is said about it comes below if it has a name.
        let below = about.filter(|_| name.is_some()).map(str::to_owned);
        let title = name
            .or(about.map(str::to_owned))
            .unwrap_or_else(|| builds::short_part(entry));
        let lasts = times::clock(entry.since.elapsed().as_secs());
        let usual = jobs::usual(entry, cx).map(times::about);
        let time = match (entry.runs, usual) {
            (true, Some(usual)) => format!("{lasts} of about {usual}"),
            (true, None) => lasts,
            (false, Some(usual)) => format!("waits {lasts}, takes about {usual}"),
            (false, None) => format!("waits {lasts}"),
        };
        let detail = format!("{} \u{b7} {time}", tree_name(&step.root));
        let sign = match entry.runs {
            true => builds::turning(14., theme::ACCENT, cx),
            false => {
                // The times go on.
                builds::keep_drawing(cx);
                icon("clock", 14., theme::MUTED)
            }
        };
        let hint = full(entry, who.as_ref());
        let (session, id) = (step.session, step.id.clone());
        let on_hover = |button: Stateful<gpui::Div>, text: &'static str| {
            button
                .opacity(0.)
                .group_hover(ROW, |style| style.opacity(1.))
                .tooltip(move |window, cx| Tooltip::new(text).build(window, cx))
        };
        let now = (!entry.runs).then(|| {
            let id = id.clone();
            on_hover(
                button("queue-now", "play", theme::MUTED),
                "Run now, beside what runs already",
            )
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.stop_propagation();
                builds::queue(cx).clone().run_one_now(session, &id);
            }))
        });
        let stop = (reader || who.is_some_and(|who| who.works)).then(|| {
            let step = step.clone();
            let text = if reader { "Stop" } else { "Stop the agent" };
            on_hover(button("queue-stop", "circle-stop", theme::MUTED), text).on_click(cx.listener(
                move |_, _, _, cx| {
                    cx.stop_propagation();
                    cx.emit(WindowEvent::Stop(step.clone()));
                },
            ))
        });
        let star = star(&step.root, ROW, cx);
        let root = step.root.clone();
        row(("queued", index), sign, title, detail, below)
            .debug_selector(|| format!("queued-{index}"))
            .when(entry.runs, |row| row.child(running_bar(theme::ACCENT)))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .children(now)
                    .children(stop)
                    .child(star),
            )
            .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(match session {
                    READER => WindowEvent::GoToOutput(root.clone()),
                    session => WindowEvent::GoToAgent(session, id.clone()),
                });
            }))
    }

    /// Lets a command that waits be dragged to the place of another.
    fn movable(
        &self,
        row: Stateful<gpui::Div>,
        index: usize,
        entry: &Entry,
        order: Vec<(u64, String)>,
        cx: &mut Context<Self>,
    ) -> Stateful<gpui::Div> {
        let (session, id) = (entry.step.session, entry.step.id.clone());
        let label = builds::called(entry, cx);
        let dragged = Dragged {
            session,
            id: id.clone(),
        };
        row.on_drag(dragged, move |_, _, _, cx| {
            cx.new(|_| DraggedLabel(label.clone()))
        })
        .drag_over::<Dragged>(move |style, dragged, _, _| {
            let mut others = order.iter();
            let from = others.position(|(s, id)| *s == dragged.session && *id == dragged.id);
            let style = style.border_color(rgb(theme::ACCENT));
            // The line is where it will be.
            match from {
                Some(from) if from < index => style.border_b_2(),
                Some(from) if from > index => style.border_t_2(),
                _ => style,
            }
        })
        .on_drop(cx.listener(move |_, dragged: &Dragged, _, cx| {
            let queue = builds::queue(cx).clone();
            queue.move_to((dragged.session, &dragged.id), (session, &id));
            cx.notify();
        }))
    }
}

/// The mark on the left of what runs.
pub(crate) fn running_bar(colour: theme::Color) -> gpui::Div {
    div()
        .absolute()
        .left_0()
        .top(ui(3.))
        .bottom(ui(3.))
        .w(ui(2.))
        .rounded_full()
        .bg(rgb(colour))
}

/// Two lines about something, or three.
fn row(
    id: (&'static str, usize),
    sign: gpui::Svg,
    title: impl Into<SharedString>,
    detail: String,
    below: Option<String>,
) -> Stateful<gpui::Div> {
    let small = |text: String| {
        div()
            .truncate()
            .text_size(ui(12.))
            .text_color(rgb(theme::MUTED))
            .child(text)
    };
    list_row(id, false)
        .group(ROW)
        .relative()
        .h_auto()
        .py(ui(5.))
        .items_start()
        .child(sign.mt(ui(2.)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(ellipsis(title).font_weight(FontWeight::MEDIUM))
                .child(small(detail))
                .children(below.map(small)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::tests::{open, settle};
    use crate::command::Command;
    use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use verso_agent::Step;

    #[gpui::test]
    fn the_queue_is_shown_and_reordered(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (view, cx) = open(directory.path(), ["a\n", "b\n"], cx);
        let run = |command, cx: &mut VisualTestContext| {
            view.update_in(cx, |view, window, cx| view.run(command, window, cx));
            settle(cx);
        };
        run(Command::ShowQueue, cx);
        assert!(cx.debug_bounds("queued-0").is_none());
        let started = Arc::new(AtomicUsize::new(0));
        for name in ["a", "b", "c", "d"] {
            let step = Step {
                session: 7,
                id: name.into(),
                command: "cargo test".into(),
                about: format!("Test {name}"),
                root: format!("/code/{name}").into(),
            };
            let started = started.clone();
            cx.update(|_, cx| {
                let queue = builds::queue(cx).clone();
                queue.enter(step, false, move || {
                    started.fetch_add(1, Ordering::Relaxed);
                });
            });
        }
        let order = |cx: &mut VisualTestContext| {
            settle(cx);
            let entries = cx.update(|_, cx| builds::queue(cx).entries());
            let ids = entries.into_iter().map(|entry| entry.step.id);
            ids.collect::<String>()
        };
        assert_eq!(order(cx), "abcd");
        // The last one is dragged to the top of those that wait.
        let none = Modifiers::default();
        let at = |name, cx: &mut VisualTestContext| cx.debug_bounds(name).unwrap().center();
        let (from, to) = (at("queued-3", cx), at("queued-1", cx));
        cx.simulate_mouse_down(from, MouseButton::Left, none);
        for step in [from - gpui::point(gpui::px(0.), gpui::px(8.)), to] {
            cx.simulate_mouse_move(step, MouseButton::Left, none);
            settle(cx);
        }
        cx.simulate_mouse_up(to, MouseButton::Left, none);
        assert_eq!(order(cx), "adbc");
        // A star moves what waits, but not before what the reader put first.
        cx.update(|_, cx| set_star(Path::new("/code/c"), true, cx));
        assert_eq!(order(cx), "adcb");
        cx.update(|_, cx| {
            assert!(has_star(Path::new("/code/c"), cx));
            set_star(Path::new("/code/c"), false, cx);
            assert!(!has_star(Path::new("/code/c"), cx));
            let queue = builds::queue(cx).clone();
            queue.run_one_now(7, "b");
            queue.leave(7, "a", true);
        });
        assert_eq!(order(cx), "dc");
        assert_eq!(started.load(Ordering::Relaxed), 3);
        assert!(cx.debug_bounds("queued-2").is_some());
        // The list stays beside the chats, where no icon leads to it.
        run(Command::LayoutAgent, cx);
        assert!(cx.debug_bounds("queued-0").is_some());
        run(Command::ShowQueue, cx);
        assert!(cx.debug_bounds("queued-0").is_none());
        let places = [1, 2, 3, 11, 22].map(|place| {
            let since = std::time::Instant::now();
            builds::Spot { place, since }.in_line()
        });
        let named = ["next", "2nd", "3rd", "11th", "22nd"];
        assert_eq!(places, named.map(|name| format!("{name} in line")));
    }
}
