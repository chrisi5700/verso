//! Where the lines of a program that runs are in files that were edited since
//! it was built.

use crate::runs::lock;
use similar::{Algorithm, DiffTag, capture_diff_slices_deadline};
use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use verso_debug::{At, Marks};

/// How long a file may be compared.
const PATIENCE: Duration = Duration::from_millis(50);

/// What the files looked like when a program was built.
pub(crate) struct Sources {
    since: SystemTime,
    files: Mutex<HashMap<PathBuf, Source>>,
}

struct Source {
    /// `None` if it had changed before anyone looked. Its lines stay as they
    /// are then.
    built: Option<String>,
    now: Option<Arc<String>>,
    /// The lines that differ, before and after.
    changes: Vec<(Range<usize>, Range<usize>)>,
}

/// Which lines differ.
fn compare(old: &str, new: &str) -> Vec<(Range<usize>, Range<usize>)> {
    let old: Vec<_> = old.lines().collect();
    let new: Vec<_> = new.lines().collect();
    let until = Some(Instant::now() + PATIENCE);
    let all = capture_diff_slices_deadline(Algorithm::Myers, &old, &new, until);
    let changes = all.iter().filter(|change| change.tag() != DiffTag::Equal);
    changes
        .map(|change| (change.old_range(), change.new_range()))
        .collect()
}

/// Where a line is on the other side. One that is gone is where its
/// replacement is, or what came after it.
fn follow<'a>(
    line: usize,
    changes: impl Iterator<Item = (&'a Range<usize>, &'a Range<usize>)>,
) -> usize {
    let mut found = line;
    for (from, to) in changes {
        if line < from.start {
            break;
        }
        found = match line < from.end {
            true => to.start + (line - from.start).min(to.len().saturating_sub(1)),
            false => to.end + (line - from.end),
        };
    }
    found
}

impl Sources {
    /// For a program that is built from the files as they are now.
    pub fn new() -> Self {
        Self {
            since: SystemTime::now(),
            files: Mutex::default(),
        }
    }

    /// Takes in a file, and its text if that may differ from the saved one.
    pub fn see(&self, path: &Path, now: Option<&Arc<String>>) {
        let mut files = lock(&self.files);
        let source = files.entry(path.to_owned()).or_insert_with(|| {
            let changed = path.metadata().and_then(|data| data.modified());
            let same = changed.is_ok_and(|changed| changed <= self.since);
            Source {
                built: same.then(|| std::fs::read_to_string(path).ok()).flatten(),
                now: None,
                changes: Vec::new(),
            }
        });
        let (Some(now), Some(built)) = (now, &source.built) else {
            return;
        };
        if !source
            .now
            .as_ref()
            .is_some_and(|known| Arc::ptr_eq(known, now))
        {
            source.changes = compare(built, now);
            source.now = Some(now.clone());
        }
    }

    /// Where a line of the program is in the file now.
    pub fn now(&self, path: &Path, line: usize) -> usize {
        let files = lock(&self.files);
        let changes = files.get(path).into_iter().flat_map(|file| &file.changes);
        follow(line, changes.map(|(old, new)| (old, new)))
    }

    /// Where a line of the file was when the program was built.
    pub fn built(&self, path: &Path, line: usize) -> usize {
        let files = lock(&self.files);
        let changes = files.get(path).into_iter().flat_map(|file| &file.changes);
        follow(line, changes.map(|(old, new)| (new, old)))
    }

    /// The breakpoints with their lines in the program.
    pub fn built_marks(&self, mut marks: Marks) -> Marks {
        for breakpoint in &mut marks.breakpoints {
            if let At::Line { path, line } = &mut breakpoint.at {
                *line = self.built(path, *line);
            }
        }
        marks
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_found_on_both_sides() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a");
        std::fs::write(&path, "a\nb\nc\nd\ne\n").unwrap();
        std::thread::sleep(Duration::from_millis(20));
        let sources = Sources::new();
        sources.see(&path, None);
        assert_eq!((sources.now(&path, 3), sources.built(&path, 3)), (3, 3));
        // Two lines above, one changed, and one gone.
        let text = Arc::new("x\ny\na\nB\nd\ne\n".to_owned());
        sources.see(&path, Some(&text));
        let now: Vec<_> = (0..5).map(|line| sources.now(&path, line)).collect();
        assert_eq!((now[0], now[1], now[3], now[4]), (2, 3, 4, 5));
        let built: Vec<_> = (2..6).map(|line| sources.built(&path, line)).collect();
        assert_eq!(built, [0, 1, 3, 4]);
        // Without the text that was built there is nothing to compare.
        let late = folder.path().join("b");
        std::fs::write(&late, "new\n").unwrap();
        let sources = Sources {
            since: SystemTime::UNIX_EPOCH,
            files: Mutex::default(),
        };
        sources.see(&late, Some(&text));
        assert_eq!(sources.now(&late, 3), 3);
    }
}
