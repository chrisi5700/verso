use crate::{Error, Oid, Result};
use verso_core::RepoPath;

/// A summary of the working tree.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    /// The current commit, or `None` before the first one.
    pub head: Option<Oid>,
    /// The current branch, or `None` when HEAD is detached.
    pub branch: Option<String>,
    pub tracked: Vec<StatusEntry>,
    pub untracked: Vec<RepoPath>,
    pub conflicted: Vec<RepoPath>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusEntry {
    pub path: RepoPath,
    /// The earlier path of a renamed or copied file.
    pub original: Option<RepoPath>,
    pub staged: bool,
    pub unstaged: bool,
}

pub(crate) fn parse(output: &[u8]) -> Result<Status> {
    let mut status = Status::default();
    let mut records = output.split(|&b| b == 0).filter(|r| !r.is_empty());
    while let Some(record) = records.next() {
        let invalid = || Error::Parse {
            command: "status",
            detail: String::from_utf8_lossy(record).into_owned(),
        };
        // The path is always last and may contain spaces.
        let field = |count: usize, at: usize| record.splitn(count, |&b| b == b' ').nth(at);
        let path = |count| {
            field(count, count - 1)
                .map(RepoPath::new)
                .ok_or_else(invalid)
        };
        match record[0] {
            b'#' => parse_header(record, &mut status),
            b'?' => status.untracked.push(path(2)?),
            b'u' => status.conflicted.push(path(11)?),
            kind @ (b'1' | b'2') => {
                let &[staged, unstaged] = field(3, 1).ok_or_else(invalid)? else {
                    return Err(invalid());
                };
                let (path, original) = if kind == b'2' {
                    let original = records.next().ok_or_else(invalid)?;
                    (path(10)?, Some(RepoPath::new(original)))
                } else {
                    (path(9)?, None)
                };
                status.tracked.push(StatusEntry {
                    path,
                    original,
                    staged: staged != b'.',
                    unstaged: unstaged != b'.',
                });
            }
            _ => return Err(invalid()),
        }
    }
    Ok(status)
}

fn parse_header(record: &[u8], status: &mut Status) {
    if let Some(oid) = record.strip_prefix(b"# branch.oid ") {
        status.head = Oid::parse(oid);
    } else if let Some(name) = record.strip_prefix(b"# branch.head ")
        && name != b"(detached)"
    {
        status.branch = Some(String::from_utf8_lossy(name).into_owned());
    }
}
