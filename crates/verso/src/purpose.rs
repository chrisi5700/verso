//! Changes sorted by what they are for.
//!
//! One model proposes purposes from what was said in the chats and a list of
//! the changes. Another then picks a purpose for every change. What the user
//! arranged by hand stays. A change is known by its content, so it keeps its
//! purpose while other parts of the file are edited.

use crate::project::ChangedFile;
use crate::reviewed::Fingerprint;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use verso_agent::{Conversation, Item};
use verso_core::RepoPath;
use verso_git::{FileVersion, Repository};
use verso_model::{Answer, Error, Key, OpenRouter, Pick, Questions, Task};

/// Lines around a change that help to understand it.
const AROUND: usize = 2;
/// How much of a change is enough to tell what it is for.
const MAX_CHANGE: usize = 1500;
const MAX_LINE_IN_LIST: usize = 120;
/// How much text the model that writes is given, at most.
const MAX_LIST: usize = 40_000;
const MAX_CHAT: usize = 30_000;
const MAX_CHATS: usize = 60_000;
const QUESTIONS_AT_ONCE: usize = 30;
const REQUESTS_AT_ONCE: usize = 4;
/// Below this a pick is a guess.
const LIKELY: f64 = 0.5;
const MAX_NAME: usize = 60;
const NONE: &str = "None of these";

/// A run of changed lines, or a whole file if it has none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Change {
    pub path: RepoPath,
    /// Where it begins in the new version.
    pub start: usize,
    pub summary: String,
    pub added: usize,
    pub removed: usize,
    id: String,
    /// The change as a diff, with some lines around it.
    text: String,
}

/// The changes of every file, in the order of the files.
pub(crate) type Changes = Vec<Arc<[Change]>>;
/// Files that were read before, by their version.
pub(crate) type Known = HashMap<Fingerprint, Arc<[Change]>>;

pub(crate) fn read_changes(repository: &Repository, files: &[ChangedFile], known: &Known) -> Known {
    let read = files.iter().map(|file| {
        let version = file.fingerprint();
        let changes = known.get(&version).cloned();
        (
            version,
            changes.unwrap_or_else(|| changes_in(repository, file).into()),
        )
    });
    read.collect()
}

fn changes_in(repository: &Repository, file: &ChangedFile) -> Vec<Change> {
    let text = |version: &Option<FileVersion>| {
        let Some(version) = version else {
            return Some(String::new());
        };
        String::from_utf8(repository.read(version).ok()?).ok()
    };
    let texts = (!file.binary).then(|| text(&file.before).zip(text(&file.after)));
    let (before, after) = texts.flatten().unwrap_or_default();
    let before: Vec<_> = before.split_inclusive('\n').collect();
    let after: Vec<_> = after.split_inclusive('\n').collect();
    let mut starts = vec![0];
    for line in &after {
        starts.push(starts.last().unwrap_or(&0) + line.len());
    }
    // The same edit can occur more than once.
    let mut seen: HashMap<(String, String), usize> = HashMap::new();
    let mut changes = Vec::new();
    for block in file.blocks(after.len()) {
        let old = before.get(block.before.start..block.before.end());
        let new = after.get(block.after.start..block.after.end());
        let Some((old, new)) = old.zip(new) else {
            // The file has changed since, so it will be read again.
            continue;
        };
        let (removed, added) = (old.concat(), new.concat());
        let count = seen.entry((removed.clone(), added.clone())).or_default();
        *count += 1;
        let id = [
            file.path.as_bytes(),
            removed.as_bytes(),
            added.as_bytes(),
            &count.to_le_bytes(),
        ];
        let first = block.after.start.saturating_sub(AROUND);
        let last = (block.after.end() + AROUND).min(after.len());
        let parts = [
            (" ", &after[first..block.after.start]),
            ("-", old),
            ("+", new),
            (" ", &after[block.after.end()..last]),
        ];
        let lines = parts
            .iter()
            .flat_map(|(sign, lines)| lines.iter().map(move |line| (sign, line)));
        let mut text = String::new();
        for (sign, line) in lines {
            if text.len() > MAX_CHANGE {
                break;
            }
            text.extend([*sign, line.trim_end_matches(['\r', '\n']), "\n"]);
        }
        text.truncate(text.floor_char_boundary(MAX_CHANGE));
        let telling = |line: &&&str| line.chars().any(char::is_alphanumeric);
        let lines = || new.iter().chain(old);
        let summary = lines().find(telling).or(lines().next());
        changes.push(Change {
            path: file.path.clone(),
            start: starts[block.after.start],
            summary: summary.map_or("", |line| line.trim()).to_owned(),
            added: new.len(),
            removed: old.len(),
            id: Fingerprint::new(id).to_string(),
            text,
        });
    }
    if changes.is_empty() {
        // Binary, renamed or empty.
        changes.push(Change {
            path: file.path.clone(),
            start: 0,
            summary: String::new(),
            added: 0,
            removed: 0,
            id: file.fingerprint().to_string(),
            text: format!("(the whole file: {:?})", file.kind),
        });
    }
    changes
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Purpose {
    pub id: u64,
    pub name: String,
    pub about: String,
    /// The user has named or merged it.
    #[serde(default)]
    kept: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct Place {
    /// `None` if no purpose fits.
    purpose: Option<u64>,
    by_user: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Stored {
    purposes: Vec<Purpose>,
    places: BTreeMap<String, Place>,
    last_id: u64,
}

/// Where a change is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum Group {
    Purpose(u64),
    /// No purpose fits.
    Unsorted,
    /// No model was asked yet.
    New,
}

/// The purposes of one repository's changes.
#[derive(Default)]
pub(crate) struct Purposes {
    /// `None` keeps them in memory, for tests.
    path: Option<PathBuf>,
    stored: Stored,
}

impl Purposes {
    pub fn open(directory: Option<&Path>, root: &Path) -> Self {
        let name = Fingerprint::new([root.as_os_str().as_encoded_bytes()]);
        let path = directory.map(|directory| directory.join(format!("{name}.json")));
        let text = path.as_ref().and_then(|path| std::fs::read(path).ok());
        let stored = text.and_then(|text| serde_json::from_slice(&text).ok());
        Self {
            path,
            stored: stored.unwrap_or_default(),
        }
    }

    fn save(&self) {
        let Some(path) = &self.path else {
            return;
        };
        let write = || {
            if let Some(directory) = path.parent() {
                std::fs::create_dir_all(directory)?;
            }
            let temporary = path.with_extension("new");
            std::fs::write(&temporary, serde_json::to_vec(&self.stored)?)?;
            std::fs::rename(temporary, path)
        };
        // They can be sorted again if this fails.
        let _: std::io::Result<()> = write();
    }

    pub fn get(&self, id: u64) -> Option<&Purpose> {
        self.stored.purposes.iter().find(|purpose| purpose.id == id)
    }

    pub fn group(&self, change: &Change) -> Group {
        match self.stored.places.get(&change.id) {
            None => Group::New,
            Some(Place { purpose: None, .. }) => Group::Unsorted,
            Some(Place {
                purpose: Some(id), ..
            }) => match self.get(*id) {
                Some(_) => Group::Purpose(*id),
                None => Group::New,
            },
        }
    }

    /// The purposes of these changes, in the order they were proposed.
    pub fn used<'a>(&'a self, changes: &'a Changes) -> impl Iterator<Item = &'a Purpose> {
        let used: HashSet<_> = changes
            .iter()
            .flat_map(|file| file.iter())
            .map(|change| self.group(change))
            .collect();
        let purposes = self.stored.purposes.iter();
        purposes.filter(move |purpose| used.contains(&Group::Purpose(purpose.id)))
    }

    pub fn rename(&mut self, id: u64, name: &str) {
        let name = name.trim();
        let purpose = self.stored.purposes.iter_mut().find(|p| p.id == id);
        if let Some(purpose) = purpose.filter(|purpose| !name.is_empty() && purpose.name != name) {
            name.clone_into(&mut purpose.name);
            purpose.kept = true;
            self.save();
        }
    }

    /// Moves everything from one purpose to another.
    pub fn merge(&mut self, from: u64, into: u64) {
        let Some(about) = self.get(from).map(|purpose| purpose.about.clone()) else {
            return;
        };
        let purpose = self.stored.purposes.iter_mut().find(|p| p.id == into);
        let Some(purpose) = purpose.filter(|_| from != into) else {
            return;
        };
        purpose.about = format!("{} Also: {about}", purpose.about);
        purpose.kept = true;
        for place in self.stored.places.values_mut() {
            if place.purpose == Some(from) {
                place.purpose = Some(into);
            }
        }
        self.stored.purposes.retain(|purpose| purpose.id != from);
        self.save();
    }

    /// Puts changes where the user wants them.
    pub fn move_to<'a>(
        &mut self,
        changes: impl IntoIterator<Item = &'a Change>,
        purpose: Option<u64>,
    ) {
        for change in changes {
            let place = Place {
                purpose,
                by_user: true,
            };
            self.stored.places.insert(change.id.clone(), place);
        }
        self.save();
    }

    /// Works out what to ask. Proposes purposes if that is wanted or there are
    /// none for these changes yet. `None` if there is nothing to sort.
    pub fn plan(&self, changes: &Changes, chats: &[String], propose: bool) -> Option<Plan> {
        let used: Vec<_> = self.used(changes).collect();
        let propose = propose || used.is_empty();
        let all = || changes.iter().flat_map(|file| file.iter());
        let by_user = |change: &&Change| {
            let place = self.stored.places.get(&change.id);
            place.filter(|place| place.by_user)
        };
        let chosen: HashSet<_> = all()
            .filter_map(|change| by_user(&change)?.purpose)
            .collect();
        let keep = |purpose: &&Purpose| !propose || purpose.kept || chosen.contains(&purpose.id);
        let kept: Vec<_> = used.into_iter().filter(keep).cloned().collect();
        let open = |change: &&Change| match propose {
            true => by_user(change).is_none(),
            false => self.group(change) == Group::New,
        };
        let sort: Vec<_> = all().filter(open).cloned().collect();
        (!sort.is_empty()).then(|| Plan {
            proposal: propose.then(|| proposal(&kept, changes, chats)),
            kept,
            sort,
        })
    }

    /// Follows what the models said, except where the user has decided since.
    pub fn apply(&mut self, outcome: Outcome, changes: &Changes) {
        let mut ids: HashMap<String, u64> = outcome.kept.into_iter().collect();
        if let Some(proposed) = outcome.proposed {
            let now: HashSet<_> = changes
                .iter()
                .flat_map(|file| file.iter())
                .map(|change| change.id.as_str())
                .collect();
            // Places from other work stay, for when it is looked at again.
            let places = &mut self.stored.places;
            places.retain(|id, place| place.by_user || !now.contains(id.as_str()));
            for (name, about) in proposed {
                self.stored.last_id += 1;
                let id = self.stored.last_id;
                ids.insert(name.clone(), id);
                self.stored.purposes.push(Purpose {
                    id,
                    name,
                    about,
                    kept: false,
                });
            }
        }
        for (change, pick) in outcome.picks {
            let decided = self.stored.places.get(&change);
            if decided.is_some_and(|place| place.by_user) {
                continue;
            }
            let pick = pick.filter(|pick| pick.likely >= LIKELY && pick.option != NONE);
            let place = Place {
                purpose: pick.and_then(|pick| ids.get(&pick.option).copied()),
                by_user: false,
            };
            self.stored.places.insert(change, place);
        }
        let used: HashSet<_> = self
            .stored
            .places
            .values()
            .filter_map(|p| p.purpose)
            .collect();
        self.stored
            .purposes
            .retain(|purpose| used.contains(&purpose.id));
        self.save();
    }
}

/// What to ask the models.
pub(crate) struct Plan {
    proposal: Option<Task>,
    kept: Vec<Purpose>,
    sort: Vec<Change>,
}

/// What they answered.
#[derive(Debug, Default)]
pub(crate) struct Outcome {
    /// The purposes there were, by the name they were given.
    kept: Vec<(String, u64)>,
    /// Names and explanations of new ones, if any were asked for.
    proposed: Option<Vec<(String, String)>>,
    /// By change. `None` if the model did not answer that question.
    picks: Vec<(String, Option<Pick>)>,
    /// In dollars.
    pub cost: f64,
    /// Why some changes could not be sorted.
    pub problem: Option<Error>,
}

/// The models, and how to reach them.
pub(crate) struct Models {
    pub service: OpenRouter,
    pub key: Key,
    pub writes: String,
    pub decides: String,
}

impl Plan {
    /// Asks the models, which takes a few seconds.
    pub fn carry_out(self, models: &Models) -> Result<Outcome, Error> {
        let service = &models.service;
        let mut outcome = Outcome::default();
        let mut options: Vec<(String, String)> = Vec::new();
        for purpose in self.kept {
            let name = free_name(&purpose.name, &options);
            outcome.kept.push((name.clone(), purpose.id));
            options.push((name, purpose.about));
        }
        if let Some(task) = &self.proposal {
            let answer = service.write(&models.key, &models.writes, task)?;
            outcome.cost += answer.cost;
            let mut proposed = Vec::new();
            for (name, about) in proposed_in(&answer.value) {
                let purpose = (free_name(&name, &options), about);
                options.push(purpose.clone());
                proposed.push(purpose);
            }
            if options.is_empty() {
                return Err(Error::Failed("The model proposed no purposes".into()));
            }
            outcome.proposed = Some(proposed);
        }
        let none = "The change serves none of the other purposes, or it cannot be told which.";
        options.push((NONE.into(), none.into()));

        let ask = |changes: &[Change]| {
            let asked = Questions {
                state: "A program is being changed for several purposes. Each question shows one \
                        change as a diff."
                    .into(),
                questions: changes.iter().map(question).collect(),
                options: options.clone(),
            };
            service.decide(&models.key, &models.decides, &asked)
        };
        let batches: Vec<_> = self.sort.chunks(QUESTIONS_AT_ONCE).collect();
        for some in batches.chunks(REQUESTS_AT_ONCE) {
            let answers: Vec<Result<Answer<_>, _>> = std::thread::scope(|scope| {
                let asked: Vec<_> = some
                    .iter()
                    .map(|changes| scope.spawn(|| ask(changes)))
                    .collect();
                let failed = |_| Err(Error::Failed("Sorting failed".into()));
                let answers = asked
                    .into_iter()
                    .map(|asked| asked.join().unwrap_or_else(failed));
                answers.collect()
            });
            for (changes, answer) in some.iter().zip(answers) {
                match answer {
                    Ok(answer) => {
                        outcome.cost += answer.cost;
                        let ids = changes.iter().map(|change| change.id.clone());
                        outcome.picks.extend(ids.zip(answer.value));
                    }
                    Err(error) => outcome.problem = Some(error),
                }
            }
            if outcome.problem.is_some() {
                // The others would most likely fail as well.
                break;
            }
        }
        match outcome.problem {
            // What there was before is better than purposes without changes.
            Some(problem) if outcome.picks.is_empty() => Err(problem),
            _ => Ok(outcome),
        }
    }
}

fn question(change: &Change) -> String {
    format!(
        "Which purpose does this change serve?\nFile: {}\n{}",
        change.path, change.text
    )
}

/// Tells apart two purposes with the same name.
fn free_name(name: &str, taken: &[(String, String)]) -> String {
    let is_free = |name: &String| name != NONE && taken.iter().all(|(other, _)| other != name);
    let names = (1..).map(|number| match number {
        1 => name.to_owned(),
        number => format!("{name} ({number})"),
    });
    let mut names = names.filter(is_free);
    names.next().unwrap_or_default()
}

fn proposal(kept: &[Purpose], changes: &Changes, chats: &[String]) -> Task {
    let instructions = "You are given a list of changes to a program, and what was said while \
        they were made. Say which purposes the changes serve, so that a reviewer can look at one \
        purpose at a time. Usually there are two to six. Each purpose is something a person \
        wanted, such as a feature or a fix, not a kind of file or a step of the work. Tests, \
        documentation and small adjustments belong to the feature they are for. Only name \
        purposes that some of the listed changes serve: much of what was said may be about other \
        work. Name each in two to five plain words, and describe it in one sentence that tells \
        its changes apart from the others, naming the parts of the program it touches.";
    let kept: Vec<_> = kept
        .iter()
        .map(|purpose| format!("- {}: {}\n", purpose.name, purpose.about))
        .collect();
    let kept = match kept.is_empty() {
        true => String::new(),
        false => format!(
            "These purposes exist already. Do not repeat them, only add what is missing:\n{}\n",
            kept.concat()
        ),
    };
    Task {
        instructions: instructions.into(),
        text: format!(
            "{kept}What was said:\n{}\n\nThe changes:\n{}",
            chats.join("\n\n"),
            list(changes)
        ),
        form: json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["purposes"],
            "properties": { "purposes": { "type": "array", "items": {
                "type": "object",
                "additionalProperties": false,
                "required": ["name", "about"],
                "properties": {
                    "name": { "type": "string" },
                    "about": { "type": "string" },
                },
            }}},
        }),
    }
}

/// All changes in short. Without room for that, only the files.
fn list(changes: &Changes) -> String {
    let files = changes
        .iter()
        .filter_map(|file| Some((file.first()?, file)));
    let (mut long, mut short) = (String::new(), String::new());
    for (first, file) in files {
        let heading = format!("{} ({} changes)\n", first.path, file.len());
        long += &heading;
        short += &heading;
        for change in file.iter() {
            let line: String = change.summary.chars().take(MAX_LINE_IN_LIST).collect();
            let (added, removed) = (change.added, change.removed);
            long += &format!("  +{added} -{removed} {line}\n");
        }
    }
    let mut list = if long.len() > MAX_LIST { short } else { long };
    list.truncate(list.floor_char_boundary(MAX_LIST));
    list
}

fn proposed_in(answer: &Value) -> Vec<(String, String)> {
    let purposes = answer["purposes"].as_array().into_iter().flatten();
    let purposes = purposes.filter_map(|purpose| {
        let name = purpose["name"].as_str()?.trim();
        let name: String = name.chars().take(MAX_NAME).collect();
        let about = purpose["about"].as_str()?.trim();
        (!name.is_empty()).then(|| (name, about.to_owned()))
    });
    purposes.collect()
}

/// What the user and the agents wrote last, without the output of tools.
pub(crate) fn said<'a>(chats: impl Iterator<Item = &'a Conversation>) -> Vec<String> {
    let mut room = MAX_CHATS;
    // A side chat repeats another one and changes nothing.
    let chats = chats.filter(|talk| talk.side.is_none());
    let chats = chats.filter_map(|talk| {
        let limit = MAX_CHAT.min(room);
        let mut lines = Vec::new();
        let mut length = 0;
        for item in talk.items().iter().rev() {
            let line = match item {
                Item::User(text) => format!("(user) {text}\n"),
                Item::Agent(text) => format!("(agent) {text}\n"),
                _ => continue,
            };
            length += line.len();
            if length > limit {
                break;
            }
            lines.push(line);
        }
        lines.reverse();
        let text = lines.concat();
        room -= text.len();
        let title = talk.title().unwrap_or("Untitled");
        (!text.is_empty()).then(|| format!("Chat \"{title}\":\n{text}"))
    });
    chats.collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn change(path: &str, id: &str) -> Change {
        Change {
            path: RepoPath::new(path.as_bytes()),
            start: 0,
            summary: id.into(),
            added: 1,
            removed: 0,
            id: id.into(),
            text: String::new(),
        }
    }

    fn changes(ids: &[&str]) -> Changes {
        vec![ids.iter().map(|id| change("a", id)).collect()]
    }

    /// An outcome as if the models had been asked.
    pub fn outcome(proposed: &[&str], picks: &[(&Change, &str, f64)]) -> Outcome {
        let proposed = proposed
            .iter()
            .map(|name| (name.to_string(), String::new()));
        let picks = picks.iter().map(|(change, option, likely)| {
            let pick = Pick {
                option: option.to_string(),
                likely: *likely,
            };
            (change.id.clone(), Some(pick))
        });
        Outcome {
            proposed: Some(proposed.collect()),
            picks: picks.collect(),
            ..Outcome::default()
        }
    }

    #[test]
    fn what_the_user_arranged_stays_when_sorting_again() {
        let directory = tempfile::tempdir().unwrap();
        let open = || Purposes::open(Some(directory.path()), Path::new("/project"));
        let mut purposes = open();
        let all = changes(&["one", "two", "three", "four", "five"]);
        let [one, two, three, four, five] = &all[0][..] else {
            panic!()
        };
        let plan = purposes.plan(&all, &[], false).unwrap();
        assert!(plan.proposal.is_some() && plan.sort.len() == 5);
        let picks = [
            (one, "Tabs", 0.9),
            (two, "Keys", 0.9),
            (three, "Keys", 0.4),
            (four, NONE, 0.9),
        ];
        purposes.apply(outcome(&["Tabs", "Keys", "Unused"], &picks), &all);
        let groups = |purposes: &Purposes| -> Vec<_> {
            let name = |change| match purposes.group(change) {
                Group::Purpose(id) => purposes.get(id).unwrap().name.clone(),
                group => format!("{group:?}"),
            };
            all[0].iter().map(name).collect()
        };
        let sorted = ["Tabs", "Keys", "Unsorted", "Unsorted", "New"];
        assert_eq!(groups(&purposes), sorted);
        assert_eq!(purposes.stored.purposes.len(), 2);

        // Only what is new is asked about, and with the purposes there are.
        let plan = purposes.plan(&all, &[], false).unwrap();
        assert!(plan.proposal.is_none());
        assert_eq!((plan.kept.len(), &plan.sort), (2, &vec![five.clone()]));

        let Group::Purpose(tabs) = purposes.group(one) else {
            panic!()
        };
        purposes.rename(tabs, " Chat tabs ");
        purposes.move_to([three], Some(tabs));
        purposes.move_to([four], None);
        let plan = purposes.plan(&all, &[], true).unwrap();
        let text = plan.proposal.unwrap().text;
        assert!(text.contains("- Chat tabs:") && !text.contains("- Keys:"));
        let asked: Vec<_> = plan.sort.iter().map(|change| &change.id[..]).collect();
        assert_eq!(asked, ["one", "two", "five"]);

        let mut again = outcome(
            &["Secrets"],
            &[
                (one, "Chat tabs", 0.9),
                (two, "Secrets", 0.9),
                (three, "Secrets", 0.9),
                (five, "Secrets", 0.9),
            ],
        );
        again.kept = vec![("Chat tabs".into(), tabs)];
        purposes.apply(again, &all);
        let sorted = ["Chat tabs", "Secrets", "Chat tabs", "Unsorted", "Secrets"];
        assert_eq!(groups(&purposes), sorted);
        assert_eq!(purposes.stored.purposes.len(), 2);
        assert!(purposes.plan(&all, &[], false).is_none());

        let Group::Purpose(secrets) = purposes.group(two) else {
            panic!()
        };
        purposes.merge(secrets, tabs);
        let merged = [
            "Chat tabs",
            "Chat tabs",
            "Chat tabs",
            "Unsorted",
            "Chat tabs",
        ];
        assert_eq!(groups(&open()), merged);
    }

    #[test]
    fn names_stay_distinct_and_chats_are_cut_at_the_beginning() {
        let taken = [("Tabs".to_owned(), String::new())];
        assert_eq!(free_name("Tabs", &taken), "Tabs (2)");
        assert_eq!(free_name(NONE, &taken), format!("{NONE} (2)"));

        let mut talk = Conversation::default();
        talk.submit("x".repeat(MAX_CHAT));
        talk.apply(verso_agent::Event::TextDone("the end".into()));
        talk.title = Some("Work".into());
        let said = said([&talk, &Conversation::default()].into_iter());
        assert_eq!(said, ["Chat \"Work\":\n(agent) the end\n"]);
    }
}
