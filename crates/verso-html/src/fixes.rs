//! Makes up for what Blitz cannot do yet:
//!
//! - It draws an `<svg>` without the styles of the page. They are computed, so
//!   they can be written into the elements ([`style_svg`]).
//! - A few properties of SVG it does not even compute. Each gets a double that
//!   it treats as a variable ([`keep_unknown`]).
//! - Margins, borders and padding take up no room within a line, unless the
//!   element is a block in the line ([`make_room`]).

use blitz_dom::{BaseDocument, LocalName, NodeId, QualName, UserAgentStylesheet, ns};
use regex::{Captures, Regex};
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fmt::Write;
use std::sync::LazyLock;

/// Properties of SVG that children inherit.
const INHERITED: &[&str] = &[
    "fill",
    "fill-opacity",
    "fill-rule",
    "stroke",
    "stroke-width",
    "stroke-opacity",
    "stroke-linecap",
    "stroke-linejoin",
    "stroke-dasharray",
    "stroke-dashoffset",
    "visibility",
    "font-family",
    "font-size",
    "font-weight",
    "font-style",
    "letter-spacing",
];

/// Properties that Blitz does not know, and whether children inherit them.
const UNKNOWN: &[(&str, bool)] = &[
    ("text-anchor", true),
    ("marker-start", true),
    ("marker-mid", true),
    ("marker-end", true),
    ("paint-order", true),
    ("stop-color", false),
    ("stop-opacity", false),
];

/// Longer text has to be able to go on in the next line.
const MAX_IN_LINE: usize = 60;

/// Styles that anything in the page overrides.
const BASE: &str = "
    button svg:not([width]):not([height]) { width: 1em; height: 1em }
";

fn double(property: &str) -> String {
    format!("--verso-{property}")
}

/// Adds doubles of the properties in `css` that Blitz would drop.
pub(crate) fn keep_unknown(css: &str) -> Cow<'_, str> {
    static FOUND: LazyLock<Regex> = LazyLock::new(|| {
        let names: Vec<_> = UNKNOWN.iter().map(|(name, _)| *name).collect();
        // What comes first is skipped, as it may contain anything.
        let skipped = r#""(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|url\([^)]*\)"#;
        let gap = r"(?:\s|/\*(?s:.*?)\*/)*";
        let declared = format!(
            r"(?P<before>(?:^|[;{{}}]){gap})(?P<name>{})\s*:(?P<value>[^;{{}}]+)",
            names.join("|")
        );
        let pattern = format!(r"{skipped}|{declared}|/\*(?s:.*?)\*/");
        Regex::new(&pattern).expect("the pattern is fixed")
    });
    FOUND.replace_all(css, |found: &Captures<'_>| match found.name("name") {
        Some(name) => {
            let (name, value) = (name.as_str(), &found["value"]);
            format!(
                "{}{name}:{value};{}:{value}",
                &found["before"],
                double(name)
            )
        }
        None => found[0].to_owned(),
    })
}

/// Applies [`keep_unknown`] to the `<style>` elements of a page.
pub(crate) fn keep_unknown_in_page(html: &str) -> Cow<'_, str> {
    static STYLE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?is)(<style\b[^>]*>)(.*?)(</style)").expect("the pattern is fixed")
    });
    STYLE.replace_all(html, |found: &Captures<'_>| {
        format!("{}{}{}", &found[1], keep_unknown(&found[2]), &found[3])
    })
}

fn attribute(name: &str) -> QualName {
    QualName::new(None, ns!(), LocalName::from(name))
}

fn svg_elements(document: &BaseDocument) -> Vec<NodeId> {
    let found = document.query_selector_all("svg, svg *");
    // Fails only if the selector is wrong.
    found.map(|found| found.to_vec()).unwrap_or_default()
}

/// Has to be called before styles are computed for the first time.
pub(crate) fn prepare(document: &mut BaseDocument) {
    for (name, inherited) in UNKNOWN {
        document.register_custom_property(&double(name), "*", *inherited, None);
    }
    // An attribute like `fill` counts less than any style in the page.
    let mut rules = BTreeSet::new();
    let mut styles = Vec::new();
    for id in svg_elements(document) {
        let Some(attributes) = document.get_node(id).and_then(|node| node.attrs()) else {
            continue;
        };
        for found in attributes {
            let (name, value) = (&*found.name.local, &*found.value);
            if name == "style" {
                if let Cow::Owned(style) = keep_unknown(value) {
                    styles.push((id, style));
                }
                continue;
            }
            let known = INHERITED.contains(&name) || name == "opacity";
            let property = if known {
                name.to_owned()
            } else if UNKNOWN.iter().any(|(unknown, _)| *unknown == name) {
                double(name)
            } else {
                continue;
            };
            // Such a value could end the rule.
            if value.contains(['"', '\\', '{', '}', ';', '\n', '<']) {
                continue;
            }
            // Lengths without a unit are pixels, which CSS wants to be told.
            let is_length = ["font-size", "letter-spacing"].contains(&name);
            let unit = if is_length && value.trim().parse::<f32>().is_ok() {
                "px"
            } else {
                ""
            };
            rules.insert(format!("[{name}=\"{value}\"]{{{property}:{value}{unit}}}"));
        }
    }
    let mut css = BASE.to_owned();
    css.extend(rules);
    document.add_user_agent_stylesheet(UserAgentStylesheet::parse(&css));
    let mut change = document.mutate();
    for (id, style) in styles {
        change.set_attribute(id, attribute("style"), &style);
    }
}

/// A reference to an element of the page is made absolute, but has to be
/// relative for the SVG.
fn local(value: &str) -> Cow<'_, str> {
    static URL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r##"url\(["']?[^)"'#]*(#[^)"']*)["']?\)"##).expect("the pattern is fixed")
    });
    URL.replace_all(value, "url($1)")
}

/// Writes the styles that were computed for SVG into the elements.
pub(crate) fn style_svg(document: &mut BaseDocument) {
    let mut styles = Vec::new();
    for id in svg_elements(document) {
        let Some(node) = document.get_node(id) else {
            continue;
        };
        let Some(element) = node.element_data() else {
            continue;
        };
        let is_root = &*element.name.local == "svg";
        let parent = node.parent.filter(|_| !is_root);
        let mut style = String::new();
        let mut add = |name: &str, value: &str| {
            // Writing to a string cannot fail.
            let _ = write!(style, "{name}:{};", local(value));
        };
        for name in INHERITED {
            let value = document.resolved_style_value(id, name);
            let is_new = || {
                node.attr(LocalName::from(*name)).is_some()
                    || parent.is_none_or(|p| document.resolved_style_value(p, name) != value)
            };
            if !value.is_empty() && is_new() {
                add(name, &value);
            }
        }
        for (name, _) in UNKNOWN {
            let value = document.resolved_style_value(id, &double(name));
            if !value.is_empty() {
                add(name, &value);
            }
        }
        // The page applies these to the outermost element itself.
        if !is_root {
            let opacity = document.resolved_style_value(id, "opacity");
            if opacity != "1" && !opacity.is_empty() {
                add("opacity", &opacity);
            }
            let is_shape = !matches!(
                &*element.name.local,
                "defs"
                    | "symbol"
                    | "clipPath"
                    | "mask"
                    | "marker"
                    | "pattern"
                    | "style"
                    | "title"
                    | "desc"
                    | "linearGradient"
                    | "radialGradient"
                    | "stop"
                    | "filter"
            );
            if is_shape && document.resolved_style_value(id, "display") == "none" {
                add("display", "none");
            }
        }
        if !style.is_empty() {
            let own = node.attr(LocalName::from("style")).unwrap_or_default();
            let style = match own.trim().trim_end_matches(';') {
                "" => style,
                own => format!("{own};{style}"),
            };
            styles.push((id, style));
        }
    }
    let mut change = document.mutate();
    for (id, style) in styles {
        change.set_attribute(id, attribute("style"), &style);
    }
}

/// Turns short elements in a line that need room around them into blocks.
pub(crate) fn make_room(document: &mut BaseDocument) {
    let mut found = Vec::new();
    let elements = document.query_selector_all("body *:not(svg, svg *, img, br, button, input)");
    for id in elements.into_iter().flatten() {
        let value = |name: &str| document.resolved_style_value(id, name);
        if value("display") != "inline" {
            continue;
        }
        let pixels = |name: &str| -> f32 {
            let value = value(name);
            value.trim_end_matches("px").parse().unwrap_or(0.)
        };
        let sides = |names: [&str; 6]| names.iter().any(|name| pixels(name) != 0.);
        if !sides([
            "margin-left",
            "margin-right",
            "padding-left",
            "padding-right",
            "border-left-width",
            "border-right-width",
        ]) {
            continue;
        }
        let text = document.get_node(id).map(|node| node.text_content());
        if text.is_none_or(|text| text.len() > MAX_IN_LINE || text.trim().contains('\n')) {
            continue;
        }
        // Above and below it takes up no room, unlike a block.
        let above = pixels("padding-top") + pixels("border-top-width");
        let below = pixels("padding-bottom") + pixels("border-bottom-width");
        found.push((id, above, below));
    }
    let mut change = document.mutate();
    for (id, above, below) in found {
        change.set_style_property(id, "display", "inline-block");
        change.set_style_property(id, "margin-top", &format!("{}px", -above));
        change.set_style_property(id, "margin-bottom", &format!("{}px", -below));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_declarations_get_a_double() {
        let css = "a{text-anchor:middle;/* x */ stop-color: var(--c) !important}";
        let kept = "a{text-anchor:middle;--verso-text-anchor:middle;/* x */ \
                    stop-color: var(--c) !important;--verso-stop-color: var(--c) !important}";
        assert_eq!(keep_unknown(css), kept);
        for css in [
            "a{fill:red}",
            "a{content:\"{stop-color:red\"}",
            "a{b:url(data:x;stop-color:red)}",
            "/*;stop-color:red*/",
            "a{--stop-color:red}",
        ] {
            assert_eq!(keep_unknown(css), css);
        }
        assert_eq!(
            keep_unknown("stop-color:red"),
            "stop-color:red;--verso-stop-color:red"
        );
    }

    #[test]
    fn references_become_relative() {
        assert_eq!(local("url(\"file:///a/b.html#q\")"), "url(#q)");
        assert_eq!(local("rgb(1, 2, 3)"), "rgb(1, 2, 3)");
    }
}
