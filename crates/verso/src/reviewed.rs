//! Which changes the reader has marked as reviewed.
//!
//! A mark belongs to the content of a change and the function around it, not
//! to line numbers. So it survives edits elsewhere in the file, and an edit to
//! the same function opens the change again.

use crate::project::Looked;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Marks not seen for this long are for work that is long finished.
const KEEP: Duration = Duration::from_secs(180 * 24 * 60 * 60);

/// Identifies a change, or a version of a file, by its content.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Fingerprint(u128);

impl std::fmt::Display for Fingerprint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:032x}", self.0)
    }
}

impl Fingerprint {
    /// FNV-1a, because the value is stored and must never change its meaning.
    pub fn new<'a>(parts: impl IntoIterator<Item = &'a [u8]>) -> Self {
        let mut hash: u128 = 0x6c62272e07bb014262b821756295c58d;
        let mut add = |byte: u8| {
            hash ^= u128::from(byte);
            hash = hash.wrapping_mul(0x0000000001000000000000000000013b);
        };
        for part in parts {
            part.iter().copied().for_each(&mut add);
            // Moving text from one part to the next must matter.
            (part.len() as u64)
                .to_le_bytes()
                .into_iter()
                .for_each(&mut add);
        }
        Self(hash)
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Stored {
    /// When each mark was made, in seconds since 1970.
    marks: BTreeMap<String, u64>,
    #[serde(default)]
    looked: Looked,
}

/// The marks of one repository. All its worktrees share them, so that what was
/// reviewed in one is not new once it was merged in another.
#[derive(Clone, Default)]
pub struct Reviewed {
    /// `None` keeps them in memory, for tests.
    path: Option<PathBuf>,
    stored: Stored,
}

fn now() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |since| since.as_secs())
}

impl Reviewed {
    /// Reads the marks kept in `directory` for the repository whose first
    /// worktree is at `root`.
    pub fn open(directory: Option<&Path>, root: &Path) -> Self {
        let name = Fingerprint::new([root.as_os_str().as_encoded_bytes()]);
        let path = directory.map(|directory| directory.join(format!("{name}.json")));
        let mut this = Self {
            path,
            stored: Stored::default(),
        };
        this.read_again();
        this
    }

    /// Takes in what was marked in other worktrees.
    pub fn read_again(&mut self) {
        let text = self.path.as_ref().and_then(|path| std::fs::read(path).ok());
        let stored = text.and_then(|text| serde_json::from_slice::<Stored>(&text).ok());
        if let Some(mut stored) = stored {
            let oldest = now().saturating_sub(KEEP.as_secs());
            stored.marks.retain(|_, made| *made >= oldest);
            self.stored = stored;
        }
    }

    pub fn looked(&self) -> &Looked {
        &self.stored.looked
    }

    /// Notes that everything on a branch was looked at up to a commit.
    pub fn set_looked(&mut self, branch: &str, commit: &str) -> std::io::Result<()> {
        if self
            .stored
            .looked
            .get(branch)
            .is_some_and(|at| at == commit)
        {
            return Ok(());
        }
        self.read_again();
        let looked = &mut self.stored.looked;
        looked.insert(branch.to_owned(), commit.to_owned());
        self.write()
    }

    pub fn contains(&self, change: Fingerprint) -> bool {
        self.stored.marks.contains_key(&change.to_string())
    }

    /// Fails if the mark cannot be kept for next time.
    pub fn set(
        &mut self,
        changes: impl IntoIterator<Item = Fingerprint>,
        reviewed: bool,
    ) -> std::io::Result<()> {
        self.read_again();
        for change in changes {
            let key = change.to_string();
            if reviewed {
                self.stored.marks.insert(key, now());
            } else {
                self.stored.marks.remove(&key);
            }
        }
        self.write()
    }

    fn write(&self) -> std::io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        if let Some(directory) = path.parent() {
            std::fs::create_dir_all(directory)?;
        }
        let temporary = path.with_extension("new");
        std::fs::write(&temporary, serde_json::to_vec(&self.stored)?)?;
        std::fs::rename(temporary, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_are_kept_per_repository() {
        let directory = tempfile::tempdir().unwrap();
        let open = |root| Reviewed::open(Some(directory.path()), Path::new(root));
        let change = Fingerprint::new([&b"a"[..], b"b"]);
        assert_ne!(change, Fingerprint::new([&b"ab"[..], b""]));
        open("/one").set([change], true).unwrap();
        assert!(open("/one").contains(change));
        assert!(!open("/two").contains(change));
        open("/one").set([change], false).unwrap();
        assert!(!open("/one").contains(change));
    }

    #[test]
    fn worktrees_do_not_undo_each_others_marks() {
        let directory = tempfile::tempdir().unwrap();
        let open = || Reviewed::open(Some(directory.path()), Path::new("/one"));
        let [a, b] = [&b"a"[..], b"b"].map(|text| Fingerprint::new([text]));
        let (mut one, mut two) = (open(), open());
        one.set([a], true).unwrap();
        two.set([b], true).unwrap();
        two.set_looked("main", "abc").unwrap();
        one.read_again();
        assert!(one.contains(a) && one.contains(b));
        assert_eq!(one.looked()["main"], "abc");
    }
}
