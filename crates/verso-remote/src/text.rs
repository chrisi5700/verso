//! Turns what agents write into HTML.

use markdown::{CompileOptions, Constructs, Options, ParseOptions};
use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

/// How many texts are kept, as the phone asks for the same ones all the time.
const KEPT: usize = 1000;
const INLINE: &str = "<code class=\"language-math math-inline\">";
const DISPLAY: &str = "<pre><code class=\"language-math math-display\">";

/// A formula. Lengths are in ems.
pub struct Picture {
    pub svg: String,
    pub width: f32,
    pub height: f32,
    /// How far it goes below the line that the text stands on.
    pub depth: f32,
}

/// What Verso knows about formulas.
#[derive(Clone, Copy)]
pub struct Math {
    /// Puts dollar signs around all formulas in Markdown, and only those.
    pub prepare: fn(&str) -> String,
    /// Draws one, large if it has lines of its own. `None` if it cannot.
    pub draw: fn(&str, bool) -> Option<Picture>,
}

pub(crate) struct Text {
    math: Math,
    known: Mutex<HashMap<String, String>>,
}

impl Text {
    pub fn new(math: Math) -> Self {
        Self {
            math,
            known: Mutex::default(),
        }
    }

    /// Turns Markdown into HTML. Whatever the text itself has of HTML stays
    /// text, and links can only lead to web pages.
    pub fn html(&self, text: &str) -> String {
        let known = || self.known.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(html) = known().get(text) {
            return html.clone();
        }
        let options = Options {
            parse: ParseOptions {
                constructs: Constructs {
                    math_flow: true,
                    math_text: true,
                    ..Constructs::gfm()
                },
                ..ParseOptions::gfm()
            },
            compile: CompileOptions::gfm(),
        };
        let prepared = (self.math.prepare)(text);
        // It only fails for a kind of Markdown that this is not.
        let html = markdown::to_html_with_options(&prepared, &options).unwrap_or_default();
        let html = self.draw(&html, DISPLAY, "</code></pre>", true);
        let html = self.draw(&html, INLINE, "</code>", false);
        let mut known = known();
        if known.len() >= KEPT {
            known.clear();
        }
        known.insert(text.into(), html.clone());
        html
    }

    /// Replaces formulas with pictures. Those that cannot be drawn stay code.
    fn draw(&self, html: &str, start: &str, end: &str, display: bool) -> String {
        let mut drawn = String::new();
        let mut rest = html;
        while let Some((before, after)) = rest.split_once(start) {
            let Some((source, after)) = after.split_once(end) else {
                break;
            };
            drawn.push_str(before);
            // The label is the source, in which everything is escaped already.
            let label = source.trim();
            match (self.math.draw)(&unescape(label), display) {
                Some(picture) => {
                    let kind = if display { "display" } else { "inline" };
                    drawn.push_str(&format!(
                        "<span class=\"math {kind}\" role=\"img\" aria-label=\"{label}\" \
                         data-width=\"{}\" data-height=\"{}\" data-depth=\"{}\">{}</span>",
                        picture.width, picture.height, picture.depth, picture.svg
                    ));
                }
                None => drawn.push_str(&format!("{start}{source}{end}")),
            }
            rest = after;
        }
        drawn + rest
    }
}

fn unescape(html: &str) -> String {
    html.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Draws everything but what has an "!".
    pub(crate) fn text() -> Text {
        Text::new(Math {
            prepare: |text| text.to_owned(),
            draw: |source, display| {
                (!source.contains('!')).then(|| Picture {
                    svg: format!("<svg>{}{display}</svg>", source.len()),
                    width: 2.,
                    height: 1.,
                    depth: 0.5,
                })
            },
        })
    }

    #[test]
    fn text_of_agents_cannot_run_anything() {
        let html = text().html("**a** <script>b</script> [c](javascript:d) `<e>`\n\n|f|\n|-|\n|g|");
        assert!(html.contains("<strong>a</strong>") && html.contains("<table>"));
        assert!(
            !html.contains("<script") && !html.contains("javascript:"),
            "{html}"
        );
        assert!(html.contains("&lt;e&gt;"));
        let html = text().html("$\"><script>a</script>$ and $\"><script>!$");
        assert!(
            !html.contains("<script") && !html.contains("\"\">"),
            "{html}"
        );
    }

    #[test]
    fn formulas_become_pictures_unless_they_are_code() {
        let html = text().html("Let $a<b$ be\n\n$$\nc & d\n$$\n\n`$e$`\n\n```math\nf\n```");
        assert!(html.contains("aria-label=\"a&lt;b\"") && html.contains("<svg>3false</svg>"));
        assert!(
            html.contains("math display") && html.contains("<svg>5true</svg>"),
            "{html}"
        );
        assert!(html.contains("<code>$e$</code>"));
        assert_eq!(html.matches("<svg>").count(), 2);
        assert_eq!(
            text().html("$!$ and"),
            format!("<p>{INLINE}!</code> and</p>")
        );
    }
}
