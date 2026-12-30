//! When things were said and done, to the second.

use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};

/// The times of a list of items, in seconds since 1970. It may be shorter
/// than the list, as chats of an earlier Verso have none.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct Times(Vec<u64>);

const UNKNOWN: u64 = 0;

impl Times {
    /// Notes the time of the item that is about to be added to this many.
    pub fn add(&mut self, items: usize, time: Option<u64>) {
        // Also forgets those that were taken off the end in the meantime.
        self.0.resize(items, UNKNOWN);
        self.0.push(time.unwrap_or(UNKNOWN));
    }

    pub fn get(&self, index: usize) -> Option<u64> {
        self.0.get(index).copied().filter(|time| *time != UNKNOWN)
    }

    /// Goes with taking out an item.
    pub fn remove(&mut self, index: usize) {
        if index < self.0.len() {
            self.0.remove(index);
        }
    }

    /// Goes with putting a note in the place of the first items.
    pub fn replace_first(&mut self, items: usize) {
        self.0.drain(..items.min(self.0.len()));
        self.0.insert(0, UNKNOWN);
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

pub(crate) fn now() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.unwrap_or_default().as_secs()
}
