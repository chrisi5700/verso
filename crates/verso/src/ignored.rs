//! Files that Git ignores, which the reader can have shown among all files.
//!
//! Folders that are ignored as a whole hold build output more often than not,
//! so each is only read once the reader opens it.

use crate::project::ChangedFile;
use crate::tree::Folder;
use crate::window::VersoWindow;
use gpui::{Context, SharedString};
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use verso_core::RepoPath;
use verso_git::Repository;

/// All files and the ignored ones.
pub(crate) struct Ignored {
    /// The tree without them. Only while that is shown do the places in the
    /// list of changes match.
    without: Arc<Folder>,
    /// What Git reports. Folders end in a slash.
    reported: Arc<HashSet<String>>,
    /// The ignored folders that were read.
    read: HashSet<SharedString>,
    tree: Arc<Folder>,
}

impl Ignored {
    pub fn read(
        repository: &Repository,
        without: Arc<Folder>,
        opened: &HashSet<SharedString>,
    ) -> Self {
        // The other files are still of use if this fails.
        let reported = repository.ignored_files().unwrap_or_default();
        let reported = reported.iter().map(RepoPath::to_string).collect();
        Self::arrange(repository.root(), without, Arc::new(reported), opened)
    }

    fn arrange(
        root: &Path,
        without: Arc<Folder>,
        reported: Arc<HashSet<String>>,
        opened: &HashSet<SharedString>,
    ) -> Self {
        let mut found: Vec<String> = reported.iter().cloned().collect();
        let opened = opened.iter().filter(|folder| holds(&reported, folder));
        let read: HashSet<_> = opened.cloned().collect();
        for folder in &read {
            add_entries(root, folder, &mut found);
        }
        let (folders, files): (Vec<_>, Vec<_>) =
            found.into_iter().partition(|path| path.ends_with('/'));
        let files = files.into_iter().map(|path| RepoPath::new(path.as_str()));
        let tree = Arc::new(without.with_more(files, folders));
        Self {
            without,
            reported,
            read,
            tree,
        }
    }

    /// Whether a file is ignored, or a folder that ends in a slash.
    pub fn contains(&self, path: &str) -> bool {
        holds(&self.reported, path)
    }

    /// Whether the reader opened a folder that has not been read.
    fn lacks(&self, opened: &HashSet<SharedString>) -> bool {
        let mut opened = opened.iter();
        opened.any(|folder| !self.read.contains(folder) && self.contains(folder))
    }
}

/// Whether a path or a folder around it is among those reported.
fn holds(reported: &HashSet<String>, path: &str) -> bool {
    let mut folders = path.match_indices('/').map(|(at, _)| &path[..=at]);
    reported.contains(path) || folders.any(|folder| reported.contains(folder))
}

fn add_entries(root: &Path, folder: &str, found: &mut Vec<String>) {
    let path = RepoPath::new(folder).to_path();
    let entries = path.and_then(|path| std::fs::read_dir(root.join(path)).ok());
    for entry in entries.into_iter().flatten().flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name != ".git" {
            let is_folder = entry.file_type().is_ok_and(|kind| kind.is_dir());
            let end = if is_folder { "/" } else { "" };
            found.push(format!("{folder}{name}{end}"));
        }
    }
}

impl VersoWindow {
    /// All files as the reader wants to see them.
    pub(crate) fn shown_tree(&self) -> Option<&Arc<Folder>> {
        let full = &self.snapshot.as_ref()?.full_tree;
        let ignored = self.ignored.as_ref();
        let ignored = ignored.filter(|ignored| Arc::ptr_eq(&ignored.without, full));
        Some(ignored.map_or(full, |ignored| &ignored.tree))
    }

    pub(crate) fn is_ignored(&self, path: &str) -> bool {
        self.ignored.as_ref().is_some_and(|i| i.contains(path))
    }

    /// The current state of a file of the project, also of one that Git
    /// ignores.
    pub(crate) fn project_file(&self, path: &RepoPath) -> Option<ChangedFile> {
        let file = self.snapshot.as_ref()?.file(path);
        file.or_else(|| ChangedFile::ignored(self.repository.root(), path))
    }

    pub(crate) fn show_ignored(&mut self, show: bool, cx: &mut Context<Self>) {
        if self.shows_ignored == show {
            return;
        }
        self.shows_ignored = show;
        if show {
            self.read_ignored(cx);
        } else {
            self.ignored = None;
            self.arrange();
        }
        cx.notify();
    }

    /// Reads the ignored files unless what is known is still right.
    pub(crate) fn read_ignored(&mut self, cx: &mut Context<Self>) {
        let Some(snapshot) = self.snapshot.as_ref().filter(|_| self.shows_ignored) else {
            return;
        };
        if snapshot.no_git.is_some() {
            return;
        }
        let without = snapshot.full_tree.clone();
        let known = self.ignored.as_ref();
        let known = known.filter(|known| Arc::ptr_eq(&known.without, &without));
        if known.is_some_and(|known| !known.lacks(&self.opened)) {
            return;
        }
        let reported = known.map(|known| known.reported.clone());
        let opened = self.opened.clone();
        let repository = self.repository.clone();
        let read = cx.background_executor().spawn(async move {
            match reported {
                Some(reported) => Ignored::arrange(repository.root(), without, reported, &opened),
                None => Ignored::read(&repository, without, &opened),
            }
        });
        self.reading_ignored = cx.spawn(async move |this, cx| {
            let ignored = read.await;
            // Fails only if the window has closed.
            let _ = this.update(cx, |this, cx| {
                if this.shows_ignored {
                    this.ignored = Some(ignored);
                    this.arrange();
                    cx.notify();
                    // The files may have changed since, or a folder was opened.
                    this.read_ignored(cx);
                }
            });
        });
    }

    /// The open files that Git ignores, which it says nothing about.
    pub(crate) fn ignored_tabs(&self) -> Vec<RepoPath> {
        let files = self.tabs.iter().map(|tab| &tab.file);
        let files = files.filter(|file| file.ignored);
        files.map(|file| file.path.clone()).collect()
    }

    /// Follows edits to them made elsewhere, given how they are now.
    pub(crate) fn update_ignored_tabs(
        &mut self,
        now: Vec<(RepoPath, Option<ChangedFile>)>,
        cx: &mut Context<Self>,
    ) {
        for (path, file) in now {
            let same = |file: &ChangedFile| file.ignored && file.path == path;
            let Some(index) = self.tabs.iter().position(|tab| same(&tab.file)) else {
                continue;
            };
            let tab = &mut self.tabs[index];
            match file {
                Some(file) if file != tab.file => {
                    tab.file = file;
                    self.load(index, cx);
                    cx.notify();
                }
                Some(_) => {}
                None if tab.code.is_unsaved() => {
                    // The edits are all that is left of this file.
                    tab.code.load(Err(String::new()));
                }
                None => {
                    let id = tab.id;
                    self.remove_tab(id);
                    cx.notify();
                }
            }
        }
    }
}
