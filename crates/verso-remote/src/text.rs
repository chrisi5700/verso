//! Turns what agents write into HTML.

use markdown::{CompileOptions, Constructs, Options, ParseOptions};
use std::collections::{BTreeMap, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, Mutex, PoisonError};

/// How many bytes of texts are kept, and of formulas. The phone asks for the
/// same ones all the time.
const KEPT: usize = 16 << 20;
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

/// The drawings of formulas by their hashes. The HTML only names them, as they
/// are large and the phone needs each only once.
pub(crate) type Drawings = BTreeMap<String, Arc<str>>;

/// What was made before.
struct Kept<T> {
    all: HashMap<String, T>,
    bytes: usize,
}

impl<T: Clone> Kept<T> {
    fn get(kept: &Mutex<Self>, of: &str) -> Option<T> {
        let kept = kept.lock().unwrap_or_else(PoisonError::into_inner);
        kept.all.get(of).cloned()
    }

    fn keep(kept: &Mutex<Self>, of: String, made: T, bytes: usize) {
        let mut kept = kept.lock().unwrap_or_else(PoisonError::into_inner);
        if kept.bytes + bytes > KEPT {
            kept.all.clear();
            kept.bytes = 0;
        }
        kept.bytes += bytes;
        kept.all.insert(of, made);
    }
}

impl<T> Default for Kept<T> {
    fn default() -> Self {
        Self {
            all: HashMap::new(),
            bytes: 0,
        }
    }
}

/// A formula as HTML, and the hash and drawing that it needs. `None` if it
/// cannot be drawn.
type Formula = Option<(String, String, Arc<str>)>;

pub(crate) struct Text {
    math: Math,
    texts: Mutex<Kept<(String, Drawings)>>,
    formulas: Mutex<Kept<Formula>>,
}

impl Text {
    pub fn new(math: Math) -> Self {
        Self {
            math,
            texts: Mutex::default(),
            formulas: Mutex::default(),
        }
    }

    /// Turns Markdown into HTML. Whatever the text itself has of HTML stays
    /// text, and links can only lead to web pages. Adds the drawings it needs.
    pub fn html(&self, text: &str, drawings: &mut Drawings) -> String {
        if let Some((html, needs)) = Kept::get(&self.texts, text) {
            drawings.extend(needs);
            return html;
        }
        let mut needs = Drawings::new();
        let html = self.passing_html(text, &mut needs);
        let drawn: usize = needs.values().map(|svg| svg.len()).sum();
        let bytes = text.len() + html.len() + drawn;
        let made = (html.clone(), needs.clone());
        Kept::keep(&self.texts, text.into(), made, bytes);
        drawings.extend(needs);
        html
    }

    /// The same for a text that is probably still being written, and not worth
    /// keeping.
    pub fn passing_html(&self, text: &str, drawings: &mut Drawings) -> String {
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
        let html = self.draw(&html, true, drawings);
        self.draw(&html, false, drawings)
    }

    /// Makes room for the drawings of formulas. Those that cannot be drawn stay
    /// code.
    fn draw(&self, html: &str, display: bool, drawings: &mut Drawings) -> String {
        let (start, end) = match display {
            true => (DISPLAY, "</code></pre>"),
            false => (INLINE, "</code>"),
        };
        let mut drawn = String::new();
        let mut rest = html;
        while let Some((before, after)) = rest.split_once(start) {
            let Some((source, after)) = after.split_once(end) else {
                break;
            };
            drawn.push_str(before);
            match self.formula(source.trim(), display) {
                Some((html, hash, svg)) => {
                    drawn.push_str(&html);
                    drawings.insert(hash, svg);
                }
                None => drawn.push_str(&format!("{start}{source}{end}")),
            }
            rest = after;
        }
        drawn + rest
    }

    /// `label` is the source, in which everything is escaped already.
    fn formula(&self, label: &str, display: bool) -> Formula {
        let kind = if display { "display" } else { "inline" };
        let name = format!("{kind} {label}");
        if let Some(formula) = Kept::get(&self.formulas, &name) {
            return formula;
        }
        let formula: Formula = (self.math.draw)(&unescape(label), display).map(|picture| {
            let mut hasher = DefaultHasher::new();
            picture.svg.hash(&mut hasher);
            let hash = format!("{:016x}", hasher.finish());
            let html = format!(
                "<span class=\"math {kind}\" role=\"img\" aria-label=\"{label}\" \
                 data-width=\"{}\" data-height=\"{}\" data-depth=\"{}\" \
                 data-drawing=\"{hash}\"></span>",
                picture.width, picture.height, picture.depth
            );
            (html, hash, picture.svg.into())
        });
        let made = formula.as_ref();
        let bytes = made.map_or(0, |(html, _, svg)| html.len() + svg.len());
        let bytes = bytes + name.len();
        Kept::keep(&self.formulas, name, formula.clone(), bytes);
        formula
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

    fn made(markdown: &str) -> String {
        text().html(markdown, &mut Drawings::new())
    }

    #[test]
    fn text_of_agents_cannot_run_anything() {
        let html = made("**a** <script>b</script> [c](javascript:d) `<e>`\n\n|f|\n|-|\n|g|");
        assert!(html.contains("<strong>a</strong>") && html.contains("<table>"));
        assert!(
            !html.contains("<script") && !html.contains("javascript:"),
            "{html}"
        );
        assert!(html.contains("&lt;e&gt;"));
        let html = made("$\"><script>a</script>$ and $\"><script>!$");
        assert!(
            !html.contains("<script") && !html.contains("\"\">"),
            "{html}"
        );
    }

    #[test]
    fn formulas_become_pictures_unless_they_are_code() {
        let source = "Let $a<b$ and $a<b$ be\n\n$$\nc & d\n$$\n\n`$e$`\n\n```math\nf\n```";
        let words = text();
        let mut drawings = Drawings::new();
        let html = words.html(source, &mut drawings);
        assert!(html.contains("aria-label=\"a&lt;b\"") && html.contains("math display"));
        assert!(html.contains("<code>$e$</code>") && !html.contains("<svg>"));
        // Each is there once, and also the next time.
        assert_eq!(html.matches("data-drawing").count(), 3);
        let mut drawn: Vec<_> = drawings.values().map(|svg| &**svg).collect();
        drawn.sort();
        assert_eq!(drawn, ["<svg>3false</svg>", "<svg>5true</svg>"]);
        assert!(drawings.keys().all(|hash| html.contains(hash)));
        let mut again = Drawings::new();
        assert_eq!(words.html(source, &mut again), html);
        assert_eq!(again, drawings);
        assert_eq!(made("$!$ and"), format!("<p>{INLINE}!</code> and</p>"));
    }
}
