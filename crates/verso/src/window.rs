//! The window: its state, its frame and the panels around the code.

use crate::code::CodePane;
use crate::document::Document;
use crate::project::{Base, ChangedFile, Snapshot};
use crate::theme;
use gpui::{
    AnyElement, App, ClickEvent, Context, ElementId, FocusHandle, FontWeight, IntoElement,
    ParentElement, Render, SharedString, Stateful, Styled, Task, Window, actions, div, prelude::*,
    px, rgb, uniform_list,
};
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;
use verso_git::Repository;

/// How often the repository is checked for changes made elsewhere.
const REFRESH: Duration = Duration::from_secs(2);

/// How long opening a file may take before the reader is told.
const PATIENCE: Duration = Duration::from_millis(200);

actions!(verso, [NextChange, PreviousChange, ToggleOldCode, Quit]);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Code,
    Status,
}

/// Which halves of the window are visible.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    Code,
    Both,
    Agent,
}

/// Where the old code appears.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Below,
    InPlace,
    Unfolded,
}

pub struct VersoWindow {
    repository: Arc<Repository>,
    snapshot: Option<Snapshot>,
    problem: Option<SharedString>,
    preferred_base: Option<Base>,
    pub(crate) file: Option<ChangedFile>,
    pub(crate) code: CodePane,
    tab: Tab,
    layout: Layout,
    focus: FocusHandle,
    watching: Task<()>,
    opening: [Task<()>; 2],
}

impl VersoWindow {
    pub fn new(repository: Repository, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let mut this = Self {
            repository: Arc::new(repository),
            snapshot: None,
            problem: None,
            preferred_base: None,
            file: None,
            code: CodePane::default(),
            tab: Tab::Code,
            layout: Layout::Code,
            focus,
            watching: Task::ready(()),
            opening: [Task::ready(()), Task::ready(())],
        };
        this.watch(cx);
        this
    }

    /// Reads the repository now and then regularly.
    fn watch(&mut self, cx: &mut Context<Self>) {
        let repository = self.repository.clone();
        let base = self.preferred_base;
        self.watching = cx.spawn(async move |this, cx| {
            loop {
                let repository = repository.clone();
                let read = cx
                    .background_executor()
                    .spawn(async move { Snapshot::read(&repository, base) })
                    .await;
                let updated = this.update(cx, |this, cx| match read {
                    Ok(snapshot) => this.show(snapshot, cx),
                    Err(error) => {
                        this.problem = Some(error.to_string().into());
                        cx.notify();
                    }
                });
                if updated.is_err() {
                    return;
                }
                cx.background_executor().timer(REFRESH).await;
            }
        });
    }

    fn show(&mut self, snapshot: Snapshot, cx: &mut Context<Self>) {
        if self.problem.is_none() && self.snapshot.as_ref() == Some(&snapshot) {
            return;
        }
        self.problem = None;
        let open = self.file.as_ref();
        let current = snapshot
            .files
            .iter()
            .find(|file| open.is_some_and(|open| open.path == file.path))
            .or(snapshot.files.first())
            .cloned();
        self.snapshot = Some(snapshot);
        if current != self.file {
            match current {
                Some(file) => self.open(file, cx),
                None => {
                    self.file = None;
                    self.code.clear();
                }
            }
        }
        cx.notify();
    }

    /// Shows a file. Reopening the same path keeps the reader's place.
    pub(crate) fn open(&mut self, file: ChangedFile, cx: &mut Context<Self>) {
        let same = self
            .file
            .as_ref()
            .is_some_and(|open| open.path == file.path);
        if !same {
            self.code.clear();
        }
        self.file = Some(file.clone());
        let repository = self.repository.clone();
        let load = cx.spawn(async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move { Document::load(&repository, &file) })
                .await;
            // Fails only if the window has closed.
            let _ = this.update(cx, |this, cx| {
                this.code.load(loaded, same);
                cx.notify();
            });
        });
        let patience = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PATIENCE).await;
            let _ = this.update(cx, |this, cx| {
                this.code.loading_is_slow();
                cx.notify();
            });
        });
        self.opening = [load, patience];
        cx.notify();
    }

    pub fn open_path(&mut self, path: &str, cx: &mut Context<Self>) {
        let file = self
            .files()
            .iter()
            .find(|file| file.path.to_string() == path);
        if let Some(file) = file.cloned() {
            self.open(file, cx);
        }
    }

    pub fn set_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.tab = tab;
        cx.notify();
    }

    pub fn set_layout(&mut self, layout: Layout, cx: &mut Context<Self>) {
        self.layout = layout;
        cx.notify();
    }

    pub fn set_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        self.code.set_mode(mode);
        cx.notify();
    }

    pub fn toggle_old_code(&mut self, cx: &mut Context<Self>) {
        self.code.toggle_old_code();
        cx.notify();
    }

    pub fn move_change(&mut self, forward: bool, cx: &mut Context<Self>) {
        self.tab = Tab::Code;
        self.code.move_change(forward);
        cx.notify();
    }

    fn set_base(&mut self, base: Base, cx: &mut Context<Self>) {
        self.preferred_base = Some(base);
        self.watch(cx);
    }

    pub(crate) fn files(&self) -> &[ChangedFile] {
        self.snapshot.as_ref().map_or(&[], |s| &s.files)
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let branch = match &self.snapshot {
            Some(snapshot) => snapshot.branch.clone().unwrap_or("Detached HEAD".into()),
            None => String::new(),
        };
        let base = self.snapshot.as_ref().map(|s| s.base);
        let main = self.snapshot.as_ref().and_then(|s| s.main);
        let base_button = |label: &str, value: Base, cx: &mut Context<Self>| {
            segment(label.to_owned(), base == Some(value))
                .on_click(cx.listener(move |this, _, _, cx| this.set_base(value, cx)))
        };
        let layout_button = |label: &'static str, value: Layout, cx: &mut Context<Self>| {
            segment(label, self.layout == value)
                .on_click(cx.listener(move |this, _, _, cx| this.set_layout(value, cx)))
        };
        div()
            .h(px(36.))
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .border_b_1()
            .border_color(rgb(theme::BORDER))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(branch))
            .child(muted("Compare with").ml_2())
            .child(
                segments()
                    .child(base_button("Last commit", Base::LastCommit, cx))
                    .children(main.map(|main| base_button(main, Base::MainBranch, cx))),
            )
            .child(div().flex_1())
            .child(
                segments()
                    .child(layout_button("Code", Layout::Code, cx))
                    .child(layout_button("Both", Layout::Both, cx))
                    .child(layout_button("Agent", Layout::Agent, cx)),
            )
    }

    fn file_row(
        &self,
        index: usize,
        names: &HashMap<String, usize>,
        cx: &mut Context<Self>,
    ) -> Stateful<gpui::Div> {
        let file = &self.files()[index];
        let open = self.file.as_ref().is_some_and(|f| f.path == file.path);
        let (name, directory) = file.name_and_directory();
        let ambiguous = names[&name] > 1 && !directory.is_empty();
        let target = file.clone();
        list_row(("file", index), open)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .gap_2()
                    .child(div().flex_none().child(name))
                    .children(ambiguous.then(|| {
                        // The end of the path is what tells files apart.
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis_start()
                            .text_color(rgb(theme::MUTED))
                            .child(directory)
                    })),
            )
            .child(line_count(file))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.tab = Tab::Code;
                this.open(target.clone(), cx);
            }))
    }

    fn changes_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let files = self.files().len();
        let mut names = HashMap::new();
        for file in self.files() {
            *names.entry(file.name_and_directory().0).or_insert(0) += 1;
        }
        div()
            .w(px(280.))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(rgb(theme::PANEL))
            .border_r_1()
            .border_color(rgb(theme::BORDER))
            .child(panel_heading("Changes", count(files, "file")))
            .child(
                uniform_list(
                    "files",
                    files,
                    cx.processor(move |this, range: Range<usize>, _, cx| {
                        range
                            .map(|index| this.file_row(index, &names, cx))
                            .collect()
                    }),
                )
                .flex_1()
                .min_h_0()
                .py_1(),
            )
            .children(self.code.change_list(cx))
    }

    fn tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let name = match &self.file {
            Some(file) => file.name_and_directory().0,
            None => "No file".into(),
        };
        let tab = |label: SharedString, value: Tab, cx: &mut Context<Self>| {
            let on = self.tab == value;
            div()
                .id(ElementId::Name(label.clone()))
                .h_full()
                .px(px(14.))
                .flex()
                .items_center()
                .cursor_pointer()
                .border_r_1()
                .border_color(rgb(theme::BORDER))
                .text_color(rgb(if on { theme::TEXT } else { theme::MUTED }))
                .when(on, |tab| {
                    tab.bg(rgb(theme::EDITOR)).child(
                        div()
                            .absolute()
                            .bottom_0()
                            .left_0()
                            .w_full()
                            .h(px(2.))
                            .bg(rgb(theme::ACCENT)),
                    )
                })
                .relative()
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| this.set_tab(value, cx)))
        };
        div()
            .h(px(32.))
            .flex_none()
            .flex()
            .bg(rgb(theme::PANEL))
            .border_b_1()
            .border_color(rgb(theme::BORDER))
            .child(tab(name.into(), Tab::Code, cx))
            .child(tab("Git status".into(), Tab::Status, cx))
    }

    fn main_pane(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        if let Some(problem) = &self.problem {
            return notice(problem.clone()).into_any_element();
        }
        match (&self.snapshot, self.tab) {
            (None, _) => notice("Reading the repository").into_any_element(),
            (Some(snapshot), _) if snapshot.files.is_empty() => {
                notice("Nothing has changed").into_any_element()
            }
            (_, Tab::Status) => self.status_table(cx).into_any_element(),
            (_, Tab::Code) => self.code.render(window, cx),
        }
    }

    fn status_bar(&self) -> impl IntoElement {
        let path = self.file.as_ref().map(|file| file.path.to_string());
        div()
            .h(px(24.))
            .flex_none()
            .flex()
            .items_center()
            .px_3()
            .border_t_1()
            .border_color(rgb(theme::BORDER))
            .text_size(px(12.))
            .text_color(rgb(theme::MUTED))
            .child(path.unwrap_or_default())
            .child(div().flex_1())
            .child("F7 next change, Shift+F7 previous, Alt+O old code")
    }
}

impl Render for VersoWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let code = self.layout != Layout::Agent;
        let agent = self.layout != Layout::Code;
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(theme::CHROME))
            .text_color(rgb(theme::TEXT))
            .font_family(theme::UI_FONT)
            .text_size(px(13.))
            .line_height(px(18.))
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &NextChange, _, cx| this.move_change(true, cx)))
            .on_action(cx.listener(|this, _: &PreviousChange, _, cx| this.move_change(false, cx)))
            .on_action(cx.listener(|this, _: &ToggleOldCode, _, cx| this.toggle_old_code(cx)))
            .on_action(|_: &Quit, _, cx: &mut App| cx.quit())
            .child(self.toolbar(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .when(code, |row| {
                        row.child(self.changes_panel(cx)).child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .flex()
                                .flex_col()
                                .bg(rgb(theme::EDITOR))
                                .child(self.tabs(cx))
                                .child(self.main_pane(window, cx)),
                        )
                    })
                    .when(agent, |row| {
                        row.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .flex()
                                .bg(rgb(theme::EDITOR))
                                .border_l_1()
                                .border_color(rgb(theme::BORDER))
                                .child(notice("No agent is connected yet")),
                        )
                    }),
            )
            .child(self.status_bar())
    }
}

/// A frame around buttons of which one is on.
pub(crate) fn segments() -> gpui::Div {
    div()
        .flex()
        .flex_none()
        .rounded(px(4.))
        .overflow_hidden()
        .border_1()
        .border_color(rgb(theme::CONTROL_LINE))
}

pub(crate) fn segment(label: impl Into<SharedString>, on: bool) -> Stateful<gpui::Div> {
    let label = label.into();
    div()
        .id(ElementId::Name(label.clone()))
        .h(px(24.))
        .px(px(10.))
        .flex()
        .items_center()
        .cursor_pointer()
        .hover(|style| style.bg(rgb(theme::HOVERED)))
        .when(on, |button| button.bg(rgb(theme::PRESSED)))
        .child(label)
}

pub(crate) fn list_row(id: impl Into<ElementId>, selected: bool) -> Stateful<gpui::Div> {
    div()
        .id(id)
        .w_full()
        .h(px(24.))
        .flex_none()
        .px_3()
        .flex()
        .items_center()
        .gap_2()
        .cursor_pointer()
        .hover(|style| style.bg(rgb(theme::HOVERED)))
        .when(selected, |row| row.bg(rgb(theme::SELECTED)))
}

pub(crate) fn panel_heading(title: &'static str, note: String) -> impl IntoElement {
    div()
        .h(px(30.))
        .flex_none()
        .px_3()
        .flex()
        .items_center()
        .bg(rgb(theme::CHROME))
        .child(
            div()
                .flex_1()
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        )
        .child(muted(note))
}

pub(crate) fn muted(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .flex_none()
        .text_color(rgb(theme::MUTED))
        .child(text.into())
}

/// Text that fills the space it is given and is cut short if it must be.
pub(crate) fn ellipsis(text: impl Into<SharedString>) -> gpui::Div {
    div().flex_1().min_w_0().truncate().child(text.into())
}

pub(crate) fn notice(text: impl Into<SharedString>) -> impl IntoElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .text_color(rgb(theme::MUTED))
        .child(text.into())
}

pub(crate) fn line_count(file: &ChangedFile) -> impl IntoElement {
    let part = |count: usize, sign: &str, colour| {
        (count > 0).then(|| {
            div()
                .text_color(rgb(colour))
                .child(format!("{sign}{count}"))
        })
    };
    let count = div().flex_none().flex().gap(px(6.));
    match file.lines {
        None => count.child(div().text_color(rgb(theme::ADDED)).child("new")),
        Some(_) if file.binary => count.child(muted("binary")),
        Some(lines) => count
            .children(part(lines.added, "+", theme::ADDED))
            .children(part(lines.removed, "\u{2212}", theme::REMOVED)),
    }
}

pub(crate) fn count(number: usize, noun: &str) -> String {
    let plural = if number == 1 { "" } else { "s" };
    format!("{number} {noun}{plural}")
}
