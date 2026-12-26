//! Models that are called over the network, apart from the coding agent.
//!
//! There are two kinds of work. To write is to produce text. To decide is to
//! pick from answers that are known beforehand. Each can use another model.

mod openrouter;

pub use openrouter::OpenRouter;

/// What a model is needed for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Work {
    Write,
    Decide,
}

/// A secret that never shows up in messages or logs.
#[derive(Clone, PartialEq, Eq)]
pub struct Key(String);

impl Key {
    /// `None` if this cannot be a key, for example because text was pasted.
    pub fn new(text: &str) -> Option<Self> {
        let text = text.trim();
        let plain = !text.is_empty() && text.chars().all(|c| c.is_ascii_graphic());
        plain.then(|| Self(text.to_owned()))
    }

    /// The key itself, to store it or to sign in with it.
    pub fn reveal(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Key(hidden)")
    }
}

/// What the service says about a key. Amounts are in dollars.
#[derive(Clone, Debug, PartialEq)]
pub struct Account {
    /// The key with its middle left out.
    pub label: String,
    pub used_this_month: f64,
    /// `None` if the key has no limit of its own.
    pub left: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Model {
    pub id: String,
    pub name: String,
    /// Dollars for a million tokens read and written, if they are fixed.
    pub price: Option<(f64, f64)>,
}

#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum Error {
    #[error("The key is not accepted")]
    Refused,
    #[error("This key manages other keys and cannot run models")]
    ManagementKey,
    #[error("{0}")]
    Failed(String),
}
