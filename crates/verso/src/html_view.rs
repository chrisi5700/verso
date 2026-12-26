//! HTML files as they are meant to be read. `verso-html` draws them; this
//! shows the pictures and passes on what the reader does.

use crate::rendered::follow_link;
use crate::search::repo_path;
use crate::theme::{self, rgb, ui};
use crate::window::{VersoWindow, segment, segments};
use gpui::{
    App, Bounds, Context, Corners, Entity, FocusHandle, KeyDownEvent, MouseButton, Pixels, Point,
    Render, RenderImage, Task, WeakEntity, Window, canvas, div, prelude::*, size,
};
use image::{Frame, RgbaImage};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use verso_html::{Failed, Input, Page, Reply, Request, Size, Source};

pub(crate) struct HtmlView {
    page: Page,
    source: Source,
    /// What the page has not been told yet.
    waiting: Request,
    /// While this runs, the page is busy.
    asking: Option<Task<()>>,
    picture: Option<Arc<RenderImage>>,
    /// The last answer, without its picture.
    shown: Reply,
    failed: bool,
    bounds: Bounds<Pixels>,
    root: PathBuf,
    focus: FocusHandle,
    owner: WeakEntity<VersoWindow>,
}

pub(crate) fn is_html(path: &str) -> bool {
    let extension = path.rsplit_once('.').map(|(_, extension)| extension);
    extension.is_some_and(|e| ["html", "htm", "xhtml"].contains(&&*e.to_ascii_lowercase()))
}

impl HtmlView {
    pub fn new(
        source: Source,
        root: PathBuf,
        focus: FocusHandle,
        owner: WeakEntity<VersoWindow>,
    ) -> Self {
        Self {
            page: Page::new(),
            waiting: Request {
                source: Some(source.clone()),
                ..Request::default()
            },
            source,
            asking: None,
            picture: None,
            shown: Reply::default(),
            failed: false,
            bounds: Bounds::default(),
            root,
            focus,
            owner,
        }
    }

    /// Takes the text to show, which is told to the page when it is drawn.
    pub fn set_source(&mut self, source: Source) {
        let is_same = Arc::ptr_eq(&source.html, &self.source.html)
            && source.dark == self.source.dark
            && source.path == self.source.path;
        if is_same {
            return;
        }
        self.source = source.clone();
        self.waiting.source = Some(source);
        if std::mem::take(&mut self.failed) {
            self.page = Page::new();
        }
    }

    pub fn selected(&self) -> Option<&str> {
        self.shown.selected.as_deref()
    }

    #[cfg(test)]
    pub fn shown(&self) -> (&Reply, Option<&Arc<RenderImage>>) {
        (&self.shown, self.picture.as_ref())
    }

    #[cfg(test)]
    pub fn origin(&self) -> Point<Pixels> {
        self.bounds.origin
    }

    fn input(&mut self, input: Input, window: &mut Window, cx: &mut Context<Self>) {
        let inputs = &mut self.waiting.inputs;
        match (inputs.last_mut(), input) {
            // Only where the mouse ends up matters.
            (Some(last @ Input::Move { .. }), Input::Move { .. }) => *last = input,
            (
                Some(Input::Wheel { x, y, across, down }),
                Input::Wheel {
                    x: new_x,
                    y: new_y,
                    across: more_across,
                    down: more_down,
                },
            ) => {
                (*x, *y) = (new_x, new_y);
                *across += more_across;
                *down += more_down;
            }
            _ => inputs.push(input),
        }
        self.ask(window, cx);
    }

    fn place(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        self.bounds = bounds;
        let scale = window.scale_factor();
        let pixels = |length: Pixels| (f32::from(length) * scale).round().max(0.) as u32;
        self.waiting.size = Size {
            width: pixels(bounds.size.width),
            height: pixels(bounds.size.height),
            scale,
        };
        self.ask(window, cx);
    }

    /// Tells the page what is waiting, unless it is still busy.
    fn ask(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let size = self.waiting.size;
        let is_new = self.waiting.source.is_some()
            || !self.waiting.inputs.is_empty()
            || self.picture.as_ref().is_none_or(|picture| {
                let has = picture.size(0);
                (has.width.0, has.height.0) != (size.width as i32, size.height as i32)
            });
        if self.asking.is_some() || self.failed || !is_new || size.width == 0 || size.height == 0 {
            return;
        }
        let request = Request {
            source: self.waiting.source.take(),
            size,
            inputs: std::mem::take(&mut self.waiting.inputs),
        };
        let page = self.page.clone();
        let reply = cx.background_spawn(async move {
            let mut reply = page.ask(request)?;
            let picture = reply.picture.take().and_then(|picture| {
                // The library wants blue first as well.
                RgbaImage::from_raw(picture.width, picture.height, picture.pixels)
            });
            let picture = picture.map(|p| Arc::new(RenderImage::new(vec![Frame::new(p)])));
            Ok((reply, picture))
        });
        self.asking = Some(cx.spawn_in(window, async move |this, cx| {
            let reply = reply.await;
            // Fails only if the page or the window is gone.
            let _ = this.update_in(cx, |this, window, cx| {
                this.asking = None;
                this.receive(reply, window, cx);
                this.ask(window, cx);
            });
        }));
    }

    fn receive(
        &mut self,
        reply: Result<(Reply, Option<Arc<RenderImage>>), Failed>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        let Ok((mut reply, picture)) = reply else {
            self.failed = true;
            return;
        };
        if let Some(picture) = picture
            && let Some(old) = self.picture.replace(picture)
        {
            cx.drop_image(old, Some(window));
        }
        let links = std::mem::take(&mut reply.links);
        self.shown = reply;
        let folder = self.source.path.parent().unwrap_or(&self.root).to_owned();
        for link in links {
            let (root, owner) = (self.root.clone(), self.owner.clone());
            follow_link(&link.into(), &self.root, &folder, window, cx, |path, cx| {
                let (path, outside) = repo_path(&root, &path);
                // Opening a file replaces this page, which is in use here.
                cx.defer(move |cx| {
                    // Fails only if the window has closed.
                    let _ = owner.update(cx, |view, cx| view.go_to_file(path, outside, cx));
                });
            });
        }
    }

    fn at(&self, position: Point<Pixels>) -> (f32, f32) {
        let inside = position - self.bounds.origin;
        (inside.x.into(), inside.y.into())
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keys = &event.keystroke;
        if keys.modifiers.modified() {
            return;
        }
        let step = 40.;
        let page = (f32::from(self.bounds.size.height) - step).max(step);
        let input = match keys.key.as_str() {
            "down" => Input::Scroll(step),
            "up" => Input::Scroll(-step),
            "pagedown" | "space" => Input::Scroll(page),
            "pageup" => Input::Scroll(-page),
            "home" => Input::ToStart,
            "end" => Input::ToEnd,
            _ => return,
        };
        cx.stop_propagation();
        self.input(input, window, cx);
    }

    fn browser_button(&self) -> impl IntoElement + use<> {
        let path = self.source.path.clone();
        let button = segment("Open in browser", false);
        segments().child(button.on_click(move |_, _, cx| open_in_browser(&path, cx)))
    }
}

/// Opens the file as it is on disk.
pub(crate) fn open_in_browser(path: &Path, cx: &App) {
    cx.open_with_system(path);
}

impl Render for HtmlView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let needs_scripts = self.shown.has_scripts && self.shown.is_blank;
        let problem = match (self.failed, needs_scripts) {
            (true, _) => Some("This page cannot be shown here."),
            (_, true) => Some("This page is made by scripts, which do not run here."),
            _ => None,
        };
        let picture = self.picture.clone().filter(|_| problem.is_none());
        let view = cx.entity();
        let area = canvas(
            move |bounds, window, cx| view.update(cx, |view, cx| view.place(bounds, window, cx)),
            move |bounds, (), window, _| {
                let Some(picture) = picture else {
                    return;
                };
                // Not stretched while the size changes.
                let scale = window.scale_factor();
                let pixels = picture.size(0);
                let area = size(
                    pixels.width.0 as f32 / scale,
                    pixels.height.0 as f32 / scale,
                );
                let image = Bounds::new(bounds.origin, area.map(gpui::px));
                // Fails only if there is no room for the picture on the
                // graphics card. The next one may fit.
                let _ = window.paint_image(bounds, image, Corners::default(), picture, 0, false);
            },
        );
        let note = (self.shown.has_scripts && problem.is_none()).then(|| {
            div()
                .flex_none()
                .px(ui(10.))
                .py(ui(4.))
                .flex()
                .items_center()
                .gap_2()
                .bg(rgb(theme::PANEL))
                .border_b_1()
                .border_color(rgb(theme::BORDER))
                .text_color(rgb(theme::MUTED))
                .child("This page has scripts, which do not run here.")
                .child(div().flex_1())
                .child(self.browser_button())
        });
        let problem = problem.map(|problem| {
            div()
                .absolute()
                .inset_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .text_color(rgb(theme::MUTED))
                .child(problem)
                .child(self.browser_button())
        });
        let release = |this: &mut Self, position, window: &mut Window, cx: &mut Context<Self>| {
            let (x, y) = this.at(position);
            this.input(Input::Release { x, y }, window, cx);
        };
        let page = div()
            .id("html")
            .relative()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .track_focus(&self.focus)
            .when(self.shown.over_link, |page| page.cursor_pointer())
            .on_key_down(cx.listener(Self::key))
            .on_mouse_move(
                cx.listener(|this, event: &gpui::MouseMoveEvent, window, cx| {
                    let (x, y) = this.at(event.position);
                    this.input(Input::Move { x, y }, window, cx);
                }),
            )
            .on_hover(cx.listener(|this, inside: &bool, window, cx| {
                if !inside {
                    this.input(Input::Leave, window, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &gpui::MouseDownEvent, window, cx| {
                    let (x, y) = this.at(event.position);
                    this.input(Input::Press { x, y }, window, cx);
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, event: &gpui::MouseUpEvent, window, cx| {
                    release(this, event.position, window, cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(move |this, event: &gpui::MouseUpEvent, window, cx| {
                    release(this, event.position, window, cx);
                }),
            )
            .on_scroll(cx.listener(|this, event: &gpui::ScrollEvent, window, cx| {
                let (x, y) = this.at(event.position);
                let delta = event.delta.pixel_delta(window.line_height());
                let (across, down) = (delta.x.into(), delta.y.into());
                this.input(Input::Wheel { x, y, across, down }, window, cx);
            }))
            .child(area.size_full())
            .children(problem);
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(rgb(theme::EDITOR))
            .children(note)
            .child(page)
    }
}

/// The page for a file, made when it is first shown.
pub(crate) type Kept = std::cell::OnceCell<Entity<HtmlView>>;
