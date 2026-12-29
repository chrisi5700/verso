//! The page that shows how many tokens the models took, and what they would have
//! cost over the API: by day, by model and by project.

use crate::agent::{framed, thousands};
use crate::by_purpose::dollars;
use crate::chats::agent_mark;
use crate::media;
use crate::theme::{self, Color, rgb, ui};
use crate::usage::{self, Bar, Overview, Period, Sum, series};
use crate::window::{count, ellipsis, icon, muted, segment, segments};
use gpui::{
    AnyElement, Context, FontWeight, SharedString, Task, Window, div, prelude::*, px, relative,
};
use gpui_component::tooltip::Tooltip;
use jiff::ZonedDateTime;
use std::path::Path;
use verso_agent::{Agent, Request, Tokens};
use verso_model::{OpenRouter, Prices};

const NUMBER_WIDTH: f32 = 90.;
const PRICE_WIDTH: f32 = 110.;
const PLOT_HEIGHT: f32 = 180.;
/// The space for the numbers beside the bars.
const SCALE_WIDTH: f32 = 52.;
/// Dates below the bars, at most.
const MOST_LABELS: usize = 8;
/// Projects that are shown at first.
const FEW_PROJECTS: usize = 8;
/// From the bottom of a bar to its top.
const SERIES: [(Option<Agent>, Color); 3] = [
    (Some(Agent::Claude), theme::AGENT),
    (Some(Agent::Codex), theme::CODEX),
    (None, theme::BAR_ADDED),
];

pub struct StatisticsPage {
    period: Period,
    /// `None` until they have been read.
    requests: Option<Vec<Request>>,
    /// Why the history could not be saved, if so.
    unsaved: Option<SharedString>,
    /// `None` until they have been fetched.
    prices: Option<Result<Prices, SharedString>>,
    /// Of the period.
    overview: Overview,
    all_projects: bool,
    _reading: Task<()>,
    _fetching: Task<()>,
}

impl StatisticsPage {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            period: Period::Month,
            requests: None,
            unsaved: None,
            prices: None,
            overview: Overview::default(),
            all_projects: false,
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
        let history = usage::history(cx);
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
        if self.priced() {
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

    fn priced(&self) -> bool {
        matches!(self.prices, Some(Ok(_)))
    }

    fn sum_up(&mut self, cx: &mut Context<Self>) {
        let prices = self.prices.as_ref().and_then(|prices| prices.as_ref().ok());
        let requests = self.requests.as_deref().unwrap_or_default();
        self.overview = Overview::new(requests, self.period, &ZonedDateTime::now(), prices);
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
    fn total(&self) -> (String, String) {
        let none = || "\u{2013}".to_owned();
        match &self.prices {
            None => return (none(), "Fetching prices".into()),
            Some(Err(error)) => {
                return (none(), format!("The prices could not be fetched: {error}"));
            }
            Some(Ok(_)) => {}
        }
        let Some(cost) = self.overview.all.known_cost() else {
            return (none(), "No price is known".into());
        };
        let models = self.overview.models.iter();
        let missing = models.filter(|model| model.sum.unpriced > 0).count();
        let note = match missing {
            0 => "Everything together".into(),
            _ => format!("Without {} of unknown price", count(missing, "model")),
        };
        (money(cost), note)
    }

    fn cards(&self) -> impl IntoElement + use<> {
        let overview = &self.overview;
        let own = overview.of(None);
        let (total, note) = self.total();
        let tokens = &overview.all.tokens;
        let cached = match tokens.prompt() {
            0 => "Nothing was sent".into(),
            prompt => {
                let share = tokens.cache_read as f64 / prompt as f64;
                format!("{:.0}% of the input came from the cache", share * 100.)
            }
        };
        let own_note = match own.requests {
            0 => "Nothing noted in this time".into(),
            requests => format!("{} by Verso itself", count(requests, "request")),
        };
        let projects = overview.projects.iter();
        let projects = projects.filter(|project| project.folder.is_some()).count();
        let cards = [
            ("At API prices", total, note),
            ("Paid to OpenRouter", money(own.cost), own_note),
            ("Tokens", thousands(tokens.all()), cached),
            (
                "Requests",
                media::thousands(overview.all.requests),
                format!("In {}", count(projects, "project")),
            ),
        ];
        let cards = cards.map(|(title, value, note)| {
            panel()
                .flex_1()
                .min_w(ui(190.))
                .p(ui(14.))
                .gap_1()
                .child(muted(title))
                .child(
                    div()
                        .text_size(ui(22.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(value),
                )
                .child(muted(note).text_size(ui(12.)))
        });
        div().flex().flex_wrap().gap_3().children(cards)
    }

    fn chart(&self) -> impl IntoElement + use<> {
        // Without prices there are still the tokens.
        let by_cost = self.priced() && self.overview.all.cost > 0.;
        let measure = if by_cost {
            Measure::Cost
        } else {
            Measure::Tokens
        };
        let bars = &self.overview.bars;
        let heights = bars.iter().map(|bar| measure.all(bar));
        let (step, top) = scale(heights.fold(0., f64::max));
        let lines = (0..=(top / step).round() as usize).map(|index| {
            let value = index as f64 * step;
            let bottom = ui((value / top) as f32 * PLOT_HEIGHT);
            let line = div()
                .absolute()
                .left(ui(SCALE_WIDTH))
                .right_0()
                .bottom(bottom)
                .h(px(1.))
                .bg(rgb(theme::ROW_LINE));
            let number = div()
                .absolute()
                .left_0()
                .w(ui(SCALE_WIDTH - 8.))
                .bottom(bottom - ui(8.))
                .h(ui(16.))
                .line_height(ui(16.))
                .text_size(ui(11.))
                .text_right()
                .text_color(rgb(theme::MUTED))
                .child(measure.tick(value, step));
            [line, number]
        });
        let columns = bars
            .iter()
            .enumerate()
            .map(|(index, bar)| column(index, bar, measure, top));
        let every = bars.len().div_ceil(MOST_LABELS).max(1);
        let labels = bars.iter().enumerate().rev().step_by(every);
        let labels = labels.map(|(index, bar)| {
            div()
                .absolute()
                .left(relative((index as f32 + 0.5) / bars.len() as f32))
                .ml(ui(-50.))
                .w(ui(100.))
                .text_center()
                .whitespace_nowrap()
                .child(bar.label.clone())
        });
        let shown = SERIES
            .into_iter()
            .filter(|(agent, _)| self.overview.of(*agent).requests > 0);
        let shown: Vec<_> = shown.collect();
        // A single one needs no explanation.
        let legend = shown.iter().filter(|_| shown.len() > 1);
        let legend = legend.map(|(agent, colour)| {
            div()
                .flex()
                .items_center()
                .gap(ui(6.))
                .child(swatch(*colour))
                .child(muted(user(*agent)))
        });
        let what = match measure {
            Measure::Cost => "Cost",
            Measure::Tokens => "Tokens",
        };
        let title = match self.overview.days {
            0 => format!("{what} per hour"),
            1 => format!("{what} per day"),
            days => format!("{what} per {days} days"),
        };
        panel()
            .p(ui(14.))
            .gap(ui(18.))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .gap_2()
                    .child(heading(title))
                    .child(div().flex().gap_4().children(legend)),
            )
            .child(
                div()
                    .relative()
                    .h(ui(PLOT_HEIGHT))
                    .children(lines.flatten())
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left(ui(SCALE_WIDTH))
                            .right_0()
                            .flex()
                            .children(columns),
                    ),
            )
            .child(
                div()
                    .relative()
                    .mt(ui(-12.))
                    .ml(ui(SCALE_WIDTH))
                    .h(ui(16.))
                    .text_size(ui(11.))
                    .text_color(rgb(theme::MUTED))
                    .children(labels),
            )
    }

    fn price(&self, sum: &Sum) -> gpui::Div {
        match sum.known_cost() {
            // Verso's own requests are known without prices, the others not.
            Some(cost) if self.priced() || sum.unpriced == 0 => div().child(money(cost)),
            _ if self.priced() => muted("Unknown"),
            _ => muted("\u{2013}"),
        }
    }

    /// What a row has of the most expensive one.
    fn share(&self, sum: &Sum, most: Option<&Sum>) -> f32 {
        let size = |sum: &Sum| match self.priced() {
            true => sum.cost,
            false => sum.tokens.all() as f64,
        };
        let most = most.map_or(0., size);
        if most > 0. {
            (size(sum) / most) as f32
        } else {
            0.
        }
    }

    fn models(&self) -> impl IntoElement + use<> {
        let titles = ["Requests", "Input", "Cache written", "Cache read", "Output"];
        let models = &self.overview.models;
        let most = models.first().map(|model| &model.sum);
        let rows = models.iter().map(|model| {
            let mark = match model.agent {
                Some(agent) => agent_mark(agent, 14.),
                None => icon("sparkles", 14., theme::BAR_ADDED).into_any_element(),
            };
            let name = div()
                .flex()
                .items_center()
                .gap_2()
                .child(mark)
                .child(ellipsis(model.name.clone()));
            let (_, colour) = SERIES[series(model.agent)];
            let name = measured(name, self.share(&model.sum, most), colour);
            let Tokens {
                input,
                cache_read,
                cache_write,
                cache_write_long,
                output,
            } = model.sum.tokens;
            let tokens = [input, cache_write + cache_write_long, cache_read, output];
            let numbers = [media::thousands(model.sum.requests)]
                .into_iter()
                .chain(tokens.map(thousands));
            line(name, numbers, self.price(&model.sum))
        });
        table("Models", titles, rows)
    }

    fn projects(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let projects = &self.overview.projects;
        let most = projects.first().map(|project| &project.sum);
        let few = match self.all_projects {
            true => projects.len(),
            false => FEW_PROJECTS,
        };
        let home = dirs::home_dir();
        let rows = projects.iter().take(few).map(|project| {
            let (name, place) = match &project.folder {
                Some(folder) => named(folder, home.as_deref()),
                None => ("Unknown".into(), String::new()),
            };
            let name = div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_none()
                        .max_w(relative(0.6))
                        .truncate()
                        .child(name),
                )
                .child(ellipsis(place).text_color(rgb(theme::MUTED)));
            let name = measured(name, self.share(&project.sum, most), theme::ACCENT);
            let sum = &project.sum;
            let numbers = [media::thousands(sum.requests), thousands(sum.tokens.all())];
            line(name, numbers, self.price(sum))
        });
        let more = (projects.len() > FEW_PROJECTS).then(|| {
            let label = match self.all_projects {
                true => "Show fewer".to_owned(),
                false => format!("Show all {}", projects.len()),
            };
            let button = framed(segment(label, false)).on_click(cx.listener(|this, _, _, cx| {
                this.all_projects = !this.all_projects;
                cx.notify();
            }));
            div().flex().px(ui(14.)).pt(ui(10.)).child(button)
        });
        table("Projects", ["Requests", "Tokens"], rows).children(more)
    }
}

/// What the height of a bar means.
#[derive(Clone, Copy)]
enum Measure {
    Cost,
    Tokens,
}

impl Measure {
    fn of(self, sum: &Sum) -> f64 {
        match self {
            Self::Cost => sum.cost,
            Self::Tokens => sum.tokens.all() as f64,
        }
    }

    fn all(self, bar: &Bar) -> f64 {
        bar.sums.iter().map(|sum| self.of(sum)).sum()
    }

    fn text(self, value: f64) -> String {
        match self {
            Self::Cost => money(value),
            Self::Tokens => thousands(value as u64),
        }
    }

    /// A number of the scale, which has a line at every `step`.
    fn tick(self, value: f64, step: f64) -> String {
        match self {
            Self::Tokens => thousands(value.round() as u64),
            Self::Cost if step >= 1. => format!("${}", media::thousands(value.round() as usize)),
            Self::Cost => {
                let digits = (-step.log10().floor()).max(2.) as usize;
                format!("${value:.digits$}")
            }
        }
    }
}

/// The distance between the lines of a scale and where it ends, both round
/// numbers.
fn scale(most: f64) -> (f64, f64) {
    if most <= 0. {
        return (1., 1.);
    }
    let rough = most / 4.;
    let power = 10f64.powf(rough.log10().floor());
    let steps = [1., 2., 5., 10.].map(|step| step * power);
    let step = steps.into_iter().find(|step| *step >= rough);
    let step = step.unwrap_or(10. * power);
    (step, (most / step).ceil() * step)
}

/// Dollars, also large sums and none.
fn money(cost: f64) -> String {
    match cost {
        0. => "$0.00".into(),
        ..1000. => dollars(cost),
        _ => {
            let cents = (cost * 100.).round() as usize;
            format!("${}.{:02}", media::thousands(cents / 100), cents % 100)
        }
    }
}

/// The name of a project, and the folder it is in.
fn named(folder: &Path, home: Option<&Path>) -> (String, String) {
    let name = folder.file_name().unwrap_or(folder.as_os_str());
    let parent = folder.parent().unwrap_or(Path::new(""));
    let place = match home.and_then(|home| parent.strip_prefix(home).ok()) {
        Some(rest) => Path::new("~").join(rest),
        None => parent.to_owned(),
    };
    let place = place.display().to_string();
    let place = place.trim_end_matches(std::path::MAIN_SEPARATOR);
    (name.to_string_lossy().into_owned(), place.to_owned())
}

fn user(agent: Option<Agent>) -> &'static str {
    agent.map_or("Verso", Agent::name)
}

fn panel() -> gpui::Div {
    div()
        .flex_none()
        .flex()
        .flex_col()
        .rounded(ui(8.))
        .bg(rgb(theme::PANEL))
}

fn heading(text: impl Into<SharedString>) -> gpui::Div {
    div().font_weight(FontWeight::SEMIBOLD).child(text.into())
}

fn swatch(colour: Color) -> gpui::Div {
    div()
        .flex_none()
        .size(ui(10.))
        .rounded(ui(2.))
        .bg(rgb(colour))
}

/// A bar of the chart. All of its height reacts to the mouse.
fn column(index: usize, bar: &Bar, measure: Measure, top: f64) -> AnyElement {
    let parts = SERIES.iter().zip(&bar.sums);
    let parts = parts.map(|((_, colour), sum)| {
        let height = (measure.of(sum) / top) as f32 * PLOT_HEIGHT;
        (*colour, height)
    });
    // Less than that cannot be seen.
    let mut parts: Vec<_> = parts.filter(|(_, height)| *height >= 0.5).collect();
    let last = parts.len().saturating_sub(1);
    let parts = parts
        .drain(..)
        .enumerate()
        .map(|(place, (colour, height))| {
            // The gap belongs to the part above it, so the top stays right.
            let gap = if place > 0 { 2. } else { 0. };
            div()
                .w_full()
                .h(ui((height - gap).max(1.)))
                .mb(ui(gap))
                .bg(rgb(colour))
                .when(place == last, |part| {
                    part.rounded_t(ui((height - gap).clamp(0., 4.)))
                })
        });
    let parts: Vec<_> = parts.collect();
    let told = bar.clone();
    let explained = bar.sums.iter().any(|sum| sum.requests > 0);
    div()
        .id(index)
        .flex_1()
        .min_w_0()
        .h_full()
        .px(px(1.))
        .flex()
        .justify_center()
        .hover(|style| style.bg(rgb(theme::HOVERED)))
        .child(
            div()
                .w_full()
                .max_w(ui(24.))
                .h_full()
                .flex()
                .flex_col()
                .justify_end()
                // The first is at the bottom.
                .children(parts.into_iter().rev()),
        )
        .when(explained, |column| {
            column.tooltip(move |window, cx| {
                let bar = told.clone();
                Tooltip::element(move |_, _| explanation(&bar, measure)).build(window, cx)
            })
        })
        .into_any_element()
}

/// What a bar is made of.
fn explanation(bar: &Bar, measure: Measure) -> gpui::Div {
    let row = |mark: gpui::Div, name: &str, value: f64| {
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(mark)
            .child(ellipsis(name.to_owned()))
            .child(div().flex_none().child(measure.text(value)))
    };
    let parts = SERIES.iter().zip(&bar.sums);
    let used = parts.filter(|(_, sum)| sum.requests > 0);
    let rows: Vec<_> = used
        .map(|((agent, colour), sum)| row(swatch(*colour), user(*agent), measure.of(sum)))
        .collect();
    let together = (rows.len() > 1).then(|| {
        let none = div().flex_none().size(ui(10.));
        row(none, "Together", measure.all(bar))
    });
    let unpriced: usize = bar.sums.iter().map(|sum| sum.unpriced).sum();
    let unpriced = (unpriced > 0 && matches!(measure, Measure::Cost)).then(|| {
        muted(format!(
            "Without {} of unknown price",
            count(unpriced, "request")
        ))
    });
    div()
        .min_w(ui(190.))
        .flex()
        .flex_col()
        .gap_1()
        .child(heading(bar.name.clone()))
        .children(rows)
        .children(together)
        .children(unpriced)
}

/// A name with a thin bar below it, as long as its share.
fn measured(name: gpui::Div, share: f32, colour: Color) -> gpui::Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(ui(5.))
        .child(name)
        .child(
            div()
                .h(ui(3.))
                .rounded(ui(1.5))
                .bg(rgb(theme::ROW_LINE))
                .child(
                    div()
                        .h_full()
                        .w(relative(share.clamp(0., 1.)))
                        .rounded(ui(1.5))
                        .bg(rgb(colour)),
                ),
        )
}

/// A line of a table: a name and numbers about it.
fn line(
    name: impl IntoElement,
    numbers: impl IntoIterator<Item = String>,
    price: gpui::Div,
) -> gpui::Div {
    let numbers = numbers.into_iter().map(|text| {
        div()
            .flex_none()
            .w(ui(NUMBER_WIDTH))
            .text_right()
            .child(text)
    });
    div()
        .flex_none()
        .px(ui(14.))
        .py(ui(7.))
        .flex()
        .items_center()
        .gap_2()
        .border_t_1()
        .border_color(rgb(theme::ROW_LINE))
        .child(name)
        .children(numbers)
        .child(price.flex_none().w(ui(PRICE_WIDTH)).text_right())
}

fn table<const N: usize>(
    title: &'static str,
    columns: [&'static str; N],
    rows: impl Iterator<Item = gpui::Div>,
) -> gpui::Div {
    let titles = line(
        heading(title).flex_1().text_color(rgb(theme::TEXT)),
        columns.map(String::from),
        div().child("At API prices"),
    );
    panel()
        .py(ui(7.))
        .child(titles.border_t_0().text_color(rgb(theme::MUTED)))
        .children(rows)
}

impl Render for StatisticsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let empty = match self.requests {
            None => Some("Reading the chats"),
            Some(_) if self.overview.all.requests == 0 => Some("No model was used in this time"),
            Some(_) => None,
        };
        let note = "Counts all chats with Claude Code and Codex on this computer, also outside \
            Verso, and what Verso itself asks over OpenRouter. Verso keeps the numbers when \
            those programs delete the chats. The prices are the current ones, as listed by \
            OpenRouter. A subscription does not charge them.";
        let page = div()
            .w_full()
            .max_w(ui(1100.))
            .flex_none()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(heading("Tokens and costs").text_size(ui(16.)))
                    .child(self.periods(cx)),
            )
            .map(|page| match empty {
                Some(why) => page.child(muted(why).py(ui(40.)).text_center()),
                None => page
                    .child(self.cards())
                    .child(self.chart())
                    .child(self.models())
                    .child(self.projects(cx)),
            })
            .children(self.unsaved.clone().map(|why| {
                div()
                    .text_color(rgb(theme::REMOVED))
                    .child(format!("The history could not be saved: {why}"))
            }))
            .child(muted(note).max_w(ui(760.)));
        div()
            .id("statistics")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p(ui(20.))
            .flex()
            .flex_col()
            .items_center()
            .child(page)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::tests::{open, settle};
    use crate::command::Command;
    use crate::usage::tests::request;
    use gpui::TestAppContext;
    use std::time::SystemTime;

    #[test]
    fn scales_and_sums_have_round_numbers() {
        for (most, expected) in [
            (0., (1., 1.)),
            (3., (1., 3.)),
            (87., (50., 100.)),
            (100., (50., 100.)),
            (1131., (500., 1500.)),
        ] {
            assert_eq!(scale(most), expected, "{most}");
        }
        let ticks = [(20., 10.), (1500., 500.), (0.02, 0.01), (0.004, 0.002)];
        let ticks = ticks.map(|(value, step)| Measure::Cost.tick(value, step));
        assert_eq!(ticks, ["$20", "$1\u{202f}500", "$0.02", "$0.004"]);
        let sums = [0., 0.005, 12.345, 999.999, 1131.204].map(money);
        let expected = ["$0.00", "$0.0050", "$12.35", "$1000.00", "$1\u{202f}131.20"];
        assert_eq!(sums, expected);
    }

    #[test]
    fn projects_are_named_by_their_folder() {
        let home = Some(Path::new("/home/me"));
        let named = |folder| named(Path::new(folder), home);
        let (name, place) = named("/home/me/code/verso");
        assert_eq!(name, "verso");
        assert_eq!(Path::new(&place), Path::new("~/code"));
        assert_eq!(named("/home/me/verso").1, "~");
        assert_eq!(named("/srv/verso").1, "/srv");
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
            let codex = request(Some(Agent::Codex), "gpt-x", SystemTime::now());
            page.requests = Some(vec![codex]);
            page.prices = Some(Ok(Prices::default()));
            page.sum_up(cx);
            assert_eq!(page.total().1, "No price is known");
            page.prices = Some(Err("offline".into()));
            page.sum_up(cx);
            assert!(page.total().1.ends_with("offline"));
            assert_eq!(page.overview.models.len(), 1);
        });
        settle(cx);
        view.update_in(cx, |view, window, cx| {
            view.run(Command::CloseTab, window, cx);
            assert!(view.statistics.is_none() && view.tab == crate::window::Tab::Code);
        });
    }
}
