use crate::command::{Query, run, run_with_input};
use crate::{ChangeSet, Content, Error, FileVersion, Oid, Result, Status, diff, status};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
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

/// A working tree and the repository it belongs to.
#[derive(Clone, Debug)]
pub struct Repository {
    root: PathBuf,
}

impl Repository {
    /// Finds the working tree containing `path`.
    pub fn discover(path: &Path) -> Result<Self> {
        let mut root = run(path, Query::RevParse, ["--show-toplevel"])?;
        root.pop_if(|byte| *byte == b'\n');
        let root = RepoPath::new(root);
        match root.to_path() {
            Some(root) => Ok(Self { root }),
            None => Err(Error::InvalidPath(root)),
        }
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

    /// The commit where `a` and `b` diverged.
    pub fn merge_base(&self, a: &Oid, b: &Oid) -> Result<Oid> {
        let output = run(&self.root, Query::MergeBase, [a.as_str(), b.as_str()])?;
        parse_oid(Query::MergeBase, &output)
    }

    pub fn status(&self) -> Result<Status> {
        let output = run(
            &self.root,
            Query::Status,
            [
                "--porcelain=v2",
                "-z",
                "--branch",
                "--untracked-files=all",
                "--find-renames",
            ],
        )?;
        status::parse(&output)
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
            Content::Blob(oid) => run(&self.root, Query::CatFile, ["blob", oid.as_str()]),
            Content::WorkTree { compared } => {
                let text = self.read_work_tree(version)?;
                if let Some(compared) = compared
                    && self.hash(version, &text)? != *compared
                {
                    return Err(Error::Stale(version.path.clone()));
                }
                Ok(text)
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
