//! A page on the thread it lives on.

use crate::files::Files;
use crate::{Input, Picture, Reply, Request, Size, Source, fixes};
use anyrender::ImageRenderer;
use anyrender_vello_cpu::VelloCpuImageRenderer;
use blitz_dom::{BaseDocument, Document, DocumentConfig};
use blitz_html::HtmlDocument;
use blitz_paint::paint_scene;
use blitz_traits::events::{
    BlitzPointerEvent, BlitzPointerId, BlitzWheelDelta, BlitzWheelEvent, MouseEventButton,
    MouseEventButtons, PointerCoords, UiEvent, UiEventData,
};
use blitz_traits::navigation::{NavigationOptions, NavigationProvider};
use blitz_traits::net::Url;
use blitz_traits::shell::{ColorScheme, Viewport};
use blitz_traits::time::Timestamp;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

/// Time passes in leaps, so that whatever is animated is at its end.
const LEAP: Duration = Duration::from_secs(10);
/// A page that shows fewer letters than this, and no pictures, is blank.
const FEW_LETTERS: usize = 40;

#[derive(Default)]
pub(crate) struct Renderer {
    open: Option<Open>,
    painter: Option<VelloCpuImageRenderer>,
}

struct Open {
    document: HtmlDocument,
    links: Arc<Links>,
    size: Size,
    dark: bool,
    now: Timestamp,
    pressed: bool,
    has_scripts: bool,
    is_blank: bool,
}

/// Collects the links that are followed.
#[derive(Default)]
struct Links(Mutex<Vec<String>>);

impl NavigationProvider for Links {
    fn navigate_to(&self, to: NavigationOptions) {
        let mut links = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        links.push(to.url.to_string());
    }
}

impl Renderer {
    pub fn handle(&mut self, request: Request) -> Reply {
        let size = request.size;
        let mut changed = false;
        if let Some(source) = &request.source {
            let place = self
                .open
                .as_ref()
                .map(|open| open.document.viewport_scroll());
            let mut open = Open::new(source, size);
            if let Some(place) = place {
                open.document.scroll_viewport_by(-place.x, -place.y);
            }
            self.open = Some(open);
            changed = true;
        }
        let Some(open) = &mut self.open else {
            return Reply::default();
        };
        changed |= open.resize(size);
        for input in request.inputs {
            changed |= open.input(input);
        }
        if changed {
            open.settle();
        }
        let links =
            std::mem::take(&mut *open.links.0.lock().unwrap_or_else(PoisonError::into_inner));
        let document: &BaseDocument = &open.document;
        Reply {
            links,
            over_link: open.over_link(),
            selected: document.get_selected_text().filter(|text| !text.is_empty()),
            scrolled: document.viewport_scroll().y,
            has_scripts: open.has_scripts,
            is_blank: open.is_blank,
            picture: (changed && size.width > 0 && size.height > 0)
                .then(|| paint(&mut self.painter, open)),
        }
    }
}

fn viewport(size: Size, dark: bool) -> Viewport {
    let scheme = if dark {
        ColorScheme::Dark
    } else {
        ColorScheme::Light
    };
    Viewport::new(
        size.width.max(1),
        size.height.max(1),
        size.scale.max(0.1),
        scheme,
    )
}

fn address(path: &Path) -> Option<String> {
    Url::from_file_path(path).ok().map(|url| url.to_string())
}

impl Open {
    fn new(source: &Source, size: Size) -> Self {
        let links = Arc::new(Links::default());
        let config = DocumentConfig {
            viewport: Some(viewport(size, source.dark)),
            base_url: address(&source.path),
            net_provider: Some(Arc::new(Files::default())),
            navigation_provider: Some(links.clone()),
            ..DocumentConfig::default()
        };
        let html = fixes::keep_unknown_in_page(&source.html);
        let mut document = HtmlDocument::from_html(&html, config);
        fixes::prepare(&mut document);
        let now = Timestamp::ZERO + LEAP;
        document.resolve_and_settle(now, None);
        fixes::style_svg(&mut document);
        fixes::make_room(&mut document);
        let mut open = Self {
            has_scripts: has_scripts(&document),
            is_blank: is_blank(&document),
            document,
            links,
            size,
            dark: source.dark,
            now,
            pressed: false,
        };
        open.settle();
        open
    }

    fn settle(&mut self) {
        self.now += LEAP;
        self.document.resolve_and_settle(self.now, None);
        if self.document.is_animating() {
            self.now += LEAP;
            self.document.resolve_and_settle(self.now, None);
        }
    }

    fn resize(&mut self, size: Size) -> bool {
        if size == self.size {
            return false;
        }
        self.size = size;
        self.document.set_viewport(viewport(size, self.dark));
        self.settle();
        true
    }

    fn send(&mut self, event: UiEventData) {
        self.document.handle_ui_event(UiEvent::new(event, self.now));
    }

    fn pointer(&self, x: f32, y: f32) -> BlitzPointerEvent {
        let buttons = match self.pressed {
            true => MouseEventButtons::Primary,
            false => MouseEventButtons::None,
        };
        BlitzPointerEvent {
            id: BlitzPointerId::MOUSE,
            is_primary: true,
            coords: self.at(x, y),
            button: MouseEventButton::Main,
            buttons,
            mods: Default::default(),
            details: Default::default(),
            element: Default::default(),
            active_pointers: Default::default(),
        }
    }

    fn at(&self, x: f32, y: f32) -> PointerCoords {
        let scrolled = self.document.viewport_scroll();
        PointerCoords {
            page_x: x + scrolled.x as f32,
            page_y: y + scrolled.y as f32,
            screen_x: x,
            screen_y: y,
            client_x: x,
            client_y: y,
        }
    }

    /// Returns whether the page may look different.
    fn input(&mut self, input: Input) -> bool {
        match input {
            Input::Move { x, y } => {
                let before = self.document.get_hover_node_id();
                self.send(UiEventData::PointerMove(self.pointer(x, y)));
                self.pressed || self.document.get_hover_node_id() != before
            }
            Input::Leave => {
                self.send(UiEventData::PointerLeave(self.pointer(-1., -1.)));
                true
            }
            Input::Press { x, y } => {
                self.send(UiEventData::PointerMove(self.pointer(x, y)));
                self.pressed = true;
                self.send(UiEventData::PointerDown(self.pointer(x, y)));
                true
            }
            Input::Release { x, y } => {
                self.pressed = false;
                self.send(UiEventData::PointerUp(self.pointer(x, y)));
                true
            }
            Input::Wheel { x, y, across, down } => {
                self.send(UiEventData::PointerMove(self.pointer(x, y)));
                self.send(UiEventData::Wheel(BlitzWheelEvent {
                    delta: BlitzWheelDelta::Pixels(across.into(), down.into()),
                    phase: Default::default(),
                    source: Default::default(),
                    coords: self.at(x, y),
                    buttons: MouseEventButtons::None,
                    mods: Default::default(),
                    element: Default::default(),
                }));
                true
            }
            Input::Scroll(down) => self.scroll(down.into()),
            Input::ToStart => self.scroll(-1e9),
            Input::ToEnd => self.scroll(1e9),
        }
    }

    fn scroll(&mut self, down: f64) -> bool {
        self.document.scroll_viewport_by_has_changed(0., -down)
    }

    fn over_link(&self) -> bool {
        let over = self.document.get_hover_node_id();
        over.is_some_and(|id| {
            let found = self.document.closest(id, "a[href], summary, button, label");
            matches!(found, Ok(Some(_)))
        })
    }
}

fn has_scripts(document: &BaseDocument) -> bool {
    let scripts = document.query_selector_all("script");
    scripts.into_iter().flatten().any(|id| {
        let Some(node) = document.get_node(id) else {
            return false;
        };
        let kind = node.attr(blitz_dom::LocalName::from("type"));
        // Others hold data.
        kind.is_none_or(|kind| {
            kind.is_empty() || kind == "module" || kind.to_lowercase().contains("javascript")
        })
    })
}

fn is_blank(document: &BaseDocument) -> bool {
    if let Ok(Some(_)) = document.query_selector("body svg, body img") {
        return false;
    }
    let hidden = document.query_selector_all("body script, body style, body template");
    let hidden: Vec<_> = hidden.into_iter().flatten().collect();
    let count = |id| {
        let text = document.get_node(id).map(|node| node.text_content());
        text.map_or(0, |text| {
            text.chars().filter(|c| c.is_alphanumeric()).count()
        })
    };
    let Ok(Some(body)) = document.query_selector("body") else {
        return true;
    };
    count(body).saturating_sub(hidden.into_iter().map(count).sum()) < FEW_LETTERS
}

fn paint(painter: &mut Option<VelloCpuImageRenderer>, open: &mut Open) -> Picture {
    let Size { width, height, .. } = open.size;
    let painter = painter.get_or_insert_with(|| VelloCpuImageRenderer::new(width, height));
    painter.reset();
    painter.resize(width, height);
    let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
    let document: &mut BaseDocument = &mut open.document;
    painter.render_to_vec(
        |scene| paint_scene(scene, document, 1., width, height, 0, 0),
        &mut pixels,
    );
    for pixel in pixels.as_chunks_mut::<4>().0 {
        // Pages lie on white. The colours are already multiplied by the alpha.
        let white = 255 - pixel[3];
        let [red, green, blue] = [pixel[0], pixel[1], pixel[2]].map(|c| c.saturating_add(white));
        pixel.copy_from_slice(&[blue, green, red, 255]);
    }
    Picture {
        width,
        height,
        pixels,
    }
}
