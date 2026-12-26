//! Draws a page into a PPM file: `picture page.html out.ppm [scrolled]`.

use std::sync::Arc;
use verso_html::{Input, Page, Request, Size, Source};

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [page, out, rest @ ..] = &arguments[..] else {
        panic!("Expected a page and a file to write");
    };
    let path = std::path::absolute(page).unwrap();
    let html = Arc::new(std::fs::read_to_string(&path).unwrap());
    let size = Size {
        width: 1100,
        height: 1400,
        scale: 1.,
    };
    let scrolled = rest.first().map(|scrolled| scrolled.parse().unwrap());
    let start = std::time::Instant::now();
    let reply = Page::new().ask(Request {
        source: Some(Source {
            html,
            path,
            dark: true,
        }),
        size,
        inputs: scrolled.map(Input::Scroll).into_iter().collect(),
    });
    let reply = reply.expect("The page cannot be shown");
    let took = start.elapsed();
    println!(
        "{took:?}, scripts: {}, blank: {}",
        reply.has_scripts, reply.is_blank
    );
    let picture = reply.picture.unwrap();
    let mut bytes = format!("P6 {} {} 255\n", picture.width, picture.height).into_bytes();
    bytes.extend(
        picture
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|p| [p[2], p[1], p[0]]),
    );
    std::fs::write(out, bytes).unwrap();
}
