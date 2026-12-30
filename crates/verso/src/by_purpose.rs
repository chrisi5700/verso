//! The changes in the sidebar, sorted by what they are for.

use crate::code::check_mark;
use crate::command::Command;
use crate::model_settings;
use crate::project::ChangedFile;
use crate::purpose::{self, Change, Changes, Group, Known, Models, Outcome, Purposes};
use crate::settings;
use crate::theme::{self, rgb, ui};
use crate::usage;
use crate::window::{
    Files, VersoWindow, command_icon, ellipsis, file_icon, fold_icon, hint, list_row, muted,
};
use gpui::{
    AnyElement, Context, Entity, KeyDownEvent, MouseButton, SharedString, Stateful, Subscription,
    Task, Window, div, prelude::*, uniform_list,
};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::menu::{ContextMenuExt, PopupMenuItem};
use gpui_component::tooltip::Tooltip;
use std::collections::HashSet;
use std::ops::Range;
use std::path::Path;
use std::rc::Rc;
use verso_core::RepoPath;
use verso_model::Error;

pub(crate) struct ByPurpose {
    purposes: Purposes,
    known: Known,
    changes: Changes,
    rows: Rc<Vec<Row>>,
    closed: HashSet<Group>,
    /// Files whose single changes are listed.
    opened: HashSet<(Group, RepoPath)>,
    reading: Option<Task<()>>,
    /// The files changed while they were being read.
    outdated: bool,
    sorting: Option<Task<()>>,
    /// Sort once the changes have been read, and whether to propose purposes.
    wanted: Option<bool>,
    /// What sorting cost last, in dollars.
    cost: Option<f64>,
    problem: Option<Problem>,
    renaming: Option<(u64, Entity<InputState>, Subscription)>,
    /// The row that was clicked for its menu, until the mouse leaves it. What
    /// it says about itself would cover the menu.
    menu_on: Option<usize>,
}

/// Why a model could not be asked.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Problem {
    /// The settings can solve it.
    Settings(&'static str),
    Other(SharedString),
}

/// Changes are given by the index of their file and their index in it.
type Index = (usize, usize);

#[derive(Clone, Debug, PartialEq)]
enum Row {
    Group {
        group: Group,
        changes: usize,
    },
    File {
        group: Group,
        /// The changes that belong here.
        changes: Vec<Index>,
        /// All changes in the file.
        all: usize,
    },
    Change(Index),
}

impl ByPurpose {
    pub fn open(directory: Option<&Path>, root: &Path) -> Self {
        Self {
            purposes: Purposes::open(directory, root),
            known: Known::new(),
            changes: Changes::new(),
            rows: Rc::default(),
            closed: HashSet::new(),
            opened: HashSet::new(),
            reading: None,
            outdated: false,
            sorting: None,
            wanted: None,
            cost: None,
            problem: None,
            renaming: None,
            menu_on: None,
        }
    }

    fn change(&self, (file, index): Index) -> Option<&Change> {
        self.changes.get(file)?.get(index)
    }

    /// Works out which lines are visible.
    pub fn arrange(&mut self) {
        let purposes = self.purposes.used(&self.changes);
        let groups = purposes.map(|purpose| Group::Purpose(purpose.id));
        let mut rows = Vec::new();
        for group in groups.chain([Group::Unsorted, Group::New]) {
            let mut files = Vec::new();
            for (file, changes) in self.changes.iter().enumerate() {
                let here = |index: &usize| self.purposes.group(&changes[*index]) == group;
                let here = (0..changes.len()).filter(here);
                let here: Vec<_> = here.map(|index| (file, index)).collect();
                if !here.is_empty() {
                    files.push((here, changes));
                }
            }
            if files.is_empty() {
                continue;
            }
            rows.push(Row::Group {
                group,
                changes: files.iter().map(|(here, _)| here.len()).sum(),
            });
            if self.closed.contains(&group) {
                continue;
            }
            for (here, changes) in files {
                let open = self.opened.contains(&(group, changes[0].path.clone()));
                let single = here.iter().copied().map(Row::Change);
                let single: Vec<_> = single.filter(|_| open && here.len() > 1).collect();
                rows.push(Row::File {
                    group,
                    changes: here,
                    all: changes.len(),
                });
                rows.extend(single);
            }
        }
        self.rows = Rc::new(rows);
    }

    fn new_changes(&self) -> usize {
        let rows = self.rows.iter().find_map(|row| match row {
            Row::Group {
                group: Group::New,
                changes,
            } => Some(*changes),
            _ => None,
        });
        rows.unwrap_or(0)
    }

    fn finish(&mut self, outcome: Outcome) {
        self.cost = Some(outcome.cost);
        self.problem = outcome.problem.clone().map(problem);
        self.purposes.apply(outcome, &self.changes);
        self.arrange();
    }
}

pub(crate) fn problem(error: Error) -> Problem {
    match error {
        Error::Refused | Error::ManagementKey => {
            Problem::Settings("OpenRouter does not accept the key")
        }
        Error::Failed(why) => Problem::Other(why.into()),
    }
}

pub(crate) fn dollars(cost: f64) -> String {
    match cost {
        ..0.0001 => "less than $0.0001".into(),
        ..0.01 => format!("${cost:.4}"),
        _ => format!("${cost:.2}"),
    }
}

impl VersoWindow {
    /// Reads the changes again if they are on screen.
    pub(crate) fn follow_changes(&mut self, cx: &mut Context<Self>) {
        if self.panel != Files::Purpose {
            return;
        }
        if self.snapshot.is_none() && self.commit.changes.is_none() {
            return;
        }
        if self.by_purpose.reading.is_some() {
            self.by_purpose.outdated = true;
            return;
        }
        let files = self.changes().to_vec();
        let known = self.by_purpose.known.clone();
        let repository = self.repository.clone();
        let read = cx.background_executor().spawn(async move {
            let known = purpose::read_changes(&repository, &files, &known);
            let versions = files.iter().map(ChangedFile::fingerprint);
            let changes: Changes = versions.filter_map(|v| known.get(&v).cloned()).collect();
            (known, changes)
        });
        self.by_purpose.reading = Some(cx.spawn(async move |this, cx| {
            let (known, changes) = read.await;
            // Fails only if the window has closed.
            let _ = this.update(cx, |this, cx| {
                let view = &mut this.by_purpose;
                view.reading = None;
                view.known = known;
                view.changes = changes;
                view.arrange();
                if std::mem::take(&mut view.outdated) {
                    this.follow_changes(cx);
                } else if let Some(propose) = view.wanted.take() {
                    this.sort_changes(propose, cx);
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Has the models sort what is new, or everything if they are to propose
    /// purposes.
    pub(crate) fn sort_changes(&mut self, propose: bool, cx: &mut Context<Self>) {
        if self.panel != Files::Purpose {
            self.show_files(Files::Purpose, cx);
        }
        if self.by_purpose.sorting.is_some() {
            return;
        }
        if self.by_purpose.reading.is_some() {
            self.by_purpose.wanted = Some(propose);
            return;
        }
        self.by_purpose.problem = None;
        let settings = settings::get(cx);
        let root = self.repository.root().display().to_string();
        if !settings.send_code.allows(&root) {
            let problem = "Sending this project's code to models is not allowed";
            self.by_purpose.problem = Some(Problem::Settings(problem));
            cx.notify();
            return;
        }
        let (writes, decides) = (settings.write_model.clone(), settings.decide_model.clone());
        let chats = purpose::said(self.chats.panes(cx).map(|pane| &pane.talk));
        let view = &self.by_purpose;
        let Some(plan) = view.purposes.plan(&view.changes, &chats, propose) else {
            cx.notify();
            return;
        };
        let service = usage::service(usage::history(cx), self.repository.root());
        let work = cx.background_executor().spawn(async move {
            let missing = Problem::Settings("This needs a key from OpenRouter");
            let key = model_settings::find_key().await;
            let key = key.map_err(|why| Problem::Other(why.into()))?;
            let models = Models {
                service,
                key: key.ok_or(missing)?,
                writes,
                decides,
            };
            plan.carry_out(&models).map_err(problem)
        });
        self.by_purpose.sorting = Some(cx.spawn(async move |this, cx| {
            let outcome = work.await;
            // Fails only if the window has closed.
            let _ = this.update(cx, |this, cx| {
                this.by_purpose.sorting = None;
                match outcome {
                    Ok(outcome) => this.by_purpose.finish(outcome),
                    Err(problem) => this.by_purpose.problem = Some(problem),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(crate) fn open_change(&mut self, index: Index, cx: &mut Context<Self>) {
        let Some(change) = self.by_purpose.change(index) else {
            return;
        };
        let start = change.start;
        // From the commit on screen, if there is one.
        let file = self.changes().iter().find(|file| file.path == change.path);
        if let Some(file) = file.cloned() {
            self.remember_place();
            self.open_file_at(file, start..start, cx);
        }
    }

    fn move_changes(&mut self, changes: &[Index], to: Option<u64>, cx: &mut Context<Self>) {
        let view = &mut self.by_purpose;
        let changes = changes.iter().filter_map(|(file, index)| {
            let changes = view.changes.get(*file)?;
            changes.get(*index)
        });
        view.purposes.move_to(changes, to);
        view.arrange();
        cx.notify();
    }

    fn start_renaming(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(purpose) = self.by_purpose.purposes.get(id) else {
            return;
        };
        let name = purpose.name.clone();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(name));
        let events = cx.subscribe(&input, |this, _, event, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                this.stop_renaming(true, cx);
            }
        });
        self.by_purpose.renaming = Some((id, input.clone(), events));
        // The menu gives the focus back when it closes, so this comes after.
        cx.defer_in(window, move |_, window, cx| {
            input.update(cx, |input, cx| input.focus(window, cx));
        });
        cx.notify();
    }

    fn stop_renaming(&mut self, keep: bool, cx: &mut Context<Self>) {
        if let Some((id, input, _)) = self.by_purpose.renaming.take()
            && keep
        {
            let name = input.read(cx).value();
            self.by_purpose.purposes.rename(id, &name);
        }
        cx.notify();
    }

    /// Says more about a row when the mouse rests on it.
    fn explained(
        &self,
        line: Stateful<gpui::Div>,
        row: usize,
        text: String,
        cx: &mut Context<Self>,
    ) -> Stateful<gpui::Div> {
        let text = SharedString::from(text);
        line.when(self.by_purpose.menu_on != Some(row), |line| {
            line.tooltip(move |window, cx| {
                let text = text.clone();
                Tooltip::element(move |_, _| div().max_w(ui(360.)).child(text.clone()))
                    .build(window, cx)
            })
        })
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, _, _, cx| {
                this.by_purpose.menu_on = Some(row);
                cx.notify();
            }),
        )
        .on_hover(cx.listener(|this, over: &bool, _, cx| {
            if !over && this.by_purpose.menu_on.take().is_some() {
                cx.notify();
            }
        }))
    }

    fn group_row(
        &self,
        row: usize,
        group: Group,
        changes: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let view = &self.by_purpose;
        let purpose = match group {
            Group::Purpose(id) => view.purposes.get(id),
            _ => None,
        };
        if let (Some(purpose), Some((renamed, input, _))) = (purpose, &view.renaming)
            && *renamed == purpose.id
        {
            let cancel = cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    this.stop_renaming(false, cx);
                }
            });
            return div()
                .h(ui(24.))
                .w_full()
                .px_2()
                .flex()
                .items_center()
                .bg(rgb(theme::EDITOR))
                .capture_key_down(cancel)
                .child(Input::new(input).appearance(false).h(ui(22.)))
                .into_any_element();
        }
        let (name, about) = match (group, purpose) {
            (_, Some(purpose)) => (purpose.name.clone(), purpose.about.clone()),
            (Group::New, _) => ("Not sorted yet".into(), String::new()),
            _ => (
                "Unsorted".into(),
                "Changes that clearly serve none of the purposes above".into(),
            ),
        };
        let line = list_row(("purpose", row), false)
            .child(fold_icon(!view.closed.contains(&group)))
            .child(ellipsis(name).font_weight(gpui::FontWeight::SEMIBOLD))
            .children((group == Group::New && view.sorting.is_none()).then(|| {
                let sort = div()
                    .id("sort")
                    .flex_none()
                    .text_color(rgb(theme::LINK))
                    .hover(|text| text.underline())
                    .child("Sort");
                hint(sort, Command::SortChanges).on_click(cx.listener(|this, _, window, cx| {
                    // The line around it would fold.
                    cx.stop_propagation();
                    this.run(Command::SortChanges, window, cx);
                }))
            }))
            .child(muted(changes.to_string()))
            .on_click(cx.listener(move |this, _, _, cx| {
                let closed = &mut this.by_purpose.closed;
                if !closed.remove(&group) {
                    closed.insert(group);
                }
                this.by_purpose.arrange();
                cx.notify();
            }));
        let line = match about.is_empty() {
            true => line,
            false => self.explained(line, row, about, cx),
        };
        let Some(id) = purpose.map(|purpose| purpose.id) else {
            return line.into_any_element();
        };
        let others: Vec<_> = view
            .purposes
            .used(&view.changes)
            .filter(|other| other.id != id)
            .map(|other| (other.id, other.name.clone()))
            .collect();
        let this = cx.weak_entity();
        line.context_menu(move |menu, _, _| {
            let rename = {
                let this = this.clone();
                PopupMenuItem::new("Rename").on_click(move |_, window, cx| {
                    // Fails only if the window has closed.
                    let _ = this.update(cx, |this, cx| this.start_renaming(id, window, cx));
                })
            };
            let mut menu = menu.item(rename);
            if !others.is_empty() {
                menu = menu.separator();
            }
            for (into, name) in others.clone() {
                let this = this.clone();
                let label = format!("Merge into \u{201c}{name}\u{201d}");
                menu = menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                    // Fails only if the window has closed.
                    let _ = this.update(cx, |this, cx| {
                        this.by_purpose.purposes.merge(id, into);
                        this.by_purpose.arrange();
                        cx.notify();
                    });
                }));
            }
            menu
        })
        .into_any_element()
    }

    /// Adds the purposes that changes can be moved to.
    fn move_menu(
        &self,
        row: Stateful<gpui::Div>,
        changes: Vec<Index>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let view = &self.by_purpose;
        let first = changes.first().and_then(|index| view.change(*index));
        let here = first.map(|change| view.purposes.group(change));
        let purposes = view.purposes.used(&view.changes);
        let targets = purposes.map(|purpose| (Some(purpose.id), purpose.name.clone()));
        let targets = targets.chain([(None, "Unsorted".to_owned())]);
        let targets: Vec<_> = targets
            .filter(|(id, _)| Some(id.map_or(Group::Unsorted, Group::Purpose)) != here)
            .collect();
        let this = cx.weak_entity();
        row.context_menu(move |mut menu, _, _| {
            for (to, name) in targets.clone() {
                let (this, changes) = (this.clone(), changes.clone());
                let label = format!("Move to \u{201c}{name}\u{201d}");
                menu = menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                    // Fails only if the window has closed.
                    let _ = this.update(cx, |this, cx| this.move_changes(&changes, to, cx));
                }));
            }
            menu
        })
        .into_any_element()
    }

    fn purpose_row(&self, row: usize, cx: &mut Context<Self>) -> AnyElement {
        let view = &self.by_purpose;
        let lines = |changes: &[Index]| {
            let changes = changes.iter().filter_map(|index| view.change(*index));
            let counts = changes.map(|change| (change.added, change.removed));
            let (added, removed) = counts.fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
            let part = |count: usize, sign: &str, colour| {
                (count > 0).then(|| {
                    let text = format!("{sign}{count}");
                    div().text_color(rgb(colour)).child(text)
                })
            };
            div()
                .flex_none()
                .flex()
                .gap(ui(6.))
                .children(part(added, "+", theme::ADDED))
                .children(part(removed, "\u{2212}", theme::REMOVED))
        };
        match view.rows.get(row) {
            None => div().into_any_element(),
            Some(Row::Group { group, changes }) => self.group_row(row, *group, *changes, cx),
            Some(Row::File {
                group,
                changes,
                all,
            }) => {
                let Some(first) = view.change(changes[0]) else {
                    return div().into_any_element();
                };
                let path = first.path.clone();
                let file = self.files().iter().find(|file| file.path == path);
                let done = file.is_some_and(|file| self.is_done(file));
                let current = self
                    .file()
                    .zip(file)
                    .is_some_and(|(open, file)| open.is_same(file));
                let text = path.to_string();
                let name = text.rsplit('/').next().unwrap_or(&text).to_owned();
                let several = changes.len() > 1;
                let key = (*group, path);
                let open = view.opened.contains(&key);
                let arrow = div()
                    .id(("open", row))
                    .w(ui(14.))
                    .flex_none()
                    .when(several, |arrow| {
                        arrow
                            .child(fold_icon(open))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                let opened = &mut this.by_purpose.opened;
                                if !opened.remove(&key) {
                                    opened.insert(key.clone());
                                }
                                this.by_purpose.arrange();
                                cx.notify();
                            }))
                    });
                let part = (changes.len() < *all).then(|| {
                    let part = format!("{} of {all}", changes.len());
                    muted(part).text_size(ui(12.))
                });
                let index = changes[0];
                let line = list_row(("purpose", row), current)
                    .debug_selector(|| "changed-file".into())
                    .pl(ui(20.))
                    .child(arrow)
                    .child(file_icon(&name))
                    .child(ellipsis(name))
                    .children(part)
                    .children(done.then(check_mark))
                    .child(lines(changes))
                    .on_click(cx.listener(move |this, _, _, cx| this.open_change(index, cx)));
                let line = self.explained(line, row, text, cx);
                self.move_menu(line, changes.clone(), cx)
            }
            Some(Row::Change(index)) => {
                let index = *index;
                let summary = view.change(index).map(|change| change.summary.clone());
                let line = list_row(("purpose", row), false)
                    .pl(ui(56.))
                    .child(
                        ellipsis(summary.unwrap_or_default())
                            .font_family(theme::code_font())
                            .text_size(ui(12.)),
                    )
                    .child(lines(&[index]))
                    .on_click(cx.listener(move |this, _, _, cx| this.open_change(index, cx)));
                self.move_menu(line, vec![index], cx)
            }
        }
    }

    /// Says how far sorting is, and what can be done about it.
    fn purpose_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let view = &self.by_purpose;
        let bar = div()
            .flex_none()
            .min_h(ui(24.))
            .px_3()
            .flex()
            .items_center()
            .gap_2()
            .text_size(ui(12.));
        let new = view.new_changes();
        let sorted = view.rows.len() > new && view.purposes.used(&view.changes).next().is_some();
        if view.sorting.is_some() {
            let bar = bar.child(muted("Sorting the changes\u{2026}"));
            return Some(bar.into_any_element());
        }
        if view.changes.is_empty() {
            let text = match view.reading {
                Some(_) => "Reading the changes\u{2026}",
                None => "No changes",
            };
            return Some(bar.child(muted(text)).into_any_element());
        }
        if view.problem.is_none() && !sorted {
            return None;
        }
        let status = match &view.problem {
            Some(Problem::Settings(why)) => div()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .text_color(rgb(theme::REMOVED))
                        .child(SharedString::from(*why)),
                )
                .child(
                    div()
                        .id("purpose-settings")
                        .text_color(rgb(theme::LINK))
                        .cursor_pointer()
                        .child("Open the settings")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.run(Command::OpenSettings, window, cx);
                        })),
                ),
            Some(Problem::Other(why)) => div()
                .flex_1()
                .min_w_0()
                .text_color(rgb(theme::REMOVED))
                .child(why.clone()),
            None => {
                let cost = view.cost.map(|cost| format!("Cost {}", dollars(cost)));
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(rgb(theme::MUTED))
                    .children(cost)
            }
        };
        let again = sorted.then(|| command_icon("refresh-cw", Command::ProposePurposes, false, cx));
        Some(bar.child(status).children(again).into_any_element())
    }

    pub(crate) fn purpose_panel(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let rows = self.by_purpose.rows.len();
        let list = uniform_list(
            ("files", Files::Purpose as usize),
            rows,
            cx.processor(|this, range: Range<usize>, _, cx| {
                range.map(|row| this.purpose_row(row, cx)).collect()
            }),
        );
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .children(self.purpose_bar(cx))
            .child(list.flex_1().min_h_0().py_1())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::tests::{open, settle};
    use crate::purpose::tests::outcome;
    use gpui::TestAppContext;

    #[gpui::test]
    fn changes_are_shown_by_purpose_and_can_be_moved(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let old: String = (0..60).map(|n| format!("line {n}\n")).collect();
        let new = old
            .replace("line 10\n", "ten\n")
            .replace("line 30\n", "thirty\n")
            .replace("line 50\n", "fifty\n");
        std::fs::write(directory.path().join("b.txt"), "b\n").unwrap();
        let (view, cx) = open(directory.path(), [&old, &new], cx);
        std::fs::write(directory.path().join("c.txt"), "first\nsecond\n").unwrap();
        view.update_in(cx, |view, window, cx| {
            view.watch(cx);
            view.run(Command::ChangesByPurpose, window, cx);
        });
        settle(cx);
        settle(cx);
        // Groups with their number of changes, and files with theirs.
        let shown = |view: &VersoWindow| -> Vec<String> {
            let view = &view.by_purpose;
            let rows = view.rows.iter().map(|row| match row {
                Row::Group { group, changes } => match group {
                    Group::Purpose(id) => {
                        format!("{}: {changes}", view.purposes.get(*id).unwrap().name)
                    }
                    group => format!("{group:?}: {changes}"),
                },
                Row::File { changes, all, .. } => format!("{} of {all}", changes.len()),
                Row::Change(index) => view.change(*index).unwrap().summary.clone(),
            });
            rows.collect()
        };
        view.read_with(cx, |view, _| {
            assert_eq!(shown(view), ["New: 4", "3 of 3", "1 of 1"]);
        });

        // Nothing is sent without permission.
        view.update_in(cx, |view, window, cx| {
            view.run(Command::SortChanges, window, cx);
            assert!(matches!(
                view.by_purpose.problem,
                Some(Problem::Settings(_))
            ));
            assert!(view.by_purpose.sorting.is_none());
        });

        view.update(cx, |view, cx| {
            let all = view.by_purpose.changes.clone();
            let picks = [
                (&all[0][0], "Numbers", 0.9),
                (&all[0][1], "Numbers", 0.9),
                (&all[0][2], "Other", 0.9),
                (&all[1][0], "Numbers", 0.2),
            ];
            view.by_purpose
                .finish(outcome(&["Numbers", "Other"], &picks));
            assert_eq!(
                shown(view),
                [
                    "Numbers: 2",
                    "2 of 3",
                    "Other: 1",
                    "1 of 3",
                    "Unsorted: 1",
                    "1 of 1",
                ]
            );
            view.open_change((0, 2), cx);
        });
        settle(cx);
        view.update(cx, |view, cx| {
            // It is the third change in its file.
            assert_eq!(view.code().current, 2);
            let numbers = view.by_purpose.purposes.used(&view.by_purpose.changes);
            let id = numbers.last().unwrap().id;
            view.move_changes(&[(0, 1), (1, 0)], Some(id), cx);
            assert_eq!(
                shown(view),
                ["Numbers: 1", "1 of 3", "Other: 3", "2 of 3", "1 of 1"]
            );
        });

        // An edit elsewhere in the file changes nothing about the others.
        let newer = new.replace("line 2\n", "two\n");
        std::fs::write(directory.path().join("a.txt"), newer).unwrap();
        view.update(cx, |view, cx| view.watch(cx));
        settle(cx);
        settle(cx);
        view.read_with(cx, |view, _| {
            let shown = shown(view);
            assert_eq!(shown[..2], ["Numbers: 1", "1 of 4"]);
            assert_eq!(shown[shown.len() - 2..], ["New: 1", "1 of 4"]);
        });

        view.update_in(cx, |view, window, cx| {
            let first = view
                .by_purpose
                .purposes
                .used(&view.by_purpose.changes)
                .next();
            let id = first.unwrap().id;
            view.start_renaming(id, window, cx);
        });
        settle(cx);
        cx.simulate_keystrokes("ctrl-a");
        cx.simulate_input("Tens");
        cx.simulate_keystrokes("enter");
        settle(cx);
        view.read_with(cx, |view, _| assert_eq!(shown(view)[0], "Tens: 1"));
    }
}
