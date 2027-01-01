//! How the window is divided: which parts are visible and how large they are.
//! Every worktree keeps its own, and a new one starts like the one that was
//! changed last.

use crate::reviewed::Fingerprint;
use crate::theme::{self, rgb, ui};
use crate::window::{Layout, VersoWindow};
use gpui::{
    AnyElement, Bounds, ClickEvent, Context, DragMoveEvent, EmptyView, MouseButton, Pixels, Task,
    div, prelude::*,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Sizes change many times while an edge is dragged.
const SAVE_DELAY: Duration = Duration::from_secs(1);

pub(crate) const ICON_BAR: f32 = 44.;
const LEAST_FILES: f32 = 160.;
const LEAST_CODE: f32 = 240.;
const LEAST_AGENT: f32 = 280.;
const LEAST_OUTPUT: f32 = 0.12;
const MOST_OUTPUT: f32 = 0.8;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Frame {
    pub layout: Layout,
    pub sidebar: bool,
    pub sizes: Sizes,
}

impl Default for Frame {
    fn default() -> Self {
        Self {
            layout: Layout::Code,
            sidebar: true,
            sizes: Sizes::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Sizes {
    /// The width of the panel with the files, before it grows with the font.
    files: f32,
    /// The part of the window's width that the chats take beside the code.
    agent: f32,
    /// The part of the height that the output takes below the code.
    pub output: f32,
}

impl Default for Sizes {
    fn default() -> Self {
        Self {
            files: 280.,
            agent: 0.5,
            output: 0.38,
        }
    }
}

impl Sizes {
    /// The widths of the files and the chats in a window this wide. The code
    /// between them always keeps some room, unless there is none.
    fn widths(self, room: f32, sidebar: bool, agent: bool, scale: f32) -> (f32, f32) {
        let rest = room - (ICON_BAR + LEAST_CODE) * scale;
        let least = if agent { LEAST_AGENT * scale } else { 0. };
        let files = (self.files * scale)
            .min(rest - least)
            .max(LEAST_FILES * scale);
        let beside = if sidebar { files } else { 0. };
        let agent = (self.agent * room)
            .min(rest - beside)
            .max(LEAST_AGENT * scale);
        (files, agent)
    }
}

/// How much larger the interface is than it was designed.
fn scale() -> f32 {
    f32::from(ui(1000.)) / 1000.
}

/// An edge that can be dragged.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Edge {
    Files,
    Agent,
    Output,
}

/// Where the frame of a worktree is kept.
#[derive(Default)]
pub(crate) struct KeptFrame {
    /// Its own file, and the one for worktrees that have none.
    files: Option<[PathBuf; 2]>,
    last: Frame,
    saving: Option<Task<()>>,
}

impl KeptFrame {
    pub fn open(directory: Option<&Path>, root: &Path) -> (Self, Frame) {
        let name = Fingerprint::new([root.as_os_str().as_encoded_bytes()]);
        let files = directory.map(|directory| {
            [
                directory.join(format!("{name}.json")),
                directory.join("latest.json"),
            ]
        });
        let read = |file: &PathBuf| serde_json::from_slice(&std::fs::read(file).ok()?).ok();
        let last = files.iter().flatten().find_map(read).unwrap_or_default();
        let kept = Self {
            files,
            last,
            saving: None,
        };
        (kept, last)
    }

    /// Writes what has changed and was not written yet.
    pub fn save(&self) {
        if self
            .saving
            .as_ref()
            .is_some_and(|saving| !saving.is_ready())
            && let Some(files) = &self.files
        {
            // Without it, the window only looks different next time.
            let _ = write(files, self.last);
        }
    }
}

fn write(files: &[PathBuf; 2], frame: Frame) -> std::io::Result<()> {
    for file in files {
        if let Some(directory) = file.parent() {
            std::fs::create_dir_all(directory)?;
        }
        let temporary = file.with_extension("new");
        std::fs::write(&temporary, serde_json::to_vec(&frame)?)?;
        std::fs::rename(temporary, file)?;
    }
    Ok(())
}

impl VersoWindow {
    pub(crate) fn frame(&self) -> Frame {
        Frame {
            layout: self.layout,
            sidebar: self.sidebar,
            sizes: self.sizes,
        }
    }

    pub(crate) fn keep_frame(&mut self, cx: &mut Context<Self>) {
        let frame = self.frame();
        if self.kept_frame.last == frame {
            return;
        }
        self.kept_frame.last = frame;
        let Some(files) = self.kept_frame.files.clone() else {
            return;
        };
        let timer = cx.background_executor().timer(SAVE_DELAY);
        let saving = cx.background_executor().spawn(async move {
            timer.await;
            let _ = write(&files, frame);
        });
        self.kept_frame.saving = Some(saving);
    }

    /// The widths of the files and the chats.
    pub(crate) fn widths(&self, room: Pixels) -> (Pixels, Pixels) {
        let both = self.layout == Layout::Both;
        let widths = self.sizes.widths(room.into(), self.sidebar, both, scale());
        (widths.0.into(), widths.1.into())
    }

    /// Moves an edge to the mouse. The bounds are those of everything that the
    /// edge divides.
    pub(crate) fn drag_edge(
        &mut self,
        edges: &[Edge],
        event: &DragMoveEvent<Edge>,
        cx: &mut Context<Self>,
    ) {
        let edge = *event.drag(cx);
        if !edges.contains(&edge) {
            return;
        }
        let Bounds { origin, size } = event.bounds;
        let mouse = event.event.position - origin;
        let room = f32::from(size.width).max(1.);
        match edge {
            Edge::Files => {
                // The chats alone have no strip of icons beside them.
                let icons = match self.layout {
                    Layout::Agent => 0.,
                    _ => ICON_BAR,
                };
                self.sizes.files = f32::from(mouse.x) / scale() - icons;
                self.sizes.files = f32::from(self.widths(size.width).0) / scale();
            }
            Edge::Agent => {
                self.sizes.agent = 1. - f32::from(mouse.x) / room;
                self.sizes.agent = f32::from(self.widths(size.width).1) / room;
            }
            Edge::Output => {
                let share = 1. - f32::from(mouse.y) / f32::from(size.height).max(1.);
                self.sizes.output = share.clamp(LEAST_OUTPUT, MOST_OUTPUT);
            }
        }
        cx.notify();
    }

    /// Lies on the edge of a part, which has to be `relative`. A double click
    /// gives the part its first size back.
    pub(crate) fn edge(&self, edge: Edge, cx: &mut Context<Self>) -> AnyElement {
        let thick = ui(5.);
        let name = match edge {
            Edge::Files => "files-edge",
            Edge::Agent => "agent-edge",
            Edge::Output => "output-edge",
        };
        div()
            .id(name)
            .debug_selector(|| name.into())
            .absolute()
            .top_0()
            .map(|handle| match edge {
                Edge::Files => handle.right_0().h_full().w(thick).cursor_col_resize(),
                Edge::Agent => handle.left_0().h_full().w(thick).cursor_col_resize(),
                Edge::Output => handle.left_0().w_full().h(thick).cursor_row_resize(),
            })
            .occlude()
            .hover(|style| style.bg(rgb(theme::ACCENT)))
            // What has the focus keeps it.
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_drag(edge, |_, _, _, cx| cx.new(|_| EmptyView))
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                if event.click_count() == 2 {
                    let first = Sizes::default();
                    match edge {
                        Edge::Files => this.sizes.files = first.files,
                        Edge::Agent => this.sizes.agent = first.agent,
                        Edge::Output => this.sizes.output = first.output,
                    }
                    cx.notify();
                }
            }))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::tests::{open, settle};
    use gpui::{Modifiers, TestAppContext, VisualTestContext, point, px};

    #[test]
    fn the_code_keeps_some_room() {
        let sizes = Sizes {
            files: 900.,
            agent: 0.9,
            output: 0.5,
        };
        for (room, scale) in [(1600., 1.), (1000., 1.), (1600., 1.5)] {
            let (files, agent) = sizes.widths(room, true, true, scale);
            assert!(room - ICON_BAR * scale - files - agent >= LEAST_CODE * scale - 0.1);
            assert!(files >= LEAST_FILES * scale && agent >= LEAST_AGENT * scale);
        }
        assert_eq!(Sizes::default().widths(1600., true, true, 1.), (280., 800.));
    }

    #[test]
    fn a_worktree_finds_its_frame_again() {
        let directory = tempfile::tempdir().unwrap();
        let directory = Some(directory.path());
        let (first, second) = (Path::new("/first"), Path::new("/second"));
        let (kept, mut frame) = KeptFrame::open(directory, first);
        assert_eq!(frame, Frame::default());
        frame.layout = Layout::Both;
        frame.sizes.agent = 0.3;
        write(&kept.files.unwrap(), frame).unwrap();
        // A new one looks the same until it is changed.
        let (other, mut copy) = KeptFrame::open(directory, second);
        assert_eq!(copy, frame);
        copy.sidebar = false;
        write(&other.files.unwrap(), copy).unwrap();
        assert_eq!(KeptFrame::open(directory, first).1, frame);
        assert_eq!(KeptFrame::open(directory, second).1, copy);
    }

    #[gpui::test]
    fn edges_can_be_dragged(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (view, cx) = open(directory.path(), ["a\n", "b\n"], cx);
        view.update(cx, |view, cx| view.set_layout(Layout::Both, cx));
        settle(cx);
        let none = Modifiers::default();
        let drag = |name: &'static str, by: f32, cx: &mut VisualTestContext| {
            let from = cx.debug_bounds(name).unwrap().center();
            let to = from + point(px(by), px(0.));
            cx.simulate_mouse_down(from, MouseButton::Left, none);
            // It takes one move to begin and one to go on.
            cx.simulate_mouse_move(from + point(px(by / 2.), px(0.)), MouseButton::Left, none);
            settle(cx);
            cx.simulate_mouse_move(to, MouseButton::Left, none);
            cx.simulate_mouse_up(to, MouseButton::Left, none);
            settle(cx);
            let now = cx.debug_bounds(name).unwrap().center();
            f32::from(now.x - to.x).abs()
        };
        assert!(drag("agent-edge", 60., cx) <= 4.);
        assert!(drag("files-edge", -50., cx) <= 4.);
        view.read_with(cx, |view, _| {
            assert!(view.sizes.agent < 0.5 && view.sizes.files < 280.);
        });
        // It follows no longer.
        let sizes = view.read_with(cx, |view, _| view.sizes);
        cx.simulate_mouse_move(point(px(400.), px(300.)), None, none);
        settle(cx);
        view.read_with(cx, |view, _| assert_eq!(view.sizes, sizes));
    }
}
