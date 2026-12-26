//! Markdown with formulas, as the agent writes it and as files contain it.
//!
//! The Markdown library knows `$…$` and `$$` on lines of their own. [`prepare`]
//! turns the other ways to write formulas into these.

use crate::math::{Formula, typeset};
use crate::theme::{self, rgb};
use gpui::{
    AnyElement, App, ElementId, IntoElement, Pixels, SharedString, StyleRefinement, Window, div,
    prelude::*, px, svg,
};
use gpui_component::text::markdown_ast::Node;
use gpui_component::text::{
    InlineElement, InlineRenderContext, MarkdownNode, MarkdownParseContext, MarkdownPlugin,
    TextView,
};
use std::borrow::Cow;

/// How much larger formulas are than the text, because their letters are
/// smaller.
const SCALE: f32 = 1.15;

/// Shows Markdown that went through [`prepare`].
pub(crate) fn view(id: impl Into<ElementId>, text: impl Into<SharedString>) -> TextView {
    styled(TextView::markdown(id, text))
}

pub(crate) fn styled(view: TextView) -> TextView {
    view.plugin(InlineMath)
        .plugin(BlockMath)
        .selectable(true)
        .inline_code_style(StyleRefinement::default().bg(rgb(theme::CHROME)))
}

struct InlineMath;
struct BlockMath;

fn picture(formula: &Formula, size: Pixels, color: gpui::Hsla) -> impl IntoElement + use<> {
    svg()
        .data(&formula.svg)
        .flex_none()
        .w(size * formula.width)
        .h(size * formula.height)
        .text_color(color)
}

fn node(
    name: &'static str,
    formula: Formula,
    source: &str,
    markdown: Option<&str>,
) -> MarkdownNode {
    MarkdownNode::new(name, formula)
        .text(source.to_owned())
        .markdown(markdown.unwrap_or(source).to_owned())
}

impl MarkdownPlugin for InlineMath {
    fn name(&self) -> &str {
        "inline-math"
    }

    fn parse(&self, found: &Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let Node::InlineMath(math) = found else {
            return None;
        };
        let markdown = cx.node_source(found);
        let display = markdown.is_some_and(|text| text.starts_with("$$"));
        let formula = typeset(&math.value, display)?;
        Some(node("inline-math", formula, &math.value, markdown))
    }

    fn render_inline(
        &self,
        node: &MarkdownNode,
        context: &InlineRenderContext,
        _: &mut Window,
        _: &mut App,
    ) -> Option<InlineElement> {
        let formula = node.data::<Formula>()?;
        let size = context.font_size() * SCALE;
        // Tall ones must not touch the lines around them.
        let is_tall = size * formula.height > context.line_height();
        let gap = if is_tall { size * 0.15 } else { px(0.) };
        let picture = picture(formula, size, context.text_style().color);
        let element = InlineElement::new(div().flex_none().py(gap).child(picture));
        Some(element.with_baseline(gap + size * formula.baseline))
    }
}

impl MarkdownPlugin for BlockMath {
    fn is_block(&self) -> bool {
        true
    }

    fn name(&self) -> &str {
        "block-math"
    }

    fn parse(&self, found: &Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let Node::Math(math) = found else {
            return None;
        };
        let formula = typeset(&math.value, true)?;
        Some(node(
            "block-math",
            formula,
            &math.value,
            cx.node_source(found),
        ))
    }

    fn render(&self, node: &MarkdownNode, window: &mut Window, _: &mut App) -> impl IntoElement {
        let Some(formula) = node.data::<Formula>() else {
            return div().into_any_element();
        };
        let style = window.text_style();
        let size = style.font_size.to_pixels(window.rem_size()) * SCALE;
        let start = node.source_range().map_or(0, |range| range.start);
        // Centred, unless it is too wide: then it scrolls.
        let frame: AnyElement = div()
            .id(("formula", start))
            .w_full()
            .py(size * 0.2)
            .overflow_x_scroll()
            .flex()
            .child(
                div()
                    .flex_none()
                    .mx_auto()
                    .child(picture(formula, size, style.color)),
            )
            .into_any_element();
        frame
    }
}

/// Rewrites formulas so that the Markdown library finds them, and dollar signs
/// that are none so that it doesn't.
pub(crate) fn prepare(text: &str) -> Cow<'_, str> {
    if !text.contains('$') && !text.contains(r"\(") && !text.contains(r"\[") {
        return Cow::Borrowed(text);
    }
    let mut scan = Scan {
        text,
        out: String::with_capacity(text.len() + 64),
        copied: 0,
    };
    scan.run();
    if scan.out.is_empty() {
        return Cow::Borrowed(text);
    }
    scan.out.push_str(&text[scan.copied..]);
    Cow::Owned(scan.out)
}

struct Scan<'a> {
    text: &'a str,
    out: String,
    /// How much of `text` is in `out`.
    copied: usize,
}

impl<'a> Scan<'a> {
    fn run(&mut self) {
        let text = self.text;
        let mut at = 0;
        let mut after_blank = true;
        let mut in_list = false;
        while at < text.len() {
            let end = line_end(text, at);
            let line = &text[at..end];
            let body = body(line);
            if body.trim().is_empty() {
                after_blank = true;
                at = end;
                continue;
            }
            let indented = line.starts_with("    ") || line.starts_with('\t');
            if indented && after_blank && !in_list {
                // Code. Another such line may follow.
                at = end;
                continue;
            }
            after_blank = false;
            if !line.starts_with([' ', '\t']) {
                in_list = false;
            }
            in_list |= prefix(line).trim_end().ends_with(is_marker_end);
            if let Some(fence) = fence(body) {
                at = after_fence(text, end, fence);
                continue;
            }
            at = self.line(at, end);
        }
    }

    /// Handles a line of text. Returns where to go on, which is further down
    /// if something spans several lines.
    fn line(&mut self, start: usize, end: usize) -> usize {
        let text = self.text;
        let bytes = text.as_bytes();
        let mut at = start + prefix(&text[start..end]).len();
        let first = at;
        let mut end = end;
        while at < end {
            let rest = &text[at..];
            match bytes[at] {
                b'`' => {
                    let ticks = run(rest, b'`');
                    let limit = paragraph_end(text, at);
                    at += ticks;
                    if let Some(close) = closing_ticks(&text[at..limit], ticks) {
                        at += close;
                    }
                }
                b'\\' if rest.starts_with(r"\(") || rest.starts_with(r"\[") => {
                    let block = rest.starts_with(r"\[");
                    let close = if block { r"\]" } else { r"\)" };
                    let limit = paragraph_end(text, at);
                    let inside = at + 2;
                    let length = text[inside..limit].find(close);
                    let content = length.map(|length| &text[inside..inside + length]);
                    let after = inside + length.unwrap_or(0) + 2;
                    let literal = |content: &str| {
                        is_prose(content)
                            || block && (!has_symbols(content) || text[after..].starts_with('('))
                    };
                    match content.filter(|content| !literal(content)) {
                        Some(content) => {
                            at = self.formula(start, first, at, content, after, block);
                        }
                        None => at = inside,
                    }
                }
                b'\\' => at += 1 + text[at + 1..].chars().next().map_or(0, char::len_utf8),
                b'$' if rest.starts_with("$$") => {
                    let inside = at + 2;
                    let alone = at == first && text[inside..end].trim().is_empty();
                    let limit = if alone {
                        text.len()
                    } else {
                        paragraph_end(text, at)
                    };
                    match closing_dollars(&text[inside..limit]) {
                        Some(length) => {
                            let content = &text[inside..inside + length];
                            at = self.formula(start, first, at, content, inside + length + 2, true);
                        }
                        // The library takes the rest for a formula too.
                        None if alone => return text.len(),
                        None => at = inside,
                    }
                }
                b'$' => {
                    let limit = text_end(text, at);
                    match dollar_formula(&text[at + 1..limit]) {
                        Some(length) => {
                            let content = &text[at + 1..at + 1 + length];
                            let after = at + length + 2;
                            at = if is_table_row(&text[start..end]) {
                                self.formula(start, first, at, content, after, false)
                            } else {
                                after
                            };
                        }
                        None => {
                            // Only a pair could be mistaken for a formula.
                            let limit = paragraph_end(text, at);
                            if text[at + 1..limit].contains('$') {
                                self.replace(at, at, r"\");
                            }
                            at += 1;
                        }
                    }
                }
                _ => at += rest.chars().next().map_or(1, char::len_utf8),
            }
            if at > end {
                end = line_end(text, at - 1);
            }
        }
        at
    }

    /// Writes a formula that takes up `at..after` in a line from `start`, whose
    /// text begins at `first`. Returns where to go on.
    fn formula(
        &mut self,
        start: usize,
        first: usize,
        at: usize,
        content: &str,
        after: usize,
        display: bool,
    ) -> usize {
        let text = self.text;
        let end = line_end(text, after);
        let rest = text[after..end].trim();
        let quoted = text[start..first].contains('>');
        let lines = content.trim().lines().map(|line| {
            let line = if quoted { body(line) } else { line };
            line.trim()
        });
        let lines = lines.filter(|line| !line.is_empty());
        if display && at == first && matches!(rest, "" | "." | "," | ";" | ":") {
            // Every line has to stay in its quotation or list item.
            let indent: String = text[start..first]
                .chars()
                .map(|c| if matches!(c, '>' | '\t') { c } else { ' ' })
                .collect();
            let mut block = String::from("$$\n");
            for line in lines {
                block.extend([&indent, line, "\n"]);
            }
            if !rest.is_empty() {
                block.truncate(block.trim_end().len());
                block.extend([rest, "\n"]);
            }
            block.extend([&indent, "$$"]);
            let after = after + text[after..end].trim_end_matches(['\r', '\n']).len();
            self.replace(at, after, &block);
            return after;
        }
        let mut formula = lines.collect::<Vec<_>>().join(" ");
        if is_table_row(&text[start..line_end(text, at)]) {
            // A bar would end the cell.
            formula = formula.replace(r"\|", r"\Vert ").replace('|', r"\vert ");
        }
        if formula.contains('$') {
            return after;
        }
        let dollars = if display { "$$" } else { "$" };
        self.replace(at, after, &format!("{dollars}{formula}{dollars}"));
        after
    }

    fn replace(&mut self, start: usize, end: usize, with: &str) {
        self.out.push_str(&self.text[self.copied..start]);
        self.out.push_str(with);
        self.copied = end;
    }
}

/// The text of the headings and where each starts.
pub(crate) fn headings(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut at = 0;
    std::iter::from_fn(move || {
        while at < text.len() {
            let start = at;
            at = line_end(text, at);
            let line = text[start..at].trim_end();
            if let Some(fence) = fence(body(line)) {
                at = after_fence(text, at, fence);
                continue;
            }
            let level = run(line, b'#');
            if (1..=6).contains(&level) && line[level..].starts_with(' ') {
                let title = line[level..].trim_start();
                return Some((start + line.len() - title.len(), title));
            }
        }
        None
    })
}

/// Where the line at `at` ends, after its line break.
fn line_end(text: &str, at: usize) -> usize {
    text[at..].find('\n').map_or(text.len(), |i| at + i + 1)
}

/// Where the paragraph at `at` ends.
fn paragraph_end(text: &str, at: usize) -> usize {
    let mut end = line_end(text, at);
    while end < text.len() {
        let next = line_end(text, end);
        if body(&text[end..next]).trim().is_empty() {
            break;
        }
        end = next;
    }
    end
}

/// Like [`paragraph_end`], but stops at list items, table rows and headings.
fn text_end(text: &str, at: usize) -> usize {
    let mut end = line_end(text, at);
    let limit = paragraph_end(text, at);
    while end < limit {
        let next = line_end(text, end);
        let line = &text[end..next];
        let starts = prefix(line).trim_end().ends_with(is_marker_end);
        if starts || line.trim_start().starts_with(['#', '|']) {
            break;
        }
        end = next;
    }
    end
}

/// What comes before the text of a line: indentation, marks of quotations and
/// of list items.
fn prefix(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut at = 0;
    loop {
        while matches!(bytes.get(at), Some(b' ' | b'\t' | b'>')) {
            at += 1;
        }
        let digits = bytes[at..].iter().take_while(|b| b.is_ascii_digit());
        let digits = digits.count();
        let marker = match bytes.get(at + digits) {
            Some(b'-' | b'*' | b'+') if digits == 0 => 1,
            Some(b'.' | b')') if (1..10).contains(&digits) => digits + 1,
            _ => return &line[..at],
        };
        if !matches!(bytes.get(at + marker), Some(b' ' | b'\t')) {
            return &line[..at];
        }
        at += marker;
    }
}

fn is_marker_end(c: char) -> bool {
    matches!(c, '-' | '*' | '+' | '.' | ')')
}

fn body(line: &str) -> &str {
    &line[prefix(line).len()..]
}

/// How often a character is repeated at the start.
fn run(text: &str, byte: u8) -> usize {
    text.bytes().take_while(|b| *b == byte).count()
}

/// The start of a code block: its character and how many there are.
fn fence(body: &str) -> Option<(u8, usize)> {
    (*b"`~").into_iter().find_map(|byte| {
        let length = run(body, byte);
        // `` ```x``` `` is code within a line.
        let opens = length >= 3 && !(byte == b'`' && body[length..].contains('`'));
        opens.then_some((byte, length))
    })
}

/// Where the text goes on after a code block whose lines start at `at`.
fn after_fence(text: &str, mut at: usize, (byte, length): (u8, usize)) -> usize {
    while at < text.len() {
        let end = line_end(text, at);
        let line = text[at..end].trim_start_matches([' ', '\t', '>']);
        let found = run(line, byte);
        at = end;
        if found >= length && line[found..].trim().is_empty() {
            break;
        }
    }
    at
}

/// The end of inline code that was opened by so many backticks.
fn closing_ticks(text: &str, ticks: usize) -> Option<usize> {
    let mut at = 0;
    while let Some(found) = text[at..].find('`') {
        at += found;
        let length = run(&text[at..], b'`');
        at += length;
        if length == ticks {
            return Some(at);
        }
    }
    None
}

fn closing_dollars(text: &str) -> Option<usize> {
    let mut escaped = false;
    let bytes = text.as_bytes();
    (0..bytes.len()).find(|&i| {
        let found = !escaped && bytes[i..].starts_with(b"$$");
        escaped = !escaped && bytes[i] == b'\\';
        found
    })
}

/// The length of the formula after a single dollar sign, if it is one. The
/// rules are those of Pandoc, which keep "$5 and $10" text.
fn dollar_formula(text: &str) -> Option<usize> {
    let mut escaped = false;
    let end = text.bytes().position(|byte| {
        let found = !escaped && matches!(byte, b'$' | b'`');
        escaped = !escaped && byte == b'\\';
        found
    })?;
    let content = &text[..end];
    let after = text[end + 1..].chars().next();
    let is_formula = text[end..].starts_with('$')
        && !content.is_empty()
        && !content.starts_with(char::is_whitespace)
        && !content.ends_with(char::is_whitespace)
        && !after.is_some_and(|c| c.is_ascii_digit() || c == '$')
        && !is_prose(content);
    is_formula.then_some(end)
}

fn has_symbols(content: &str) -> bool {
    content.contains(['\\', '^', '_', '=', '<', '>', '+', '*', '/', '{', '|', '('])
}

/// Whether this is a piece of a sentence and not a formula.
fn is_prose(content: &str) -> bool {
    let is_word = |word: &str| {
        let word = word.trim_matches(|c: char| c.is_ascii_punctuation());
        word.chars().count() > 1 && word.chars().all(char::is_alphabetic)
    };
    content.trim().contains(char::is_whitespace)
        && !content.contains(['\\', '^', '_', '=', '<', '>', '+', '{'])
        && content.split_whitespace().any(is_word)
}

fn is_table_row(line: &str) -> bool {
    body(line).starts_with('|')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(cases: &[(&str, &str)]) {
        for (text, expected) in cases {
            assert_eq!(prepare(text), *expected, "{text}");
        }
    }

    #[test]
    fn every_way_to_write_a_formula_is_understood() {
        check(&[
            (r"Let \(x_i\) be", "Let $x_i$ be"),
            (r"\( a + b \)", "$a + b$"),
            ("so\n\\[\na = b\n\\]\nand", "so\n$$\na = b\n$$\nand"),
            (r"\[a = b\].", "$$\na = b.\n$$"),
            ("$$a = b$$\n", "$$\na = b\n$$\n"),
            (r"thus \[a = b\] holds", "thus $$a = b$$ holds"),
            ("- \\[\n  a = b\n  \\]\n- c", "- $$\n  a = b\n  $$\n- c"),
            ("> \\[\n> a = b\n> \\]", "> $$\n> a = b\n> $$"),
            ("the $n$th of $2^n$", "the $n$th of $2^n$"),
            (
                r"| \(|x|\) | $\|y\|$ |",
                r"| $\vert x\vert $ | $\Vert y\Vert $ |",
            ),
        ]);
    }

    #[test]
    fn dollars_and_brackets_in_sentences_stay_text() {
        check(&[
            ("from $5 and $10", r"from \$5 and $10"),
            ("$5, or 10$ in all", r"\$5, or 10$ in all"),
            ("only $5", "only $5"),
            (r"\$5 and \$6", r"\$5 and \$6"),
            ("- costs $5\n- costs 10$", "- costs \\$5\n- costs 10$"),
            (r"\[optional\] and \[1\]", r"\[optional\] and \[1\]"),
            (
                r"\[a_b\](https://example.org)",
                r"\[a_b\](https://example.org)",
            ),
        ]);
    }

    #[test]
    fn code_is_left_alone() {
        for text in [
            "`$a` and `$b`, ``\\(x`y\\)``",
            "```sh\necho $a $b \\(x\\)\n```",
            "> ~~~\n> $a $b\n> ~~~",
            "Text\n\n    echo $a $b\n\n    echo $c $d",
            "$HOME",
        ] {
            assert_eq!(prepare(text), text);
        }
        check(&[("```\n$a\n```\n\\(x\\)", "```\n$a\n```\n$x$")]);
    }

    #[test]
    fn unfinished_text_is_never_a_problem() {
        let text = "é \\(a|b\\) $5 é$ \\[\nx=1\n\\]\n> $$\n> y\n> $$\n- `$é` $$z$$ \\";
        for (end, _) in text.char_indices() {
            for start in 0..end {
                if text.is_char_boundary(start) {
                    prepare(&text[start..end]);
                }
            }
        }
        check(&[(r"Let \(x_", r"Let \(x_"), ("a\n\\[\nx = ", "a\n\\[\nx = ")]);
    }
}
