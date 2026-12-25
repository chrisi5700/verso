//! Notices changes to the repository, so that Git need not be asked all the
//! time.

use futures::channel::mpsc;
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use verso_core::RepoPath;

pub struct Watch {
    watcher: RecommendedWatcher,
    root: PathBuf,
    watched: HashSet<PathBuf>,
}

/// Linux has to be told about every folder, which would be wasteful for build
/// output. Elsewhere one watch covers everything.
const EACH_FOLDER: bool = cfg!(target_os = "linux");

impl Watch {
    /// Calls for attention through the returned channel. Several changes may
    /// be reported as one.
    pub fn new(root: &Path) -> notify::Result<(Self, mpsc::Receiver<()>)> {
        let (mut sender, receiver) = mpsc::channel(0);
        let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            let matters = match &event {
                Ok(event) => {
                    !matches!(event.kind, EventKind::Access(_))
                        && !event.paths.iter().all(|path| is_noise(path))
                }
                // Something was missed, so look again.
                Err(_) => true,
            };
            if matters {
                // A full channel already calls for attention.
                let _ = sender.try_send(());
            }
        })?;
        let mut watch = Self {
            watcher,
            root: root.to_owned(),
            watched: HashSet::new(),
        };
        if EACH_FOLDER {
            // The first is needed for new files, the others for commits,
            // staging and switching branches.
            for folder in ["", ".git", ".git/refs/heads"] {
                watch.add(root.join(folder));
            }
        } else {
            watch.watcher.watch(root, RecursiveMode::Recursive)?;
        }
        Ok((watch, receiver))
    }

    fn add(&mut self, folder: PathBuf) {
        // A folder may be gone by now or be one too many for the system. The
        // regular check covers for that.
        if !self.watched.contains(&folder)
            && self
                .watcher
                .watch(&folder, RecursiveMode::NonRecursive)
                .is_ok()
        {
            self.watched.insert(folder);
        }
    }

    /// Watches the folders of these files too.
    pub fn follow<'a>(&mut self, files: impl Iterator<Item = &'a RepoPath>) {
        if !EACH_FOLDER {
            return;
        }
        let mut last = Vec::new();
        for file in files {
            let path = file.as_bytes();
            let end = path.iter().rposition(|&byte| byte == b'/').unwrap_or(0);
            if last == path[..end] {
                continue;
            }
            last = path[..end].to_vec();
            let mut folder = file.to_path();
            while let Some(parent) = folder.as_deref().and_then(Path::parent) {
                if parent.as_os_str().is_empty() {
                    break;
                }
                self.add(self.root.join(parent));
                folder = Some(parent.to_owned());
            }
        }
    }
}

/// Git's own working files change even when nothing did, and looking at the
/// repository must not be what causes the next look.
fn is_noise(path: &Path) -> bool {
    let mut parts = path.components().map(|part| part.as_os_str());
    let Some(_) = parts.find(|part| *part == ".git") else {
        return false;
    };
    let first = parts.next();
    first.is_some_and(|name| name == "objects" || name == "logs")
        || path
            .extension()
            .is_some_and(|extension| extension == "lock")
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;
    use std::sync::mpsc as std_mpsc;
    use std::time::Duration;

    #[test]
    fn edits_commits_and_new_files_are_noticed() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        for folder in ["src/deep", "target", ".git/refs/heads", ".git/objects"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        std::fs::write(root.join("src/deep/a.rs"), "").unwrap();
        let (mut watch, receiver) = Watch::new(&root).unwrap();
        watch.follow([RepoPath::new("src/deep/a.rs")].iter());
        let (sender, noticed) = std_mpsc::channel();
        std::thread::spawn(move || {
            let forward = receiver.for_each(|()| {
                // Fails when the test has ended.
                let _ = sender.send(());
                std::future::ready(())
            });
            futures::executor::block_on(forward);
        });
        let quiet = || while noticed.recv_timeout(Duration::from_millis(150)).is_ok() {};
        for file in [
            "src/deep/a.rs",
            "src/new.rs",
            "top",
            ".git/HEAD",
            ".git/refs/heads/x",
        ] {
            quiet();
            std::fs::write(root.join(file), "x").unwrap();
            assert!(
                noticed.recv_timeout(Duration::from_secs(5)).is_ok(),
                "{file}"
            );
        }
        quiet();
        std::fs::write(root.join(".git/index.lock"), "x").unwrap();
        assert!(noticed.recv_timeout(Duration::from_millis(300)).is_err());
    }
}
