//! The models and shaders. The program has them in itself. With the folder of
//! this crate in `VERSO_VERS`, they are read from there instead, so that
//! changes show without building or starting Verso again.

use rust_embed::Embed;
use std::borrow::Cow;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};

#[derive(Embed)]
#[folder = "models/"]
#[prefix = "models/"]
struct Models;

#[derive(Embed)]
#[folder = "shaders/"]
#[prefix = "shaders/"]
struct Shaders;

/// Where they come from. By default from the program.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Files(Option<PathBuf>);

impl Files {
    /// From the folder that the user has set, if there is one.
    pub fn new() -> Self {
        Self(std::env::var_os("VERSO_VERS").map(PathBuf::from))
    }

    pub fn from_folder(folder: &Path) -> Self {
        Self(Some(folder.to_owned()))
    }

    pub fn can_change(&self) -> bool {
        self.0.is_some()
    }

    /// Changes whenever a file does. Looks at all of them, but not into them.
    pub fn stamp(&self) -> u64 {
        let Some(folder) = &self.0 else {
            return 0;
        };
        let mut all = Vec::new();
        let mut folders = vec![folder.join("models"), folder.join("shaders")];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
                let path = entry.path();
                let Ok(data) = path.metadata() else {
                    continue;
                };
                if data.is_dir() {
                    folders.push(path);
                } else if path
                    .extension()
                    .is_some_and(|kind| kind == "glb" || kind == "wgsl" || kind == "toml")
                {
                    all.push((path, data.modified().ok(), data.len()));
                }
            }
        }
        all.sort();
        let mut hasher = DefaultHasher::new();
        all.hash(&mut hasher);
        hasher.finish()
    }

    /// Such as `models/catalog.toml`.
    pub fn read(&self, name: &str) -> Option<Cow<'static, [u8]>> {
        if let Some(folder) = &self.0
            && let Ok(bytes) = std::fs::read(folder.join(name))
        {
            return Some(bytes.into());
        }
        let file = Models::get(name).or_else(|| Shaders::get(name));
        file.map(|file| file.data)
    }

    /// The code of a shader with what all of them share, and in which line that
    /// begins.
    pub fn shader(&self, name: &str) -> (String, u32) {
        let [own, common] = [name, "common"].map(|name| {
            let bytes = self.read(&format!("shaders/{name}.wgsl"));
            String::from_utf8_lossy(&bytes.unwrap_or_default()).into_owned()
        });
        let line = own.matches('\n').count() as u32 + 2;
        (format!("{own}\n{common}"), line)
    }
}
