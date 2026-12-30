//! What changed in the repository. Everything here may block on Git, so it
//! runs on background threads.

use crate::disk::empty_folders;
use crate::reviewed::Fingerprint;
use crate::tree::Folder;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::time::SystemTime;
use verso_core::{LineRange, RepoPath};
use verso_git::{
    Body, ChangeKind, Commit, Comparison, Content, Endpoint, FileChange, FileVersion, LineOrigin,
    NoGit, Oid, Repository, Result, Status,
};
use verso_review::Block;

/// Branches that work is usually based on, in order of preference.
pub(crate) const MAIN_BRANCHES: [&str; 4] = ["main", "master", "origin/main", "origin/master"];

/// What the working tree is compared with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Base {
    LastCommit,
    /// The point where the current branch left the main one.
    MainBranch,
    /// The point where `branch` left another one, such as `origin/feat/one`.
    /// This means nothing once something else is checked out.
    Branch {
        branch: String,
        base: String,
    },
    /// The commit up to which the reader had looked at everything when this was
    /// chosen. What is reviewed since stays in view.
    LastLook(Oid),
    /// A commit, whose own changes are included.
    From(Oid),
}

/// The commit up to which everything was looked at, for every branch.
pub type Looked = BTreeMap<String, String>;

/// What one commit changed, or all commits of a branch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitChanges {
    pub commit: Commit,
    /// The rest of its message.
    pub message: String,
    pub files: Vec<ChangedFile>,
    /// The files above, arranged in folders.
    pub tree: Folder,
    pub neighbours: Neighbours,
    /// What it was compared with.
    pub start: Oid,
    /// Set if this is a whole branch, of which `commit` is the last one.
    pub branch: Option<Whole>,
}

/// A branch that need not be checked out.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Whole {
    pub name: String,
    /// Finds it, such as `origin/feat/one`.
    pub revision: String,
    /// What it will go into.
    pub base: String,
}

/// Every file that can be opened, with or without Git.
pub fn all_files(repository: &Repository) -> Result<Vec<RepoPath>> {
    match repository.status_if_any()? {
        Ok(_) => repository.files(),
        Err(_) => Ok(repository.files_on_disk(Snapshot::MOST_FILES).0),
    }
}

/// The commits around one, following the first parent of each.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Neighbours {
    pub earlier: Option<Commit>,
    /// `None` also if what is checked out was not built directly on it.
    pub later: Option<Commit>,
    /// Whether it is the one that is checked out.
    pub last: bool,
}

/// The state of the repository at one moment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub head: Oid,
    pub branch: Option<String>,
    /// The main branch, if there is one to compare with.
    pub main: Option<&'static str>,
    pub base: Base,
    /// The commit that is compared with.
    pub start: Oid,
    /// Where the branch left the main one.
    pub fork: Option<Oid>,
    /// Up to where the reader has looked at everything, if that is known.
    pub looked: Option<Oid>,
    /// How many commits came after that, up to [`Self::MOST_NEW`].
    pub new_commits: usize,
    pub files: Vec<ChangedFile>,
    /// The files above, arranged in folders.
    pub changed_tree: Folder,
    /// Every file in the repository.
    pub full_tree: Arc<Folder>,
    /// Why there is no repository, if so. Everything about commits and changes
    /// is empty then.
    pub no_git: Option<NoGit>,
    /// Whether there were too many files to list.
    pub more_files: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GitState {
    Committed,
    Staged,
    PartlyStaged,
    Unstaged,
    Untracked,
    Conflicted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangedFile {
    pub path: RepoPath,
    pub kind: ChangeKind,
    pub before: Option<FileVersion>,
    pub after: Option<FileVersion>,
    pub binary: bool,
    pub git: GitState,
    /// `None` for untracked files, whose lines have not been read.
    pub lines: Option<LineCount>,
    pub blocks: Vec<Block>,
    /// Whether it is outside the repository. Its path is the full one then.
    pub outside: bool,
    /// The commit whose version this is, instead of the one on disk.
    pub commit: Option<Oid>,
    /// Detects edits to untracked files, for which Git reports no hash.
    modified: Option<(SystemTime, u64)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineCount {
    pub added: usize,
    pub removed: usize,
}

impl Snapshot {
    pub const MOST_NEW: usize = 100;
    /// How many files are listed without Git. Someone may open their home folder.
    pub const MOST_FILES: usize = 100_000;

    /// Reads the repository. Without a preference, compares with the last
    /// commit.
    pub fn read(repository: &Repository, preferred: Option<Base>, looked: &Looked) -> Result<Self> {
        let status = match repository.status_if_any()? {
            Ok(status) => status,
            Err(why) => return Ok(Self::without_git(repository, why)),
        };
        let head = repository.head()?;
        let fork = status.head.as_ref().and_then(|head| {
            MAIN_BRANCHES.into_iter().find_map(|name| {
                let main = repository.resolve(name).ok()?;
                Some((name, repository.merge_base(&main, head).ok()?))
            })
        });
        let looked = looked.get(status.branch.as_deref().unwrap_or_default());
        let looked = looked.and_then(|looked| repository.resolve(looked).ok());
        let new_commits = match &looked {
            Some(looked) if *looked != head => {
                let new = repository.commits(&[&head], &[looked], Self::MOST_NEW);
                new.map_or(0, |new| new.len())
            }
            _ => 0,
        };
        let other = match (&preferred, &status.branch, &status.head) {
            (Some(Base::Branch { branch, base }), Some(on), Some(head)) if branch == on => {
                let base = repository.resolve(base).ok();
                base.and_then(|base| repository.merge_base(&base, head).ok())
            }
            // Its commits may have been replaced since.
            (Some(Base::LastLook(looked)), _, Some(head)) => {
                repository.merge_base(looked, head).ok()
            }
            (Some(Base::From(commit)), _, Some(head)) => {
                let on_it = repository.merge_base(commit, head).ok().as_ref() == Some(commit);
                let commit = on_it.then(|| repository.commits(&[commit], &[], 1).ok());
                let commit = commit.flatten().and_then(|mut commits| commits.pop());
                commit.and_then(|commit| parent(repository, &commit).ok())
            }
            _ => None,
        };
        let fork_at = fork.as_ref().map(|(_, oid)| oid);
        let (base, start) = match (preferred, other) {
            (Some(preferred), Some(start)) => (preferred, start),
            (preferred, _) => choose_base(preferred.as_ref(), head.clone(), fork_at),
        };
        let before = Endpoint::Revision(start.clone());
        let comparison = Comparison::new(before, Endpoint::WorkTree)?;
        let changes = repository.diff(&comparison)?;

        let mut files: Vec<_> = changes
            .files
            .into_iter()
            .filter_map(|change| ChangedFile::tracked(change, &status))
            .collect();
        files.extend(
            status
                .untracked
                .iter()
                .map(|path| ChangedFile::untracked(repository, path)),
        );
        let (changed_tree, full_tree) = trees(repository.root(), &files, repository.files()?);
        Ok(Self {
            head,
            branch: status.branch,
            main: fork.as_ref().map(|(name, _)| *name),
            base,
            start,
            fork: fork.map(|(_, oid)| oid),
            looked,
            new_commits,
            files,
            changed_tree,
            full_tree: Arc::new(full_tree),
            no_git: None,
            more_files: false,
        })
    }

    fn without_git(folder: &Repository, why: NoGit) -> Self {
        let (all, more_files) = folder.files_on_disk(Self::MOST_FILES);
        let (changed_tree, full_tree) = trees(folder.root(), &[], all);
        Self {
            head: Oid::empty_tree(),
            branch: None,
            main: None,
            base: Base::LastCommit,
            start: Oid::empty_tree(),
            fork: None,
            looked: None,
            new_commits: 0,
            files: Vec::new(),
            changed_tree,
            full_tree: Arc::new(full_tree),
            no_git: Some(why),
            more_files,
        }
    }

    /// The current state of a file, whether or not it has changed.
    pub fn file(&self, path: &RepoPath) -> Option<ChangedFile> {
        let changed = self.files.iter().find(|file| file.path == *path);
        changed.cloned().or_else(|| {
            let exists = self.full_tree.contains(path);
            exists.then(|| ChangedFile::unchanged(path.clone()))
        })
    }
}

impl CommitChanges {
    pub fn read(repository: &Repository, commit: Commit) -> Result<Self> {
        let start = parent(repository, &commit)?;
        let files = Self::files(repository, &start, &commit.oid)?;
        Ok(Self {
            message: repository.message(&commit.oid)?,
            tree: changed_tree(&files),
            neighbours: Neighbours::read(repository, &commit)?,
            files,
            start,
            commit,
            branch: None,
        })
    }

    /// Everything a branch would bring into its base.
    pub fn read_branch(repository: &Repository, branch: Whole) -> Result<Self> {
        const MOST_TITLES: usize = 100;
        let tip = repository.resolve(&branch.revision)?;
        let base = repository.resolve(&branch.base)?;
        let start = repository.merge_base(&base, &tip)?;
        let files = Self::files(repository, &start, &tip)?;
        let commits = repository.commits(&[&tip], &[&base], MOST_TITLES)?;
        let titles = commits.iter().map(|commit| format!("- {}", commit.title));
        let titles: Vec<_> = titles.collect();
        let last = repository.commits(&[&tip], &[], 1)?.pop();
        Ok(Self {
            commit: last.ok_or_else(|| verso_git::Error::NoCommit(branch.revision.clone()))?,
            message: titles.join("\n"),
            tree: changed_tree(&files),
            neighbours: Neighbours::default(),
            files,
            start,
            branch: Some(branch),
        })
    }

    pub fn files(repository: &Repository, start: &Oid, end: &Oid) -> Result<Vec<ChangedFile>> {
        let [before, after] = [start, end].map(|oid| Endpoint::Revision(oid.clone()));
        let changes = repository.diff(&Comparison::new(before, after)?)?;
        let files = changes.files.into_iter().filter_map(|change| {
            let mut file = ChangedFile::compared(change)?;
            file.commit = Some(end.clone());
            Some(file)
        });
        Ok(files.collect())
    }

    pub fn name(&self) -> String {
        match &self.branch {
            Some(branch) => branch.name.clone(),
            None => format!("Commit {}", short(&self.commit.oid)),
        }
    }
}

impl Neighbours {
    /// How many commits back from what is checked out are looked at.
    const MOST: usize = 5000;

    pub fn read(repository: &Repository, commit: &Commit) -> Result<Self> {
        let earlier = match commit.parents.first() {
            Some(parent) => repository.commits(&[parent], &[], 1)?.pop(),
            None => None,
        };
        let head = repository.head()?;
        let after = repository.commits(&[&head], &[&commit.oid], Self::MOST)?;
        let on_it = |after: &Commit| after.parents.first() == Some(&commit.oid);
        Ok(Self {
            earlier,
            later: after.into_iter().find(on_it),
            last: head == commit.oid,
        })
    }
}

/// Enough of a commit's name to recognise it.
pub fn short(commit: &Oid) -> &str {
    &commit.as_str()[..8]
}

/// The commit before one, or nothing at all before the first.
fn parent(repository: &Repository, commit: &Commit) -> Result<Oid> {
    match commit.parents.first() {
        Some(parent) => Ok(parent.clone()),
        None => repository.empty_tree(),
    }
}

fn changed_tree(files: &[ChangedFile]) -> Folder {
    let files = files.iter().enumerate();
    Folder::new(files.map(|(index, file)| (file.path.clone(), Some(index))))
}

fn trees(root: &Path, files: &[ChangedFile], all: Vec<RepoPath>) -> (Folder, Folder) {
    let known: HashSet<_> = files.iter().map(|file| &file.path).collect();
    // Deleted files may still be in the index, but there is nothing to open.
    let present = files.iter().enumerate();
    let present = present.filter(|(_, file)| file.after.is_some());
    let present = present.map(|(index, file)| (file.path.clone(), Some(index)));
    let unchanged = all.iter().filter(|path| !known.contains(path));
    let full = present.chain(unchanged.map(|path| (path.clone(), None)));
    let full: Vec<_> = full.collect();
    // Git knows nothing of folders without files, but the reader may just have
    // made one.
    let names: Vec<_> = full.iter().map(|(path, _)| path.to_string()).collect();
    let mut folders = HashSet::from([""]);
    for name in &names {
        // The folders around one that is known are known too.
        let slashes = name.rmatch_indices('/');
        for (slash, _) in slashes {
            if !folders.insert(&name[..=slash]) {
                break;
            }
        }
    }
    let mut empty = empty_folders(root, folders.iter().copied(), |path| folders.contains(path));
    // Submodules are listed like files, and empty until they are fetched.
    empty.retain(|folder| {
        names
            .iter()
            .all(|name| folder.strip_suffix('/') != Some(name))
    });
    (changed_tree(files), Folder::with_empty(full, empty))
}

/// Only what is not yet committed, unless the main branch was asked for.
fn choose_base(preferred: Option<&Base>, head: Oid, fork: Option<&Oid>) -> (Base, Oid) {
    match (preferred, fork) {
        (Some(Base::MainBranch), Some(fork)) => (Base::MainBranch, fork.clone()),
        _ => (Base::LastCommit, head),
    }
}

impl ChangedFile {
    fn tracked(change: FileChange, status: &Status) -> Option<Self> {
        let mut file = Self::compared(change)?;
        let path = &file.path;
        let entry = status
            .tracked
            .iter()
            .find(|entry| entry.path == *path || entry.original.as_ref() == Some(path));
        file.git = match entry {
            _ if status.conflicted.contains(path) => GitState::Conflicted,
            Some(entry) if entry.staged && entry.unstaged => GitState::PartlyStaged,
            Some(entry) if entry.staged => GitState::Staged,
            Some(_) => GitState::Unstaged,
            None => GitState::Committed,
        };
        Some(file)
    }

    /// What Git says about two versions of a file.
    fn compared(change: FileChange) -> Option<Self> {
        let version = change.after.as_ref().or(change.before.as_ref())?;
        let path = version.path.clone();
        let (binary, hunks) = match change.body {
            Body::Binary => (true, Vec::new()),
            Body::Text(hunks) => (false, hunks),
        };
        let mut lines = LineCount {
            added: 0,
            removed: 0,
        };
        for line in hunks.iter().flat_map(|hunk| &hunk.lines) {
            match line.origin {
                LineOrigin::Added { .. } => lines.added += 1,
                LineOrigin::Removed { .. } => lines.removed += 1,
                LineOrigin::Context { .. } => {}
            }
        }
        Some(Self {
            path,
            kind: change.kind,
            before: change.before,
            after: change.after,
            binary,
            git: GitState::Committed,
            lines: Some(lines),
            blocks: verso_review::blocks(&hunks),
            outside: false,
            commit: None,
            modified: None,
        })
    }

    pub(crate) fn unchanged(path: RepoPath) -> Self {
        Self {
            kind: ChangeKind::Modified,
            before: None,
            after: Some(FileVersion {
                path: path.clone(),
                mode: 0o100644,
                content: Content::WorkTree { compared: None },
            }),
            path,
            binary: false,
            git: GitState::Committed,
            lines: Some(LineCount {
                added: 0,
                removed: 0,
            }),
            blocks: Vec::new(),
            outside: false,
            commit: None,
            modified: None,
        }
    }

    /// A file elsewhere, such as the source of a library.
    pub fn outside(path: RepoPath) -> Self {
        Self {
            outside: true,
            ..Self::unchanged(path)
        }
    }

    /// Identifies what was compared, for marking the whole file as reviewed.
    pub fn fingerprint(&self) -> Fingerprint {
        let versions = format!("{:?} {:?} {:?}", self.before, self.after, self.modified);
        Fingerprint::new([self.path.as_bytes(), versions.as_bytes()])
    }

    fn untracked(repository: &Repository, path: &RepoPath) -> Self {
        let modified = path.to_path().and_then(|path| {
            let metadata = repository.root().join(path).symlink_metadata().ok()?;
            Some((metadata.modified().ok()?, metadata.len()))
        });
        Self {
            path: path.clone(),
            kind: ChangeKind::Added,
            before: None,
            after: Some(FileVersion {
                path: path.clone(),
                mode: 0o100644,
                content: Content::WorkTree { compared: None },
            }),
            binary: false,
            git: GitState::Untracked,
            lines: None,
            blocks: Vec::new(),
            outside: false,
            commit: None,
            modified,
        }
    }

    /// The changes, given the number of lines in the new version.
    pub fn blocks(&self, after: usize) -> Vec<Block> {
        if self.git == GitState::Untracked && after > 0 {
            let range = |len| LineRange { start: 0, len };
            return vec![Block {
                before: range(0),
                after: range(after),
            }];
        }
        self.blocks.clone()
    }

    /// Whether it can be renamed and the like: not if it was deleted or is one
    /// of a commit or elsewhere.
    pub fn is_on_disk(&self) -> bool {
        self.after.is_some() && self.commit.is_none() && !self.outside
    }

    /// Whether both are the same file, on disk or in the same commit.
    pub fn is_same(&self, other: &Self) -> bool {
        self.path == other.path && self.commit == other.commit
    }

    /// The path, and the commit it is from if it is not the one on disk.
    pub fn place(&self) -> String {
        match &self.commit {
            Some(commit) => format!("{} in commit {}", self.path, short(commit)),
            None => self.path.to_string(),
        }
    }

    /// The file's name and the directory containing it.
    pub fn name_and_directory(&self) -> (String, String) {
        let path = self.path.to_string();
        match path.rsplit_once('/') {
            Some((directory, name)) => (name.to_owned(), directory.to_owned()),
            None => (path, String::new()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_branch_shows_its_commits_only_when_compared_with_main() {
        let directory = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .current_dir(directory.path())
                .args([
                    "-c",
                    "user.name=Test",
                    "-c",
                    "user.email=test@example.invalid",
                ])
                .args(["-c", "commit.gpgsign=false"])
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "{args:?}");
        };
        let commit = |name: &str| {
            std::fs::write(directory.path().join(name), name).unwrap();
            git(&["add", name]);
            git(&["commit", "-qm", name]);
        };
        git(&["init", "-qb", "main"]);
        commit("first");
        git(&["switch", "-qc", "topic"]);
        commit("second");
        let repository = Repository::discover(directory.path()).unwrap();
        let read = |base| Snapshot::read(&repository, base, &Looked::new()).unwrap();

        let snapshot = read(None);
        assert_eq!(snapshot.base, Base::LastCommit);
        assert!(snapshot.files.is_empty());
        let snapshot = read(Some(Base::MainBranch));
        assert_eq!(snapshot.base, Base::MainBranch);
        assert_eq!(snapshot.files.len(), 1);
    }
}
