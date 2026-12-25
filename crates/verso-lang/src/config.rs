use crate::Result;
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;

/// The configured language servers, in order of preference.
#[derive(Clone, Debug, Deserialize)]
pub struct Servers {
    #[serde(rename = "server")]
    servers: Vec<ServerConfig>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerConfig {
    pub name: String,
    /// A program on `PATH` or a full path. On Windows, include the extension
    /// for anything other than an `.exe`, such as `server.cmd`.
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// Files whose presence in a project's root suggests using this server.
    #[serde(default)]
    pub root_markers: Vec<String>,
    /// How long the server may stay silent after starting before it begins to
    /// report work. Silence for this long means there was nothing to do.
    #[serde(default = "default_settle_ms")]
    pub settle_ms: u64,
    /// File extensions for each LSP language identifier.
    pub languages: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub initialization_options: Option<Value>,
    /// Answers to the server's `workspace/configuration` requests.
    #[serde(default)]
    pub settings: Value,
}

fn default_settle_ms() -> u64 {
    500
}

impl Servers {
    pub fn builtin() -> Self {
        Self::parse(include_str!("../servers.toml")).expect("servers.toml is valid")
    }

    pub fn parse(text: &str) -> Result<Self> {
        Ok(toml::from_str(text)?)
    }

    /// Adds servers, which take precedence over ones with the same name and
    /// over ones for the same language.
    pub fn with(mut self, preferred: Self) -> Self {
        let known = |server: &ServerConfig| preferred.named(&server.name).is_some();
        self.servers.retain(|server| !known(server));
        let mut servers = preferred.servers;
        servers.append(&mut self.servers);
        Self { servers }
    }

    pub fn named(&self, name: &str) -> Option<&ServerConfig> {
        self.servers.iter().find(|server| server.name == name)
    }

    /// The servers that look relevant to the project at `root`.
    pub fn for_root(&self, root: &Path) -> impl Iterator<Item = &ServerConfig> {
        self.servers.iter().filter(move |server| {
            let mut markers = server.root_markers.iter();
            markers.any(|marker| root.join(marker).exists())
        })
    }
}

impl ServerConfig {
    /// The LSP language identifier for a file.
    pub fn language_of(&self, path: &Path) -> Option<&str> {
        let extension = path.extension()?.to_str()?;
        self.languages.iter().find_map(|(language, extensions)| {
            extensions
                .iter()
                .any(|known| known.eq_ignore_ascii_case(extension))
                .then_some(language.as_str())
        })
    }

    /// Looks up a dotted section name such as `editor.format`.
    pub(crate) fn section(&self, section: Option<&str>) -> Value {
        section
            .into_iter()
            .flat_map(|section| section.split('.'))
            .try_fold(&self.settings, |value, key| value.get(key))
            .cloned()
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_servers_cover_rust_and_cpp() {
        let servers = Servers::builtin();
        let language = |server, path| {
            let server: &ServerConfig = servers.named(server).unwrap();
            server.language_of(Path::new(path)).map(str::to_owned)
        };
        assert_eq!(language("rust-analyzer", "a/b.rs").as_deref(), Some("rust"));
        assert_eq!(language("clice", "Mesh.H").as_deref(), Some("cpp"));
        assert_eq!(language("clice", "df_de.ts"), None);
        assert_eq!(language("clice", "Makefile"), None);
    }

    #[test]
    fn servers_are_chosen_by_root_marker() {
        let dir = tempfile::tempdir().unwrap();
        let names = || {
            let servers = Servers::builtin();
            let found = servers.for_root(dir.path());
            found.map(|s| s.name.clone()).collect::<Vec<_>>()
        };
        assert!(names().is_empty());
        std::fs::write(dir.path().join("Cargo.toml"), "").unwrap();
        assert_eq!(names(), ["rust-analyzer"]);
    }
}
