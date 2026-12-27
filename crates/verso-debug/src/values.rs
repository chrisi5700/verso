//! Variables as an outline whose parts are only read when they are opened.

use crate::Session;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// More elements than this are divided into groups.
const GROUP: usize = 100;
/// Longer values are cut.
const LONGEST: usize = 500;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Variable {
    pub name: String,
    pub value: String,
    pub kind: String,
    /// Where its parts are, or zero if it has none.
    pub reference: i64,
    /// How many of the parts are elements of a list.
    pub indexed: usize,
    /// What evaluates to it.
    pub expression: Option<String>,
    /// Where it is in memory.
    pub memory: Option<String>,
    pub read_only: bool,
}

impl Variable {
    pub(crate) fn read(value: &Value) -> Self {
        let text = |key: &str| value[key].as_str().unwrap_or_default().to_owned();
        let some = |key: &str| Some(text(key)).filter(|text| !text.is_empty());
        let attributes = value["presentationHint"]["attributes"].as_array();
        let mut attributes = attributes.into_iter().flatten();
        let shown = some("value").or(some("result")).unwrap_or_default();
        Self {
            name: text("name"),
            value: match shown.char_indices().nth(LONGEST) {
                Some((at, _)) => format!("{}\u{2026}", &shown[..at]),
                None => shown,
            },
            kind: text("type"),
            reference: value["variablesReference"].as_i64().unwrap_or(0),
            indexed: value["indexedVariables"].as_u64().unwrap_or(0) as usize,
            expression: some("evaluateName"),
            memory: some("memoryReference"),
            read_only: attributes.any(|attribute| attribute == "readOnly"),
        }
    }
}

pub(crate) struct Scope {
    pub name: String,
    pub reference: i64,
    /// Whether it holds what the function itself has.
    pub own: bool,
}

impl Scope {
    pub fn read(value: &Value) -> Self {
        let name = value["name"].as_str().unwrap_or_default().to_owned();
        let own = match value["presentationHint"].as_str() {
            Some(hint) => matches!(hint, "locals" | "arguments"),
            None => {
                let name = name.to_lowercase();
                let known = name.contains("local") || name.contains("argument");
                known && value["expensive"].as_bool() != Some(true)
            }
        };
        Self {
            reference: value["variablesReference"].as_i64().unwrap_or(0),
            name,
            own,
        }
    }
}

/// What to show.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Wanted {
    /// The rows that are open, by their path.
    pub open: HashSet<String>,
    pub watches: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowKind {
    /// Something the reader wants to see at every stop, by its number.
    Watch(usize),
    /// A heading.
    Scope,
    Variable,
    /// Some of the elements of a long list.
    Group,
    /// Why there is nothing.
    Problem,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// Stays the same from one stop to the next.
    pub path: String,
    pub depth: usize,
    pub kind: RowKind,
    pub open: bool,
    /// Whether the value differs from the one at the stop before.
    pub changed: bool,
    /// What it is a part of.
    pub parent: i64,
    pub variable: Variable,
}

/// The path of a part. Names can appear twice, as when one hides another.
fn below(path: &str, name: &str, used: &mut HashMap<String, usize>) -> String {
    let count = used.entry(name.to_owned()).or_default();
    *count += 1;
    match *count {
        1 => format!("{path}/{name}"),
        count => format!("{path}/{name}#{count}"),
    }
}

struct Outline<'a> {
    session: &'a Session,
    wanted: &'a Wanted,
    before: &'a HashMap<String, String>,
    rows: Vec<Row>,
}

impl Outline<'_> {
    fn add(&mut self, kind: RowKind, path: String, depth: usize, parent: i64, variable: Variable) {
        let open = variable.reference > 0 && self.wanted.open.contains(&path);
        let old = self.before.get(&path);
        let (reference, indexed) = (variable.reference, variable.indexed);
        self.rows.push(Row {
            changed: old.is_some_and(|old| *old != variable.value),
            path: path.clone(),
            depth,
            kind,
            open,
            parent,
            variable,
        });
        if open {
            self.parts(&path, depth + 1, reference, indexed);
        }
    }

    fn problem(&mut self, path: &str, depth: usize, problem: String) {
        self.rows.push(Row {
            path: format!("{path}/!"),
            depth,
            kind: RowKind::Problem,
            open: false,
            changed: false,
            parent: 0,
            variable: Variable {
                value: problem,
                ..Variable::default()
            },
        });
    }

    fn parts(&mut self, path: &str, depth: usize, reference: i64, indexed: usize) {
        if indexed <= GROUP {
            self.list(path, depth, reference, None);
            return;
        }
        // What is not an element, such as the size.
        self.list(path, depth, reference, Some(("named", 0, 0)));
        for start in (0..indexed).step_by(GROUP) {
            let count = GROUP.min(indexed - start);
            let name = format!("[{start}..{}]", start + count - 1);
            let path = format!("{path}/{name}");
            let open = self.wanted.open.contains(&path);
            self.rows.push(Row {
                path: path.clone(),
                depth,
                kind: RowKind::Group,
                open,
                changed: false,
                parent: reference,
                variable: Variable {
                    name,
                    reference,
                    ..Variable::default()
                },
            });
            if open {
                let part = Some(("indexed", start, count));
                self.list(&path, depth + 1, reference, part);
            }
        }
    }

    fn list(
        &mut self,
        path: &str,
        depth: usize,
        reference: i64,
        part: Option<(&'static str, usize, usize)>,
    ) {
        match self.session.variables(reference, part) {
            Ok(variables) => {
                let mut used = HashMap::new();
                for variable in &*variables {
                    let path = below(path, &variable.name, &mut used);
                    self.add(RowKind::Variable, path, depth, reference, variable.clone());
                }
            }
            Err(problem) => self.problem(path, depth, problem),
        }
    }
}

/// Everything to show about a frame. `before` has the values of the stop
/// before, by path. This asks the debugger and takes a moment.
pub fn rows(
    session: &Session,
    frame: i64,
    wanted: &Wanted,
    before: &HashMap<String, String>,
) -> Vec<Row> {
    let mut outline = Outline {
        session,
        wanted,
        before,
        rows: Vec::new(),
    };
    for (index, expression) in wanted.watches.iter().enumerate() {
        let path = format!("watch/{expression}");
        let mut variable = match session.evaluate(expression, frame, "watch") {
            Ok(variable) => variable,
            Err(problem) => Variable {
                value: problem.lines().next().unwrap_or_default().to_owned(),
                read_only: true,
                ..Variable::default()
            },
        };
        variable.name = expression.clone();
        variable.expression.get_or_insert(expression.clone());
        outline.add(RowKind::Watch(index), path, 0, 0, variable);
    }
    match session.scopes(frame) {
        Ok(scopes) => {
            for scope in scopes.iter().filter(|scope| scope.own) {
                // The names of both are used at once in the code.
                outline.list("own", 0, scope.reference, None);
            }
            for scope in scopes.iter().filter(|scope| !scope.own) {
                let variable = Variable {
                    name: scope.name.clone(),
                    reference: scope.reference,
                    ..Variable::default()
                };
                let path = format!("scope/{}", scope.name);
                outline.add(RowKind::Scope, path, 0, 0, variable);
            }
        }
        Err(problem) => outline.problem("own", 0, problem),
    }
    outline.rows
}
