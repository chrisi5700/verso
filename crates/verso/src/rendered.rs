//! Markdown and HTML files as they are meant to be read. The text they are
//! edited as is one command away.

use crate::code::CodePane;
use crate::html_view::{self, HtmlView, is_html};
use crate::markdown;
use crate::media::{MediaView, is_svg};
use crate::search::repo_path;
use crate::theme::{self, rgb, ui};
use crate::vers::{VersView, is_vers};
use crate::window::{VersoWindow, warn};
use gpui::{
    App, Context, Entity, FocusHandle, ImageSource, KeyDownEvent, ListOffset, SharedString, Window,
    div, prelude::*, px,
};
use gpui_component::ActiveTheme;
use gpui_component::text::TextViewState;
use std::cell::{OnceCell, RefCell};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

/// What is kept of a rendered file, such as how far it is scrolled.
#[derive(Default)]
pub(crate) struct Page {
    state: OnceCell<Entity<TextViewState>>,
    /// The text that `state` was made from.
    shown: RefCell<Option<Arc<String>>>,
    html: html_view::Kept,
    pub svg: OnceCell<Entity<MediaView>>,
    pub vers: OnceCell<Entity<VersView>>,
}

pub(crate) fn is_markdown(path: &str) -> bool {
    let extension = path.rsplit_once('.').map(|(_, extension)| extension);
    extension.is_some_and(|e| ["md", "markdown", "mdown"].contains(&&*e.to_ascii_lowercase()))
}

impl CodePane {
    fn page_state(&self, cx: &mut App) -> Entity<TextViewState> {
        let new = || cx.new(|cx| TextViewState::markdown("", cx));
        let state = self.page.state.get_or_init(new).clone();
        if let Some(document) = self.document() {
            let text = document.after.buffer.text();
            let mut shown = self.page.shown.borrow_mut();
            if !shown.as_ref().is_some_and(|shown| Arc::ptr_eq(shown, text)) {
                *shown = Some(text.clone());
                state.update(cx, |state, cx| {
                    state.set_text(&markdown::prepare(text), cx);
                });
            }
        }
        state
    }

    /// The HTML file at `path` as a page.
    pub fn html_page(
        &self,
        focus: &FocusHandle,
        path: PathBuf,
        root: PathBuf,
        cx: &mut Context<VersoWindow>,
    ) -> Option<Entity<HtmlView>> {
        let source = verso_html::Source {
            html: self.document()?.after.buffer.text().clone(),
            path,
            dark: cx.theme().mode.is_dark(),
        };
        let owner = cx.weak_entity();
        let new = || {
            let view = HtmlView::new(source.clone(), root, focus.clone(), owner);
            cx.new(|_| view)
        };
        let view = self.page.html.get_or_init(new).clone();
        view.update(cx, |view, _| view.set_source(source));
        Some(view)
    }

    /// The text that is selected in a page.
    pub fn selected_in_page(&self, cx: &App) -> Option<String> {
        let view = self.page.html.get().filter(|_| self.is_rendered())?;
        view.read(cx).selected().map(str::to_owned)
    }

    pub fn is_html(&self) -> bool {
        self.document()
            .is_some_and(|document| is_html(&document.path().to_string()))
    }

    pub fn is_vers(&self) -> bool {
        self.document()
            .is_some_and(|document| is_vers(&document.path().to_string()))
    }

    /// The house in a `.vers` file.
    pub fn vers_page(
        &self,
        root: &Path,
        focus: &FocusHandle,
        cx: &mut Context<VersoWindow>,
    ) -> Entity<VersView> {
        let new = || {
            let path = self
                .document()
                .and_then(|document| document.path().to_path());
            let path = path.unwrap_or_default();
            cx.new(|_| VersView::new(root, path, focus.clone()))
        };
        self.page.vers.get_or_init(new).clone()
    }

    pub fn is_svg(&self) -> bool {
        self.document()
            .is_some_and(|document| is_svg(&document.path().to_string()))
    }

    /// The SVG at `path` as a picture, beside the old one if it changed.
    pub fn svg_page(
        &self,
        focus: &FocusHandle,
        path: PathBuf,
        cx: &mut Context<VersoWindow>,
    ) -> Option<Entity<MediaView>> {
        let document = self.document()?;
        let compares = document.before.exists && self.has_changes();
        let before = compares.then(|| document.before.buffer.text().clone());
        let after = Some(document.after.buffer.text().clone());
        let path = document.editable.then_some(path);
        let new = || cx.new(|_| MediaView::new(None, focus.clone()));
        let view = self.page.svg.get_or_init(new).clone();
        view.update(cx, |view, cx| view.set_drawing([before, after], path, cx));
        Some(view)
    }

    /// The file at `path` as formatted text.
    pub fn page(
        &self,
        focus: &FocusHandle,
        path: PathBuf,
        root: PathBuf,
        cx: &mut Context<VersoWindow>,
    ) -> impl IntoElement + use<> {
        let state = self.page_state(cx);
        let list = state.read(cx).list_state().clone();
        let page = state.clone();
        let folder = path.parent().unwrap_or(&root).to_owned();
        let view = cx.weak_entity();
        let text = markdown::styled(gpui_component::text::TextView::new(&state))
            .scrollable(true)
            .image_source({
                let (root, folder) = (root.clone(), folder.clone());
                move |url| match local_file(url.as_ref(), &root, &folder) {
                    Some(path) => ImageSource::from(path),
                    None => ImageSource::from(url.clone()),
                }
            })
            .pr(ui(20.))
            .on_link_click(move |url, _, window, cx| {
                if let Some(name) = url.strip_prefix('#') {
                    page.update(cx, |page, cx| reveal_heading(page, name, cx));
                    return;
                }
                follow_link(url, &root, &folder, window, cx, |path, cx| {
                    let (path, outside) = repo_path(&root, &path);
                    // Fails only if the window has closed.
                    let _ = view.update(cx, |view, cx| view.go_to_file(path, outside, cx));
                });
            });
        div()
            .id("page")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .track_focus(focus)
            .bg(rgb(theme::EDITOR))
            .on_scroll({
                // The margins scroll too.
                let (list, state) = (list.clone(), state.clone());
                move |event, window, cx| {
                    if !list.viewport_bounds().contains(&event.position) {
                        list.scroll_by(-event.delta.pixel_delta(window.line_height()).y);
                        cx.notify(state.entity_id());
                    }
                }
            })
            .on_key_down(move |event: &KeyDownEvent, _, cx| {
                let keys = &event.keystroke;
                if keys.modifiers.modified() {
                    return;
                }
                let step = ui(40.);
                let page = (list.viewport_bounds().size.height - step).max(step);
                match keys.key.as_str() {
                    "down" => list.scroll_by(step),
                    "up" => list.scroll_by(-step),
                    "pagedown" | "space" => list.scroll_by(page),
                    "pageup" => list.scroll_by(-page),
                    "home" => list.scroll_to(ListOffset::default()),
                    "end" => list.scroll_to(ListOffset {
                        item_ix: list.item_count(),
                        offset_in_item: px(0.),
                    }),
                    _ => return,
                }
                cx.stop_propagation();
                cx.notify(state.entity_id());
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .max_w(ui(860.))
                    .mx_auto()
                    .pl(ui(24.))
                    .py(ui(16.))
                    .line_height(gpui::relative(1.6))
                    .child(text),
            )
    }
}

impl VersoWindow {
    /// Whether there is a file on disk that a browser can show.
    pub(crate) fn can_open_in_browser(&self) -> bool {
        let code = self.code();
        code.is_html() && code.document().is_some_and(|d| d.editable)
    }

    pub(crate) fn open_in_browser(&self, cx: &App) {
        let path = self.file().and_then(|file| file.path.to_path());
        if let Some(path) = path {
            html_view::open_in_browser(&self.repository.root().join(path), cx);
        }
    }

    pub(crate) fn toggle_rendered(&mut self, cx: &mut Context<Self>) {
        let rendered = self.code().is_rendered();
        self.code_mut().set_rendered(!rendered);
        self.focus_code();
        cx.notify();
    }
}

/// Scrolls to the heading that a link like `#some-heading` names.
fn reveal_heading(page: &mut TextViewState, name: &str, cx: &mut Context<TextViewState>) {
    let text = page.rendered_text();
    let name = decode(name).to_lowercase();
    let found = markdown::headings(text.source()).find(|(_, title)| slug(title) == name);
    if let Some(range) = found.and_then(|(at, title)| text.range_for_source(at..at + title.len())) {
        // Fails only if the range is not in the text.
        let _ = page.reveal_range(range.start..range.start, cx);
    }
}

/// The name that GitHub gives a heading.
fn slug(title: &str) -> String {
    let kept = title.trim().to_lowercase();
    let kept = kept.chars().filter_map(|c| match c {
        ' ' | '-' => Some('-'),
        '_' => Some('_'),
        c => c.is_alphanumeric().then_some(c),
    });
    kept.collect()
}

/// Follows a link in Markdown from `folder`. `open` is called with a file.
pub(crate) fn follow_link(
    url: &SharedString,
    root: &Path,
    folder: &Path,
    window: &mut Window,
    cx: &mut App,
    open: impl FnOnce(PathBuf, &mut App),
) {
    let Some(path) = local_file(url, root, folder) else {
        if !url.starts_with('#') {
            cx.open_url(url);
        }
        return;
    };
    if path.is_dir() {
        cx.reveal_path(&path);
    } else if path.is_file() {
        open(path, cx);
    } else {
        let detail = path.display().to_string();
        warn("There is no such file", &detail, window, cx);
    }
}

/// The file that a link or picture refers to. `None` if it is not a file, but
/// for example a page on the web.
fn local_file(url: &str, root: &Path, folder: &Path) -> Option<PathBuf> {
    let url = match url.strip_prefix("file://") {
        // On Windows a drive follows the slash.
        Some(path) if cfg!(windows) => path.trim_start_matches('/'),
        Some(path) => path,
        None => url,
    };
    let path = url.split(['#', '?']).next().unwrap_or_default();
    let path = decode(path);
    // Agents like to add a line number.
    let path = match path.rsplit_once(':') {
        Some((before, line)) if !line.is_empty() && line.bytes().all(|b| b.is_ascii_digit()) => {
            before
        }
        _ => &path,
    };
    let scheme = path.split(['/', '\\']).next().unwrap_or_default();
    let is_drive = cfg!(windows) && scheme.len() == 2;
    if path.is_empty() || path.starts_with("//") || (scheme.contains(':') && !is_drive) {
        return None;
    }
    let mut full = folder.join(path);
    if let Some(inside) = path.strip_prefix('/')
        && !full.exists()
    {
        // On GitHub such paths start at the repository.
        full = root.join(inside);
    }
    let mut simple = PathBuf::new();
    for part in full.components() {
        match part {
            Component::ParentDir => {
                simple.pop();
            }
            Component::CurDir => {}
            part => simple.push(part),
        }
    }
    Some(simple)
}

/// Turns `%20` and the like into what they stand for.
fn decode(url: &str) -> String {
    let mut bytes = Vec::with_capacity(url.len());
    let mut rest = url.as_bytes();
    while let Some((&first, after)) = rest.split_first() {
        let digits = after.get(..2).filter(|_| first == b'%');
        let digits = digits.and_then(|digits| std::str::from_utf8(digits).ok());
        match digits.and_then(|digits| u8::from_str_radix(digits, 16).ok()) {
            Some(byte) => {
                bytes.push(byte);
                rest = &after[2..];
            }
            None => {
                bytes.push(first);
                rest = after;
            }
        }
    }
    String::from_utf8(bytes).unwrap_or_else(|_| url.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::tests::{open, settle};
    use crate::command::Command;
    use gpui::{TestAppContext, VisualTestContext};
    use verso_core::RepoPath;

    #[test]
    fn links_to_files_are_told_from_others() {
        let root = Path::new("/no/repo");
        let folder = root.join("docs");
        let find = |url| local_file(url, root, &folder);
        for (url, path) in [
            ("a.md", "docs/a.md"),
            ("./a%20b.md#part", "docs/a b.md"),
            ("../src/main.rs:42", "src/main.rs"),
            ("/src/main.rs", "src/main.rs"),
            ("100%.md", "docs/100%.md"),
        ] {
            assert_eq!(find(url), Some(root.join(path)), "{url}");
        }
        for url in [
            "https://a.org/b.md",
            "mailto:a@b.c",
            "#part",
            "//a.org",
            "data:image/png;base64,x",
        ] {
            assert_eq!(find(url), None, "{url}");
        }
    }

    #[test]
    fn headings_are_found_by_name() {
        let text = "# One `two`: x_y\n```\n# code\n```\n## Three\n#hash\n";
        let found: Vec<_> = markdown::headings(text)
            .map(|(at, title)| (at, slug(title)))
            .collect();
        assert_eq!(
            found,
            [(2, "one-two-x_y".to_owned()), (35, "three".to_owned())]
        );
    }

    #[gpui::test]
    fn markdown_is_rendered_until_its_text_is_needed(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        for name in ["a.md", "b.md"] {
            std::fs::write(directory.path().join(name), "# Title\n\n$x$ and word\n").unwrap();
        }
        let (view, cx) = open(directory.path(), ["old\n", "new\n"], cx);
        let show = |path: &str, cx: &mut VisualTestContext| {
            view.update(cx, |view, cx| {
                view.go_to_file(RepoPath::new(path), false, cx)
            });
            settle(cx);
        };
        let rendered =
            |cx: &mut VisualTestContext| view.read_with(cx, |v, _| v.code().is_rendered());

        // A text file has only text.
        show("a.txt", cx);
        assert!(!rendered(cx));
        view.read_with(cx, |view, cx| {
            assert!(!view.can_run(Command::ToggleRendered, cx))
        });

        show("a.md", cx);
        assert!(rendered(cx));
        // Typing must not change what the caret of the hidden text is at.
        cx.simulate_keystrokes("x backspace enter ctrl-x");
        view.read_with(cx, |view, cx| {
            assert!(!view.code().is_unsaved());
            assert!(!view.can_run(Command::Paste, cx) && !view.can_run(Command::MarkReviewed, cx));
        });
        cx.simulate_keystrokes("alt-m");
        settle(cx);
        assert!(!rendered(cx));
        cx.simulate_keystrokes("x");
        settle(cx);
        view.read_with(cx, |view, _| assert!(view.code().is_unsaved()));
        cx.simulate_keystrokes("ctrl-z alt-m");
        settle(cx);
        assert!(rendered(cx));

        // Going back returns to the page.
        show("b.md", cx);
        cx.simulate_keystrokes("ctrl-alt-left");
        settle(cx);
        assert!(rendered(cx));
        view.read_with(cx, |view, _| {
            assert_eq!(view.file().unwrap().path, RepoPath::new("a.md"))
        });

        // Finding something shows the text.
        cx.simulate_keystrokes("ctrl-f");
        settle(cx);
        assert!(!rendered(cx));
    }

    #[gpui::test]
    fn changed_markdown_opens_as_text(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("a.md");
        std::fs::write(&path, "one\n").unwrap();
        let (view, cx) = open(directory.path(), ["old\n", "new\n"], cx);
        std::fs::write(&path, "two\n").unwrap();
        cx.executor().advance_clock(crate::window::REFRESH);
        settle(cx);
        view.update(cx, |view, cx| view.open_path(&RepoPath::new("a.md"), cx));
        settle(cx);
        view.read_with(cx, |view, _| {
            assert!(view.code().has_changes() && !view.code().is_rendered());
        });
        // A change that is asked for is shown as text too.
        cx.simulate_keystrokes("alt-m");
        view.read_with(cx, |view, _| assert!(view.code().is_rendered()));
        view.update(cx, |view, cx| view.move_change(true, cx));
        view.read_with(cx, |view, _| assert!(!view.code().is_rendered()));
    }

    #[gpui::test]
    fn html_is_shown_as_a_page(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let html = "<body style='margin:0'><a style='display:block;height:40px' href='b.md'>\
                    b</a><p>words to select</p><div style='height:9000px'></div>";
        for (name, text) in [("a.html", html), ("b.md", "# B\n")] {
            std::fs::write(directory.path().join(name), text).unwrap();
        }
        let (view, cx) = open(directory.path(), ["old\n", "new\n"], cx);
        view.update(cx, |view, cx| {
            view.go_to_file(RepoPath::new("a.html"), false, cx)
        });
        settle(cx);
        settle(cx);
        let page = view.read_with(cx, |view, _| {
            assert!(view.code().is_rendered());
            view.code().page.html.get().unwrap().clone()
        });
        let scrolled = |cx: &mut VisualTestContext| {
            page.read_with(cx, |page, _| {
                assert!(page.shown().1.is_some());
                page.shown().0.scrolled
            })
        };
        assert_eq!(scrolled(cx), 0.);
        view.read_with(cx, |view, cx| {
            assert!(view.can_run(Command::OpenInBrowser, cx));
            assert!(!view.can_run(Command::Copy, cx) && !view.can_run(Command::Paste, cx));
        });
        cx.simulate_keystrokes("end");
        settle(cx);
        assert!(scrolled(cx) > 5000.);
        cx.simulate_keystrokes("home");
        settle(cx);
        assert_eq!(scrolled(cx), 0.);

        // The same command shows the text and the page again.
        cx.simulate_keystrokes("alt-m");
        settle(cx);
        view.read_with(cx, |view, _| assert!(!view.code().is_rendered()));
        cx.simulate_keystrokes("alt-m");
        settle(cx);

        // A link opens the file beside it.
        let origin = page.read_with(cx, |page, _| page.origin());
        cx.simulate_click(
            origin + gpui::point(px(5.), px(10.)),
            gpui::Modifiers::default(),
        );
        settle(cx);
        view.read_with(cx, |view, _| {
            assert_eq!(view.file().unwrap().path, RepoPath::new("b.md"))
        });
    }
}
