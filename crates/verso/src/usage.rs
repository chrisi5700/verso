//! What the models took, summed up for the page that shows it.

use crate::settings;
use gpui::App;
use jiff::ToSpan;
use jiff::ZonedDateTime;
use jiff::civil::Date;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use verso_agent::{Agent, Request, Tokens, project_of};
use verso_model::{OpenRouter, Prices, Usage};

const FIRST_SAVE: Duration = Duration::from_secs(20);
const SAVE_EVERY: Duration = Duration::from_secs(6 * 60 * 60);
/// More bars would be too thin.
const MOST_BARS: i64 = 60;

/// Where Verso keeps the numbers. Tests keep nothing.
pub fn history(cx: &App) -> Option<PathBuf> {
    let directory = settings::path(cx).and(dirs::data_local_dir())?;
    Some(directory.join("verso").join("usage.jsonl"))
}

/// Saves the numbers now and then, before the chats they come from are deleted.
pub fn keep_history(cx: &App) {
    let Some(history) = history(cx) else {
        return;
    };
    let executor = cx.background_executor().clone();
    let timer = executor.clone();
    let keep = async move {
        // The window comes first.
        timer.timer(FIRST_SAVE).await;
        loop {
            // The page says it if this fails.
            let _ = verso_agent::requests(Some(&history));
            timer.timer(SAVE_EVERY).await;
        }
    };
    executor.spawn(keep).detach();
}

/// The service that Verso asks for itself, for the project in this folder. What
/// that takes goes to the history.
pub fn service(history: Option<PathBuf>, folder: &Path) -> OpenRouter {
    let Some(history) = history else {
        return OpenRouter::default();
    };
    let project = project_of(folder);
    OpenRouter::default().noting(move |usage| {
        let (id, request) = own_request(usage, &project, SystemTime::now());
        // The page says it if the history cannot be written.
        let _ = verso_agent::note(&history, id, &request);
    })
}

fn own_request(usage: Usage, project: &Path, now: SystemTime) -> (String, Request) {
    let id = usage.id.unwrap_or_else(|| {
        let time = now.duration_since(UNIX_EPOCH).unwrap_or_default();
        format!("verso-{}", time.as_nanos())
    });
    let (maker, model) = usage.model.split_once('/').unwrap_or(("", &usage.model));
    let request = Request {
        agent: None,
        maker: maker.into(),
        model: model.into(),
        fast: false,
        time: now,
        project: Some(project.to_owned()),
        tokens: Tokens {
            input: usage.input,
            cache_read: usage.cache_read,
            cache_write: usage.cache_write,
            output: usage.output,
            ..Tokens::default()
        },
        cost: Some(usage.cost),
    };
    (id, request)
}

/// The name of a model as people write it, such as "Claude Opus 5.5" for
/// `claude-opus-5-5`.
pub fn model_name(id: &str) -> String {
    let id = id.rsplit('/').next().unwrap_or_default();
    // Brackets say how it is used, such as `[1m]` for a larger context.
    let id = id.split('[').next().unwrap_or_default();
    let mut parts: Vec<&str> = id.split('-').filter(|part| !part.is_empty()).collect();
    let is_number = |part: &str| {
        let mut letters = part.chars();
        letters.all(|letter| letter.is_ascii_digit() || letter == '.')
    };
    // The day it came out, in one part or in three.
    for lengths in [&[8][..], &[4, 2, 2]] {
        let Some(rest) = parts
            .len()
            .checked_sub(lengths.len())
            .filter(|rest| *rest > 0)
        else {
            continue;
        };
        let mut date = parts[rest..].iter().zip(lengths);
        if date.all(|(part, length)| part.len() == *length && is_number(part)) {
            parts.truncate(rest);
        }
    }
    let mut name = String::new();
    let mut before = "";
    for part in parts {
        match (before, is_number(part)) {
            ("", _) => {}
            (before, true) if is_number(before) => name.push('.'),
            ("gpt", true) => name.push('-'),
            _ => name.push(' '),
        }
        let vowel = |letter: char| "aeiouy".contains(letter);
        let letters = part.chars().all(|letter| letter.is_ascii_lowercase());
        if letters && !part.contains(vowel) {
            // Short for something, such as GPT.
            name.push_str(&part.to_uppercase());
        } else {
            let mut letters = part.chars();
            name.extend(letters.next().into_iter().flat_map(char::to_uppercase));
            name.push_str(letters.as_str());
        }
        before = part;
    }
    name
}

/// What a request cost, or would have at the prices for everyone.
fn cost(request: &Request, prices: Option<&Prices>) -> Option<f64> {
    if request.cost.is_some() {
        return request.cost;
    }
    // The price of faster answers is not in the list.
    if request.fast {
        return None;
    }
    let tokens = &request.tokens;
    let rates = prices?
        .find(&request.maker, &request.model)?
        .rates(tokens.prompt());
    let parts = [
        (tokens.input, rates.input),
        (tokens.cache_read, rates.cache_read),
        (tokens.cache_write, rates.cache_write),
        (tokens.cache_write_long, rates.cache_write_long),
        (tokens.output, rates.output),
    ];
    Some(parts.iter().map(|(count, rate)| *count as f64 * rate).sum())
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sum {
    pub requests: usize,
    /// Those that `cost` leaves out, as nobody says what they cost.
    pub unpriced: usize,
    pub tokens: Tokens,
    /// In dollars.
    pub cost: f64,
}

impl Sum {
    fn add(&mut self, request: &Request, cost: Option<f64>) {
        self.requests += 1;
        self.tokens += request.tokens;
        match cost {
            Some(cost) => self.cost += cost,
            None => self.unpriced += 1,
        }
    }

    /// `None` if the price of none of it is known.
    pub fn known_cost(&self) -> Option<f64> {
        (self.unpriced < self.requests).then_some(self.cost)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Period {
    Day,
    Week,
    Month,
    All,
}

impl Period {
    pub const ALL: [Self; 4] = [Self::Day, Self::Week, Self::Month, Self::All];

    pub fn name(self) -> &'static str {
        match self {
            Self::Day => "24 hours",
            Self::Week => "7 days",
            Self::Month => "30 days",
            Self::All => "Everything",
        }
    }

    /// When each bar begins, and how many days it has. It is none for hours. The
    /// last one has the present in it.
    fn starts(
        self,
        first: SystemTime,
        now: &ZonedDateTime,
    ) -> Result<(Vec<ZonedDateTime>, i64), jiff::Error> {
        if self == Self::Day {
            let past = jiff::SignedDuration::new(
                i64::from(now.minute()) * 60 + i64::from(now.second()),
                now.subsec_nanosecond(),
            );
            let hour = now.checked_sub(past)?;
            let hours = (0..24).rev().map(|ago| hour.checked_sub(ago.hours()));
            return Ok((hours.collect::<Result<_, _>>()?, 0));
        }
        let today = now.date();
        let (bars, days) = match self {
            Self::Day | Self::Week => (7, 1),
            Self::Month => (30, 1),
            Self::All => {
                let first = jiff::Timestamp::try_from(first)?;
                let first = first.to_zoned_datetime(now.time_zone().clone()).date();
                let all = (today.duration_since(first).as_hours() / 24).max(0) + 1;
                let steps = [1, 2, 7, 14, 28, 91];
                let mut steps = steps.into_iter();
                let days = steps.find(|days| all <= days * MOST_BARS).unwrap_or(365);
                // A few bars alone would look lost.
                (((all + days - 1) / days).max(7), days)
            }
        };
        let end = today.tomorrow()?;
        let starts = (1..=bars).rev().map(|ago| {
            let day = end.checked_sub((ago * days).days())?;
            day.to_zoned_datetime(now.time_zone().clone())
        });
        Ok((starts.collect::<Result<_, _>>()?, days))
    }
}

/// Everything in an hour, a day or several.
#[derive(Clone, Debug)]
pub struct Bar {
    /// Short, for below it.
    pub label: String,
    pub name: String,
    /// Of Claude Code, Codex and Verso.
    pub sums: [Sum; 3],
}

impl Bar {
    fn new(start: &ZonedDateTime, days: i64, this_year: i16) -> Self {
        let write = |date: Date, form: &str| {
            let year = if date.year() == this_year { "" } else { " %Y" };
            date.strftime(&format!("{form}{year}")).to_string()
        };
        let date = start.date();
        let (label, name) = match days {
            0 => {
                let hour = start.strftime("%H:%M").to_string();
                let name = format!("{hour}, {}", write(date, "%A %-d %B"));
                (hour, name)
            }
            1 => (write(date, "%-d %b"), write(date, "%A %-d %B")),
            _ => {
                let first = write(date, "%-d %b");
                let last = date.checked_add((days - 1).days()).unwrap_or(date);
                let name = format!("{first} \u{2013} {}", write(last, "%-d %b"));
                (first, name)
            }
        };
        Self {
            label,
            name,
            sums: Default::default(),
        }
    }
}

/// What one model did for one program.
#[derive(Clone, Debug, PartialEq)]
pub struct Model {
    /// `None` is Verso itself.
    pub agent: Option<Agent>,
    pub name: String,
    pub sum: Sum,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Project {
    pub folder: Option<PathBuf>,
    pub sum: Sum,
}

/// Everything in a period. What cost the most comes first.
#[derive(Debug, Default)]
pub struct Overview {
    pub all: Sum,
    pub models: Vec<Model>,
    pub projects: Vec<Project>,
    pub bars: Vec<Bar>,
    /// How many days a bar has, or none if it is an hour.
    pub days: i64,
}

/// The place of a program among the sums of a bar.
pub fn series(agent: Option<Agent>) -> usize {
    match agent {
        Some(Agent::Claude) => 0,
        Some(Agent::Codex) => 1,
        None => 2,
    }
}

impl Overview {
    pub fn new(
        requests: &[Request],
        period: Period,
        now: &ZonedDateTime,
        prices: Option<&Prices>,
    ) -> Self {
        let first = requests.iter().map(|request| request.time).min();
        let first = first.unwrap_or_else(|| now.timestamp().try_into().unwrap_or(UNIX_EPOCH));
        // Fails only for times that no calendar has.
        let (starts, days) = period.starts(first, now).unwrap_or_default();
        let year = now.year();
        let mut bars: Vec<_> = starts
            .iter()
            .map(|start| Bar::new(start, days, year))
            .collect();
        let starts: Vec<_> = starts
            .iter()
            .filter_map(|start| SystemTime::try_from(start).ok())
            .collect();
        let mut all = Sum::default();
        let mut models: HashMap<(Option<Agent>, String), Sum> = HashMap::new();
        let mut projects: HashMap<Option<&Path>, Sum> = HashMap::new();
        for request in requests {
            let begun = starts.partition_point(|start| *start <= request.time);
            let Some(bar) = begun.checked_sub(1).and_then(|index| bars.get_mut(index)) else {
                continue;
            };
            let mut name = model_name(&request.model);
            if request.fast {
                name.push_str(" (fast)");
            }
            let cost = cost(request, prices);
            let sums = [
                &mut all,
                &mut bar.sums[series(request.agent)],
                models.entry((request.agent, name)).or_default(),
                projects.entry(request.project.as_deref()).or_default(),
            ];
            sums.into_iter().for_each(|sum| sum.add(request, cost));
        }
        let by_cost = |a: &Sum, b: &Sum| {
            let cost = |sum: &Sum| sum.known_cost().unwrap_or(-1.);
            let order = cost(b).total_cmp(&cost(a));
            order.then(b.tokens.all().cmp(&a.tokens.all()))
        };
        let models = models.into_iter();
        let mut models: Vec<_> = models
            .map(|((agent, name), sum)| Model { agent, name, sum })
            .collect();
        models.sort_by(|a, b| by_cost(&a.sum, &b.sum).then_with(|| a.name.cmp(&b.name)));
        let projects = projects.into_iter();
        let mut projects: Vec<_> = projects
            .map(|(folder, sum)| Project {
                folder: folder.map(Path::to_owned),
                sum,
            })
            .collect();
        projects.sort_by(|a, b| by_cost(&a.sum, &b.sum).then_with(|| a.folder.cmp(&b.folder)));
        Self {
            all,
            models,
            projects,
            bars,
            days,
        }
    }

    /// Of Claude Code, Codex or Verso alone.
    pub fn of(&self, agent: Option<Agent>) -> Sum {
        let mut together = Sum::default();
        for model in self.models.iter().filter(|model| model.agent == agent) {
            together.requests += model.sum.requests;
            together.unpriced += model.sum.unpriced;
            together.tokens += model.sum.tokens;
            together.cost += model.sum.cost;
        }
        together
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use jiff::tz::TimeZone;

    /// Half past two on a Tuesday.
    fn now() -> ZonedDateTime {
        let time = jiff::civil::date(2026, 12, 29).at(14, 30, 0, 0);
        time.to_zoned_datetime(TimeZone::UTC).unwrap()
    }

    pub fn request(agent: Option<Agent>, model: &str, time: SystemTime) -> Request {
        Request {
            agent,
            maker: "anyone".into(),
            model: model.into(),
            fast: false,
            time,
            project: Some("/code/verso".into()),
            tokens: Tokens {
                input: 100,
                cache_read: 1000,
                output: 10,
                ..Tokens::default()
            },
            cost: None,
        }
    }

    fn hours_ago(hours: u64) -> SystemTime {
        SystemTime::try_from(now()).unwrap() - Duration::from_secs(hours * 60 * 60)
    }

    #[test]
    fn models_have_the_names_that_people_use() {
        for (id, name) in [
            ("claude-opus-5-5", "Claude Opus 5.5"),
            ("claude-opus-5-6[1m]", "Claude Opus 5.6"),
            ("claude-haiku-4-5-20251001", "Claude Haiku 4.5"),
            ("claude-3-5-sonnet-20241022", "Claude 3.5 Sonnet"),
            ("claude-sonnet-4-20250514", "Claude Sonnet 4"),
            ("~anthropic/claude-haiku-latest", "Claude Haiku Latest"),
            ("gpt-5.6-terra", "GPT-5.6 Terra"),
            ("gpt-4o-2024-08-06", "GPT 4o"),
            ("codex-auto-review", "Codex Auto Review"),
            ("z-ai/glm-4.6", "GLM 4.6"),
            ("20251001", "20251001"),
            ("", ""),
        ] {
            assert_eq!(model_name(id), name, "{id}");
        }
    }

    #[test]
    fn everything_is_summed_up_by_time_model_and_project() {
        let mut fast = request(Some(Agent::Claude), "claude-x", hours_ago(0));
        fast.fast = true;
        let mut own = request(None, "claude-x", hours_ago(15));
        own.cost = Some(0.5);
        own.project = None;
        let requests = [
            request(Some(Agent::Claude), "claude-x", hours_ago(0)),
            // The same model on another day.
            request(Some(Agent::Claude), "claude-x-20260101", hours_ago(3 * 24)),
            request(Some(Agent::Codex), "gpt-x", hours_ago(20 * 24)),
            request(Some(Agent::Codex), "gpt-x", hours_ago(100 * 24)),
            fast,
            own,
        ];
        let sums = |period| Overview::new(&requests, period, &now(), None);
        let all = Period::ALL.map(|period| sums(period).all.requests);
        assert_eq!(all, [3, 4, 5, 6]);

        // Yesterday evening is less than a day ago, but another day.
        let week = sums(Period::Week);
        let counts = |bar: &Bar| bar.sums.map(|sum| sum.requests);
        assert_eq!(week.bars.len(), 7);
        assert_eq!(counts(&week.bars[6]), [2, 0, 0]);
        assert_eq!(counts(&week.bars[5]), [0, 0, 1]);
        assert_eq!(counts(&week.bars[3]), [1, 0, 0]);
        assert_eq!(week.bars[6].name, "Tuesday 29 December");

        let day = sums(Period::Day);
        assert_eq!((day.bars.len(), &*day.bars[23].label), (24, "14:00"));
        assert_eq!(counts(&day.bars[8]), [0, 0, 1]);

        // Two days for each bar, up to today.
        let every = sums(Period::All);
        assert_eq!((every.days, every.bars.len()), (2, 51));
        assert_eq!(every.bars[50].name, "28 Dec \u{2013} 29 Dec");
        assert_eq!(counts(&every.bars[0]), [0, 1, 0]);

        // What was paid is known without any prices.
        assert_eq!((every.all.known_cost(), every.all.unpriced), (Some(0.5), 5));
        let names = every.models.iter().map(|model| &*model.name);
        let names: Vec<_> = names.collect();
        assert_eq!(names[0], "Claude X");
        assert_eq!(every.models[0].agent, None);
        assert!(names.contains(&"Claude X (fast)") && names.len() == 4);
        assert_eq!(every.of(Some(Agent::Claude)).requests, 3);
        assert_eq!(every.projects.len(), 2);
        assert_eq!(every.projects[1].sum.known_cost(), None);
        assert_eq!(every.projects[1].sum.requests, 5);
    }

    #[test]
    fn what_verso_asks_itself_is_kept_with_its_price() {
        let usage = Usage {
            id: None,
            model: "typesafe/jev-2".into(),
            input: 6,
            cache_read: 4,
            cache_write: 0,
            output: 3,
            cost: 0.5,
        };
        let (id, request) = own_request(usage, Path::new("/code/verso"), hours_ago(0));
        assert!(id.starts_with("verso-"));
        assert_eq!((&*request.maker, &*request.model), ("typesafe", "jev-2"));
        assert_eq!((request.agent, request.tokens.all()), (None, 13));
        assert_eq!(cost(&request, None), Some(0.5));
    }
}
