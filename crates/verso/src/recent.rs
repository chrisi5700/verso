//! The folders that were opened last, for the menu.

use crate::settings;
use gpui::{App, Global};
use std::path::{Path, PathBuf};

/// More would make the menu hard to read.
const MOST: usize = 10;

#[derive(Default)]
struct Recent {
    /// `None` keeps them in memory, for tests.
    file: Option<PathBuf>,
    /// The last one comes first.
    folders: Vec<PathBuf>,
}

impl Global for Recent {}

/// Must be called after the settings are there.
pub fn init(cx: &mut App) {
    // Tests keep nothing.
    let directory = settings::path(cx).and(dirs::data_local_dir());
    let file = directory.map(|directory| directory.join("verso").join("recent.json"));
    cx.set_global(Recent::open(file));
}

pub fn folders(cx: &App) -> &[PathBuf] {
    &cx.global::<Recent>().folders
}

/// Puts a folder first.
pub fn add(folder: &Path, cx: &mut App) {
    cx.global_mut::<Recent>().change(folder, true);
}

pub fn remove(folder: &Path, cx: &mut App) {
    cx.global_mut::<Recent>().change(folder, false);
}

/// The path as the menu shows it.
pub fn label(folder: &Path) -> String {
    let home = dirs::home_dir();
    let inside = home.and_then(|home| Some(folder.strip_prefix(home).ok()?.to_owned()));
    match inside {
        Some(inside) if inside.as_os_str().is_empty() => "~".into(),
        Some(inside) => Path::new("~").join(inside).display().to_string(),
        None => folder.display().to_string(),
    }
}

impl Recent {
    fn open(file: Option<PathBuf>) -> Self {
        let mut this = Self {
            file,
            folders: Vec::new(),
        };
        this.read_again();
        this
    }

    /// Takes in what other windows of Verso opened.
    fn read_again(&mut self) {
        let text = self.file.as_ref().and_then(|file| std::fs::read(file).ok());
        if let Some(folders) = text.and_then(|text| serde_json::from_slice(&text).ok()) {
            self.folders = folders;
        }
    }

    fn change(&mut self, folder: &Path, add: bool) {
        self.read_again();
        self.folders.retain(|other| other != folder);
        // The file can only hold paths that are text.
        if add && folder.to_str().is_some() {
            self.folders.insert(0, folder.to_owned());
            self.folders.truncate(MOST);
        }
        // Without it, the menu only knows less next time.
        let _ = self.write();
    }

    fn write(&self) -> std::io::Result<()> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        if let Some(directory) = file.parent() {
            std::fs::create_dir_all(directory)?;
        }
        let temporary = file.with_extension("new");
        std::fs::write(&temporary, serde_json::to_vec(&self.folders)?)?;
        std::fs::rename(temporary, file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_folders_are_kept_once_each() {
        let directory = tempfile::tempdir().unwrap();
        let open = || Recent::open(Some(directory.path().join("verso").join("recent.json")));
        let (mut one, mut two) = (open(), open());
        one.change(Path::new("/a"), true);
        two.change(Path::new("/b"), true);
        one.change(Path::new("/a"), true);
        assert_eq!(open().folders, [Path::new("/a"), Path::new("/b")]);
        two.change(Path::new("/a"), false);
        assert_eq!(open().folders, [Path::new("/b")]);
        for index in 0..20 {
            one.change(Path::new(&format!("/{index}")), true);
        }
        let folders = open().folders;
        assert_eq!((folders.len(), &*folders[0]), (MOST, Path::new("/19")));
    }

    #[test]
    fn folders_at_home_are_short() {
        let home = dirs::home_dir().unwrap();
        assert_eq!(label(&home), "~");
        let inside = Path::new("~").join("code");
        assert_eq!(label(&home.join("code")), inside.display().to_string());
    }
}
