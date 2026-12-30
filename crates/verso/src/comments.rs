//! Comments on lines of code, which are collected and sent to the agent
//! together.

use crate::code::text_left;
use crate::command::Command;
use crate::disk::follow;
use crate::project::{ChangedFile, CommitChanges, Whole, short};
use crate::reviewed::Fingerprint;
use crate::theme::{self, rgb, ui};
use crate::window::{
    VersoWindow, command_button, ellipsis, icon, list_row, muted, segment, segments, warn,
};
use gpui::{
    AnyElement, App, Context, Entity, FontWeight, MouseButton, SharedString, Subscription, Window,
    div, prelude::*,
};
use gpui_component::input::{Enter, Escape, InputEvent, Textarea, TextareaState};
use gpui_component::scroll::ScrollableElement;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use verso_core::RepoPath;
use verso_edit::Buffer;
use verso_review::Side;

/// Longer code is not repeated in full in the message.
const MOST_QUOTED: usize = 30;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Comment {
    id: u64,
    path: String,
    /// The commit whose version of the file it is about. `None` is the one on
    /// disk.
    commit: Option<String>,
    /// Set if that commit was the end of a branch being reviewed.
    branch: Option<Whole>,
    /// Whether it is about the code before the change.
    old: bool,
    /// Counted from zero.
    first: usize,
    /// The lines, which find the place again after edits.
    quote: String,
    text: String,
    sent: bool,
}

/// A comment as shown between the lines of a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Note {
    pub id: u64,
    pub side: Side,
    /// The line it is below.
    pub line: usize,
    text: SharedString,
    sent: bool,
    /// Whether the code it is about is not there any more.
    lost: bool,
}

struct Editor {
    /// What is being written about. Its number is zero if it is new.
    comment: Comment,
    input: Entity<TextareaState>,
    _events: Subscription,
}

/// What the notes on screen were made for.
#[derive(PartialEq)]
struct Synced {
    version: usize,
    tab: Option<usize>,
    texts: [Arc<String>; 2],
}

#[derive(Default)]
pub(crate) struct Comments {
    /// `None` keeps them in memory, for tests.
    path: Option<PathBuf>,
    all: Vec<Comment>,
    /// Counts changes to the comments.
    version: usize,
    synced: Option<Synced>,
    editor: Option<Editor>,
    /// The comment to go to once its file has been read.
    going: Option<u64>,
}

impl Comment {
    fn count(&self) -> usize {
        self.quote.split('\n').count()
    }

    fn side(&self) -> Side {
        match self.old {
            true => Side::Before,
            false => Side::After,
        }
    }

    /// The file and lines, as an agent understands them.
    fn place(&self) -> String {
        let (first, count) = (self.first + 1, self.count());
        let lines = match count {
            1 => format!("{}:{first}", self.path),
            _ => format!("{}:{first}-{}", self.path, first + count - 1),
        };
        let commit = self.commit.as_deref().map(|commit| &commit[..8]);
        let version = match (&self.branch, commit) {
            (Some(branch), Some(commit)) => format!(" on {} (commit {commit})", branch.name),
            (None, Some(commit)) => format!(" in commit {commit}"),
            (_, None) => String::new(),
        };
        let old = if self.old { ", before the change" } else { "" };
        format!("{lines}{version}{old}")
    }

    /// The end of the path and the first line, for people.
    fn short_place(&self) -> String {
        let name = self.path.rsplit('/').next().unwrap_or(&self.path);
        format!("{name}:{}", self.first + 1)
    }

    fn is_about(&self, file: &ChangedFile, shown: Option<&CommitChanges>) -> bool {
        let branch = shown.and_then(|shown| shown.branch.as_ref());
        let same = match (&self.branch, &file.commit) {
            // It may have gone on since.
            (Some(own), Some(_)) => branch.is_some_and(|branch| branch.name == own.name),
            (None, Some(commit)) => self.commit.as_deref() == Some(commit.as_str()),
            (_, None) => self.commit.is_none(),
        };
        same && file.path.to_string() == self.path
    }
}

/// The first line of `quote` in `lines`, as near to line `near` as possible.
pub(crate) fn locate(lines: &[&str], quote: &str, near: usize) -> Option<usize> {
    /// Lines such as a lone bracket are everywhere, so one far away is
    /// probably another one.
    const NEARBY: usize = 20;
    let quote: Vec<_> = quote.split('\n').collect();
    let telling = quote
        .iter()
        .flat_map(|line| line.chars())
        .filter(|c| c.is_alphanumeric());
    let telling = telling.count() >= 4;
    let found = lines.windows(quote.len()).enumerate();
    let found = found.filter(|(_, lines)| *lines == quote);
    let nearest = found
        .map(|(line, _)| line)
        .min_by_key(|line| line.abs_diff(near))?;
    (telling || nearest.abs_diff(near) <= NEARBY).then_some(nearest)
}

/// The lines that are selected, or the one with the caret.
pub(crate) fn selected_lines(buffer: &Buffer) -> std::ops::Range<usize> {
    let selected = buffer.selection().range();
    let first = buffer.line_at(selected.start);
    let mut last = buffer.line_at(selected.end);
    if last > first && buffer.line_at(selected.end.saturating_sub(1)) < last {
        // The caret is at the start of the line after the selection.
        last -= 1;
    }
    first..last + 1
}

/// The message that carries comments to the agent.
fn message(comments: &[&Comment]) -> String {
    let mut text = match comments.len() {
        1 => "A comment from my review:".to_owned(),
        _ => "Comments from my review. Please answer each by its number:".to_owned(),
    };
    for (index, comment) in comments.iter().enumerate() {
        let number = match comments.len() {
            1 => String::new(),
            _ => format!("{}. ", index + 1),
        };
        let lines: Vec<_> = comment.quote.split('\n').collect();
        let mut quote = lines[..lines.len().min(MOST_QUOTED)].join("\n");
        if lines.len() > MOST_QUOTED {
            quote.push_str("\n...");
        }
        let mut fence = "```".to_owned();
        while quote.contains(&fence) {
            fence.push('`');
        }
        let place = comment.place();
        text.push_str(&format!(
            "\n\n{number}`{place}`\n{fence}\n{quote}\n{fence}\n{}",
            comment.text
        ));
    }
    text
}

impl Comments {
    pub fn open(directory: Option<&Path>, root: &Path) -> Self {
        let name = Fingerprint::new([root.as_os_str().as_encoded_bytes()]);
        let path = directory.map(|directory| directory.join(format!("{name}.json")));
        let text = path.as_ref().and_then(|path| std::fs::read(path).ok());
        let all = text.and_then(|text| serde_json::from_slice(&text).ok());
        Self {
            path,
            all: all.unwrap_or_default(),
            ..Self::default()
        }
    }

    fn write(&mut self) -> std::io::Result<()> {
        self.version += 1;
        let Some(path) = &self.path else {
            return Ok(());
        };
        if let Some(directory) = path.parent() {
            std::fs::create_dir_all(directory)?;
        }
        let temporary = path.with_extension("new");
        std::fs::write(&temporary, serde_json::to_vec(&self.all)?)?;
        std::fs::rename(temporary, path)
    }

    /// Keeps those on files that were renamed or moved.
    pub fn follow(&mut self, from: &str, to: &str) -> bool {
        let mut any = false;
        for comment in &mut self.all {
            // What is in a commit keeps its name.
            let path = follow(&comment.path, from, to);
            if let Some(path) = path.filter(|_| comment.commit.is_none()) {
                comment.path = path;
                any = true;
            }
        }
        any
    }

    pub fn has_drafts(&self) -> bool {
        self.all.iter().any(|comment| !comment.sent)
    }
}

impl VersoWindow {
    pub(crate) fn keep_comments(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(error) = self.comments.write() {
            let error = error.to_string();
            warn("The comments could not be saved", &error, window, cx);
        }
        cx.notify();
    }

    /// Finds the places of the comments on the file on screen.
    pub(crate) fn sync_notes(&mut self) {
        let Some((file, document)) = self.file().zip(self.code().document()) else {
            return;
        };
        let [before, after] = [&document.before, &document.after].map(|text| text.buffer.text());
        let now = Synced {
            version: self.comments.version,
            tab: self.current_id(),
            texts: [before.clone(), after.clone()],
        };
        let same = self.comments.synced.as_ref().is_some_and(|synced| {
            let texts = synced.texts.iter().zip(&now.texts);
            (synced.version, synced.tab) == (now.version, now.tab)
                && texts.into_iter().all(|(a, b)| Arc::ptr_eq(a, b))
        });
        if !same {
            let shown = self.commit.changes.as_ref();
            let mut lines: [Option<Vec<&str>>; 2] = [None, None];
            let (mut notes, mut moved) = (Vec::new(), Vec::new());
            for comment in &self.comments.all {
                if !comment.is_about(file, shown) {
                    continue;
                }
                let text = &now.texts[usize::from(!comment.old)];
                let lines = lines[usize::from(!comment.old)].get_or_insert_with(|| {
                    let lines = text.split('\n');
                    lines.map(|line| line.trim_end_matches('\r')).collect()
                });
                let found = locate(lines, &comment.quote, comment.first);
                let first = found.unwrap_or(comment.first);
                moved.push((comment.id, first));
                notes.push(Note {
                    id: comment.id,
                    side: comment.side(),
                    line: (first + comment.count() - 1).min(lines.len() - 1),
                    text: comment.text.replace('\n', " ").into(),
                    sent: comment.sent,
                    lost: found.is_none(),
                });
            }
            for (id, first) in moved {
                let mut all = self.comments.all.iter_mut();
                if let Some(comment) = all.find(|comment| comment.id == id) {
                    comment.first = first;
                }
            }
            self.comments.synced = Some(now);
            self.code_mut().set_notes(notes);
        }
        let going = self.comments.going;
        let note = self.code().notes.iter().find(|note| Some(note.id) == going);
        if let Some((side, line)) = note.map(|note| (note.side, note.line)) {
            self.comments.going = None;
            self.code_mut().go_to_line(side, line);
        }
    }

    pub(crate) fn can_comment(&self) -> bool {
        self.file().is_some() && self.reads_code()
    }

    /// Starts a comment on the selected lines, or on the current one.
    pub(crate) fn comment_on_code(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((file, document)) = self.file().zip(self.code().document()) else {
            return;
        };
        let side = self.code().active;
        let buffer = &document.side(side).buffer;
        let lines = selected_lines(buffer);
        let quote = lines.clone().map(|line| &buffer.text()[buffer.line(line)]);
        let quote = quote.map(|line| line.trim_end_matches('\r'));
        let branch = self.commit.changes.as_ref().and_then(|c| c.branch.clone());
        let comment = Comment {
            id: 0,
            path: file.path.to_string(),
            commit: file.commit.as_ref().map(|commit| commit.to_string()),
            branch: branch.filter(|_| file.commit.is_some()),
            old: side == Side::Before,
            first: lines.start,
            quote: quote.collect::<Vec<_>>().join("\n"),
            text: String::new(),
            sent: false,
        };
        self.write_comment(comment, window, cx);
        // The field takes some of the room below.
        self.code().keep_caret_visible(window);
    }

    pub(crate) fn edit_comment(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let comment = self.comments.all.iter().find(|comment| comment.id == id);
        if let Some(comment) = comment.cloned() {
            self.write_comment(comment, window, cx);
        }
    }

    fn write_comment(&mut self, comment: Comment, window: &mut Window, cx: &mut Context<Self>) {
        // Another one being written is not lost.
        self.save_comment(window, cx);
        let text = comment.text.clone();
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 8)
                .submit_on_enter(true)
                .placeholder("Write a comment")
                .default_value(text)
        });
        let events = cx.subscribe_in(&input, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { shift: false, .. }) {
                this.save_comment(window, cx);
                this.code_focus.focus(window, cx);
            }
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        self.comments.editor = Some(Editor {
            comment,
            input,
            _events: events,
        });
        cx.notify();
    }

    fn written(&self, cx: &App) -> Option<String> {
        let editor = self.comments.editor.as_ref()?;
        Some(editor.input.read(cx).value().trim().to_owned())
    }

    /// Keeps what was written, and returns which comment it is. An empty one
    /// is dropped.
    fn save_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<u64> {
        let text = self.written(cx)?;
        let mut comment = self.comments.editor.take()?.comment;
        cx.notify();
        if text.is_empty() {
            return None;
        }
        let known = self.comments.all.iter().position(|c| c.id == comment.id);
        if known.is_some() && comment.text == text {
            return Some(comment.id);
        }
        // The agent has not seen it like this.
        comment.sent = false;
        comment.text = text;
        let last = self.comments.all.iter().map(|comment| comment.id).max();
        if let Some(known) = known {
            comment.first = self.comments.all[known].first;
            self.comments.all[known] = comment.clone();
        } else {
            comment.id = last.unwrap_or(0) + 1;
            self.comments.all.push(comment.clone());
        }
        self.keep_comments(window, cx);
        Some(comment.id)
    }

    fn remove_comment(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.comments.all.retain(|comment| comment.id != id);
        let editor = self.comments.editor.as_ref();
        if editor.is_some_and(|editor| editor.comment.id == id) {
            self.comments.editor = None;
        }
        self.keep_comments(window, cx);
    }

    /// Sends one comment, or all that were not sent yet.
    pub(crate) fn send_comments(
        &mut self,
        only: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if only.is_none() {
            self.save_comment(window, cx);
        }
        let mut chosen = Vec::new();
        for comment in &mut self.comments.all {
            if only.map_or(!comment.sent, |only| comment.id == only) {
                comment.sent = true;
                chosen.push(&*comment);
            }
        }
        if chosen.is_empty() {
            return;
        }
        let text = message(&chosen);
        self.keep_comments(window, cx);
        self.show_agent(cx);
        let agent = self.agent().clone();
        agent.update(cx, |agent, cx| agent.send_text(text, cx));
    }

    /// Opens the code a comment is about.
    fn go_to_comment(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let comment = self.comments.all.iter().find(|comment| comment.id == id);
        let Some(comment) = comment.cloned() else {
            return;
        };
        self.comments.going = Some(id);
        self.comments.synced = None;
        self.remember_place();
        self.show_code();
        cx.notify();
        let path = RepoPath::new(comment.path.clone().into_bytes());
        let shown = self.commit.changes.as_ref();
        let mut files = self.changes().iter();
        let file = files.find(|file| comment.is_about(file, shown)).cloned();
        if let Some(file) = file {
            self.open(file, cx);
            return;
        }
        match (comment.branch, comment.commit) {
            (Some(branch), _) => self.show_branch(branch, Some(path), window, cx),
            (None, Some(commit)) => self.show_commit_named(commit, path, window, cx),
            (None, None) => self.open_path(&path, cx),
        }
    }

    /// Where a comment is written, below the code.
    pub(crate) fn comment_editor(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let editor = self.comments.editor.as_ref()?;
        let id = editor.comment.id;
        let empty = self.written(cx).is_none_or(|text| text.is_empty());
        let close = |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            this.comments.editor = None;
            this.code_focus.focus(window, cx);
            cx.notify();
        };
        let cancel = segment("Cancel", false)
            .on_click(cx.listener(move |this, _, window, cx| close(this, window, cx)));
        let delete = segment("Delete", false).on_click(cx.listener(move |this, _, window, cx| {
            this.remove_comment(id, window, cx);
            this.code_focus.focus(window, cx);
        }));
        let now = segment("Send now", false).on_click(cx.listener(|this, _, window, cx| {
            if let Some(id) = this.save_comment(window, cx) {
                this.send_comments(Some(id), window, cx);
            }
        }));
        let save = segment("Save comment", true).on_click(cx.listener(|this, _, window, cx| {
            this.save_comment(window, cx);
            this.code_focus.focus(window, cx);
        }));
        let place = format!("Comment on {}", editor.comment.place());
        let editor = div()
            .flex_none()
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .bg(rgb(theme::CHROME))
            .border_t_1()
            .border_color(rgb(theme::BORDER))
            // The field reports this key and passes it on. Unclaimed, it would
            // come back as a new line.
            .on_action(|_: &Enter, _, _| {})
            .on_action(cx.listener(move |this, _: &Escape, window, cx| {
                let editor = this.comments.editor.as_ref();
                let before = editor.map(|editor| editor.comment.text.clone());
                // What was written is only thrown away with the button.
                if this.written(cx) == before {
                    close(this, window, cx);
                }
            }))
            .child(ellipsis(place).font_weight(FontWeight::SEMIBOLD))
            .child(Textarea::new(&editor.input))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .children((id != 0).then(|| segments().child(delete)))
                    .child(div().flex_1())
                    .child(segments().child(cancel))
                    .when(!empty, |row| {
                        row.child(segments().child(now))
                            .child(segments().child(save))
                    }),
            );
        Some(editor.into_any_element())
    }

    /// The comments that wait to be sent, and those that were.
    pub(crate) fn comment_list(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let all = &self.comments.all;
        if all.is_empty() {
            return None;
        }
        let drafts = all.iter().filter(|comment| !comment.sent).count();
        let send = match drafts {
            0 => muted("All sent").into_any_element(),
            _ => {
                let send = command_button("Send to agent", Command::SendComments, false, cx);
                segments().child(send).into_any_element()
            }
        };
        let rows = all.iter().map(|comment| {
            let id = comment.id;
            let remove = div()
                .id(("remove-comment", id))
                .flex_none()
                .px_1()
                .text_color(rgb(theme::MUTED))
                .hover(|text| text.text_color(rgb(theme::TEXT)))
                .child("\u{d7}")
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.remove_comment(id, window, cx);
                }));
            let text = ellipsis(comment.text.replace('\n', " "));
            list_row(("comment", id), false)
                .child(bubble(comment.sent))
                .child(text.when(comment.sent, |text| text.text_color(rgb(theme::MUTED))))
                .child(muted(comment.short_place()))
                .child(remove)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.go_to_comment(id, window, cx);
                }))
        });
        let list = div()
            .flex_none()
            .flex()
            .flex_col()
            .border_t_1()
            .border_color(rgb(theme::BORDER))
            .child(
                div()
                    .h(ui(34.))
                    .flex_none()
                    .px_3()
                    .flex()
                    .items_center()
                    .bg(rgb(theme::CHROME))
                    .child(
                        div()
                            .flex_1()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Comments"),
                    )
                    .child(send),
            )
            .child(
                div()
                    .max_h(ui(170.))
                    .flex()
                    .flex_col()
                    .overflow_y_scrollbar()
                    .children(rows),
            );
        Some(list.into_any_element())
    }
}

fn bubble(sent: bool) -> gpui::Svg {
    let name = match sent {
        true => "message-square-check",
        false => "message-square",
    };
    let color = if sent { theme::MUTED } else { theme::ACCENT };
    icon(name, 14., color)
}

/// A comment below its line. A click opens it.
pub(crate) fn note_row(
    note: &Note,
    row: usize,
    height: gpui::Pixels,
    cx: &mut Context<VersoWindow>,
) -> AnyElement {
    let id = note.id;
    let state = match (note.lost, note.sent) {
        (true, _) => Some("The code has changed"),
        (false, true) => Some("Sent"),
        _ => None,
    };
    div()
        .id(row)
        .h(height)
        .w_full()
        .pl(text_left())
        .flex()
        .items_center()
        .gap_2()
        .whitespace_nowrap()
        .cursor_pointer()
        .bg(rgb(theme::PANEL))
        .hover(|row| row.bg(rgb(theme::HOVERED)))
        .font_family(theme::ui_font())
        .text_size(ui(13.))
        .child(bubble(note.sent))
        .child(
            div()
                .when(note.sent, |text| text.text_color(rgb(theme::MUTED)))
                .child(note.text.clone()),
        )
        .children(state.map(muted))
        // It must not move the caret in the code below it.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |this, _, window, cx| this.edit_comment(id, window, cx)))
        .into_any_element()
}

impl VersoWindow {
    fn show_commit_named(
        &mut self,
        commit: String,
        path: RepoPath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.map_open = false;
        let repository = self.repository.clone();
        let read = move || {
            let oid = repository.resolve(&commit)?;
            let found = repository.commits(&[&oid], &[], 1)?.pop();
            let found = found.ok_or_else(|| verso_git::Error::NoCommit(short(&oid).to_owned()))?;
            CommitChanges::read(&repository, found)
        };
        self.show_read(read, Some(path), window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::tests::{git, open, settle};
    use crate::window::REFRESH;
    use gpui::{TestAppContext, VisualTestContext};
    use verso_review::Row;

    #[test]
    fn the_nearest_copy_of_the_lines_is_found() {
        let lines = ["}", "call();", "}", "x", "call();", "}"];
        assert_eq!(locate(&lines, "call();\n}", 0), Some(1));
        assert_eq!(locate(&lines, "call();\n}", 5), Some(4));
        assert_eq!(locate(&lines, "other();", 5), None);
        assert_eq!(locate(&lines, "}", 3), Some(2));
        // A bracket far away is another one.
        assert_eq!(locate(&lines, "}", 60), None);
    }

    fn write(cx: &mut VisualTestContext, text: &str) {
        cx.simulate_keystrokes("alt-c");
        settle(cx);
        cx.simulate_input(text);
        cx.simulate_keystrokes("enter");
        settle(cx);
    }

    /// The text of the rows from the first line with a comment on.
    fn above_notes(view: &VersoWindow) -> Vec<(usize, bool)> {
        let rows = &view.code().pane(crate::code::Pane::Main).rows;
        let notes = rows.iter().enumerate();
        let notes = notes.filter_map(|(row, note)| match *note {
            Row::Note { note } => {
                let Row::Line { line, .. } = rows[row - 1] else {
                    panic!("a note is below a line");
                };
                Some((line, view.code().notes[note].lost))
            }
            _ => None,
        });
        notes.collect()
    }

    #[gpui::test]
    fn comments_follow_their_code_and_are_sent_together(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let (view, cx) = open(root, ["one\ntwo\n", "one\nsecond\nthird\n"], cx);
        view.update(cx, |view, cx| view.open_path(&RepoPath::new("a.txt"), cx));
        settle(cx);
        view.update(cx, |view, _| view.code_mut().go_to(4..13));
        write(cx, "Why?");
        view.read_with(cx, |view, _| {
            assert_eq!(view.comments.all[0].quote, "second\nthird");
            assert_eq!(above_notes(view), [(2, false)]);
        });
        // Nothing is left of an empty one.
        write(cx, "");
        view.update(cx, |view, _| view.code_mut().go_to(0..0));
        write(cx, "And this");

        // The place moves with the code, typed here or changed on disk.
        cx.simulate_input("x\n");
        cx.simulate_keystrokes("enter");
        settle(cx);
        view.read_with(cx, |view, _| {
            assert_eq!(view.comments.all.len(), 2);
            let places = above_notes(view);
            assert_eq!(places.iter().filter(|(_, lost)| !lost).count(), 2);
            assert!(places.iter().any(|(line, _)| *line > 2));
        });

        view.update_in(cx, |view, window, cx| {
            view.run(Command::SendComments, window, cx);
        });
        settle(cx);
        view.read_with(cx, |view, _| {
            assert!(view.comments.all.iter().all(|comment| comment.sent));
            assert!(!view.comments.has_drafts());
        });
        let all = view.read_with(cx, |view, _| view.comments.all.clone());
        let text = message(&all.iter().collect::<Vec<_>>());
        assert!(text.contains("1. `a.txt:"), "{text}");
        assert!(
            text.contains("```\nsecond\nthird\n```\nWhy?\n\n2. `"),
            "{text}"
        );
    }

    #[gpui::test]
    fn code_that_is_gone_keeps_its_comment(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let (view, cx) = open(root, ["one\n", "some call\nother\n"], cx);
        view.update(cx, |view, cx| view.open_path(&RepoPath::new("a.txt"), cx));
        settle(cx);
        write(cx, "Hm");
        std::fs::write(root.join("a.txt"), "new\nnewer\nnewest\n").unwrap();
        cx.executor().advance_clock(REFRESH);
        settle(cx);
        view.read_with(cx, |view, _| assert_eq!(above_notes(view), [(0, true)]));
    }

    #[gpui::test]
    fn a_comment_on_a_commit_leads_back_to_it(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let (view, cx) = open(root, ["one\n", "one\nfeature\n"], cx);
        git(root, &["commit", "-qam", "Second"]);
        std::fs::write(root.join("b.txt"), "b\n").unwrap();
        cx.executor().advance_clock(REFRESH);
        settle(cx);
        let run = |cx: &mut VisualTestContext, command| {
            view.update_in(cx, |view, window, cx| view.run(command, window, cx));
            settle(cx);
        };
        run(cx, Command::EarlierCommit);
        // On the old code too.
        view.update(cx, |view, _| view.code_mut().show_side(Side::Before));
        write(cx, "Old");
        view.update(cx, |view, _| view.code_mut().go_to_line(Side::After, 1));
        write(cx, "New");
        run(cx, Command::ShowWorkingTree);
        view.update(cx, |view, cx| view.open_path(&RepoPath::new("a.txt"), cx));
        settle(cx);
        view.read_with(cx, |view, _| {
            assert_eq!(view.comments.all.len(), 2);
            assert!(view.code().notes.is_empty() && view.commit.changes.is_none());
        });
        for (id, side, line) in [(1, Side::Before, 0), (2, Side::After, 1)] {
            view.update_in(cx, |view, window, cx| view.go_to_comment(id, window, cx));
            settle(cx);
            view.read_with(cx, |view, _| {
                assert!(view.commit.changes.is_some() && view.comments.going.is_none());
                let code = view.code();
                assert_eq!((code.active, code.caret_line(side)), (side, line));
            });
        }
        let places = view.read_with(cx, |view, _| {
            let places = view.comments.all.iter().map(Comment::place);
            places.collect::<Vec<_>>()
        });
        assert!(places[0].starts_with("a.txt:1 in commit "));
        assert!(places[0].ends_with(", before the change"));
    }

    #[test]
    fn comments_are_there_next_time() {
        let directory = tempfile::tempdir().unwrap();
        let root = Path::new("/project");
        let mut comments = Comments::open(Some(directory.path()), root);
        comments.all.push(Comment {
            id: 1,
            path: "a.rs".into(),
            commit: None,
            branch: None,
            old: false,
            first: 3,
            quote: "code".into(),
            text: "Why?".into(),
            sent: false,
        });
        comments.write().unwrap();
        let again = Comments::open(Some(directory.path()), root);
        assert_eq!(again.all, comments.all);
        assert!(
            Comments::open(Some(directory.path()), Path::new("/other"))
                .all
                .is_empty()
        );
    }
}
