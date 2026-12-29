//! Models that are called over the network, apart from the coding agent.
//!
//! There are two kinds of work. To write is to produce text. To decide is to
//! pick from answers that are known beforehand. Each can use another model.

mod openrouter;
mod price;

pub use openrouter::OpenRouter;
pub use price::{Price, Prices, Rates};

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

/// What a model answered, and what that cost in dollars.
#[derive(Clone, Debug, PartialEq)]
pub struct Answer<T> {
    pub value: T,
    pub cost: f64,
}

/// What a single request took.
#[derive(Clone, Debug, PartialEq)]
pub struct Usage {
    /// What OpenRouter calls the request.
    pub id: Option<String>,
    /// The model that answered, with its maker before a slash.
    pub model: String,
    /// Tokens read without the cache.
    pub input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub output: u64,
    pub cost: f64,
}

/// Something to write. The answer is JSON of the given form.
#[derive(Clone, Debug)]
pub struct Task {
    /// What to do, which is the same every time.
    pub instructions: String,
    /// What to do it with.
    pub text: String,
    /// The form of the answer, as a JSON schema.
    pub form: serde_json::Value,
}

/// Questions with the same answers to pick from.
#[derive(Clone, Debug)]
pub struct Questions {
    /// What to know for all of them.
    pub state: String,
    pub questions: Vec<String>,
    /// Each with a description.
    pub options: Vec<(String, String)>,
}

/// The option that was picked, and how likely it is to be right.
#[derive(Clone, Debug, PartialEq)]
pub struct Pick {
    pub option: String,
    pub likely: f64,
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
