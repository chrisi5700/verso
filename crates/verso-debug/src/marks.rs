//! Where a program should stop. This exists without a debugger.

use crate::Debugger;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum At {
    /// A line, starting at zero.
    Line {
        path: PathBuf,
        line: usize,
    },
    Function(String),
    /// When a value changes. Only the debugger of one session knows what the
    /// `id` means.
    Data {
        name: String,
        id: String,
        session: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Breakpoint {
    pub id: u64,
    pub on: bool,
    pub at: At,
    /// Stop only if this is true. Empty means always.
    pub condition: String,
    /// Stop only at some of the times, in the words of the debugger.
    pub hits: String,
    /// Write this to the console instead of stopping.
    pub log: String,
}

impl Default for Breakpoint {
    fn default() -> Self {
        Self {
            id: 0,
            on: true,
            at: At::Function(String::new()),
            condition: String::new(),
            hits: String::new(),
            log: String::new(),
        }
    }
}

/// A kind of exception that a debugger can stop at.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Filter {
    pub id: String,
    pub name: String,
    pub on: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Marks {
    pub breakpoints: Vec<Breakpoint>,
    /// Whether none of them stops anything for now.
    pub muted: bool,
    /// What each debugger offered when it was last used.
    pub exceptions: BTreeMap<String, Vec<Filter>>,
}

impl Marks {
    pub fn add(&mut self, at: At) -> u64 {
        let last = self.breakpoints.iter().map(|b| b.id).max();
        let id = last.unwrap_or(0) + 1;
        self.breakpoints.push(Breakpoint {
            id,
            at,
            ..Breakpoint::default()
        });
        id
    }

    pub fn get(&self, id: u64) -> Option<&Breakpoint> {
        self.breakpoints.iter().find(|b| b.id == id)
    }

    pub fn get_mut(&mut self, id: u64) -> Option<&mut Breakpoint> {
        self.breakpoints.iter_mut().find(|b| b.id == id)
    }

    pub fn remove(&mut self, id: u64) {
        self.breakpoints.retain(|b| b.id != id);
    }

    /// Those in one file, with their lines.
    pub fn in_file<'a>(
        &'a self,
        path: &'a Path,
    ) -> impl Iterator<Item = (usize, &'a Breakpoint)> + 'a {
        self.breakpoints.iter().filter_map(move |b| match &b.at {
            At::Line { path: own, line } if own == path => Some((*line, b)),
            _ => None,
        })
    }

    /// Lists the kinds of exceptions that a definition names itself, unless
    /// the debugger was used before.
    pub fn expect(&mut self, debugger: &Debugger) {
        if !self.exceptions.contains_key(&debugger.name) {
            self.note_filters(&debugger.name, debugger.own_filters());
        }
    }

    /// Remembers what a debugger offers. What was chosen before stays.
    pub(crate) fn note_filters(&mut self, debugger: &str, mut offered: Vec<Filter>) {
        let known = self.exceptions.entry(debugger.to_owned()).or_default();
        for filter in &mut offered {
            if let Some(known) = known.iter().find(|known| known.id == filter.id) {
                filter.on = known.on;
            }
        }
        *known = offered;
    }

    pub(crate) fn wants(&self, debugger: &str, filter: &str) -> bool {
        let all = self.exceptions.get(debugger).into_iter().flatten();
        all.into_iter()
            .any(|known| known.id == filter && known.on && !self.muted)
    }
}
