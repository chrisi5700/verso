//! PDF files. Their pages are below each other, and those of the old version are
//! beside the new ones they belong to. Only what can be seen is drawn, in tiles.

use super::{Drag, MARGIN, MediaView, Version, thousands};
use crate::command::{Command, Run};
use crate::theme::{self, rgb, ui};
use crate::window::{icon_segment, muted, segments};
use gpui::{
    AnyElement, Bounds, Context, ObjectFit, Pixels, Point, RenderImage, Size, Subscription, Task,
    Window, div, img, point, prelude::*, px, size,
};
use gpui_component::scroll::ScrollbarHandle;
use gpui_component::tooltip::Tooltip;
use image::{Frame, RgbaImage};
use std::cell::Cell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use verso_pdf::{Area, Pdf, Row};

/// The room between two pages, in points.
const SPACE: f32 = 12.;
/// How many pixels a point has at 100 %.
const NATURAL: f32 = 96. / 72.;
/// Pages are not made larger than this to fill the width.
const WIDEST: f32 = 1.25;
/// The sides of a tile in pixels of the display.
const TILE: u32 = 2048;
/// How many tiles are drawn at once.
const WORKERS: usize = 4;
/// How far below the upper edge a change is that was gone to.
const AHEAD: f32 = 60.;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Tile {
    is_new: bool,
    page: usize,
    column: u32,
    line: u32,
}

/// `None` for a page that cannot be drawn.
type Tiles = HashMap<Tile, Option<Arc<RenderImage>>>;

/// What the scrollbar has to know, and where it was dragged to.
#[derive(Clone, Copy, Default)]
struct Scrolled {
    bounds: Bounds<Pixels>,
    above: Pixels,
    height: Pixels,
    wanted: Option<Pixels>,
}

#[derive(Clone, Default)]
pub(super) struct Bar(Rc<Cell<Scrolled>>);

impl ScrollbarHandle for Bar {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.0.get().bounds
    }

    fn offset(&self) -> Point<Pixels> {
        point(px(0.), -self.0.get().above)
    }

    fn set_offset(&self, offset: Point<Pixels>) {
        let scrolled = self.0.get();
        self.0.set(Scrolled {
            above: -offset.y,
            wanted: Some(-offset.y),
            ..scrolled
        });
    }

    fn content_size(&self) -> Size<Pixels> {
        let scrolled = self.0.get();
        size(scrolled.bounds.size.width, scrolled.height)
    }
}

/// The pages of a file and what is drawn of them.
#[derive(Default)]
pub(super) struct Paper {
    /// Whether the rows are those of the file as it is now.
    pub(super) is_current: bool,
    rows: Vec<Row>,
    /// Where each row starts, and at the end where the last one ends, in points.
    starts: Vec<f32>,
    /// How many pages each version has.
    counts: [usize; 2],
    comparing: Option<Task<()>>,
    /// What is at the upper edge, in points.
    top: f32,
    /// The change that was gone to.
    at: Option<usize>,
    /// How many pixels of the display a point has in the tiles.
    scale: f32,
    tiles: Tiles,
    /// What was drawn for another size or an earlier version. It is shown until
    /// there is something better.
    earlier: Tiles,
    earlier_scale: f32,
    drawing: HashMap<Tile, Task<()>>,
    bar: Bar,
    /// The library keeps pictures until it is told not to.
    release: Option<Subscription>,
}

impl Paper {
    fn page(row: &Row, is_new: bool) -> Option<usize> {
        if is_new { row.after } else { row.before }
    }

    /// The row at a place, and how far that is below its start.
    fn row_at(&self, place: f32) -> (usize, f32) {
        let row = self.starts.partition_point(|start| *start <= place);
        let row = row.min(self.rows.len()).saturating_sub(1);
        (row, place - self.starts.get(row).unwrap_or(&0.))
    }

    /// Replaces the rows, but stays at the same page.
    fn set_rows(&mut self, rows: Vec<Row>, files: &[Option<Arc<Pdf>>; 2]) {
        let (row, below) = self.row_at(self.top);
        let seen = self.rows.get(row).cloned();
        let height = |is_new: bool, row: &Row| {
            let page = files[usize::from(is_new)].as_ref();
            let page = page.zip(Self::page(row, is_new));
            page.map_or(0., |(file, page)| file.pages()[page][1])
        };
        self.starts = vec![0.];
        let mut end = 0.;
        for row in &rows {
            end += height(false, row).max(height(true, row)) + SPACE;
            self.starts.push(end);
        }
        self.rows = rows;
        self.at = None;
        let same = seen.and_then(|seen| {
            let same = |is_new| {
                let page = Self::page(&seen, is_new)?;
                let mut rows = self.rows.iter();
                rows.position(|row| Self::page(row, is_new) == Some(page))
            };
            same(true).or_else(|| same(false))
        });
        if let Some(row) = same {
            self.top = self.starts[row] + below;
        }
    }

    /// Where something changed, in points.
    fn changes(&self) -> impl Iterator<Item = f32> {
        let rows = self.rows.iter().zip(&self.starts);
        rows.flat_map(|(row, start)| row.changed.iter().map(move |[from, _]| start + from))
    }

    /// Keeps what was drawn until there is something better, and returns what
    /// that replaces.
    fn put_aside(&mut self) -> Tiles {
        self.drawing.clear();
        // Nothing may be there yet if this happens twice in a row.
        if self.tiles.is_empty() {
            return Tiles::new();
        }
        self.earlier_scale = self.scale;
        std::mem::replace(&mut self.earlier, std::mem::take(&mut self.tiles))
    }
}

fn forget(tiles: Tiles, window: &mut Window, cx: &mut gpui::App) {
    for picture in tiles.into_values().flatten() {
        cx.drop_image(picture, Some(window));
    }
}

fn draw(file: &Pdf, tile: Tile, scale: f32) -> Option<Arc<RenderImage>> {
    let area = area(file.pages()[tile.page], tile, scale);
    let (width, height) = (area.width.into(), area.height.into());
    let mut pixels = file.draw(tile.page, scale, area)?;
    for pixel in &mut pixels {
        // The library wants blue first.
        pixel.swap(0, 2);
    }
    let picture = RgbaImage::from_raw(width, height, pixels.into_flattened())?;
    Some(Arc::new(RenderImage::new(vec![Frame::new(picture)])))
}

/// The pixels of a page that has `scale` of them for each point.
fn pixels(page: [f32; 2], scale: f32) -> [u32; 2] {
    // Some thousandth of a pixel does not need one more.
    page.map(|length| (length * scale - 0.01).ceil().max(1.) as u32)
}

fn area(page: [f32; 2], tile: Tile, scale: f32) -> Area {
    let [width, height] = pixels(page, scale);
    let (left, top) = (tile.column * TILE, tile.line * TILE);
    Area {
        left,
        top,
        width: (width - left).min(TILE) as u16,
        height: (height - top).min(TILE) as u16,
    }
}

/// The tiles that a part of the page needs, in pixels from its start.
fn needed(part: Range<f32>, length: u32) -> Range<u32> {
    if part.end <= 0. || part.start >= length as f32 || part.is_empty() {
        return 0..0;
    }
    let last = (part.end.min(length as f32).ceil() as u32).div_ceil(TILE);
    part.start.max(0.) as u32 / TILE..last
}

impl MediaView {
    fn files(&self) -> Option<[Option<Arc<Pdf>>; 2]> {
        let media = self.media.as_ref()?;
        let files = [&media.before, &media.after]
            .map(|version| version.as_ref().and_then(Version::pdf).cloned());
        files.iter().any(Option::is_some).then_some(files)
    }

    pub(super) fn shows_pages(&self) -> bool {
        let mut versions = self.media.iter().flat_map(super::Media::versions);
        versions.any(|version| version.pdf().is_some())
    }

    /// How large pages are if nobody says it.
    pub(super) fn fitting_pages(&self) -> Option<f32> {
        let versions = self.media.iter().flat_map(super::Media::versions);
        let pages = versions
            .filter_map(Version::pdf)
            .flat_map(|file| file.pages());
        let widest = pages.map(|[width, _]| *width).reduce(f32::max)?;
        let room = f32::from(self.room().width) - 2. * MARGIN;
        Some((room.max(1.) / (widest * NATURAL)).min(WIDEST))
    }

    /// How long a point is on the screen.
    fn point_length(&self) -> f32 {
        // How fine the display is does not matter for pages.
        self.zoom(1.) * NATURAL
    }

    fn view_height(&self) -> f32 {
        f32::from(self.room().height) / self.point_length()
    }

    /// The first and the last place that can be at the upper edge.
    fn ends(&self) -> [f32; 2] {
        let margin = MARGIN / 2. / self.point_length();
        let end = self.paper.starts.last().unwrap_or(&0.) - SPACE;
        [-margin, (end - self.view_height() + margin).max(-margin)]
    }

    fn keep_inside(&mut self) {
        let [first, last] = self.ends();
        self.paper.top = self.paper.top.clamp(first, last);
        let widths = self.files().into_iter().flatten().flatten();
        let widths = widths.flat_map(|file| {
            let widths = file.pages().iter().map(|[width, _]| *width);
            widths.reduce(f32::max)
        });
        let widest = widths.fold(0., f32::max) * self.point_length();
        let over = (widest + 2. * MARGIN - f32::from(self.room().width)).max(0.) / 2.;
        self.moved.x = self.moved.x.clamp(px(-over), px(over));
    }

    pub(super) fn scroll_pages(&mut self, by: Point<Pixels>, cx: &mut Context<Self>) {
        self.paper.top -= f32::from(by.y) / self.point_length();
        self.moved.x += by.x;
        self.paper.at = None;
        self.keep_inside();
        cx.notify();
    }

    /// Changes the zoom, but not what is at `mouse` or in the middle.
    pub(super) fn zoom_pages(
        &mut self,
        zoom: Option<f32>,
        mouse: Option<Point<Pixels>>,
        cx: &mut Context<Self>,
    ) {
        let room = self.room();
        let mut inside = mouse.map_or(point(room.width / 2., room.height / 2.), |mouse| {
            mouse - self.bounds.origin
        });
        if inside.x > room.width {
            inside.x -= room.width;
        }
        let old = self.point_length();
        self.zoom = zoom;
        let new = self.point_length();
        self.paper.top += f32::from(inside.y) * (1. / old - 1. / new);
        let from_page = inside.x - room.width / 2. - self.moved.x;
        self.moved.x += from_page * (1. - new / old);
        self.keep_inside();
        cx.notify();
    }

    /// Whether the key means something for pages.
    pub(super) fn page_key(&mut self, key: &str, shift: bool, cx: &mut Context<Self>) -> bool {
        // A little of what was seen stays.
        let leaf = self.room().height * 0.9;
        let all = px(f32::MAX);
        let by = match key {
            "up" => ui(60.),
            "down" => -ui(60.),
            "pageup" => leaf,
            "pagedown" => -leaf,
            "space" if shift => leaf,
            "space" => -leaf,
            "home" => all,
            "end" => -all,
            _ => return false,
        };
        self.scroll_pages(point(px(0.), by), cx);
        true
    }

    pub(crate) fn has_changes(&self) -> bool {
        self.shows_pages() && self.paper.changes().next().is_some()
    }

    pub(crate) fn move_change(&mut self, forward: bool, cx: &mut Context<Self>) {
        let changes: Vec<f32> = self.paper.changes().collect();
        let ahead = AHEAD / self.point_length();
        let here = self.paper.top + ahead;
        // The last ones may not get up to where the others do.
        let to = match (self.paper.at, forward) {
            (Some(at), true) => at + 1,
            (Some(at), false) => at.wrapping_sub(1),
            (None, true) => changes.partition_point(|change| *change <= here + 1.),
            (None, false) => changes
                .partition_point(|change| *change < here - 1.)
                .wrapping_sub(1),
        };
        if let Some(change) = changes.get(to) {
            self.paper.top = change - ahead;
            self.paper.at = Some(to);
            self.keep_inside();
            cx.notify();
        }
    }

    /// Finds out which pages belong together, now or later.
    fn renew(&mut self, files: &[Option<Arc<Pdf>>; 2], cx: &mut Context<Self>) {
        let paper = &mut self.paper;
        paper.is_current = true;
        paper.comparing = None;
        let counts = files
            .each_ref()
            .map(|file| file.as_ref().map_or(0, |file| file.pages().len()));
        let [old, new] = counts;
        // Until it is known, the pages before the change are the best guess.
        if counts != paper.counts || old == 0 || new == 0 {
            let rows = (0..old.max(new)).map(|page| Row {
                before: (page < old).then_some(page),
                after: (page < new).then_some(page),
                changed: Vec::new(),
            });
            paper.counts = counts;
            paper.set_rows(rows.collect(), files);
        } else {
            // Its pages may have other sizes now.
            paper.set_rows(paper.rows.clone(), files);
        }
        if let [Some(before), Some(after)] = files.clone() {
            let compared = cx.background_spawn(async move { verso_pdf::compare(&before, &after) });
            let files = files.clone();
            paper.comparing = Some(cx.spawn(async move |this, cx| {
                let rows = compared.await;
                // Fails only if the file has been closed.
                let _ = this.update(cx, |this, cx| {
                    this.paper.comparing = None;
                    this.paper.set_rows(rows, &files);
                    cx.notify();
                });
            }));
        }
    }

    /// Where a page is in the room for its version.
    fn page_bounds(&self, row: usize, page: [f32; 2], display: f32) -> Bounds<Pixels> {
        let length = self.point_length();
        // Between two pixels, all of it would be blurred.
        let sharp = |place: f32| px((place * display).round() / display);
        let [width, height] = pixels(page, length * display).map(|l| px(l as f32 / display));
        let left = (self.room().width - width) / 2. + self.moved.x;
        let top = (self.paper.starts[row] - self.paper.top) * length;
        Bounds::new(point(sharp(left.into()), sharp(top)), size(width, height))
    }

    /// The rows between two places on the screen.
    fn rows_between(&self, from: f32, to: f32) -> Range<usize> {
        let [from, to] = [from, to].map(|y| self.paper.top + y / self.point_length());
        let (first, last) = (self.paper.row_at(from).0, self.paper.row_at(to).0);
        first..(last + 1).min(self.paper.rows.len())
    }

    /// Has the pages drawn that can be seen, and those that soon may be.
    pub(super) fn draw_pages(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(files) = self.files() else {
            return;
        };
        let room = self.room();
        if room.width <= px(0.) || room.height <= px(0.) {
            return;
        }
        if self.paper.release.is_none() {
            let release = cx.on_release_in(window, |this, window, cx| {
                forget(std::mem::take(&mut this.paper.tiles), window, cx);
                forget(std::mem::take(&mut this.paper.earlier), window, cx);
            });
            self.paper.release = Some(release);
        }
        if !self.paper.is_current {
            let old = self.paper.put_aside();
            forget(old, window, cx);
            self.renew(&files, cx);
        }
        let length = self.point_length();
        let scrolled = self.paper.bar.0.get();
        let [first, _] = self.ends();
        if let Some(wanted) = scrolled.wanted {
            self.paper.top = first + f32::from(wanted) / length;
            self.paper.at = None;
        }
        self.keep_inside();
        let [first, last] = self.ends();
        self.paper.bar.0.set(Scrolled {
            bounds: self.bounds,
            above: px((self.paper.top - first) * length),
            height: px((last - first) * length) + room.height,
            wanted: None,
        });

        let display = window.scale_factor();
        let scale = length * display;
        if self.paper.scale != scale {
            let old = self.paper.put_aside();
            forget(old, window, cx);
            self.paper.scale = scale;
        }
        let (width, height) = (f32::from(room.width), f32::from(room.height));
        // First what can be seen, then half as much again around it.
        let mut wanted = Vec::new();
        let mut seen = 0;
        for around in [0., height / 2.] {
            for row in self.rows_between(-around, height + around) {
                for (is_new, file) in [false, true].into_iter().zip(&files) {
                    let page = Paper::page(&self.paper.rows[row], is_new);
                    let Some((page, file)) = page.zip(file.as_ref()) else {
                        continue;
                    };
                    let sides = file.pages()[page];
                    let place = self.page_bounds(row, sides, display).origin;
                    let part = |start: Pixels, room: f32, around: f32| {
                        let start = f32::from(start);
                        (-around - start) * display..(room + around - start) * display
                    };
                    let [across, down] = pixels(sides, scale);
                    for line in needed(part(place.y, height, around), down) {
                        for column in needed(part(place.x, width, 0.), across) {
                            let tile = Tile {
                                is_new,
                                page,
                                column,
                                line,
                            };
                            if !wanted.contains(&tile) {
                                wanted.push(tile);
                            }
                        }
                    }
                }
            }
            if around == 0. {
                seen = wanted.len();
            }
        }

        let paper = &mut self.paper;
        let far = paper.tiles.extract_if(|tile, _| !wanted.contains(tile));
        let far = far.collect();
        forget(far, window, cx);
        paper.drawing.retain(|tile, _| wanted.contains(tile));
        if wanted[..seen].iter().all(|t| paper.tiles.contains_key(t)) {
            forget(std::mem::take(&mut paper.earlier), window, cx);
        }
        for tile in wanted {
            if paper.drawing.len() >= WORKERS {
                break;
            }
            if paper.tiles.contains_key(&tile) || paper.drawing.contains_key(&tile) {
                continue;
            }
            let Some(file) = files[usize::from(tile.is_new)].clone() else {
                continue;
            };
            let drawn = cx.background_spawn(async move { draw(&file, tile, scale) });
            let task = cx.spawn(async move |this, cx| {
                let drawn = drawn.await;
                // Fails only if the file has been closed.
                let _ = this.update(cx, |this, cx| {
                    this.paper.drawing.remove(&tile);
                    this.paper.tiles.insert(tile, drawn);
                    cx.notify();
                });
            });
            paper.drawing.insert(tile, task);
        }
    }

    /// The pages of one version that can be seen.
    pub(super) fn pages(&self, is_new: bool, file: &Pdf, display: f32) -> Vec<AnyElement> {
        let length = self.point_length();
        let compares = self.paper.counts.iter().all(|count| *count > 0);
        let tiles = |tiles: &Tiles, page: usize, scale: f32| {
            let of_page = tiles
                .iter()
                .filter(|(tile, _)| tile.is_new == is_new && tile.page == page);
            let of_page = of_page.filter_map(|(tile, picture)| Some((tile, picture.as_ref()?)));
            let size = length / scale;
            let elements = of_page.map(|(tile, picture)| {
                let pixels = picture.size(0);
                img(picture.clone())
                    .absolute()
                    .left(px((tile.column * TILE) as f32 * size))
                    .top(px((tile.line * TILE) as f32 * size))
                    .w(px(pixels.width.0 as f32 * size))
                    .h(px(pixels.height.0 as f32 * size))
                    .object_fit(ObjectFit::Fill)
            });
            elements.collect::<Vec<_>>()
        };
        let mut elements = Vec::new();
        for row in self.rows_between(0., self.room().height.into()) {
            let Some(page) = Paper::page(&self.paper.rows[row], is_new) else {
                continue;
            };
            let Some(&sides) = file.pages().get(page) else {
                continue;
            };
            let bounds = self.page_bounds(row, sides, display);
            let is_broken =
                self.paper.tiles.iter().any(|(tile, drawn)| {
                    tile.is_new == is_new && tile.page == page && drawn.is_none()
                });
            let frame = px(1.);
            elements.push(
                div()
                    .absolute()
                    .left(bounds.left() - frame)
                    .top(bounds.top() - frame)
                    .w(bounds.size.width + 2. * frame)
                    .h(bounds.size.height + 2. * frame)
                    .bg(rgb(theme::CONTROL_LINE))
                    .into_any_element(),
            );
            elements.push(
                div()
                    .absolute()
                    .left(bounds.left())
                    .top(bounds.top())
                    .w(bounds.size.width)
                    .h(bounds.size.height)
                    .overflow_hidden()
                    // As paper is in every theme.
                    .bg(gpui::rgb(0xffffff))
                    .children(tiles(&self.paper.earlier, page, self.paper.earlier_scale))
                    .children(tiles(&self.paper.tiles, page, self.paper.scale))
                    .when(is_broken, |area| {
                        area.flex()
                            .items_center()
                            .justify_center()
                            .text_color(gpui::rgb(0x59616d))
                            .child("This page cannot be drawn. It may be damaged.")
                    })
                    .into_any_element(),
            );
            if !compares {
                continue;
            }
            let color = match is_new {
                true => theme::BAR_ADDED,
                false => theme::BAR_REMOVED,
            };
            for [from, to] in &self.paper.rows[row].changed {
                let [from, to] = [from, to].map(|y| px(y * length).min(bounds.size.height));
                elements.push(
                    div()
                        .absolute()
                        .left(bounds.left() - px(9.))
                        .top(bounds.top() + from)
                        .w(px(4.))
                        .h((to - from).max(px(4.)))
                        .rounded(px(2.))
                        .bg(rgb(color))
                        .into_any_element(),
                );
            }
        }
        elements
    }

    pub(super) fn page_bar(&self) -> &Bar {
        &self.paper.bar
    }

    /// Which page is seen, and what changed.
    fn whereabouts(&self) -> [String; 2] {
        let middle = self.paper.top + self.view_height() / 3.;
        let (row, _) = self.paper.row_at(middle);
        let [old, new] = self.paper.counts;
        let row = self.paper.rows.get(row);
        let page = match row.map(|row| (row.after, row.before)) {
            Some((Some(page), _)) => format!("Page {} of {}", page + 1, thousands(new)),
            Some((None, Some(page))) if new > 0 => {
                format!("Old page {} of {}", page + 1, thousands(old))
            }
            Some((None, Some(page))) => format!("Page {} of {}", page + 1, thousands(old)),
            _ => String::new(),
        };
        let rows = self.paper.rows.iter();
        let changes = match rows.filter(|row| !row.changed.is_empty()).count() {
            _ if old == 0 || new == 0 => String::new(),
            _ if self.paper.comparing.is_some() => "Comparing the pages".into(),
            0 => "No page looks different".into(),
            1 => "1 page differs".into(),
            count => format!("{} pages differ", thousands(count)),
        };
        [page, changes]
    }

    pub(super) fn page_controls(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let [page, changes] = self.whereabouts();
        let step = |name, icon, command, forward| {
            icon_segment(name, icon, false)
                .tooltip(move |window, cx| {
                    Tooltip::new(name)
                        .action(&Run(command), None)
                        .build(window, cx)
                })
                .on_click(cx.listener(move |this, _, _, cx| this.move_change(forward, cx)))
        };
        let steps = self.has_changes().then(|| {
            segments()
                .child(step(
                    "Previous change",
                    "arrow-up",
                    Command::PreviousChange,
                    false,
                ))
                .child(step("Next change", "arrow-down", Command::NextChange, true))
                .into_any_element()
        });
        let changes = (!changes.is_empty()).then(|| muted(changes).flex_none().into_any_element());
        let page = muted(page).flex_none().into_any_element();
        changes.into_iter().chain(steps).chain([page]).collect()
    }

    pub(super) fn drag_pages(
        &mut self,
        last: Point<Pixels>,
        to: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.scroll_pages(to - last, cx);
        self.dragged = Some(Drag::Pages(to));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::tests::{open, settle};
    use crate::media::tests::{media, show, write};
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};

    /// A file with these pages, each of which has a square this far down.
    fn pdf(squares: &[u32]) -> Vec<u8> {
        let kids: Vec<_> = (0..squares.len())
            .map(|n| format!("{} 0 R", 2 * n + 3))
            .collect();
        let mut text = format!(
            "%PDF-1.4\n1 0 obj <</Type/Catalog/Pages 2 0 R>> endobj\n\
             2 0 obj <</Type/Pages/MediaBox[0 0 600 800]/Count {}/Kids[{}]>> endobj\n",
            squares.len(),
            kids.join(" ")
        );
        for (n, down) in squares.iter().enumerate() {
            let (page, content) = (2 * n + 3, 2 * n + 4);
            let square = format!("10 {} 20 20 re f", 780 - down);
            text += &format!(
                "{page} 0 obj <</Type/Page/Parent 2 0 R/Contents {content} 0 R>> endobj\n\
                 {content} 0 obj <</Length {}>> stream\n{square}\nendstream endobj\n",
                square.len()
            );
        }
        (text + "trailer <</Root 1 0 R>>\n%%EOF\n").into_bytes()
    }

    #[test]
    fn only_tiles_that_are_seen_are_needed() {
        let tile = TILE as f32;
        assert_eq!(needed(-50. ..10., 3000), 0..1);
        assert_eq!(needed(0. ..tile, 3000), 0..1);
        assert_eq!(needed(tile - 1. ..tile + 1., 3000), 0..2);
        assert_eq!(needed(tile..9000., 3000), 1..2);
        assert_eq!(needed(3000. ..9000., 3000), 0..0);
        assert_eq!(needed(-9. ..0., 3000), 0..0);
        // Lengths that should be whole are, in spite of rounding.
        assert_eq!(pixels([600., 800.5], 1.00001), [600, 801]);
    }

    fn wait(cx: &mut VisualTestContext) {
        for _ in 0..6 {
            settle(cx);
        }
    }

    fn place(paper: &Entity<MediaView>, cx: &mut VisualTestContext) -> (String, String) {
        paper.read_with(cx, |paper, _| {
            let [page, changes] = paper.whereabouts();
            (page, changes)
        })
    }

    #[gpui::test]
    fn pages_are_scrolled_and_compared(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        write(root, "paper.pdf", &pdf(&[0, 50, 100, 150]));
        let (view, cx) = open(root, ["old\n", "new\n"], cx);
        show(&view, "paper.pdf", cx);
        wait(cx);
        let paper = media(&view, cx);
        assert_eq!(place(&paper, cx), ("Page 1 of 4".into(), String::new()));
        paper.read_with(cx, |paper, _| {
            let text = paper.media.as_ref().unwrap().describe();
            assert!(text.contains("PDF, 4 pages, 212 \u{d7} 282 mm"), "{text}");
            assert!(!paper.has_changes() && !paper.paper.tiles.is_empty());
            assert!(paper.paper.tiles.values().all(Option::is_some));
        });

        // What is under the mouse stays there.
        let mouse = paper.read_with(cx, |paper, _| {
            paper.bounds.origin + point(px(90.), px(170.))
        });
        let under = |paper: &MediaView| {
            let down = f32::from(mouse.y - paper.bounds.origin.y);
            paper.paper.top + down / paper.point_length()
        };
        paper.update_in(cx, |paper, window, cx| {
            paper.scroll_pages(point(px(0.), px(-300.)), cx);
            let before = under(paper);
            paper.zoom_by(3., Some(mouse), window, cx);
            assert!((under(paper) - before).abs() < 0.01);
            paper.fit(cx);
            assert!(paper.zoom.is_none() && paper.moved.x == px(0.));
        });
        let focus = paper.read_with(cx, |paper, _| paper.focus.clone());
        cx.update(|window, cx| focus.focus(window, cx));
        cx.simulate_keystrokes("end");
        wait(cx);
        assert_eq!(place(&paper, cx).0, "Page 4 of 4");

        // A page is added in front and one is changed. The reader stays at the
        // same number, as nothing says yet which page is which.
        write(root, "paper.pdf", &pdf(&[700, 0, 50, 400, 150]));
        cx.executor().advance_clock(crate::window::REFRESH);
        wait(cx);
        assert_eq!(media(&view, cx), paper);
        let (page, changes) = place(&paper, cx);
        assert_eq!((&*page, &*changes), ("Page 4 of 5", "2 pages differ"));
        paper.read_with(cx, |paper, _| {
            assert!(paper.paper.earlier.is_empty());
            let changed = &paper.paper.rows[3].changed;
            assert_eq!(*changed, [[100., 120.], [400., 420.]]);
        });

        // The commands go from one to the next, and stop at the last.
        cx.simulate_keystrokes("home");
        view.read_with(cx, |view, cx| {
            assert!(view.can_run(Command::NextChange, cx));
        });
        let mut pages = Vec::new();
        for _ in 0..3 {
            view.update(cx, |view, cx| view.move_change(true, cx));
            wait(cx);
            pages.push(paper.read_with(cx, |paper, _| paper.paper.at));
        }
        assert_eq!(pages, [Some(1), Some(2), Some(2)]);
        assert_eq!(place(&paper, cx).0, "Page 4 of 5");
        view.update(cx, |view, cx| view.move_change(false, cx));
        paper.read_with(cx, |paper, _| assert_eq!(paper.paper.at, Some(1)));

        // Dragging moves the pages with the mouse.
        let (from, before) = paper.read_with(cx, |p, _| (p.bounds.center(), p.paper.top));
        let to = from + point(px(0.), px(50.));
        let none = Modifiers::default();
        cx.simulate_mouse_down(from, gpui::MouseButton::Left, none);
        cx.simulate_mouse_move(to, gpui::MouseButton::Left, none);
        cx.simulate_mouse_up(to, gpui::MouseButton::Left, none);
        paper.read_with(cx, |paper, _| {
            let moved = (before - paper.paper.top) * paper.point_length();
            assert!((moved - 50.).abs() < 0.1, "{moved}");
        });

        // So do the wheel and the scrollbar. With Ctrl, the wheel zooms.
        let place = |cx: &mut VisualTestContext| {
            paper.read_with(cx, |paper, _| (paper.paper.top, paper.point_length()))
        };
        let wheel = |modifiers| gpui::ScrollEvent {
            position: from,
            delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-80.))),
            modifiers,
            ..Default::default()
        };
        let (before, length) = place(cx);
        cx.simulate_event(wheel(none));
        let (after, same) = place(cx);
        assert_eq!(length, same);
        assert!(((after - before) * length - 80.).abs() < 0.1);
        cx.simulate_event(wheel(Modifiers::control()));
        assert!(place(cx).1 < length);
        paper.update(cx, |paper, cx| {
            paper.fit(cx);
            paper.paper.bar.set_offset(point(px(0.), px(0.)));
            cx.notify();
        });
        wait(cx);
        paper.read_with(cx, |paper, _| assert_eq!(paper.paper.top, paper.ends()[0]));
    }

    #[gpui::test]
    fn a_damaged_file_says_so(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        write(directory.path(), "a.pdf", b"%PDF-1.7\nnothing");
        let (view, cx) = open(directory.path(), ["old\n", "new\n"], cx);
        show(&view, "a.pdf", cx);
        media(&view, cx).read_with(cx, |file, _| {
            assert!(!file.shows_pages());
            let after = file.media.as_ref().unwrap().after.as_ref().unwrap();
            assert!(matches!(&after.shown, super::super::Shown::Problem(_)));
        });
    }
}
