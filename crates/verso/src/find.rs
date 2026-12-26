//! Searching and replacing in the open file.

use crate::command::Command;
use crate::theme::{self, rgb, ui};
use crate::window::{Tab, VersoWindow, command_button, muted, segment, segments};
use gpui::{AnyElement, Context, Entity, Subscription, Task, Window, div, prelude::*};
use gpui_component::input::{Input, InputEvent, InputState};
use regex::{Regex, RegexBuilder};
use std::ops::Range;

/// More matches than anyone looks through.
const MAX_MATCHES: usize = 100_000;

pub(crate) struct Find {
    query: Entity<InputState>,
    replacement: Entity<InputState>,
    replacing: bool,
    match_case: bool,
    searching: Task<()>,
    _events: [Subscription; 2],
}

fn pattern(query: &str, match_case: bool) -> Option<Regex> {
    let pattern = regex::escape(query);
    let mut builder = RegexBuilder::new(&pattern);
    let built = builder.case_insensitive(!match_case).build();
    built.ok().filter(|_| !query.is_empty())
}

impl VersoWindow {
    pub(crate) fn open_find(
        &mut self,
        replacing: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.tab = Tab::Code;
        self.code_mut().set_rendered(false);
        let selected = self.code().document().map(|document| {
            let buffer = &document.side(self.code().active).buffer;
            buffer.selected_text().to_owned()
        });
        let selected = selected.filter(|text| !text.is_empty() && !text.contains('\n'));
        if self.find.is_none() {
            let query = cx.new(|cx| InputState::new(window, cx).placeholder("Find"));
            let replacement = cx.new(|cx| InputState::new(window, cx).placeholder("Replace with"));
            let events = [
                cx.subscribe_in(&query, window, |this, _, event, window, cx| match event {
                    InputEvent::Change => this.search(true, window, cx),
                    InputEvent::PressEnter { shift, .. } => this.find_next(!shift, window, cx),
                    _ => {}
                }),
                cx.subscribe_in(&replacement, window, |this, _, event, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        this.replace_next(window, cx);
                    }
                }),
            ];
            self.find = Some(Find {
                query,
                replacement,
                replacing,
                match_case: false,
                searching: Task::ready(()),
                _events: events,
            });
        }
        let Some(find) = &mut self.find else {
            return;
        };
        find.replacing = replacing;
        self.wants_focus = false;
        find.query.update(cx, |query, cx| {
            if let Some(text) = selected {
                query.set_value(text, window, cx);
            }
            query.focus(window, cx);
        });
        self.search(false, window, cx);
    }

    pub(crate) fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find = None;
        for tab in &mut self.tabs {
            tab.code.matches.clear();
        }
        self.code_focus.focus(window, cx);
        cx.notify();
    }

    /// Searches after the text or the file changed.
    pub(crate) fn search_again(&mut self, cx: &mut Context<Self>) {
        self.start_search(cx, |_, _| {});
    }

    /// Searches, and moves to the first match if `go` is set.
    fn search(&mut self, go: bool, window: &mut Window, cx: &mut Context<Self>) {
        let window = window.window_handle();
        self.start_search(cx, move |this, cx| {
            if !go {
                return;
            }
            let entity = cx.entity();
            cx.defer(move |cx| {
                // Fails only if the window has closed.
                let _ = window.update(cx, |_, window, cx| {
                    entity.update(cx, |this, cx| {
                        let from = this.selected().start;
                        let code = this.code();
                        let next = code.matches.partition_point(|found| found.start < from);
                        let found = code.matches.get(next).or(code.matches.first());
                        if let Some(found) = found.cloned() {
                            this.select_in_code(found, window, cx);
                        }
                    });
                });
            });
            let _ = this;
        });
    }

    fn start_search(
        &mut self,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) {
        let Some(find) = &self.find else {
            return;
        };
        let pattern = pattern(&find.query.read(cx).value(), find.match_case);
        let code = self.code();
        let side = code.search_side();
        let text = code
            .document()
            .map(|document| document.side(side).buffer.text().clone());
        let (Some(pattern), Some(text)) = (pattern, text) else {
            self.code_mut().matches.clear();
            cx.notify();
            return;
        };
        let searching = cx.spawn(async move |this, cx| {
            let searched = text.clone();
            let matches = cx.background_executor().spawn(async move {
                let found = pattern.find_iter(&searched).take(MAX_MATCHES);
                found.map(|found| found.range()).collect::<Vec<_>>()
            });
            let matches = matches.await;
            // Fails only if the window has closed.
            let _ = this.update(cx, |this, cx| {
                let code = this.code_mut();
                let side = code.search_side();
                let current = code.document().map(|d| d.side(side).buffer.text());
                if current.is_some_and(|current| *current == text) {
                    code.matches = matches;
                    then(this, cx);
                    cx.notify();
                }
            });
        });
        if let Some(find) = &mut self.find {
            find.searching = searching;
        }
    }

    fn selected(&self) -> Range<usize> {
        let code = self.code();
        code.document().map_or(0..0, |document| {
            let side = document.side(code.search_side());
            side.buffer.selection().range()
        })
    }

    pub(crate) fn find_next(&mut self, forward: bool, window: &Window, cx: &mut Context<Self>) {
        let selected = self.selected();
        let matches = &self.code().matches;
        let found = if forward {
            let next = matches.partition_point(|found| found.start < selected.end);
            // The selection itself may be an empty one before a match.
            let next = matches.get(next).or(matches.first());
            next.filter(|_| !matches.is_empty())
        } else {
            let before = matches.partition_point(|found| found.start < selected.start);
            let before = before.checked_sub(1).map(|index| &matches[index]);
            before.or(matches.last())
        };
        if let Some(found) = found.cloned() {
            self.select_in_code(found, window, cx);
        }
    }

    /// Replaces the selected match and moves to the next one.
    fn replace_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(find) = &self.find else {
            return;
        };
        let text = find.replacement.read(cx).value().to_string();
        let selected = self.selected();
        if !self.code().matches.contains(&selected) {
            self.find_next(true, window, cx);
            return;
        }
        let edited = self
            .code_mut()
            .edit(|buffer| Some(buffer.replace_range(selected, &text, false)));
        if edited {
            self.code_edited(window, cx);
            self.search(true, window, cx);
        }
    }

    fn replace_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(find) = &self.find else {
            return;
        };
        let text = find.replacement.read(cx).value().to_string();
        let matches = std::mem::take(&mut self.code_mut().matches);
        let edited = self
            .code_mut()
            .edit(|buffer| buffer.replace_all(&matches, &text));
        if edited {
            self.code_edited(window, cx);
        }
    }

    pub(crate) fn find_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let find = self.find.as_ref()?;
        let code = self.code();
        let selected = self.selected();
        let at = code.matches.iter().position(|found| *found == selected);
        let result = match (code.matches.len(), at) {
            _ if find.query.read(cx).value().is_empty() => String::new(),
            (0, _) => "No matches".into(),
            (count, Some(at)) => format!("{} of {count}", at + 1),
            (count, None) => crate::window::count(count, "match").replace("matchs", "matches"),
        };
        let case = segment("Aa", find.match_case).on_click(cx.listener(|this, _, window, cx| {
            if let Some(find) = &mut this.find {
                find.match_case = !find.match_case;
            }
            this.search(true, window, cx);
        }));
        let row = || div().flex().items_center().gap_2().h(ui(32.));
        let field = |input| div().w(ui(320.)).child(Input::new(input));
        let replace =
            (find.replacing && code.can_edit()).then(|| {
                row().child(field(&find.replacement)).child(
                    segments()
                        .child(segment("Replace", false).on_click(
                            cx.listener(|this, _, window, cx| this.replace_next(window, cx)),
                        ))
                        .child(segment("Replace all", false).on_click(
                            cx.listener(|this, _, window, cx| this.replace_all(window, cx)),
                        )),
                )
            });
        let bar = div()
            .flex_none()
            .px(ui(10.))
            .py_1()
            .bg(rgb(theme::PANEL))
            .border_b_1()
            .border_color(rgb(theme::BORDER))
            .key_context("Find")
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.close_find(window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                row()
                    .child(field(&find.query))
                    .child(segments().child(case))
                    .child(
                        segments()
                            .child(command_button("Previous", Command::FindPrevious, false, cx))
                            .child(command_button("Next", Command::FindNext, false, cx)),
                    )
                    .child(muted(result)),
            )
            .children(replace);
        Some(bar.into_any_element())
    }
}
