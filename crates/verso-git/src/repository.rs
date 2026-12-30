use crate::command::{Query, check, command, run, run_with_input};
use crate::known::{Known, Stamp};
use crate::pace;
use crate::{ChangeSet, Content, Error, FileVersion, Oid, Result, Status, diff, status};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use verso_core::RepoPath;

const SYMLINK: u32 = 0o120000;
const SUBMODULE: u32 = 0o160000;

/// One side of a comparison.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Endpoint {
    /// A commit or tree, already resolved so that it cannot move.
    Revision(Oid),
    Index,
    WorkTree,
}

/// Two endpoints that Git can compare.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Comparison {
    before: Endpoint,
    after: Endpoint,
}

impl Comparison {
    pub fn new(before: Endpoint, after: Endpoint) -> Result<Self> {
        use Endpoint::{Index, Revision, WorkTree};
        match (&before, &after) {
            (Revision(_), _) | (Index, WorkTree) => Ok(Self { before, after }),
            _ => Err(Error::UnsupportedComparison { before, after }),
        }
    }

    /// Edits that have not been staged.
    pub fn unstaged() -> Self {
        Self {
            before: Endpoint::Index,
            after: Endpoint::WorkTree,
        }
    }

    pub fn before(&self) -> &Endpoint {
        &self.before
    }

    pub fn after(&self) -> &Endpoint {
        &self.after
    }
}

/// A working tree and the repository it belongs to, or a folder without one.
#[derive(Clone, Debug)]
pub struct Repository {
    root: PathBuf,
    /// Whether Git knew the folder when it was opened.
    known: bool,
    /// What was asked before.
    pub(crate) answers: Arc<Known>,
}

/// Why Git cannot be used in a folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoGit {
    /// There is no repository, so one can be made.
    Missing,
    /// Something is in the way, as described.
    Refused(String),
}

impl Repository {
    fn at(root: PathBuf, known: bool) -> Self {
        Self {
            root,
            known,
            answers: Arc::default(),
        }
    }

    /// Finds the working tree containing `path`.
    pub fn discover(path: &Path) -> Result<Self> {
        let mut root = run(path, Query::RevParse, ["--show-toplevel"])?;
        root.pop_if(|byte| *byte == b'\n');
        let root = RepoPath::new(root);
        match root.to_path() {
            Some(root) => Ok(Self::at(root, true)),
            None => Err(Error::InvalidPath(root)),
        }
    }

    /// Finds the working tree containing `path`, or else takes the folder as
    /// it is. Fails only if there is no such folder.
    pub fn open(path: &Path) -> Result<Self> {
        Self::discover(path).or_else(|error| {
            if !path.is_dir() {
                return Err(error);
            }
            let root = as_git_writes(path).map_err(Error::Spawn)?;
            Ok(Self::at(root, false))
        })
    }

    /// Why Git cannot be used here, if so. A folder without a repository may
    /// get one at any time.
    pub fn no_git(&self) -> Option<NoGit> {
        match Self::discover(&self.root) {
            Ok(found) if self.known || same_folder(&found.root, &self.root) => None,
            Ok(found) => Some(NoGit::Refused(format!(
                "This folder is part of the repository in {}. Open that one to use Git.",
                found.root.display()
            ))),
            Err(Error::Git { message, .. })
                if message.contains("not a git repository")
                    && !self.root.ancestors().any(|dir| dir.join(".git").exists()) =>
            {
                Some(NoGit::Missing)
            }
            Err(Error::Spawn(error)) if error.kind() == std::io::ErrorKind::NotFound => {
                Some(NoGit::Refused("Git is not installed".into()))
            }
            Err(error) => Some(NoGit::Refused(error.to_string())),
        }
    }

    /// Like [`Self::status`], or why there is none.
    pub fn status_if_any(&self) -> Result<Result<Status, NoGit>> {
        // Git would answer for a repository around the folder as well.
        if !self.known
            && let Some(why) = self.no_git()
        {
            return Ok(Err(why));
        }
        self.status().map(Ok).or_else(|error| match self.no_git() {
            Some(NoGit::Missing) => Ok(Err(NoGit::Missing)),
            _ => Err(error),
        })
    }

    /// The files in the folder without asking Git, except those that ignore
    /// files leave out. Also says whether there are more than `most`, in which
    /// case those near the top are included.
    pub fn files_on_disk(&self, most: usize) -> (Vec<RepoPath>, bool) {
        /// How deep to look for files that should not be missing.
        const TOP: usize = 2;
        let walk = |depth| {
            let mut walk = ignore::WalkBuilder::new(&self.root);
            walk.hidden(false)
                .ignore(false)
                .parents(false)
                .require_git(false)
                .max_depth(depth)
                .filter_entry(|entry| entry.file_name() != ".git");
            let files = walk.build().filter_map(|entry| {
                // What cannot be read is left out.
                let entry = entry.ok()?;
                if entry.file_type()?.is_dir() {
                    return None;
                }
                let inside = entry.path().strip_prefix(&self.root).ok()?;
                let parts = inside.components();
                let parts = parts.map(|part| part.as_os_str().as_encoded_bytes());
                Some(RepoPath::new(parts.collect::<Vec<_>>().join(&b'/')))
            });
            files.take(most + 1).collect::<Vec<_>>()
        };
        let mut files = walk(None);
        let more = files.len() > most;
        if more {
            files.extend(walk(Some(TOP)));
        }
        files.sort_unstable();
        files.dedup();
        (files, more)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Resolves a branch, tag or other revision to the commit it names now.
    pub fn resolve(&self, revision: &str) -> Result<Oid> {
        self.rev_parse(&[
            "--verify",
            "--end-of-options",
            &format!("{revision}^{{commit}}"),
        ])
    }

    /// The current commit, or the empty tree before the first commit.
    pub fn head(&self) -> Result<Oid> {
        self.resolve("HEAD").or_else(|error| {
            // An unborn branch is a symbolic HEAD whose target does not exist.
            // Any other failure to resolve HEAD is a real error.
            let status = self.status()?;
            if status.head.is_some() {
                return Err(error);
            }
            self.empty_tree()
        })
    }

    /// What a commit without a parent is compared with.
    pub fn empty_tree(&self) -> Result<Oid> {
        let args = ["-t", "tree", "--stdin"];
        let tree = run_with_input(&self.root, Query::HashObject, args, b"")?;
        parse_oid(Query::HashObject, &tree)
    }

    /// The commit where `a` and `b` diverged. That never changes, so it is
    /// remembered.
    pub fn merge_base(&self, a: &Oid, b: &Oid) -> Result<Oid> {
        if a == b {
            return Ok(a.clone());
        }
        let key = (a.clone(), b.clone());
        let known = self.answers.merge_bases.lock().ok();
        if let Some(known) = known.and_then(|known| known.get(&key).cloned()) {
            return Ok(known);
        }
        let output = run(&self.root, Query::MergeBase, [a.as_str(), b.as_str()])?;
        let found = parse_oid(Query::MergeBase, &output)?;
        if let Ok(mut known) = self.answers.merge_bases.lock() {
            known.insert(key, found.clone());
        }
        Ok(found)
    }

    pub fn status(&self) -> Result<Status> {
        let args = [
            "--porcelain=v2",
            "-z",
            "--branch",
            "--untracked-files=all",
            "--find-renames",
        ];
        let mut git = command(&self.root, Query::Status, args);
        if pace::should_refresh(&self.root) {
            // Git remembers when it last read each file, and reads those again
            // that were written since. Only here may it note that down, which
            // it skips if anyone else is using the index. Otherwise it would
            // read them every time, and with Git LFS that can take minutes.
            git.env("GIT_OPTIONAL_LOCKS", "1");
        }
        let started = Instant::now();
        let output = git.stdin(Stdio::null()).output().map_err(Error::Spawn)?;
        pace::note(&self.root, started.elapsed());
        status::parse(&check(Query::Status, output)?)
    }

    /// Every file in the index or the working tree, except ignored ones. This
    /// includes files that are in the index but have been deleted.
    pub fn files(&self) -> Result<Vec<RepoPath>> {
        let output = run(
            &self.root,
            Query::LsFiles,
            [
                "-z",
                "--cached",
                "--others",
                "--exclude-standard",
                "--deduplicate",
                "--full-name",
            ],
        )?;
        let paths = output.split(|byte| *byte == 0);
        // A trailing slash marks another repository inside this one.
        let files = paths.filter(|path| !path.is_empty() && !path.ends_with(b"/"));
        Ok(files.map(RepoPath::new).collect())
    }

    /// What the working tree holds that is ignored. A folder without anything
    /// else in it is reported by its path with a slash at the end, mostly
    /// without what it holds.
    pub fn ignored_files(&self) -> Result<Vec<RepoPath>> {
        let output = run(
            &self.root,
            Query::LsFiles,
            [
                "-z",
                "--others",
                "--ignored",
                "--exclude-standard",
                "--directory",
                "--full-name",
            ],
        )?;
        let paths = output.split(|byte| *byte == 0);
        Ok(paths
            .filter(|path| !path.is_empty())
            .map(RepoPath::new)
            .collect())
    }

    /// Every tracked change between two endpoints.
    ///
    /// Untracked files have no version to compare against and are reported by
    /// [`Repository::status`] instead.
    pub fn diff(&self, comparison: &Comparison) -> Result<ChangeSet> {
        let mut args = vec![
            "--patch-with-raw",
            "-z",
            "--no-abbrev",
            "--full-index",
            "--unified=3",
            "--inter-hunk-context=0",
            "--find-renames",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--submodule=short",
            "--no-relative",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
        ];
        match (&comparison.before, &comparison.after) {
            // Without --ours, conflicted files come back as combined diffs.
            (Endpoint::Index, _) => args.push("--ours"),
            (Endpoint::Revision(before), Endpoint::Index) => {
                args.extend(["--cached", before.as_str()]);
            }
            (Endpoint::Revision(before), Endpoint::Revision(after)) => {
                args.extend([before.as_str(), after.as_str()]);
            }
            (Endpoint::Revision(before), _) => args.push(before.as_str()),
            (Endpoint::WorkTree, _) => unreachable!("rejected by Comparison::new"),
        }
        args.push("--");
        let output = run(&self.root, Query::Diff, args)?;
        diff::parse(output, comparison.after == Endpoint::WorkTree)
    }

    /// The full text of one side of a change.
    ///
    /// Fails with [`Error::Stale`] if a working tree file no longer matches
    /// what was compared, because line numbers from the diff would be wrong.
    pub fn read(&self, version: &FileVersion) -> Result<Vec<u8>> {
        if version.mode == SUBMODULE {
            return Err(Error::Submodule(version.path.clone()));
        }
        match &version.content {
            Content::Blob(oid) => {
                if let Some(text) = self.answers.blob(oid) {
                    return Ok(text.to_vec());
                }
                let text = run(&self.root, Query::CatFile, ["blob", oid.as_str()])?;
                self.answers.keep_blob(oid, &text);
                Ok(text)
            }
            Content::WorkTree { compared } => {
                let before = self.stamp(version);
                let text = self.read_work_tree(version)?;
                let Some(compared) = compared else {
                    return Ok(text);
                };
                // Written meanwhile, it may be neither the old nor the new one.
                let stamp = before.filter(|_| before == self.stamp(version));
                let known = stamp.and_then(|stamp| self.answers.hash(&version.path, stamp));
                let hash = match known {
                    Some(hash) => hash,
                    None => {
                        let hash = self.hash(version, &text)?;
                        if let Some(stamp) = stamp {
                            self.answers.keep_hash(&version.path, stamp, hash.clone());
                        }
                        hash
                    }
                };
                match hash == *compared {
                    true => Ok(text),
                    false => Err(Error::Stale(version.path.clone())),
                }
            }
        }
    }

    /// Asks Git about many versions at once, so that [`Self::read`] need not
    /// ask about each of them. What goes wrong here will do so there again.
    pub fn read_ahead<'a>(&self, versions: impl IntoIterator<Item = &'a FileVersion>) {
        let mut blobs = Vec::new();
        let mut files = Vec::new();
        for version in versions {
            match &version.content {
                _ if version.mode == SUBMODULE => {}
                Content::Blob(oid) if !self.answers.has_blob(oid) => blobs.push(oid),
                Content::WorkTree { compared: Some(_) } if version.mode != SYMLINK => {
                    let stamp = self.stamp(version);
                    let stamp =
                        stamp.filter(|stamp| self.answers.hash(&version.path, *stamp).is_none());
                    // They are given to Git line by line.
                    let line = !version.path.as_bytes().contains(&b'\n')
                        && !version.path.as_bytes().starts_with(b"\"");
                    if let Some(stamp) = stamp.filter(|_| line) {
                        files.push((version, stamp));
                    }
                }
                _ => {}
            }
        }
        if blobs.len() > 1 {
            // Without them they are asked for one by one.
            let _ = self.read_blobs(&blobs);
        }
        if files.len() > 1 {
            let _ = self.hash_files(&files);
        }
    }

    fn read_blobs(&self, blobs: &[&Oid]) -> Result<()> {
        let input: String = blobs.iter().map(|oid| format!("{oid}\n")).collect();
        let output = run_with_input(&self.root, Query::CatFile, ["--batch"], input.as_bytes())?;
        let mut rest = &output[..];
        for oid in blobs {
            // Each begins with its hash, kind and length.
            let Some(end) = rest.iter().position(|&b| b == b'\n') else {
                break;
            };
            let head = String::from_utf8_lossy(&rest[..end]).into_owned();
            rest = &rest[end + 1..];
            let mut fields = head.split(' ');
            let (name, kind, length) = (fields.next(), fields.next(), fields.next());
            let Some(length) = length.and_then(|length| length.parse::<usize>().ok()) else {
                // Such as "missing".
                continue;
            };
            let Some(text) = rest.get(..length) else {
                break;
            };
            if name == Some(oid.as_str()) && kind == Some("blob") {
                self.answers.keep_blob(oid, text);
            }
            rest = rest.get(length + 1..).unwrap_or_default();
        }
        Ok(())
    }

    fn hash_files(&self, files: &[(&FileVersion, Stamp)]) -> Result<()> {
        let mut input = Vec::new();
        for (version, _) in files {
            input.extend_from_slice(version.path.as_bytes());
            input.push(b'\n');
        }
        let args = ["--stdin-paths"];
        let output = run_with_input(&self.root, Query::HashObject, args, &input)?;
        let hashes = output.split(|&b| b == b'\n').map(Oid::parse);
        for ((version, stamp), hash) in files.iter().zip(hashes) {
            if let Some(hash) = hash
                && self.stamp(version) == Some(*stamp)
            {
                self.answers.keep_hash(&version.path, *stamp, hash);
            }
        }
        Ok(())
    }

    /// When a file was written and how long it is. `None` if that was so
    /// recently that another edit could look the same.
    fn stamp(&self, version: &FileVersion) -> Option<Stamp> {
        const SURE: Duration = Duration::from_millis(100);
        let path = self.root.join(native_path(&version.path).ok()?);
        let data = std::fs::symlink_metadata(path).ok()?;
        let written = data.modified().ok()?;
        let age = SystemTime::now().duration_since(written).ok()?;
        (age > SURE).then_some((written, data.len()))
    }

    /// How many bytes [`Self::read`] would return, without reading them.
    pub fn size(&self, version: &FileVersion) -> Result<u64> {
        if version.mode == SUBMODULE {
            return Err(Error::Submodule(version.path.clone()));
        }
        match &version.content {
            Content::Blob(oid) => {
                let output = run(&self.root, Query::CatFile, ["-s", oid.as_str()])?;
                let size = str::from_utf8(&output).ok();
                let size = size.and_then(|size| size.trim().parse().ok());
                size.ok_or_else(|| Error::Parse {
                    command: Query::CatFile.name(),
                    detail: "expected a size".into(),
                })
            }
            Content::WorkTree { .. } => {
                let path = self.root.join(native_path(&version.path)?);
                let data = path.symlink_metadata().and_then(|data| {
                    match data.is_symlink() && version.mode != SYMLINK {
                        true => path.metadata(),
                        false => Ok(data),
                    }
                });
                let data = data.map_err(|source| match source.kind() {
                    std::io::ErrorKind::NotFound => Error::Stale(version.path.clone()),
                    _ => Error::Read {
                        path: version.path.clone(),
                        source,
                    },
                })?;
                Ok(data.len())
            }
        }
    }

    fn read_work_tree(&self, version: &FileVersion) -> Result<Vec<u8>> {
        let path = self.root.join(native_path(&version.path)?);
        // Git on Windows often checks symbolic links out as plain text files,
        // so look at the file itself rather than trusting the mode.
        let result = if version.mode == SYMLINK && path.is_symlink() {
            std::fs::read_link(path).map(link_text)
        } else {
            std::fs::read(path)
        };
        result.map_err(|source| match source.kind() {
            std::io::ErrorKind::NotFound => Error::Stale(version.path.clone()),
            _ => Error::Read {
                path: version.path.clone(),
                source,
            },
        })
    }

    /// Hashes working tree text the way Git would, including line ending and
    /// clean filters. Nothing is written to the object database.
    fn hash(&self, version: &FileVersion, text: &[u8]) -> Result<Oid> {
        let filter = if version.mode == SYMLINK {
            OsString::from("--no-filters")
        } else {
            let mut argument = OsString::from("--path=");
            argument.push(native_path(&version.path)?);
            argument
        };
        let output = run_with_input(
            &self.root,
            Query::HashObject,
            [OsString::from("--stdin"), filter],
            text,
        )?;
        parse_oid(Query::HashObject, &output)
    }

    fn rev_parse(&self, args: &[&str]) -> Result<Oid> {
        parse_oid(Query::RevParse, &run(&self.root, Query::RevParse, args)?)
    }
}

/// A folder as Git would name it, so that what is kept about it is found again
/// once it has a repository.
fn as_git_writes(folder: &Path) -> std::io::Result<PathBuf> {
    if cfg!(windows) {
        // The canonical form there is one that many programs do not accept.
        let folder = std::path::absolute(folder)?;
        let text = folder.to_string_lossy().replace('\\', "/");
        // Without the last slash, unless it is a whole drive.
        let short = text.trim_end_matches('/');
        return Ok(match short.ends_with(':') {
            true => format!("{short}/"),
            false => short.to_owned(),
        }
        .into());
    }
    folder.canonicalize()
}

fn same_folder(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

fn native_path(path: &RepoPath) -> Result<PathBuf> {
    path.to_path()
        .ok_or_else(|| Error::InvalidPath(path.clone()))
}

/// The target of a symbolic link as Git stores it.
fn link_text(target: PathBuf) -> Vec<u8> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        target.into_os_string().into_vec()
    }
    #[cfg(not(unix))]
    {
        target.to_string_lossy().replace('\\', "/").into_bytes()
    }
}

pub(crate) fn parse_oid(query: Query, output: &[u8]) -> Result<Oid> {
    Oid::parse(output.trim_ascii()).ok_or_else(|| Error::Parse {
        command: query.name(),
        detail: format!(
            "expected an object name, got {:?}",
            String::from_utf8_lossy(output)
        ),
    })
}
