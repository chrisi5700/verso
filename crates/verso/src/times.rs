//! When the messages and steps of a chat were sent.

use crate::theme::{self, rgb, ui};
use gpui::prelude::*;
use gpui::{SharedString, Stateful, div};
use gpui_component::tooltip::Tooltip;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ZonedDateTime};
use std::time::{SystemTime, UNIX_EPOCH};

/// A running step says for how long only after this many seconds, as most
/// are done before.
const SOON: u64 = 10;

fn local(seconds: u64) -> Option<ZonedDateTime> {
    let time = Timestamp::from_second(i64::try_from(seconds).ok()?).ok()?;
    Some(time.to_zoned_datetime(TimeZone::system()))
}

/// The time alone if it is of today.
fn label(time: &ZonedDateTime, now: &ZonedDateTime) -> String {
    let format = if time.date() == now.date() {
        "%H:%M"
    } else if time.year() == now.year() {
        "%-d %b, %H:%M"
    } else {
        "%-d %b %Y, %H:%M"
    };
    time.strftime(format).to_string()
}

/// A time as it is shown beside an item, and how much space it takes.
pub(crate) fn stamp(index: usize, seconds: Option<u64>) -> Option<(Stateful<gpui::Div>, f32)> {
    let time = local(seconds?)?;
    let label = label(&time, &ZonedDateTime::now());
    let space = label.len() as f32 * 6.5 + 12.;
    let full: SharedString = time.strftime("%A, %-d %B %Y, %H:%M:%S").to_string().into();
    let stamp = div()
        .id(("time", index))
        .debug_selector(|| format!("time-{index}"))
        .flex_none()
        .text_size(ui(11.5))
        .text_color(rgb(theme::LINE_NUMBER))
        .child(label)
        .tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx));
    Some((stamp, space))
}

/// How long something runs that began at this time, unless it just began.
pub(crate) fn running_for(began: Option<u64>) -> Option<String> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    let seconds = now.as_secs().checked_sub(began?)?;
    (seconds >= SOON).then(|| duration(seconds))
}

pub(crate) fn duration(seconds: u64) -> String {
    match seconds {
        0..60 => format!("{seconds} s"),
        60..3600 => format!("{} min {} s", seconds / 60, seconds % 60),
        _ => format!("{} h {} min", seconds / 3600, seconds / 60 % 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_days_are_named() {
        let at = |text: &str| text.parse::<ZonedDateTime>().unwrap();
        let now = at("2026-12-30T15:00[UTC]");
        let label = |text| label(&at(text), &now);
        assert_eq!(label("2026-12-30T09:05[UTC]"), "09:05");
        assert_eq!(label("2026-12-29T23:59[UTC]"), "29 Dec, 23:59");
        assert_eq!(label("2025-12-30T09:05[UTC]"), "30 Dec 2025, 09:05");
    }

    #[test]
    fn long_durations_leave_out_the_seconds() {
        assert_eq!(duration(59), "59 s");
        assert_eq!(duration(192), "3 min 12 s");
        assert_eq!(duration(3 * 3600 + 125), "3 h 2 min");
    }
}
