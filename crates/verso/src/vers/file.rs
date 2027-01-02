//! Reads and writes `.vers` files. Several windows and Versos can have the same
//! one, so every change reads it again first.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use verso_vers::{Catalog, Home};

/// Tells whether a file is still the one that was read.
pub type Stamp = (SystemTime, u64);

pub fn now() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.unwrap_or_default().as_secs()
}

pub fn stamp(path: &Path) -> Option<Stamp> {
    let data = path.metadata().ok()?;
    Some((data.modified().ok()?, data.len()))
}

pub fn read(path: &Path, catalog: &Catalog) -> Result<(Home, Option<Stamp>), String> {
    // Before the text, so that a change in between is not missed.
    let stamp = stamp(path);
    let text = std::fs::read_to_string(path).map_err(|error| error.to_string())?;
    Ok((Home::read(&text, catalog, now())?, stamp))
}

/// Changes the file while no other Verso does. Nothing is written if `change`
/// fails. `locks` is where the lock is kept, as it must not lie beside the
/// user's file.
pub fn change<R>(
    path: &Path,
    locks: Option<&Path>,
    catalog: &Catalog,
    change: impl FnOnce(&mut Home) -> Result<R, String>,
) -> Result<(Home, Option<Stamp>, R), String> {
    let lock = locks.map(lock).transpose().map_err(|e| e.to_string())?;
    let (mut home, _) = read(path, catalog)?;
    let result = change(&mut home)?;
    write(path, &home.text()).map_err(|error| error.to_string())?;
    let stamp = stamp(path);
    if let Some(lock) = lock {
        // Closing it is not enough while a program is being started.
        let _ = lock.unlock();
    }
    Ok((home, stamp, result))
}

fn lock(folder: &Path) -> std::io::Result<File> {
    std::fs::create_dir_all(folder)?;
    let mut options = File::options();
    options.create(true).write(true).truncate(false);
    let file = options.open(folder.join("vers.lock"))?;
    file.lock()?;
    Ok(file)
}

/// Replaces the file in one step, so that a crash cannot leave half of it.
fn write(path: &Path, text: &str) -> std::io::Result<()> {
    // It may be a link to where it is synchronized.
    let path = path.canonicalize()?;
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(".new");
    let new: PathBuf = path.with_file_name(name);
    std::fs::write(&new, text)?;
    std::fs::rename(new, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_keep_what_others_wrote() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("home.vers");
        std::fs::write(&path, "timber = 5\n").unwrap();
        let catalog = verso_vers::catalog(&Default::default()).unwrap();
        let (first, _) = read(&path, &catalog).unwrap();
        let locks = folder.path().join("locks");
        let add = |by: u64| {
            change(&path, Some(&locks), &catalog, |home| {
                home.timber += by;
                Ok(())
            })
        };
        add(1).unwrap();
        let (home, stamp, ()) = add(2).unwrap();
        assert_eq!((first.timber, home.timber), (5, 8));
        assert_eq!(read(&path, &catalog).unwrap(), (home, stamp));

        let text = std::fs::read_to_string(&path).unwrap();
        let failed = change(&path, Some(&locks), &catalog, |home| {
            home.timber = 0;
            Err::<(), _>("no".to_owned())
        });
        assert!(failed.is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);

        // What cannot be read is not written over.
        std::fs::write(&path, "timber = [").unwrap();
        assert!(add(1).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "timber = [");
    }
}
