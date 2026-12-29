//! The files that open chats are kept in. Several Versos can have the same
//! folder open, so each chat belongs to the one that locked it.

use std::collections::HashMap;
use std::fs::{File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use verso_agent::Conversation;

/// Where the chats of one repository are kept, each in a file of its own.
pub(crate) struct Folder {
    path: PathBuf,
    /// Starts the names of all files for this repository.
    name: String,
    /// The locks of the chats that are open here, by their files.
    held: HashMap<PathBuf, Held>,
}

/// The chats that were open when Verso was closed.
#[derive(Default)]
pub(crate) struct Restored {
    pub chats: Vec<(PathBuf, Conversation)>,
    /// Which of them was shown.
    pub current: usize,
    /// How many another Verso has open.
    pub elsewhere: usize,
}

/// The lock of a chat.
pub(crate) struct Held(File);

impl Drop for Held {
    fn drop(&mut self) {
        // Closing the file is not enough while a program is being started, as
        // that has a copy of it for a moment.
        let _ = self.0.unlock();
    }
}

fn open_lock(path: &Path) -> io::Result<File> {
    // Windows does not lock files that are only open for appending.
    let mut options = File::options();
    options.create(true).write(true).truncate(false).open(path)
}

impl Folder {
    pub fn new(path: PathBuf, name: String) -> Self {
        Self {
            path,
            name,
            held: HashMap::new(),
        }
    }

    /// Lets no other Verso take chats while the result lives. Without it, the
    /// locks could be deleted by one that others are about to take.
    fn alone(&self) -> io::Result<Held> {
        std::fs::create_dir_all(&self.path)?;
        let file = open_lock(&self.path.join(format!("{}.all", self.name)))?;
        file.lock()?;
        Ok(Held(file))
    }

    /// Takes a chat, unless it is open already, here or elsewhere.
    fn take(&mut self, file: &Path) -> bool {
        if self.held.contains_key(file) {
            return false;
        }
        // Where files cannot be locked, only this Verso is looked after.
        if let Ok(lock) = open_lock(&file.with_extension("lock")) {
            if matches!(lock.try_lock(), Err(TryLockError::WouldBlock)) {
                return false;
            }
            self.held.insert(file.to_owned(), Held(lock));
        }
        true
    }

    /// Lets others have a chat once the result is dropped.
    pub fn give_up(&mut self, file: &Path) -> Option<Held> {
        self.held.remove(file)
    }

    /// The files of the open chats with this ending, oldest first.
    fn files(&self, ending: &str) -> Vec<PathBuf> {
        let entries = std::fs::read_dir(&self.path).into_iter().flatten();
        let files = entries.filter_map(|entry| {
            let path = entry.ok()?.path();
            Some((self.number_before(&path, ending)?, path))
        });
        let mut files: Vec<_> = files.collect();
        files.sort();
        files.into_iter().map(|(_, path)| path).collect()
    }

    /// A file for a new chat, which comes after all others.
    pub fn new_file(&mut self) -> PathBuf {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        self.file_from(now.map_or(0, |now| now.as_nanos()))
    }

    /// A file for a new chat with this number, or the next one that is free.
    pub fn file_from(&mut self, mut number: u128) -> PathBuf {
        let _alone = self.alone();
        loop {
            let file = self.path.join(format!("{}-{number}.json", self.name));
            if !file.exists() && self.take(&file) {
                return file;
            }
            number += 1;
        }
    }

    /// The number that says where a chat belongs in the order.
    pub fn number(&self, path: &Path) -> Option<u128> {
        self.number_before(path, ".json")
    }

    fn number_before(&self, path: &Path, ending: &str) -> Option<u128> {
        let name = path.file_name()?.to_str()?;
        let number = name.strip_prefix(&self.name)?.strip_suffix(ending)?;
        match number.strip_prefix('-') {
            Some(number) => number.parse().ok(),
            // From before there could be several.
            None => number.is_empty().then_some(0),
        }
    }

    /// Names the file of the chat that was shown last.
    pub fn current(&self) -> PathBuf {
        self.path.join(format!("{}.current", self.name))
    }

    /// Takes all chats that no other Verso has open. Returns their files, and
    /// those of the others.
    fn take_all(&mut self) -> (Vec<PathBuf>, Vec<PathBuf>) {
        let alone = self.alone();
        let files = self.files(".json");
        let taken = files.into_iter().partition(|file| self.take(file));
        for lock in self.files(".lock") {
            if alone.is_err() || lock.with_extension("json").exists() {
                continue;
            }
            // Its chat is gone, or not saved yet if somebody holds it.
            if open_lock(&lock).is_ok_and(|file| Held(file).0.try_lock().is_ok()) {
                // The next start tries again if this fails.
                let _ = std::fs::remove_file(lock);
            }
        }
        taken
    }

    /// Reads the chats that were open, and takes them.
    pub fn restore(&mut self) -> Restored {
        let (files, others) = self.take_all();
        let mut chats: Vec<_> = std::thread::scope(|scope| {
            let read = files.into_iter().map(|file| {
                scope.spawn(move || {
                    let talk = crate::agent::read(&file)?;
                    Some((file, talk.restored()))
                })
            });
            let read: Vec<_> = read.collect();
            let read = read.into_iter();
            read.filter_map(|chat| chat.join().ok().flatten()).collect()
        });
        // One is enough to begin a chat with.
        let mut spare = chats.iter().all(|(_, talk)| talk.is_blank());
        chats.retain(|(file, talk)| {
            let keep = !talk.is_blank() || std::mem::take(&mut spare);
            if !keep {
                // It only comes back once more if this fails.
                let _ = std::fs::remove_file(file);
                self.give_up(file);
            }
            keep
        });
        let current = std::fs::read_to_string(self.current()).unwrap_or_default();
        let shown = |(file, _): &(PathBuf, _)| file.file_name() == Path::new(&current).file_name();
        let index = chats.iter().position(shown);
        let others = others.iter().filter_map(crate::agent::read);
        Restored {
            current: index.unwrap_or(chats.len().saturating_sub(1)),
            chats,
            elsewhere: others.filter(|talk| !talk.is_blank()).count(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keep(file: &Path, text: &str) {
        let mut talk = Conversation::default();
        talk.draft = text.into();
        std::fs::write(file, serde_json::to_vec(&talk).unwrap()).unwrap();
    }

    fn drafts(restored: &Restored) -> Vec<&str> {
        let chats = restored.chats.iter();
        chats.map(|(_, talk)| &*talk.draft).collect()
    }

    #[test]
    fn open_chats_are_found_again() {
        let directory = tempfile::tempdir().unwrap();
        let folder = || Folder::new(directory.path().into(), "abc".into());
        let new = folder().new_file();
        keep(&new, "newest");
        keep(&directory.path().join("abc-5.json"), "");
        keep(&directory.path().join("abc-7.json"), "newer");
        keep(&directory.path().join("abc.json"), "oldest");
        keep(&directory.path().join("abcd.json"), "other repository");
        let all = ["oldest", "newer", "newest"];
        let found = folder().restore();
        assert_eq!((drafts(&found), found.current), (all.to_vec(), 2));
        std::fs::write(folder().current(), "abc-7.json").unwrap();
        let found = folder().restore();
        assert_eq!((drafts(&found), found.current), (all.to_vec(), 1));
        assert!(!directory.path().join("abc-5.json").exists());
    }

    #[test]
    fn a_chat_is_only_open_in_one_verso() {
        let directory = tempfile::tempdir().unwrap();
        let folder = || Folder::new(directory.path().into(), "abc".into());
        let path = |name: &str| directory.path().join(name);
        keep(&path("abc.json"), "oldest");
        keep(&path("abc-7.json"), "first");
        let mut first = folder();
        assert_eq!(drafts(&first.restore()), ["oldest", "first"]);

        let mut second = folder();
        let restored = second.restore();
        assert_eq!((restored.chats.len(), restored.elsewhere), (0, 2));
        // Not even one that is not saved yet, or was closed just now.
        let new = second.file_from(7);
        assert_eq!(new, path("abc-8.json"));
        assert_eq!(first.file_from(7), path("abc-9.json"));
        let closing = first.give_up(&path("abc-9.json"));
        assert_eq!(second.file_from(9), path("abc-10.json"));
        drop(closing);
        keep(&new, "second");

        // A third one gets what the first had, but nothing of the second.
        drop(first);
        let mut third = folder();
        let restored = third.restore();
        assert_eq!(drafts(&restored), ["oldest", "first"]);
        assert_eq!(restored.elsewhere, 1);
        assert!(!path("abc-9.lock").exists() && path("abc-10.lock").exists());

        drop((second, third));
        assert_eq!(drafts(&folder().restore()), ["oldest", "first", "second"]);
    }
}
