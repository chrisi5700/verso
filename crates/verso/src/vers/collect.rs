//! Turns what the user did into what they can spend, when they ask for it.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;
use verso_git::Repository;
use verso_github::{Hub, Own, State, Trouble};
use verso_vers::{Catalog, Exhibit, Home};

/// Output tokens for one Stardust. On a day with much work there are about a
/// million of them, and on a quiet one some ten thousand.
pub const TOKENS: u64 = 50_000;
/// How far the first time reaches back.
const FIRST: u64 = 7 * DAY;
/// Commits that are older than the last one counted can still arrive, such as
/// from another computer.
const LATE: u64 = 30 * DAY;
const DAY: u64 = 24 * 60 * 60;
/// Longer descriptions are cut.
const MOST_LETTERS: usize = 3000;

/// What is given for things done, and when.
pub const EARNED: [(&str, &str); 4] = [
    ("mat", "For your first commit"),
    ("ship", "For 100 commits, every plank replaced"),
    ("glasses", "For 10 pull requests in the album"),
    ("jester", "For five chats at once"),
];

/// What was found since the last time. Finding it takes a while.
pub struct Found {
    repository: String,
    /// When commits were written, and by whom.
    commits: Vec<(u64, String)>,
    /// When requests were made, and how many tokens came back.
    requests: Vec<(u64, u64)>,
    pulls: Vec<Exhibit>,
    chats: u64,
    /// What could not be looked at, and why.
    pub problem: Option<String>,
}

/// What was added to the world.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Gain {
    pub timber: u64,
    pub stardust: u64,
    pub pulls: usize,
    pub earned: Vec<String>,
}

/// Looks for new things in the repository of this folder.
pub fn find(root: &Path, hub: &Hub, history: Option<&PathBuf>, chats: u64, home: &Home) -> Found {
    let mut problem = None;
    let own = hub.own().unwrap_or_else(|trouble| {
        // Not every project is on GitHub, and that is fine.
        if !matches!(trouble, Trouble::Elsewhere) {
            problem = Some(format!("No pull requests: {trouble}"));
        }
        Vec::new()
    });
    let login = own.first().map(|pull| pull.author.clone());
    let repository = verso_agent::project_of(root).display().to_string();
    let now = super::file::now();
    let since = since(home, &repository, now);
    let commits = Repository::open(root).and_then(|repository| {
        // Who commits has one.
        let email = repository.user_email().unwrap_or_default();
        let all = repository.written_since(since as i64)?;
        let all = all.into_iter().filter(|(_, author)| {
            author.eq_ignore_ascii_case(&email)
                || login.as_ref().is_some_and(|login| is_hidden(author, login))
        });
        Ok(all
            .map(|(time, author)| (time.max(0) as u64, author))
            .collect())
    });
    let requests = match history {
        Some(history) => verso_agent::requests(Some(history)).0,
        None => Vec::new(),
    };
    let requests = requests.into_iter().map(|request| {
        let time = request.time.duration_since(UNIX_EPOCH).unwrap_or_default();
        (time.as_secs(), request.tokens.output)
    });
    Found {
        repository,
        // A folder without Git has no commits.
        commits: commits.unwrap_or_default(),
        requests: requests.collect(),
        pulls: own.into_iter().map(exhibit).collect(),
        chats,
        problem,
    }
}

/// The address that GitHub gives to those who hide theirs.
fn is_hidden(author: &str, login: &str) -> bool {
    let name = author.strip_suffix("@users.noreply.github.com");
    let name = name.map(|name| name.rsplit('+').next().unwrap_or(name));
    name.is_some_and(|name| name.eq_ignore_ascii_case(login))
}

/// From when on commits can be new.
fn since(home: &Home, repository: &str, now: u64) -> u64 {
    match home.counted.repositories.get(repository) {
        Some(until) => until.time.saturating_sub(LATE).max(until.from),
        None => now.saturating_sub(FIRST),
    }
}

/// A pull request as it goes into the album.
fn exhibit(pull: Own) -> Exhibit {
    let key = pull
        .url
        .split_once("://")
        .map_or(&*pull.url, |(_, rest)| rest);
    let about: String = pull.text.trim().chars().take(MOST_LETTERS).collect();
    Exhibit {
        key: key.replace("/pull/", "#"),
        title: pull.title,
        with: written_with(&pull.text),
        about,
        author: pull.author,
        state: match pull.state {
            State::Open => "Open",
            State::Draft => "Draft",
            State::Merged => "Merged",
            State::Closed => "Closed",
        }
        .into(),
        ..Exhibit::default()
    }
}

/// The agent that says so at the end, such as "Generated with [Claude Code]".
fn written_with(text: &str) -> Option<String> {
    let line = text
        .lines()
        .rev()
        .find(|line| line.contains("Generated with"))?;
    let (_, name) = line.split_once("Generated with")?;
    let name = name.trim().trim_start_matches(['[', '*']);
    let name = name.split([']', '(', '*', '<']).next()?.trim();
    (!name.is_empty() && name.len() < 40).then(|| name.to_owned())
}

/// Where a pull request can be read.
pub fn address(exhibit: &Exhibit) -> String {
    format!("https://{}", exhibit.key.replace('#', "/pull/"))
}

/// Adds all of it that was not counted before.
pub fn add(home: &mut Home, catalog: &Catalog, found: &Found, now: u64) -> Gain {
    let mut gain = Gain::default();
    let since = since(home, &found.repository, now);
    let repositories = &mut home.counted.repositories;
    let until = repositories.entry(found.repository.clone()).or_default();
    until.from = until.from.max(since.min(now));
    for (time, author) in &found.commits {
        // Clocks can be wrong.
        if *time > since && *time <= now + DAY && until.near.insert(format!("{time} {author}")) {
            gain.timber += 1;
            until.time = until.time.max(*time);
        }
    }
    until.time = until.time.max(since);
    let old = until.time.saturating_sub(LATE);
    let time_of = |key: &String| key.split(' ').next().and_then(|t| t.parse().ok());
    until
        .near
        .retain(|key| time_of(key).is_some_and(|time: u64| time >= old));
    home.counted.commits += gain.timber;
    home.timber += gain.timber;

    let last = match home.counted.tokens_until {
        0 => now.saturating_sub(FIRST),
        last => last,
    };
    let new = || {
        found
            .requests
            .iter()
            .filter(|(time, _)| *time > last && *time <= now)
    };
    let tokens = new().map(|(_, tokens)| tokens).sum::<u64>() + home.counted.tokens_left;
    home.counted.tokens_until = new().map(|(time, _)| *time).max().unwrap_or(last);
    gain.stardust = tokens / TOKENS;
    home.counted.tokens_left = tokens % TOKENS;
    home.stardust += gain.stardust;

    for pull in &found.pulls {
        gain.pulls += usize::from(home.collect(catalog, pull.clone()));
    }
    home.counted.most_chats = home.counted.most_chats.max(found.chats);
    let counted = &home.counted;
    let reached: BTreeSet<&str> = [
        ("mat", counted.commits >= 1),
        ("ship", counted.commits >= 100),
        ("glasses", home.exhibits.len() >= 10),
        ("jester", counted.most_chats >= 5),
    ]
    .into_iter()
    .filter_map(|(id, reached)| reached.then_some(id))
    .collect();
    for id in reached {
        if home.achievements.insert(id.to_owned()) {
            if let Some(item) = catalog.item(id) {
                *home.owned.entry(id.to_owned()).or_default() += 1;
                gain.earned.push(item.name.clone());
            } else if let Some(wear) = catalog.wear(id) {
                home.clothes.insert(id.to_owned());
                gain.earned.push(wear.name.clone());
            }
        }
    }
    gain
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000;

    fn found(commits: &[u64], requests: &[(u64, u64)]) -> Found {
        Found {
            repository: "/project".into(),
            commits: commits.iter().map(|time| (*time, "a@b".into())).collect(),
            requests: requests.to_vec(),
            pulls: Vec::new(),
            chats: 1,
            problem: None,
        }
    }

    #[test]
    fn everything_counts_once() {
        let catalog = verso_vers::catalog().unwrap();
        let mut home = Home::read("", &catalog, NOW).unwrap();
        let (timber, stardust) = (home.timber, home.stardust);
        // One is too old, and one is there twice after a rebase.
        let commits = [NOW - 8 * DAY, NOW - 50, NOW - 50, NOW - 20];
        let requests = [(NOW - 50, TOKENS - 1), (NOW - 40, 2)];
        let gain = add(&mut home, &catalog, &found(&commits, &requests), NOW);
        assert_eq!((gain.timber, gain.stardust), (2, 1));
        assert_eq!(gain.earned, ["Welcome mat"]);
        assert_eq!(home.stored("mat"), 1);
        assert_eq!(home.counted.tokens_left, 1);

        let again = add(&mut home, &catalog, &found(&commits, &requests), NOW + 10);
        assert_eq!(again, Gain::default());

        // One that was written before arrives late. Those before the first
        // time never count.
        let late = [NOW - 30, NOW - 8 * DAY, NOW - 50, NOW + DAY];
        let late = found(&late, &[(NOW + 5, TOKENS - 1)]);
        let gain = add(&mut home, &catalog, &late, NOW + DAY);
        assert_eq!((gain.timber, gain.stardust), (2, 1));
        assert_eq!((home.timber, home.stardust), (timber + 4, stardust + 2));
    }

    #[test]
    fn pull_requests_go_into_the_album() {
        let own = Own {
            number: 7,
            title: "Ropes".into(),
            text: "Ties.\n\nGenerated with [Claude Code](https://x.invalid)\n".into(),
            state: State::Merged,
            author: "a".into(),
            url: "https://github.com/o/r/pull/7".into(),
        };
        let one = exhibit(own);
        assert_eq!((&*one.key, &*one.state), ("github.com/o/r#7", "Merged"));
        assert_eq!(one.with.as_deref(), Some("Claude Code"));
        assert_eq!(address(&one), "https://github.com/o/r/pull/7");
        assert!(is_hidden("12+Ab@users.noreply.github.com", "ab"));
        assert!(!is_hidden("12+Abc@users.noreply.github.com", "ab"));
    }
}
