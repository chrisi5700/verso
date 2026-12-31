//! What changed in the repository. Everything here may block on Git, so it
//! runs on background threads.

use crate::disk::empty_folders;
use crate::reviewed::Fingerprint;
use crate::tree::Folder;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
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
pub(crate) const MAIN_BRANCHES: [&str; 2] = ["main", "master"];

/// What the working tree is compared with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Base {
    #[default]
    LastCommit,
    /// The point where the branch left the one it goes into.
    Branch,
}

/// What a branch goes into, by the name of the branch.
pub type Goals = HashMap<String, Goal>;

/// What a branch goes into, as far as something other than its name says so.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Goal {
    pub base: String,
    /// The pull request that says so.
    pub pull: Option<u64>,
}

/// Where the current branch left the one it goes into.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fork {
    /// The name of the other branch.
    pub base: String,
    pub pull: Option<u64>,
    pub start: Oid,
}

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

/// The commits that a branch has only on the remote and only here, each up to
/// [`Snapshot::MOST_COMMITS`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Apart {
    /// Newest first.
    pub incoming: Vec<Commit>,
    pub own: HashSet<Oid>,
}

impl Apart {
    fn read(repository: &Repository, branch: &str, head: &Oid) -> Result<Option<Self>> {
        let tips = repository.tips(branch)?;
        let mut there = tips
            .iter()
            .filter(|(name, _)| name.starts_with("refs/remotes/"));
        let Some((_, there)) = there.next().filter(|(_, there)| there != head) else {
            return Ok(None);
        };
        let only = |a: &Oid, b: &Oid| repository.commits(&[a], &[b], Snapshot::MOST_COMMITS);
        std::thread::scope(|scope| {
            let incoming = scope.spawn(|| only(there, head));
            let own = only(head, there)?.into_iter().map(|commit| commit.oid);
            Ok(Some(Self {
                own: own.collect(),
                incoming: incoming.join().expect("reading commits does not panic")?,
            }))
        })
    }
}

/// The state of the repository at one moment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub head: Oid,
    pub branch: Option<String>,
    pub base: Base,
    /// The commit that is compared with.
    pub start: Oid,
    /// `None` if there is no other branch to compare with.
    pub fork: Option<Fork>,
    /// The commits since then, newest first, up to [`Self::MOST_COMMITS`]. If
    /// there are none, the latest ones there are.
    pub commits: Vec<Commit>,
    /// Whether those came after the branch left the other one.
    pub own: bool,
    /// Which of the latest commits no remote has.
    pub unpushed: HashSet<Oid>,
    /// What the branch on the remote has that is not here, and the reverse.
    /// `None` if they are the same or it is on no remote.
    pub apart: Option<Apart>,
    /// How many files differ from the last commit.
    pub uncommitted: usize,
    /// How many of them are staged, wholly or in part.
    pub staged: usize,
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
    Tracked,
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
    /// Whether it is a file of the project that Git does not list.
    pub ignored: bool,
    /// The commit whose version this is, instead of the one on disk.
    pub commit: Option<Oid>,
    /// Detects edits to untracked and ignored files, for which Git reports no hash.
    modified: Option<(SystemTime, u64)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineCount {
    pub added: usize,
    pub removed: usize,
}

impl Snapshot {
    pub const MOST_COMMITS: usize = 200;
    /// How many files are listed without Git. Someone may open their home folder.
    pub const MOST_FILES: usize = 100_000;

    /// Reads the repository. Compares with the last commit if there is nothing
    /// else.
    pub fn read(repository: &Repository, base: Base, goals: &Goals) -> Result<Self> {
        // Every one of these starts a program, which takes a while on Windows.
        std::thread::scope(|scope| {
            let all = scope.spawn(|| repository.files());
            let status = match repository.status_if_any()? {
                Ok(status) => status,
                Err(why) => return Ok(Self::without_git(repository, why)),
            };
            let head = match &status.head {
                Some(head) => head.clone(),
                None => repository.head()?,
            };
            let goal = status.branch.as_ref().and_then(|name| goals.get(name));
            let found = match &status.head {
                Some(head) => find_fork(repository, status.branch.as_deref(), head, goal)?,
                None => None,
            };
            let (fork, tip) = found.unzip();
            let (base, start) = match (base, &fork) {
                (Base::Branch, Some(fork)) => (base, fork.start.clone()),
                _ => (Base::LastCommit, head.clone()),
            };
            let last = status.head.clone();
            let unpushed = last.is_some();
            let unpushed =
                unpushed.then(|| scope.spawn(|| repository.unpushed("HEAD", Self::MOST_COMMITS)));
            let named = status.branch.clone().zip(status.head.clone());
            let apart = named
                .map(|(branch, head)| scope.spawn(move || Apart::read(repository, &branch, &head)));
            let commits = scope.spawn(move || own_commits(repository, last.as_ref(), tip));
            let before = Endpoint::Revision(start.clone());
            let changes = repository.diff(&Comparison::new(before, Endpoint::WorkTree)?)?;
            let (commits, own) = commits.join().expect("reading commits does not panic")?;
            let all = all.join().expect("listing files does not panic")?;
            let unpushed = match unpushed {
                Some(read) => read.join().expect("reading commits does not panic")?,
                None => HashSet::new(),
            };
            let apart = match apart {
                Some(read) => read.join().expect("reading commits does not panic")?,
                None => None,
            };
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
            let (changed_tree, full_tree) = trees(repository.root(), &files, all);
            Ok(Self {
                head,
                branch: status.branch,
                base,
                start,
                fork,
                commits,
                own,
                unpushed,
                apart,
                uncommitted: status.tracked.len()
                    + status.untracked.len()
                    + status.conflicted.len(),
                staged: status.tracked.iter().filter(|entry| entry.staged).count(),
                files,
                changed_tree,
                full_tree: Arc::new(full_tree),
                no_git: None,
                more_files: false,
            })
        })
    }

    fn without_git(folder: &Repository, why: NoGit) -> Self {
        let (all, more_files) = folder.files_on_disk(Self::MOST_FILES);
        let (changed_tree, full_tree) = trees(folder.root(), &[], all);
        Self {
            head: Oid::empty_tree(),
            branch: None,
            base: Base::LastCommit,
            start: Oid::empty_tree(),
            fork: None,
            commits: Vec::new(),
            own: false,
            unpushed: HashSet::new(),
            apart: None,
            uncommitted: 0,
            staged: 0,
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
        let tips = tips_named(repository, &branch.base, None)?;
        let nearest = nearest(repository, tips, &tip);
        let Some((_, base, start)) = nearest else {
            return Err(verso_git::Error::NoCommit(branch.base.clone()));
        };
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

/// The commits after `tip`, or else the latest ones. Says which of these it is.
fn own_commits(
    repository: &Repository,
    head: Option<&Oid>,
    tip: Option<Oid>,
) -> Result<(Vec<Commit>, bool)> {
    const LATEST: usize = 50;
    let Some(head) = head else {
        return Ok((Vec::new(), false));
    };
    if let Some(tip) = tip {
        let own = repository.commits(&[head], &[&tip], Snapshot::MOST_COMMITS)?;
        if !own.is_empty() {
            return Ok((own, true));
        }
    }
    Ok((repository.commits(&[head], &[], LATEST)?, false))
}

/// The places a branch is at, here and on the remotes. The one that is checked
/// out does not count here, as it cannot go into itself.
fn tips_named(repository: &Repository, name: &str, on: Option<&str>) -> Result<Vec<(String, Oid)>> {
    let mut tips = repository.tips(name)?;
    let own = on.map(|on| format!("refs/heads/{on}"));
    tips.retain(|(full, _)| Some(full) != own.as_ref());
    if tips.is_empty() && on != Some(name) {
        // Such as a commit.
        let other = repository.resolve(name).ok();
        tips.extend(other.map(|oid| (name.to_owned(), oid)));
    }
    Ok(tips)
}

/// Of the places a branch is at, the one that has most of `head`, and where
/// both meet. The branch here is often behind the one on the remote, or else
/// has something that is not pushed yet.
fn nearest(
    repository: &Repository,
    tips: Vec<(String, Oid)>,
    head: &Oid,
) -> Option<(String, Oid, Oid)> {
    let mut nearest: Option<(String, Oid, Oid)> = None;
    for (name, tip) in tips {
        let Ok(start) = repository.merge_base(&tip, head) else {
            continue;
        };
        let closer = nearest.as_ref().is_none_or(|(_, _, best)| {
            let shared = repository.merge_base(best, &start).ok();
            *best != start && shared.as_ref() == Some(best)
        });
        if closer {
            nearest = Some((name, tip, start));
        }
    }
    nearest
}

/// Finds where the current branch left the one it goes into, and where that one
/// is now.
fn find_fork(
    repository: &Repository,
    branch: Option<&str>,
    head: &Oid,
    goal: Option<&Goal>,
) -> Result<Option<(Fork, Oid)>> {
    let look = |name: &str| -> Result<Option<(Fork, Oid)>> {
        let tips = tips_named(repository, name, branch)?;
        let found = nearest(repository, tips, head);
        Ok(found.map(|(full, tip, start)| {
            // It would seem to go into itself otherwise.
            let base = match branch == Some(name) {
                true => full.trim_start_matches("refs/remotes/").to_owned(),
                false => name.to_owned(),
            };
            let pull = goal.filter(|goal| goal.base == name);
            let pull = pull.and_then(|goal| goal.pull);
            (Fork { base, pull, start }, tip)
        }))
    };
    if let Some(goal) = goal
        && let Some(found) = look(&goal.base)?
    {
        return Ok(Some(found));
    }
    let default = repository.default_branch()?;
    let names = default.as_deref().into_iter().chain(MAIN_BRANCHES);
    for name in names {
        let found = look(name)?;
        // A main branch only goes to where it is on the remote.
        if found.is_some() || branch == Some(name) {
            return Ok(found);
        }
    }
    Ok(None)
}

impl ChangedFile {
    fn tracked(change: FileChange, status: &Status) -> Option<Self> {
        let mut file = Self::compared(change)?;
        if status.conflicted.contains(&file.path) {
            file.git = GitState::Conflicted;
        }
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
            git: GitState::Tracked,
            lines: Some(lines),
            blocks: verso_review::blocks(&hunks),
            outside: false,
            ignored: false,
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
            git: GitState::Tracked,
            lines: Some(LineCount {
                added: 0,
                removed: 0,
            }),
            blocks: Vec::new(),
            outside: false,
            ignored: false,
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

    /// A file that Git does not list, if there is one.
    pub fn ignored(root: &Path, path: &RepoPath) -> Option<Self> {
        let full = root.join(path.to_path()?);
        let metadata = full.metadata().ok().filter(|m| m.is_file())?;
        if path.as_bytes().starts_with(b".git/") {
            // Nobody should edit these by accident.
            let full = full.as_os_str().as_encoded_bytes();
            return Some(Self::outside(RepoPath::new(full)));
        }
        Some(Self {
            ignored: true,
            modified: Some((metadata.modified().ok()?, metadata.len())),
            ..Self::unchanged(path.clone())
        })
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
            ignored: false,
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
        let read = |base, goals: &Goals| Snapshot::read(&repository, base, goals).unwrap();
        let names = |snapshot: &Snapshot| {
            let names = snapshot.files.iter().map(|file| file.path.to_string());
            names.collect::<Vec<_>>()
        };
        let titles = |snapshot: &Snapshot| {
            let titles = snapshot.commits.iter().map(|commit| commit.title.clone());
            titles.collect::<Vec<_>>()
        };
        let none = Goals::new();

        let snapshot = read(Base::LastCommit, &none);
        assert!(snapshot.files.is_empty());
        assert_eq!(titles(&snapshot), ["second"]);
        let snapshot = read(Base::Branch, &none);
        assert_eq!(snapshot.base, Base::Branch);
        assert_eq!(names(&snapshot), ["second"]);

        // Others went on, the branch took that in, and the main branch here was
        // not updated since.
        git(&["switch", "-qc", "elsewhere", "main"]);
        commit("others");
        git(&["update-ref", "refs/remotes/origin/main", "elsewhere"]);
        git(&["switch", "-q", "topic"]);
        git(&["rebase", "-q", "elsewhere"]);
        assert_eq!(names(&read(Base::Branch, &none)), ["second"]);

        // One on top of it counts from there, if that is known.
        git(&["switch", "-qc", "upper"]);
        commit("third");
        std::fs::write(directory.path().join("loose"), "").unwrap();
        let goal = Goal {
            base: "topic".into(),
            pull: Some(7),
        };
        let goals = Goals::from([("upper".to_owned(), goal)]);
        let snapshot = read(Base::Branch, &goals);
        assert_eq!(names(&snapshot), ["third", "loose"]);
        assert_eq!(titles(&snapshot), ["third"]);
        assert_eq!(snapshot.uncommitted, 1);
        let fork = snapshot.fork.unwrap();
        assert_eq!((fork.base.as_str(), fork.pull), ("topic", Some(7)));
        assert_eq!(titles(&read(Base::Branch, &none)), ["third", "second"]);

        // The main branch goes to where it is on the remote.
        git(&["switch", "-q", "main"]);
        let snapshot = read(Base::Branch, &none);
        assert_eq!(snapshot.fork.as_ref().unwrap().base, "origin/main");
        assert!(!snapshot.own);
        assert_eq!(titles(&snapshot), ["first"]);
    }
}
