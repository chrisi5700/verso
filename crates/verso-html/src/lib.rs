//! HTML files drawn as pictures.
//!
//! Blitz lays the page out and draws it. Scripts do not run, and nothing is
//! loaded from the web. [`fixes`] makes up for what Blitz cannot do yet.

mod files;
mod fixes;
mod page;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Sender, channel};

/// The text of a page and how to show it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub html: Arc<String>,
    /// Where the page is, for the files it refers to.
    pub path: PathBuf,
    pub dark: bool,
}

/// How large the picture is to be.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Size {
    /// In pixels of the display.
    pub width: u32,
    pub height: u32,
    /// Pixels of the display for each pixel of the page.
    pub scale: f32,
}

/// Something the reader did. Positions and distances are in pixels of the page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Input {
    Move {
        x: f32,
        y: f32,
    },
    Leave,
    Press {
        x: f32,
        y: f32,
    },
    Release {
        x: f32,
        y: f32,
    },
    /// Scrolls what is under the mouse. Positive is towards the start.
    Wheel {
        x: f32,
        y: f32,
        across: f32,
        down: f32,
    },
    /// Scrolls the page. Positive is towards the end.
    Scroll(f32),
    ToStart,
    ToEnd,
}

#[derive(Clone, Debug, Default)]
pub struct Request {
    /// A new text. The place in the page is kept.
    pub source: Option<Source>,
    pub size: Size,
    pub inputs: Vec<Input>,
}

/// The page after a [`Request`].
#[derive(Clone, Debug, Default)]
pub struct Reply {
    /// `None` if it looks as before.
    pub picture: Option<Picture>,
    /// The addresses of links that were clicked, except those within the page.
    pub links: Vec<String>,
    /// Whether the mouse is over something to click.
    pub over_link: bool,
    pub selected: Option<String>,
    /// How far the page is scrolled, in its own pixels.
    pub scrolled: f64,
    /// Whether the page has scripts, which do not run.
    pub has_scripts: bool,
    /// Whether next to nothing is to be seen.
    pub is_blank: bool,
}

#[derive(Clone, Debug)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    /// Four bytes for each pixel: blue, green, red and an opaque alpha.
    pub pixels: Vec<u8>,
}

/// A page, which lives on a thread of its own because it cannot leave it.
#[derive(Clone)]
pub struct Page {
    requests: Sender<(Request, Sender<Reply>)>,
}

/// The page could not be shown: Blitz gave up on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Failed;

impl Page {
    pub fn new() -> Self {
        let (requests, received) = channel::<(Request, Sender<Reply>)>();
        let thread = std::thread::Builder::new()
            .name("page".into())
            // Layout goes as deep as the page is nested.
            .stack_size(32 << 20);
        // Without a thread every request fails, which is reported.
        let _ = thread.spawn(move || {
            let mut page = page::Renderer::default();
            for (request, reply) in received {
                // Fails only if nobody waits for it any more.
                let _ = reply.send(page.handle(request));
            }
        });
        Self { requests }
    }

    /// Waits for the page, so this must not be called where that is a problem.
    pub fn ask(&self, request: Request) -> Result<Reply, Failed> {
        let (reply, answer) = channel();
        self.requests.send((request, reply)).map_err(|_| Failed)?;
        answer.recv().map_err(|_| Failed)
    }
}

impl Default for Page {
    fn default() -> Self {
        Self::new()
    }
}
