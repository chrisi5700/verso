use std::path::{Path, PathBuf};
use std::sync::Arc;
use verso_html::{Input, Page, Picture, Reply, Request, Size, Source};

const SIZE: Size = Size {
    width: 200,
    height: 100,
    scale: 1.,
};

fn source(html: &str, path: &Path) -> Source {
    let html = format!("<!doctype html><style>body{{margin:0}}</style>{html}");
    Source {
        html: Arc::new(html),
        path: path.to_owned(),
        dark: false,
    }
}

fn nowhere() -> PathBuf {
    std::env::temp_dir().join("no-such-page.html")
}

fn open(html: &str) -> (Page, Reply) {
    let page = Page::new();
    let request = Request {
        source: Some(source(html, &nowhere())),
        size: SIZE,
        inputs: vec![],
    };
    let reply = page.ask(request).unwrap();
    (page, reply)
}

fn send(page: &Page, inputs: &[Input]) -> Reply {
    let request = Request {
        source: None,
        size: SIZE,
        inputs: inputs.to_vec(),
    };
    page.ask(request).unwrap()
}

/// Red, green and blue.
fn colour(picture: &Option<Picture>, x: usize, y: usize) -> [u8; 3] {
    let picture = picture.as_ref().expect("a picture");
    let at = (y * picture.width as usize + x) * 4;
    let pixel = &picture.pixels[at..at + 4];
    [pixel[2], pixel[1], pixel[0]]
}

fn click(x: f32, y: f32) -> [Input; 2] {
    [Input::Press { x, y }, Input::Release { x, y }]
}

const RED: [u8; 3] = [255, 0, 0];
const GREEN: [u8; 3] = [0, 128, 0];
const BLUE: [u8; 3] = [0, 0, 255];
const WHITE: [u8; 3] = [255, 255, 255];

#[test]
fn svg_takes_its_styles_from_the_page() {
    let (_, reply) = open(
        "<style>:root{--c:red} .a{fill:var(--c)} g{fill:green} #grad stop{stop-color:var(--c)}
         </style>
         <svg width=200 height=100 style='display:block'>
           <linearGradient id=grad><stop offset=0 /><stop offset=1 /></linearGradient>
           <rect class=a width=20 height=20 fill=blue />
           <g><rect x=20 width=20 height=20 /><rect x=40 width=20 height=20 fill=blue /></g>
           <rect x=60 width=20 height=20 fill='url(#grad)' />
         </svg>",
    );
    let found = [10, 30, 50, 70].map(|x| colour(&reply.picture, x, 10));
    // A style counts more than an attribute, which counts more than what is
    // inherited.
    assert_eq!(found, [RED, GREEN, BLUE, RED]);
}

#[test]
fn elements_in_a_line_have_room() {
    let (_, reply) = open(
        "<style>b{padding:0 20px;background:red} div{line-height:20px}</style><div><b>x</b></div>",
    );
    assert_eq!(colour(&reply.picture, 5, 10), RED);
    assert_eq!(colour(&reply.picture, 40, 10), RED);
    assert_eq!(colour(&reply.picture, 100, 10), WHITE);
}

#[test]
fn scrolling_stops_at_the_ends_and_survives_a_new_text() {
    let html = "<div style='height:300px;background:red'></div>
                <div style='height:300px;background:blue'></div>";
    let (page, reply) = open(html);
    assert_eq!((reply.scrolled, colour(&reply.picture, 5, 5)), (0., RED));
    let reply = send(
        &page,
        &[Input::Wheel {
            x: 5.,
            y: 5.,
            across: 0.,
            down: -350.,
        }],
    );
    assert_eq!((reply.scrolled, colour(&reply.picture, 5, 5)), (350., BLUE));
    assert_eq!(send(&page, &[Input::ToEnd]).scrolled, 500.);
    let request = Request {
        source: Some(source(&html.replace("blue", "green"), &nowhere())),
        size: SIZE,
        inputs: vec![],
    };
    let reply = page.ask(request).unwrap();
    assert_eq!(
        (reply.scrolled, colour(&reply.picture, 5, 5)),
        (500., GREEN)
    );
    assert_eq!(send(&page, &[Input::ToStart]).scrolled, 0.);
    // Nothing is drawn if nothing changes.
    assert!(send(&page, &[Input::Scroll(-10.)]).picture.is_none());
}

#[test]
fn links_are_followed_or_reported() {
    let (page, _) = open(
        "<a style='display:block;height:20px' href='#end'>down</a>
         <a style='display:block;height:20px' href='https://example.org/a'>web</a>
         <div style='height:500px'></div><p id=end>end</p><div style='height:500px'></div>",
    );
    let reply = send(&page, &[Input::Move { x: 5., y: 30. }]);
    assert!(reply.over_link && reply.links.is_empty());
    let reply = send(&page, &click(5., 30.));
    assert_eq!(reply.links, ["https://example.org/a"]);
    let reply = send(&page, &click(5., 10.));
    assert!(reply.links.is_empty() && reply.scrolled > 400.);
}

#[test]
fn details_unfold() {
    let (page, reply) = open(
        "<details><summary style='height:20px'>more</summary>
         <div style='height:50px;background:red'></div></details>",
    );
    assert_eq!(colour(&reply.picture, 150, 45), WHITE);
    let reply = send(&page, &click(30., 10.));
    assert_eq!(colour(&reply.picture, 150, 45), RED);
}

#[test]
fn text_is_selected_with_the_mouse() {
    let (page, reply) = open("<div style='line-height:20px'>some words</div>");
    assert_eq!(reply.selected, None);
    let reply = send(
        &page,
        &[
            Input::Press { x: 0., y: 10. },
            Input::Move { x: 190., y: 10. },
            Input::Release { x: 190., y: 10. },
        ],
    );
    assert_eq!(reply.selected.as_deref(), Some("some words"));
}

#[test]
fn files_beside_the_page_are_loaded() {
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(
        folder.path().join("a.css"),
        "div{background:red;height:50px}",
    )
    .unwrap();
    let svg = "<svg xmlns='http://www.w3.org/2000/svg' width='200' height='50'>\
               <rect width='200' height='50' fill='blue'/></svg>";
    std::fs::write(folder.path().join("a b.svg"), svg).unwrap();
    let html = "<link rel=stylesheet href='a.css'>
                <link rel=stylesheet href='missing.css'>
                <link rel=stylesheet href='https://example.org/web.css'>
                <div></div><img style='display:block' src='a%20b.svg'>";
    let request = Request {
        source: Some(source(html, &folder.path().join("page.html"))),
        size: SIZE,
        inputs: vec![],
    };
    let reply = Page::new().ask(request).unwrap();
    assert_eq!(colour(&reply.picture, 5, 5), RED);
    assert_eq!(colour(&reply.picture, 5, 70), BLUE);
}

#[test]
fn pages_that_need_scripts_are_noticed() {
    let words = "enough words to be worth reading, even without any script at all";
    for (html, has_scripts, is_blank) in [
        (words.to_owned(), false, false),
        (format!("{words}<script>go()</script>"), true, false),
        (
            format!("{words}<script type='application/json'>{{}}</script>"),
            false,
            false,
        ),
        (
            format!("<div id=app></div><script>let a = '{words}'</script>"),
            true,
            true,
        ),
    ] {
        let (_, reply) = open(&html);
        assert_eq!(
            (reply.has_scripts, reply.is_blank),
            (has_scripts, is_blank),
            "{html}"
        );
    }
}

#[test]
fn a_page_adapts_to_its_size_and_theme() {
    let html = "<style>div{height:100px;background:red}
                @media (max-width:150px){div{background:blue}}
                @media (prefers-color-scheme:dark){div{background:green}}</style><div></div>";
    let (page, reply) = open(html);
    assert_eq!(colour(&reply.picture, 5, 5), RED);
    let size = Size {
        width: 200,
        height: 100,
        scale: 2.,
    };
    let reply = page
        .ask(Request {
            size,
            ..Request::default()
        })
        .unwrap();
    assert_eq!(colour(&reply.picture, 5, 5), BLUE);
    let mut dark = source(html, &nowhere());
    dark.dark = true;
    let request = Request {
        source: Some(dark),
        size: SIZE,
        inputs: vec![],
    };
    assert_eq!(colour(&page.ask(request).unwrap().picture, 5, 5), GREEN);
}

#[test]
fn positions_are_right_on_a_scaled_display() {
    let html = "<a style='display:block;height:20px;background:red' href='https://a.org/'>a</a>
                <div style='height:80px;background:blue'></div>
                <div style='height:900px;background:green'></div>";
    let page = Page::new();
    let size = Size {
        width: 400,
        height: 200,
        scale: 2.,
    };
    let ask = |source, inputs: &[Input]| {
        let inputs = inputs.to_vec();
        let request = Request {
            source,
            size,
            inputs,
        };
        page.ask(request).unwrap()
    };
    let reply = ask(Some(source(html, &nowhere())), &[]);
    let found = [35, 45, 195].map(|y| colour(&reply.picture, 390, y));
    assert_eq!(found, [RED, BLUE, BLUE]);
    assert_eq!(ask(None, &click(150., 15.)).links, ["https://a.org/"]);
    assert!(ask(None, &click(150., 25.)).links.is_empty());
    let wheel = Input::Wheel {
        x: 5.,
        y: 5.,
        across: 0.,
        down: -90.,
    };
    let reply = ask(None, &[wheel]);
    assert_eq!(reply.scrolled, 90.);
    let found = [15, 25].map(|y| colour(&reply.picture, 390, y));
    assert_eq!(found, [BLUE, GREEN]);
    assert_eq!(ask(None, &[Input::ToEnd]).scrolled, 900.);
}
