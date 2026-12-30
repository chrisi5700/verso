//! The open files: opening, saving and closing them.

use crate::code::CodePane;
use crate::document::{BINARY, Document};
use crate::media::{Media, MediaView, is_media};
use crate::project::ChangedFile;
use crate::settings;
use crate::window::{Tab, VersoWindow, warn};
use gpui::{App, AppContext, Context, FocusHandle, PromptLevel, Task, Window};
use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;
use verso_core::RepoPath;
use verso_git::Repository;

/// How long opening a file may take before the reader is told.
const PATIENCE: Duration = Duration::from_millis(200);

/// The least time between preparing the text while it is being edited.
const PAUSE: Duration = Duration::from_millis(30);

pub(crate) struct FileTab {
    pub(crate) id: usize,
    pub file: ChangedFile,
    pub code: CodePane,
    opening: [Task<()>; 2],
    /// Set while the text is being prepared after an edit.
    refreshing: Option<Task<()>>,
    /// Where to go once the file has been read.
    destination: Option<Range<usize>>,
}

enum Loaded {
    Text(Box<Document>),
    Media(Media),
}

impl Loaded {
    /// Fails with a message for the reader.
    fn read(repository: &Repository, file: &ChangedFile) -> Result<Self, String> {
        let media = || Media::load(repository, file).map(Self::Media);
        if file.binary || is_media(&file.path.to_string()) {
            return media();
        }
        match Document::load(repository, file) {
            Err(problem) if problem == BINARY => media(),
            loaded => loaded.map(|document| Self::Text(document.into())),
        }
    }
}

impl FileTab {
    /// Returns whether the lines have to be prepared again.
    fn show(
        &mut self,
        loaded: Result<Loaded, String>,
        focus: &FocusHandle,
        cx: &mut Context<VersoWindow>,
    ) -> bool {
        match loaded {
            Ok(Loaded::Text(document)) => self.code.load(Ok(*document)),
            Err(problem) => self.code.load(Err(problem)),
            // Never at the cost of what the reader wrote.
            Ok(Loaded::Media(_)) if self.code.is_unsaved() => self.code.load(Err(BINARY.into())),
            Ok(Loaded::Media(media)) => {
                if let Some(view) = self.code.media() {
                    view.update(cx, |view, cx| view.set(media, cx));
                } else {
                    let view = MediaView::new(Some(media), focus.clone());
                    self.code.show_media(cx.new(|_| view));
                }
                false
            }
        }
    }

    pub fn go_to(&mut self, bytes: Range<usize>) {
        if self.code.document().is_some() {
            self.code.go_to(bytes);
        } else {
            self.destination = Some(bytes);
        }
    }
}

impl VersoWindow {
    pub(crate) fn file(&self) -> Option<&ChangedFile> {
        self.tabs.get(self.current).map(|tab| &tab.file)
    }

    pub(crate) fn code(&self) -> &CodePane {
        self.tabs
            .get(self.current)
            .map_or(&self.no_code, |tab| &tab.code)
    }

    pub(crate) fn code_mut(&mut self) -> &mut CodePane {
        self.tabs
            .get_mut(self.current)
            .map_or(&mut self.no_code, |tab| &mut tab.code)
    }

    pub(crate) fn focus_code(&mut self) {
        self.wants_focus = true;
    }

    /// Shows a file in a tab.
    pub(crate) fn open(&mut self, file: ChangedFile, cx: &mut Context<Self>) {
        self.tab = Tab::Code;
        self.show_code();
        self.focus_code();
        cx.notify();
        self.prepare_language(&file);
        let open = |tab: &FileTab| tab.file.is_same(&file);
        if let Some(index) = self.tabs.iter().position(open) {
            self.current = index;
            return;
        }
        self.last_id += 1;
        let hidden = self.code().hides_old_code();
        let tab = FileTab {
            id: self.last_id,
            file,
            code: CodePane::new(settings::get(cx).old_code, hidden),
            opening: [Task::ready(()), Task::ready(())],
            refreshing: None,
            destination: None,
        };
        self.current = (self.current + 1).min(self.tabs.len());
        self.tabs.insert(self.current, tab);
        self.load(self.current, cx);
    }

    /// Reads a file, for the first time or because it changed.
    pub(crate) fn load(&mut self, index: usize, cx: &mut Context<Self>) {
        let tab = &mut self.tabs[index];
        let (id, file) = (tab.id, tab.file.clone());
        let repository = self.repository.clone();
        let load = cx.spawn(async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move { Loaded::read(&repository, &file) })
                .await;
            // Fails only if the window has closed.
            let _ = this.update(cx, |this, cx| {
                if let Some(tab) = this.tabs.iter_mut().find(|tab| tab.id == id) {
                    let stale = tab.show(loaded, &this.code_focus, cx);
                    if let Some(bytes) = tab.destination.take() {
                        tab.code.go_to(bytes);
                    }
                    if stale {
                        this.refresh(id, cx);
                    }
                    this.search_again(cx);
                    cx.notify();
                }
            });
        });
        let patience = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PATIENCE).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(tab) = this.tabs.iter_mut().find(|tab| tab.id == id) {
                    tab.code.loading_is_slow();
                    cx.notify();
                }
            });
        });
        tab.opening = [load, patience];
    }

    /// Reads the open files again that changed since `self.snapshot` was
    /// replaced. `moved` means that another commit is checked out.
    pub(crate) fn update_tabs(&mut self, moved: bool, cx: &mut Context<Self>) {
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        let mut changed = Vec::new();
        let mut gone = Vec::new();
        for (index, tab) in self.tabs.iter_mut().enumerate() {
            if tab.file.outside || tab.file.commit.is_some() {
                continue;
            }
            match snapshot.file(&tab.file.path) {
                None if tab.file.ignored => {}
                Some(file) if file != tab.file || moved => {
                    tab.file = file;
                    changed.push(index);
                }
                Some(_) => {}
                None if tab.code.is_unsaved() => {
                    // The edits are all that is left of this file.
                    tab.code.load(Err(String::new()));
                }
                None => gone.push(tab.id),
            }
        }
        for index in changed {
            self.load(index, cx);
        }
        for id in gone {
            self.remove_tab(id);
        }
    }

    /// Has the edited text of the current file prepared again.
    pub(crate) fn refresh_code(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get(self.current) {
            self.refresh(tab.id, cx);
        }
        self.search_again(cx);
        cx.notify();
    }

    /// Prepares every open file again, for example in new colours.
    pub(crate) fn refresh_all(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<_> = self.tabs.iter().map(|tab| tab.id).collect();
        for id in ids {
            self.refresh(id, cx);
        }
    }

    fn refresh(&mut self, id: usize, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id) else {
            return;
        };
        if tab.refreshing.is_some() {
            // It will notice that the text is newer than what it prepared.
            return;
        }
        tab.refreshing = Some(cx.spawn(async move |this, cx| {
            loop {
                let input = this.update(cx, |this, _| {
                    let tab = this.tabs.iter().find(|tab| tab.id == id)?;
                    Some(tab.code.document()?.input())
                });
                let Ok(Some(input)) = input else {
                    break;
                };
                let derived = cx
                    .background_executor()
                    .spawn(async move { input.derive() });
                let derived = derived.await;
                let done = this.update(cx, |this, cx| {
                    let Some(tab) = this.tabs.iter_mut().find(|tab| tab.id == id) else {
                        return true;
                    };
                    cx.notify();
                    tab.code.accept(derived)
                });
                if done.unwrap_or(true) {
                    break;
                }
                cx.background_executor().timer(PAUSE).await;
            }
            let _ = this.update(cx, |this, _| {
                if let Some(tab) = this.tabs.iter_mut().find(|tab| tab.id == id) {
                    tab.refreshing = None;
                }
            });
        }));
    }

    pub(crate) fn unsaved(&self) -> Vec<usize> {
        let unsaved = self.tabs.iter().filter(|tab| tab.code.is_unsaved());
        unsaved.map(|tab| tab.id).collect()
    }

    pub(crate) fn save_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get(self.current) {
            self.save(&[tab.id], window, cx);
        }
    }

    /// Writes files. Returns whether all of them could be saved.
    pub(crate) fn save(
        &mut self,
        ids: &[usize],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut all = true;
        for &id in ids {
            let Some(index) = self.tabs.iter().position(|tab| tab.id == id) else {
                continue;
            };
            if let Err(problem) = self.save_tab(index) {
                all = false;
                self.current = index;
                self.tab = Tab::Code;
                if let Some(problem) = problem {
                    warn("The file could not be saved", &problem, window, cx);
                }
            }
        }
        // Git's view of the files is out of date now.
        self.watch(cx);
        cx.notify();
        all
    }

    /// Fails without a message if the pane itself says what is wrong.
    fn save_tab(&mut self, index: usize) -> Result<(), Option<String>> {
        let tab = &mut self.tabs[index];
        if tab.code.conflict.is_some() {
            return Err(None);
        }
        let expected = tab.code.disk.clone();
        let Some(document) = tab.code.document_mut().filter(|d| d.editable) else {
            return Ok(());
        };
        if document.after.buffer.is_saved() {
            return Ok(());
        }
        let path = full_path(self.repository.root(), &tab.file.path)
            .ok_or_else(|| Some("Its name is not valid on this system.".to_owned()))?;
        // Something else may have written the file since it was last read.
        let disk = match std::fs::read(&path) {
            Ok(bytes) => Some(Arc::new(String::from_utf8_lossy(&bytes).into_owned())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(Some(error.to_string())),
        };
        if disk != expected {
            tab.code.disk = disk;
            tab.code.note_conflict(None);
            return Err(None);
        }
        let text = document.after.buffer.text().clone();
        if disk.is_none()
            && let Some(directory) = path.parent()
        {
            std::fs::create_dir_all(directory).map_err(|error| Some(error.to_string()))?;
        }
        // Writing in place keeps permissions and links as they are.
        std::fs::write(&path, text.as_bytes()).map_err(|error| Some(error.to_string()))?;
        document.after.buffer.mark_saved();
        tab.code.disk = Some(text);
        Ok(())
    }

    pub(crate) fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(closed) = self.tabs.get(index).map(|tab| tab.file.clone()) {
            self.close_tabs(|file| file.is_same(&closed), window, cx);
        }
    }

    pub(crate) fn close_tabs(
        &mut self,
        which: impl Fn(&ChangedFile) -> bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (mut ids, mut unsaved) = (Vec::new(), Vec::new());
        for tab in self.tabs.iter().filter(|tab| which(&tab.file)) {
            ids.push(tab.id);
            if tab.code.is_unsaved() {
                unsaved.push(tab.id);
            }
        }
        self.after_saving(unsaved, window, cx, move |this, _, cx| {
            for id in ids {
                this.remove_tab(id);
            }
            this.search_again(cx);
            cx.notify();
        });
    }

    /// Closes files without asking about edits.
    pub(crate) fn drop_tabs(&mut self, which: impl Fn(&ChangedFile) -> bool) {
        let dropped = self.tabs.iter().filter(|tab| which(&tab.file));
        let dropped: Vec<_> = dropped.map(|tab| tab.id).collect();
        for id in dropped {
            self.remove_tab(id);
        }
    }

    /// Closes what belongs to a commit. None of it can have edits.
    pub(crate) fn close_commit_tabs(&mut self) {
        self.drop_tabs(|file| file.commit.is_some());
    }

    pub(crate) fn current_id(&self) -> Option<usize> {
        self.tabs.get(self.current).map(|tab| tab.id)
    }

    pub(crate) fn go_to_tab(&mut self, id: usize) {
        if let Some(index) = self.tabs.iter().position(|tab| tab.id == id) {
            self.current = index;
        }
    }

    pub(crate) fn remove_tab(&mut self, id: usize) {
        let Some(index) = self.tabs.iter().position(|tab| tab.id == id) else {
            return;
        };
        self.tabs.remove(index);
        if index < self.current || self.current == self.tabs.len() {
            self.current = self.current.saturating_sub(1);
        }
        self.focus_code();
    }

    /// Asks what to do with unsaved edits, and goes on unless the reader wants
    /// to stay or saving fails.
    pub(crate) fn after_saving(
        &mut self,
        unsaved: Vec<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if unsaved.is_empty() {
            then(self, window, cx);
            return;
        }
        let names = self.tabs.iter().filter(|tab| unsaved.contains(&tab.id));
        let names: Vec<_> = names.map(|tab| tab.file.path.to_string()).collect();
        let answer = window.prompt(
            PromptLevel::Warning,
            "Save your edits first?",
            Some(&names.join("\n")),
            &["Save", "Don't save", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            // Fails only if the window has closed.
            let _ = this.update_in(cx, |this, window, cx| {
                let go_on = match answer {
                    Ok(0) => this.save(&unsaved, window, cx),
                    Ok(1) => true,
                    _ => false,
                };
                if go_on {
                    then(this, window, cx);
                }
            });
        })
        .detach();
    }

    /// Whether leaving would lose edits or stop an agent.
    pub(crate) fn is_occupied(&self, cx: &App) -> Option<&'static str> {
        match self.chats.are_working(cx) {
            true => Some(crate::map::AGENT_WORKING),
            false => (!self.unsaved().is_empty()).then_some("Unsaved edits"),
        }
    }

    /// Whether nothing at all would be lost by leaving.
    pub(crate) fn can_leave(&self, cx: &App) -> bool {
        self.is_occupied(cx).is_none() && self.running().is_empty()
    }

    /// Deals with unsaved edits, a working agent and programs that run, and
    /// then goes on unless the reader wants to stay.
    pub(crate) fn before_leaving(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let unsaved = self.unsaved();
        self.after_saving(unsaved, window, cx, |this, window, cx| {
            let running = this.running();
            let (title, detail) = match (this.chats.are_working(cx), &running[..]) {
                (false, []) => {
                    then(this, window, cx);
                    return;
                }
                (true, []) => (
                    "Stop the agent?",
                    "It is still working. You can go on with the conversation later.".to_owned(),
                ),
                (false, names) => (
                    "Stop what runs in the terminal?",
                    format!("Still running: {}.", names.join(", ")),
                ),
                (true, names) => (
                    "Stop the agent and the terminal?",
                    format!(
                        "The agent is still working. You can go on with the conversation later. \
                         Also running: {}.",
                        names.join(", ")
                    ),
                ),
            };
            let answers = ["Stop", "Cancel"];
            let answer = window.prompt(PromptLevel::Warning, title, Some(&detail), &answers, cx);
            cx.spawn_in(window, async move |this, cx| {
                if answer.await == Ok(0) {
                    // Fails only if the window has closed.
                    let _ = this.update_in(cx, then);
                }
            })
            .detach();
        });
    }
}

pub(crate) fn full_path(root: &std::path::Path, path: &RepoPath) -> Option<std::path::PathBuf> {
    Some(root.join(path.to_path()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::tests::{git, open, settle};
    use gpui::{TestAppContext, VisualTestContext};

    fn text(view: &VersoWindow) -> String {
        let document = view.code().document().unwrap();
        document.after.buffer.text().to_string()
    }

    fn refresh(cx: &mut VisualTestContext) {
        cx.executor().advance_clock(Duration::from_secs(3));
        settle(cx);
    }

    fn paths(view: &VersoWindow) -> Vec<String> {
        view.tabs
            .iter()
            .map(|tab| tab.file.path.to_string())
            .collect()
    }

    #[gpui::test]
    fn saving_keeps_undo_and_updates_git(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("a.txt");
        let (view, cx) = open(directory.path(), ["old\n", "old\n"], cx);
        view.update(cx, |view, cx| view.open_path(&RepoPath::new("a.txt"), cx));
        settle(cx);
        cx.simulate_input("x");
        cx.simulate_keystrokes("ctrl-s");
        refresh(cx);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "xold\n");
        view.read_with(cx, |view, _| {
            assert!(!view.code().is_unsaved());
            assert!(view.code().has_changes());
            assert_eq!(view.files().len(), 1);
        });
        cx.simulate_keystrokes("ctrl-z");
        view.read_with(cx, |view, _| {
            assert_eq!(text(view), "old\n");
            assert!(view.code().is_unsaved());
        });
        // A commit elsewhere changes what the edits are compared with.
        git(directory.path(), &["commit", "-qam", "x"]);
        refresh(cx);
        view.read_with(cx, |view, _| {
            assert_eq!(text(view), "old\n");
            assert!(view.code().conflict.is_none());
            assert!(view.code().has_changes());
        });
    }

    #[gpui::test]
    fn neither_version_is_lost_when_the_file_changes_elsewhere(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("a.txt");
        let read = || std::fs::read_to_string(&path).unwrap();
        let (view, cx) = open(directory.path(), ["old\n", "new\n"], cx);
        // Without edits the newer text is simply shown.
        std::fs::write(&path, "newer\n").unwrap();
        refresh(cx);
        view.read_with(cx, |view, _| assert_eq!(text(view), "newer\n"));

        // Saving notices even before the next look at the repository.
        cx.simulate_input("mine ");
        std::fs::write(&path, "theirs\n").unwrap();
        cx.simulate_keystrokes("ctrl-s");
        settle(cx);
        assert_eq!(read(), "theirs\n");
        view.update(cx, |view, cx| {
            assert_eq!(text(view), "mine newer\n");
            assert!(view.code().conflict.is_some());
            view.code_mut().compare_with_disk(true);
            view.refresh_code(cx);
        });
        refresh(cx);
        view.update(cx, |view, cx| {
            let document = view.code().document().unwrap();
            assert_eq!(document.before.buffer.text().as_str(), "theirs\n");
            view.code_mut().take_disk();
            view.refresh_code(cx);
            assert_eq!(text(view), "theirs\n");
            assert!(!view.code().is_unsaved());
        });
        refresh(cx);
        cx.simulate_keystrokes("ctrl-z");
        view.read_with(cx, |view, _| {
            assert_eq!(text(view), "mine newer\n");
            assert!(view.code().conflict.is_none());
            let document = view.code().document().unwrap();
            assert_eq!(document.before.buffer.text().as_str(), "old\n");
        });

        // A deleted file comes back when its edits are kept and saved.
        std::fs::remove_file(&path).unwrap();
        refresh(cx);
        view.update(cx, |view, _| {
            assert_eq!(text(view), "mine newer\n");
            assert!(view.code().conflict.is_some());
            view.code_mut().keep_edits();
        });
        cx.simulate_keystrokes("ctrl-s");
        assert_eq!(read(), "mine newer\n");
    }

    #[gpui::test]
    fn tabs_stay_and_ask_before_losing_edits(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        for name in ["b", "c"] {
            std::fs::write(directory.path().join(name), name).unwrap();
        }
        let (view, cx) = open(directory.path(), ["old\n", "new\n"], cx);
        let show = |name: &str, cx: &mut VisualTestContext| {
            view.update(cx, |view, cx| view.open_path(&RepoPath::new(name), cx));
            settle(cx);
        };
        show("b", cx);
        view.read_with(cx, |view, _| assert_eq!(paths(view), ["a.txt", "b"]));
        cx.simulate_input("x");
        show("c", cx);
        view.read_with(cx, |view, _| assert_eq!(paths(view), ["a.txt", "b", "c"]));
        cx.simulate_keystrokes("ctrl-shift-tab");
        view.read_with(cx, |view, _| assert_eq!(text(view), "xb"));

        cx.simulate_keystrokes("ctrl-w");
        cx.simulate_prompt_answer("Cancel");
        settle(cx);
        view.read_with(cx, |view, _| assert_eq!(paths(view), ["a.txt", "b", "c"]));
        cx.simulate_keystrokes("ctrl-w");
        cx.simulate_prompt_answer("Save");
        settle(cx);
        assert_eq!(
            std::fs::read_to_string(directory.path().join("b")).unwrap(),
            "xb"
        );
        view.read_with(cx, |view, _| assert_eq!(paths(view), ["a.txt", "c"]));
        cx.simulate_keystrokes("ctrl-w ctrl-w");
        settle(cx);
        view.read_with(cx, |view, _| assert!(view.tabs.is_empty()));
    }

    #[gpui::test]
    fn matches_are_found_and_replaced(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (view, cx) = open(directory.path(), ["", "Ab ab\nxab\n"], cx);
        // A selection of several lines is not what to look for.
        cx.simulate_keystrokes("down shift-up ctrl-h");
        settle(cx);
        cx.simulate_keystrokes("ctrl-a");
        cx.simulate_input("ab");
        settle(cx);
        let selected = |view: &VersoWindow| {
            let document = view.code().document().unwrap();
            document.after.buffer.selection().range()
        };
        view.read_with(cx, |view, _| {
            assert_eq!(view.code().matches, [0..2, 3..5, 7..9]);
            assert_eq!(selected(view), 0..2);
        });
        cx.simulate_keystrokes("enter");
        view.read_with(cx, |view, _| assert_eq!(selected(view), 3..5));
        cx.simulate_keystrokes("shift-f3 shift-f3");
        view.read_with(cx, |view, _| assert_eq!(selected(view), 7..9));
        cx.simulate_keystrokes("escape");
        settle(cx);
        cx.simulate_input("!");
        view.read_with(cx, |view, _| {
            assert_eq!(text(view), "Ab ab\nx!\n");
            assert!(view.code().matches.is_empty());
        });
    }
}
