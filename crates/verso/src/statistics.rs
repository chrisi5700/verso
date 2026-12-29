//! The page that shows how many tokens each model took, and what they would have
//! cost over the API.

use crate::agent::thousands;
use crate::by_purpose::dollars;
use crate::chats::agent_mark;
use crate::settings;
use crate::theme::{self, rgb, ui};
use crate::window::{count, ellipsis, muted, segment, segments};
use gpui::{App, Context, FontWeight, SharedString, Task, Window, div, prelude::*};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};
use verso_agent::{Agent, Request, Tokens};
use verso_model::{OpenRouter, Prices};

const DAY: Duration = Duration::from_secs(24 * 60 * 60);
const FIRST_SAVE: Duration = Duration::from_secs(20);
const NUMBER_WIDTH: f32 = 100.;
const PRICE_WIDTH: f32 = 130.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Period {
    Day,
    Week,
    Month,
    All,
}

impl Period {
    const ALL: [Self; 4] = [Self::Day, Self::Week, Self::Month, Self::All];

    fn name(self) -> &'static str {
        match self {
            Self::Day => "24 hours",
            Self::Week => "7 days",
            Self::Month => "30 days",
            Self::All => "Everything",
        }
    }

    /// When it began, unless it has no beginning.
    fn start(self, now: SystemTime) -> Option<SystemTime> {
        let days = match self {
            Self::Day => 1,
            Self::Week => 7,
            Self::Month => 30,
            Self::All => return None,
        };
        now.checked_sub(DAY * days)
    }
}

/// What one model did.
#[derive(Clone, Debug, PartialEq)]
struct Row {
    agent: Agent,
    model: String,
    fast: bool,
    requests: usize,
    tokens: Tokens,
    /// In dollars, if the price is known.
    cost: Option<f64>,
}

pub struct StatisticsPage {
    period: Period,
    /// `None` until they have been read.
    requests: Option<Vec<Request>>,
    /// Why the history could not be saved, if so.
    unsaved: Option<SharedString>,
    /// `None` until they have been fetched.
    prices: Option<Result<Prices, SharedString>>,
    /// Those of the period, most expensive first.
    rows: Vec<Row>,
    _reading: Task<()>,
    _fetching: Task<()>,
}

/// Where Verso keeps the numbers. Tests keep nothing.
fn history(cx: &App) -> Option<PathBuf> {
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
            timer.timer(DAY / 4).await;
        }
    };
    executor.spawn(keep).detach();
}

/// What a request would have cost.
fn cost(request: &Request, prices: &Prices) -> Option<f64> {
    // The price of faster answers is not in the list.
    if request.fast {
        return None;
    }
    let tokens = &request.tokens;
    let rates = prices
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

fn rows(requests: &[Request], since: Option<SystemTime>, prices: Option<&Prices>) -> Vec<Row> {
    let mut rows: HashMap<(Agent, &str, bool), Row> = HashMap::new();
    let requests = requests.iter();
    for request in requests.filter(|request| since.is_none_or(|since| request.time >= since)) {
        let key = (request.agent, &*request.model, request.fast);
        let row = rows.entry(key).or_insert_with(|| Row {
            agent: request.agent,
            model: request.model.clone(),
            fast: request.fast,
            requests: 0,
            tokens: Tokens::default(),
            cost: Some(0.),
        });
        row.requests += 1;
        row.tokens += request.tokens;
        let cost = prices.and_then(|prices| cost(request, prices));
        row.cost = row.cost.zip(cost).map(|(sum, cost)| sum + cost);
    }
    let mut rows: Vec<_> = rows.into_values().collect();
    rows.sort_by(|a, b| {
        let by_cost = b.cost.unwrap_or(-1.).total_cmp(&a.cost.unwrap_or(-1.));
        by_cost
            .then(b.tokens.all().cmp(&a.tokens.all()))
            .then_with(|| a.model.cmp(&b.model))
    });
    rows
}

impl StatisticsPage {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            period: Period::Month,
            requests: None,
            unsaved: None,
            prices: None,
            rows: Vec::new(),
            _reading: Task::ready(()),
            _fetching: Task::ready(()),
        };
        this.read_again(cx);
        this
    }

    /// Takes in what was used since. What is shown stays until then.
    pub fn read_again(&mut self, cx: &mut Context<Self>) {
        // Tests know neither the chats on this computer nor the network.
        if cfg!(test) {
            return;
        }
        let history = history(cx);
        let requests = cx
            .background_executor()
            .spawn(async move { verso_agent::requests(history.as_deref()) });
        self._reading = cx.spawn(async move |this, cx| {
            let (requests, unsaved) = requests.await;
            // Fails only if the page has closed.
            let _ = this.update(cx, |this, cx| {
                this.requests = Some(requests);
                this.unsaved = unsaved.map(|error| error.to_string().into());
                this.sum_up(cx);
            });
        });
        if matches!(self.prices, Some(Ok(_))) {
            return;
        }
        let prices = cx
            .background_executor()
            .spawn(async { OpenRouter::default().prices() });
        self._fetching = cx.spawn(async move |this, cx| {
            let prices = prices.await.map_err(|error| error.to_string().into());
            // Fails only if the page has closed.
            let _ = this.update(cx, |this, cx| {
                this.prices = Some(prices);
                this.sum_up(cx);
            });
        });
    }

    fn sum_up(&mut self, cx: &mut Context<Self>) {
        let prices = self.prices.as_ref().and_then(|prices| prices.as_ref().ok());
        let requests = self.requests.as_deref().unwrap_or_default();
        self.rows = rows(requests, self.period.start(SystemTime::now()), prices);
        cx.notify();
    }

    fn periods(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let periods = Period::ALL.map(|period| {
            segment(period.name(), self.period == period).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.period = period;
                    this.sum_up(cx);
                },
            ))
        });
        segments().children(periods)
    }

    /// What everything cost together, and what is missing from that.
    fn total(&self) -> String {
        match &self.prices {
            None => return "Fetching prices".into(),
            Some(Err(error)) => return format!("The prices could not be fetched: {error}"),
            Some(Ok(_)) => {}
        }
        let known: Vec<_> = self.rows.iter().filter_map(|row| row.cost).collect();
        let total = match known.is_empty() {
            true => return "No price is known".into(),
            false => format!("About {} at API prices", dollars(known.iter().sum())),
        };
        match self.rows.len() - known.len() {
            0 => total,
            missing => format!(
                "{total}, without {} of unknown price",
                count(missing, "model")
            ),
        }
    }

    fn price(&self, row: &Row) -> gpui::Div {
        match row.cost {
            Some(cost) => div().child(dollars(cost)),
            None if matches!(self.prices, Some(Ok(_))) => muted("Unknown"),
            None => muted("\u{2013}"),
        }
    }
}

/// A line of the table: a model and numbers about it.
fn line(model: impl IntoElement, numbers: [String; 5], price: gpui::Div) -> gpui::Div {
    let numbers = numbers.map(|text| div().w(ui(NUMBER_WIDTH)).text_right().child(text));
    div()
        .flex_none()
        .min_h(ui(30.))
        .px_3()
        .flex()
        .items_center()
        .gap_2()
        .border_b_1()
        .border_color(rgb(theme::ROW_LINE))
        .child(model)
        .children(numbers)
        .child(price.w(ui(PRICE_WIDTH)).text_right())
}

fn numbers(requests: usize, tokens: &Tokens) -> [String; 5] {
    [
        requests.to_string(),
        thousands(tokens.input),
        thousands(tokens.cache_write + tokens.cache_write_long),
        thousands(tokens.cache_read),
        thousands(tokens.output),
    ]
}

impl Render for StatisticsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut all = Tokens::default();
        self.rows.iter().for_each(|row| all += row.tokens);
        let requests = self.rows.iter().map(|row| row.requests).sum();
        let titles = ["Requests", "Input", "Cache written", "Cache read", "Output"];
        let titles = line(
            div().flex_1().child("Model"),
            titles.map(String::from),
            div().child("At API prices"),
        );
        let rows = self.rows.iter().map(|row| {
            let name = match row.fast {
                true => format!("{} (fast)", row.model),
                false => row.model.clone(),
            };
            let model = div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap_2()
                .child(agent_mark(row.agent, 14.))
                .child(ellipsis(name));
            line(model, numbers(row.requests, &row.tokens), self.price(row))
        });
        let known = self.rows.iter().filter_map(|row| row.cost);
        let sum = Row {
            agent: Agent::Claude,
            model: String::new(),
            fast: false,
            requests,
            tokens: all,
            cost: known.reduce(|sum, cost| sum + cost),
        };
        let sum = line(
            div().flex_1().child("Together"),
            numbers(requests, &all),
            self.price(&sum),
        );
        let empty = match self.requests {
            None => Some("Reading the chats"),
            Some(_) if self.rows.is_empty() => Some("No model was used in this time"),
            Some(_) => None,
        };
        let note = "Counts all chats with Claude Code and Codex on this computer, in every \
            project and also outside Verso. Verso keeps the numbers when those programs \
            delete the chats. A subscription does not charge these prices. \
            They are the current ones, as listed by OpenRouter.";
        div()
            .id("statistics")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .pb_5()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .px_3()
                    .py(ui(12.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .text_size(ui(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(match empty {
                                Some(why) => why.to_owned(),
                                None => self.total(),
                            }),
                    )
                    .child(self.periods(cx)),
            )
            .when(empty.is_none(), |page| {
                page.child(titles.text_color(rgb(theme::MUTED)))
                    .children(rows)
                    .child(sum.font_weight(FontWeight::SEMIBOLD))
            })
            .children(self.unsaved.clone().map(|why| {
                div()
                    .px_3()
                    .pt_3()
                    .text_color(rgb(theme::REMOVED))
                    .child(format!("The history could not be saved: {why}"))
            }))
            .child(muted(note).flex_none().px_3().pt_3().max_w(ui(760.)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::tests::{open, settle};
    use crate::command::Command;
    use gpui::TestAppContext;

    fn request(agent: Agent, model: &str, days: u32) -> Request {
        Request {
            agent,
            maker: "anyone".into(),
            model: model.into(),
            fast: false,
            time: SystemTime::now() - DAY * days,
            tokens: Tokens {
                input: 100,
                cache_read: 1000,
                output: 10,
                ..Tokens::default()
            },
        }
    }

    #[test]
    fn models_are_summed_up_for_a_time() {
        let mut fast = request(Agent::Claude, "claude-x", 0);
        fast.fast = true;
        let requests = [
            request(Agent::Claude, "claude-x", 0),
            request(Agent::Claude, "claude-x", 3),
            request(Agent::Codex, "gpt-x", 20),
            fast,
        ];
        let start = |period: Period| period.start(SystemTime::now());
        let found = |period| {
            let rows = rows(&requests, start(period), None);
            rows.iter().map(|row| row.requests).sum::<usize>()
        };
        assert_eq!(Period::ALL.map(found), [2, 3, 4, 4]);
        let all = rows(&requests, None, None);
        assert_eq!(all.len(), 3);
        assert_eq!((all[0].requests, all[0].tokens.cache_read), (2, 2000));
        assert!(all.iter().all(|row| row.cost.is_none()));
    }

    #[gpui::test]
    fn the_page_opens_in_a_tab_and_says_what_is_missing(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (view, cx) = open(directory.path(), ["old\n", "new\n"], cx);
        view.update_in(cx, |view, window, cx| {
            view.run(Command::ShowStatistics, window, cx);
        });
        settle(cx);
        let page = view.read_with(cx, |view, _| view.statistics.clone().unwrap());
        page.update(cx, |page, cx| {
            page.requests = Some(vec![request(Agent::Codex, "gpt-x", 0)]);
            page.prices = Some(Ok(Prices::default()));
            page.sum_up(cx);
            assert_eq!(page.total(), "No price is known");
            page.prices = Some(Err("offline".into()));
            page.sum_up(cx);
            assert!(page.total().ends_with("offline") && page.rows.len() == 1);
        });
        settle(cx);
        view.update_in(cx, |view, window, cx| {
            view.run(Command::CloseTab, window, cx);
            assert!(view.statistics.is_none() && view.tab == crate::window::Tab::Code);
        });
    }
}
