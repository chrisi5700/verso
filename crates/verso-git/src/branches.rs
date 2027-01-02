//! Branches, worktrees, and how commits relate.

use crate::command::{Query, check, command, run, run_with_input};
use crate::{ChangeSet, Comparison, Endpoint, Error, Oid, Repository, Result};
use std::collections::HashSet;
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Stdio;
use verso_core::RepoPath;

/// A branch of this repository, or what is known of one on a remote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Branch {
    /// Without the name of the remote.
    pub name: String,
    /// The remote it is on, or `None` for one of this repository.
    pub remote: Option<String>,
    pub tip: Oid,
    /// When the last commit was made, in seconds since 1970.
    pub time: i64,
    /// What it is pushed to, such as `origin/main`.
    pub upstream: Option<String>,
    /// Commits that only this branch has, and that only its upstream has.
    pub ahead: usize,
    pub behind: usize,
    /// Whether the remote names it as the one others start from.
    pub default: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Worktree {
    pub path: PathBuf,
    pub head: Option<Oid>,
    /// `None` if a commit is checked out instead of a branch.
    pub branch: Option<String>,
    /// Git was told to keep it, or its folder is gone.
    pub locked: bool,
    pub missing: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commit {
    pub oid: Oid,
    pub parents: Vec<Oid>,
    pub time: i64,
    pub author: String,
    pub title: String,
}

fn invalid(query: Query, detail: &[u8]) -> Error {
    Error::Parse {
        command: query.name(),
        detail: String::from_utf8_lossy(detail).into_owned(),
    }
}

impl Repository {
    /// All branches, those of this repository first.
    pub fn branches(&self) -> Result<Vec<Branch>> {
        let format = "--format=%(refname)%00%(symref)%00%(objectname)%00%(committerdate:unix)\
                      %00%(upstream:short)%00%(upstream:track,nobracket)";
        let args = [format, "refs/heads", "refs/remotes"];
        let output = run(self.root(), Query::ForEachRef, args)?;
        let mut branches = Vec::new();
        let mut defaults = Vec::new();
        for line in output.split(|&b| b == b'\n').filter(|l| !l.is_empty()) {
            // A name that is not text could not be shown or typed.
            let Ok(text) = std::str::from_utf8(line) else {
                continue;
            };
            let fields: Vec<_> = text.split('\0').collect();
            let &[name, target, tip, time, upstream, track] = fields.as_slice() else {
                return Err(invalid(Query::ForEachRef, line));
            };
            if !target.is_empty() {
                defaults.push(target.to_owned());
                continue;
            }
            let (remote, name) = match name.strip_prefix("refs/remotes/") {
                Some(name) => match name.split_once('/') {
                    Some((remote, name)) => (Some(remote.to_owned()), name),
                    None => continue,
                },
                None => (None, name.strip_prefix("refs/heads/").unwrap_or(name)),
            };
            let count = |what| {
                let mut parts = track.split(", ");
                let count = parts.find_map(|part| part.strip_prefix(what));
                count.and_then(|count| count.parse().ok()).unwrap_or(0)
            };
            branches.push(Branch {
                name: name.to_owned(),
                remote,
                tip: Oid::parse(tip.as_bytes()).ok_or_else(|| invalid(Query::ForEachRef, line))?,
                time: time.parse().unwrap_or(0),
                // Without it there is nothing left to compare with.
                upstream: (!upstream.is_empty() && track != "gone").then(|| upstream.to_owned()),
                ahead: count("ahead "),
                behind: count("behind "),
                default: false,
            });
        }
        for branch in &mut branches {
            if let Some(remote) = &branch.remote {
                let full = format!("refs/remotes/{remote}/{}", branch.name);
                branch.default = defaults.contains(&full);
            }
        }
        Ok(branches)
    }

    /// Where a branch is, here and on every remote, by its full name.
    pub fn tips(&self, branch: &str) -> Result<Vec<(String, Oid)>> {
        let wanted = [
            format!("refs/heads/{branch}"),
            format!("refs/remotes/{branch}"),
            format!("refs/remotes/*/{branch}"),
        ];
        let format = "--format=%(refname)%00%(objectname)".to_owned();
        let args = std::iter::once(format).chain(wanted);
        let output = run(self.root(), Query::ForEachRef, args)?;
        let output = String::from_utf8_lossy(&output);
        let tips = output.lines().filter_map(|line| {
            let (name, tip) = line.split_once('\0')?;
            // Git also gives those in a folder of that name.
            let exact = name.ends_with(&format!("/{branch}"));
            match exact {
                true => Some((name.to_owned(), Oid::parse(tip.as_bytes())?)),
                false => None,
            }
        });
        Ok(tips.collect())
    }

    /// The branch that a remote names as the one others start from.
    pub fn default_branch(&self) -> Result<Option<String>> {
        if let Some(name) = self.answers.default.get() {
            return Ok(Some(name.clone()));
        }
        let args = ["--format=%(symref)", "refs/remotes/*/HEAD"];
        let output = run(self.root(), Query::ForEachRef, args)?;
        let output = String::from_utf8_lossy(&output);
        let mut names = output.lines().filter_map(|line| {
            let (_, name) = line.strip_prefix("refs/remotes/")?.split_once('/')?;
            Some(name.to_owned())
        });
        let name = names.next();
        Ok(name.map(|name| self.answers.default.get_or_init(|| name).clone()))
    }

    /// The worktrees of this repository, the main one first.
    pub fn worktrees(&self) -> Result<Vec<Worktree>> {
        let output = run(self.root(), Query::WorktreeList, ["--porcelain", "-z"])?;
        let mut trees: Vec<Worktree> = Vec::new();
        let mut bare = false;
        for line in output.split(|&b| b == 0).filter(|line| !line.is_empty()) {
            let (key, value) = match line.iter().position(|&b| b == b' ') {
                Some(at) => (&line[..at], &line[at + 1..]),
                None => (line, &b""[..]),
            };
            if key == b"worktree" {
                if std::mem::take(&mut bare) {
                    trees.pop();
                }
                let path = RepoPath::new(value);
                trees.push(Worktree {
                    path: path.to_path().ok_or(Error::InvalidPath(path))?,
                    head: None,
                    branch: None,
                    locked: false,
                    missing: false,
                });
                continue;
            }
            let tree = trees
                .last_mut()
                .ok_or_else(|| invalid(Query::WorktreeList, line))?;
            match key {
                b"HEAD" => tree.head = Oid::parse(value).filter(|oid| !oid.is_zero()),
                b"branch" => {
                    let name = value.strip_prefix(b"refs/heads/").unwrap_or(value);
                    tree.branch = Some(String::from_utf8_lossy(name).into_owned());
                }
                b"locked" => tree.locked = true,
                b"prunable" => tree.missing = true,
                // It has no files.
                b"bare" => bare = true,
                _ => {}
            }
        }
        if bare {
            trees.pop();
        }
        Ok(trees)
    }

    /// The commits that `tips` contain and `without` do not, newest first.
    pub fn commits(&self, tips: &[&Oid], without: &[&Oid], most: usize) -> Result<Vec<Commit>> {
        if tips.is_empty() {
            return Ok(Vec::new());
        }
        let tips = tips.iter().map(|oid| format!("{oid}\n"));
        let without = without.iter().map(|oid| format!("^{oid}\n"));
        let input: String = tips.chain(without).collect();
        let args = [
            "-z",
            "--no-show-signature",
            "--format=%H%x00%P%x00%ct%x00%an%x00%s",
            &format!("--max-count={most}"),
            "--stdin",
        ];
        let output = run_with_input(self.root(), Query::Log, args, input.as_bytes())?;
        let output = output.strip_suffix(b"\0").unwrap_or(&output);
        if output.is_empty() {
            return Ok(Vec::new());
        }
        let fields: Vec<_> = output.split(|&b| b == 0).collect();
        let text = |field: &[u8]| String::from_utf8_lossy(field).into_owned();
        let commits = fields.chunks(5).map(|fields| {
            let &[oid, parents, time, author, title] = fields else {
                return Err(invalid(Query::Log, &fields.concat()));
            };
            let parents = parents.split(|&b| b == b' ').filter(|p| !p.is_empty());
            let parents: Option<_> = parents.map(Oid::parse).collect();
            Ok(Commit {
                oid: Oid::parse(oid).ok_or_else(|| invalid(Query::Log, oid))?,
                parents: parents.ok_or_else(|| invalid(Query::Log, oid))?,
                time: text(time).parse().unwrap_or(0),
                author: text(author),
                title: text(title),
            })
        });
        commits.collect()
    }

    /// The message of a commit without its title.
    pub fn message(&self, commit: &Oid) -> Result<String> {
        let args = [
            "--max-count=1",
            "--no-show-signature",
            "--format=%b",
            commit.as_str(),
            "--",
        ];
        let output = run(self.root(), Query::Log, args)?;
        Ok(String::from_utf8_lossy(&output).trim().to_owned())
    }

    /// What a commit changed, compared with the first one before it.
    pub fn changes_in(&self, commit: &Commit) -> Result<ChangeSet> {
        let before = match commit.parents.first() {
            Some(parent) => parent.clone(),
            None => self.empty_tree()?,
        };
        let after = Endpoint::Revision(commit.oid.clone());
        self.diff(&Comparison::new(Endpoint::Revision(before), after)?)
    }

    /// The commits that `from` contains and no remote has, up to `most`. `from`
    /// is a revision, or `--branches` for all branches of this repository.
    /// There are none without a remote to push to.
    pub fn unpushed(&self, from: &str, most: usize) -> Result<HashSet<Oid>> {
        let most = format!("--max-count={most}");
        let args = [&most[..], from, "--not", "--remotes", "--"];
        let output = run(self.root(), Query::RevList, args)?;
        let lines = output
            .split(|&b| b == b'\n')
            .filter(|line| !line.is_empty());
        let commits: HashSet<_> = lines
            .map(|line| Oid::parse(line).ok_or_else(|| invalid(Query::RevList, line)))
            .collect::<Result<_>>()?;
        match commits.is_empty() || self.remotes()?.is_empty() {
            true => Ok(HashSet::new()),
            false => Ok(commits),
        }
    }

    /// Which of the given references, such as `refs/heads/main`, contain a
    /// commit. Those that do not exist are left out.
    pub fn containing(&self, commit: &Oid, references: &[String]) -> Result<Vec<String>> {
        if references.is_empty() {
            return Ok(Vec::new());
        }
        let contains = format!("--contains={commit}");
        let args = [contains.as_str(), "--format=%(refname)"];
        let args = args
            .into_iter()
            .chain(references.iter().map(String::as_str));
        let output = run(self.root(), Query::ForEachRef, args)?;
        let output = String::from_utf8_lossy(&output);
        Ok(output.lines().map(String::from).collect())
    }

    /// When a branch of this repository was made, in seconds since 1970, as far
    /// as Git remembers. It forgets after some months.
    pub fn made(&self, branch: &str) -> Result<Option<i64>> {
        let reference = format!("refs/heads/{branch}");
        let args = ["-g", "--date=unix", "--format=%gd", &reference, "--"];
        let output = run(self.root(), Query::Log, args)?;
        let text = String::from_utf8_lossy(&output);
        // The oldest is last: `refs/heads/main@{1700000000}`.
        let time = text.lines().last().and_then(|line| line.rsplit_once("@{"));
        Ok(time.and_then(|(_, time)| time.trim_end_matches('}').parse().ok()))
    }

    /// When commits of all branches were written and by whom, for those
    /// committed after a time. Merges are left out.
    pub fn written_since(&self, time: i64) -> Result<Vec<(i64, String)>> {
        let since = format!("--since=@{time}");
        let args = [
            "--branches",
            "--remotes",
            "--no-merges",
            "--no-show-signature",
            "--format=%at %ae",
            &since,
        ];
        let output = run(self.root(), Query::Log, args)?;
        let text = String::from_utf8_lossy(&output);
        let commits = text.lines().filter_map(|line| {
            let (time, author) = line.split_once(' ')?;
            Some((time.parse().ok()?, author.to_owned()))
        });
        Ok(commits.collect())
    }

    /// The address under which the user commits here.
    pub fn user_email(&self) -> Result<String> {
        let output = run(self.root(), Query::Config, ["--get", "user.email"])?;
        Ok(String::from_utf8_lossy(&output).trim().to_owned())
    }

    /// The names of all remotes.
    pub fn remotes(&self) -> Result<Vec<String>> {
        let output = run(self.root(), Query::Remote, [""; 0])?;
        let output = String::from_utf8_lossy(&output);
        Ok(output.lines().map(String::from).collect())
    }

    /// How many commits would be on nothing else if a branch were deleted.
    pub fn only_on(&self, branch: &str) -> Result<usize> {
        let reference = format!("refs/heads/{branch}");
        let without = format!("--exclude={branch}");
        let args = ["--count", &reference, "--not", &without, "--branches"];
        let args = args.into_iter().chain(["--remotes", "--tags"]);
        let output = run(self.root(), Query::RevList, args)?;
        let text = String::from_utf8_lossy(&output);
        text.trim()
            .parse()
            .map_err(|_| invalid(Query::RevList, &output))
    }

    /// How many commits only `a` has, and how many only `b` has.
    pub fn distance(&self, a: &Oid, b: &Oid) -> Result<(usize, usize)> {
        let range = format!("{a}...{b}");
        let args = ["--left-right", "--count", &range];
        let output = run(self.root(), Query::RevList, args)?;
        let text = String::from_utf8_lossy(&output);
        let mut counts = text.split_whitespace().map(str::parse);
        match (counts.next(), counts.next()) {
            (Some(Ok(a)), Some(Ok(b))) => Ok((a, b)),
            _ => Err(invalid(Query::RevList, &output)),
        }
    }

    /// The commits that only one of the two has, although the other one has
    /// one that changes the same.
    pub fn counterparts(&self, a: &Oid, b: &Oid) -> Result<HashSet<Oid>> {
        let range = format!("{a}...{b}");
        let args = ["--left-right", "--cherry-mark", "--no-merges", &range, "--"];
        let output = run(self.root(), Query::RevList, args)?;
        let lines = output.split(|&b| b == b'\n');
        let same = lines.filter_map(|line| line.strip_prefix(b"="));
        same.map(|line| Oid::parse(line).ok_or_else(|| invalid(Query::RevList, line)))
            .collect()
    }

    /// Whether one of the commits that only `a` has contains the same files as
    /// `b`.
    pub fn has_files_of(&self, a: &Oid, b: &Oid) -> Result<bool> {
        let tree = format!("{b}^{{tree}}");
        let tree = run(self.root(), Query::RevParse, ["--verify", &tree])?;
        let without = format!("^{b}");
        let args = ["--format=%T", a.as_str(), &without, "--"];
        let output = run(self.root(), Query::Log, args)?;
        let mut trees = output.split(|&b| b == b'\n');
        Ok(trees.any(|other| other == tree.trim_ascii()))
    }

    /// Where a branch of this repository has been, as far as Git remembers.
    /// Now comes first.
    pub fn places(&self, branch: &str) -> Result<Vec<Oid>> {
        let reference = format!("refs/heads/{branch}");
        let args = ["-g", "--format=%H", &reference, "--"];
        let output = run(self.root(), Query::Log, args)?;
        let lines = output.split(|&b| b == b'\n').filter(|l| !l.is_empty());
        lines
            .map(|line| Oid::parse(line).ok_or_else(|| invalid(Query::Log, line)))
            .collect()
    }

    /// The files that would conflict if two commits were merged. The merge is
    /// worked out in a temporary folder, so nothing is left in the repository.
    pub fn conflicts(&self, a: &Oid, b: &Oid) -> Result<Vec<RepoPath>> {
        let path = ["--path-format=absolute", "--git-path", "objects"];
        let mut objects = run(self.root(), Query::RevParse, path)?;
        objects.pop_if(|byte| *byte == b'\n');
        let objects = RepoPath::new(objects);
        let objects = objects.to_path().ok_or(Error::InvalidPath(objects))?;
        let known = std::env::join_paths([&objects]).unwrap_or_else(|_| {
            // Git takes a path with a separator in it if it is quoted.
            let text = objects.to_string_lossy();
            let text = text.replace('\\', "\\\\").replace('"', "\\\"");
            OsString::from(format!("\"{text}\""))
        });
        let scratch = tempfile::tempdir().map_err(Error::Spawn)?;
        let args = ["--write-tree", "--name-only", "--no-messages", "-z"];
        let args = args.into_iter().chain([a.as_str(), b.as_str()]);
        let output = command(self.root(), Query::MergeTree, args)
            .env("GIT_OBJECT_DIRECTORY", scratch.path())
            .env("GIT_ALTERNATE_OBJECT_DIRECTORIES", known)
            // Looking must not cause a download.
            .env("GIT_NO_LAZY_FETCH", "1")
            .stdin(Stdio::null())
            .output()
            .map_err(Error::Spawn)?;
        if output.status.code() != Some(1) {
            return check(Query::MergeTree, output).map(|_| Vec::new());
        }
        // The first field is the tree that was written.
        let paths = output.stdout.split(|&b| b == 0).skip(1);
        let paths: Vec<_> = paths.filter(|p| !p.is_empty()).map(RepoPath::new).collect();
        if paths.is_empty() {
            return Err(invalid(Query::MergeTree, &output.stderr));
        }
        Ok(paths)
    }
}
