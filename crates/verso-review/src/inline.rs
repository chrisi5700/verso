use similar::{Algorithm, DiffOp, DiffTag, capture_diff_slices};
use std::ops::Range;

/// Beyond this size a change is a rewrite, and marking tokens is only noise.
const MAX_TOKENS: usize = 2_000;

/// The parts that differ within two similar pieces of text, as byte ranges.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InlineChanges {
    pub before: Vec<Range<usize>>,
    pub after: Vec<Range<usize>>,
}

/// Finds the tokens that changed, or `None` if the texts have too little in
/// common for that to help a reader.
pub fn inline_changes(before: &str, after: &str) -> Option<InlineChanges> {
    let old = tokens(before, MAX_TOKENS)?;
    let new = tokens(after, MAX_TOKENS - old.len())?;
    if old.is_empty() || new.is_empty() {
        return None;
    }
    let old_text: Vec<&str> = old.iter().map(|range| &before[range.clone()]).collect();
    let new_text: Vec<&str> = new.iter().map(|range| &after[range.clone()]).collect();
    let operations = capture_diff_slices(Algorithm::Myers, &old_text, &new_text);

    let same: usize = operations
        .iter()
        .filter(|operation| operation.tag() == DiffTag::Equal)
        .map(|operation| operation.old_range().len())
        .sum();
    if same * 2 < old.len().min(new.len()) {
        return None;
    }
    let changed = |tokens: &[Range<usize>], text, side: fn(&DiffOp) -> Range<usize>| {
        let changes = operations.iter().filter(|op| op.tag() != DiffTag::Equal);
        let mut ranges: Vec<Range<usize>> = Vec::new();
        for token in changes.flat_map(|op| &tokens[side(op)]) {
            match ranges.last_mut() {
                Some(last) if is_blank(text, last.end..token.start) => last.end = token.end,
                _ => ranges.push(token.clone()),
            }
        }
        ranges
    };
    Some(InlineChanges {
        before: changed(&old, before, DiffOp::old_range),
        after: changed(&new, after, DiffOp::new_range),
    })
}

/// Whether only spaces on one line separate two tokens.
fn is_blank(text: &str, range: Range<usize>) -> bool {
    text[range].bytes().all(|b| matches!(b, b' ' | b'\t'))
}

/// Splits text into words and single symbols, leaving out white space. Gives
/// up as soon as there are more than `limit`, as the text may be huge.
fn tokens(text: &str, limit: usize) -> Option<Vec<Range<usize>>> {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut tokens: Vec<Range<usize>> = Vec::new();
    let mut in_word = false;
    for (at, c) in text.char_indices() {
        let end = at + c.len_utf8();
        let full = tokens.len() == limit;
        match tokens.last_mut() {
            Some(last) if in_word && is_word(c) => last.end = end,
            _ if c.is_whitespace() => {}
            _ if full => return None,
            _ => tokens.push(at..end),
        }
        in_word = is_word(c);
    }
    Some(tokens)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changed(before: &str, after: &str) -> Option<(Vec<String>, Vec<String>)> {
        let changes = inline_changes(before, after)?;
        let text = |text: &str, ranges: Vec<Range<usize>>| {
            ranges.into_iter().map(|r| text[r].to_owned()).collect()
        };
        Some((text(before, changes.before), text(after, changes.after)))
    }

    #[test]
    fn marks_only_the_tokens_that_differ() {
        let strings = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            changed("if (!m_body)", "if (!m_equipment)"),
            Some((strings(&["m_body"]), strings(&["m_equipment"])))
        );
        assert_eq!(
            changed("f(a, ñ);", "f(a, b c, ñ);"),
            Some((vec![], strings(&["b c,"])))
        );
    }

    #[test]
    fn reindenting_changes_no_tokens() {
        let changes = inline_changes("a();\nb();", "  a();\n  b();");
        assert_eq!(changes, Some(InlineChanges::default()));
    }

    #[test]
    fn huge_changes_are_left_unmarked() {
        let text = |count| "a ".repeat(count);
        assert!(inline_changes(&text(MAX_TOKENS / 2), &text(MAX_TOKENS / 2)).is_some());
        assert_eq!(
            inline_changes(&text(MAX_TOKENS / 2), &text(MAX_TOKENS / 2 + 1)),
            None
        );
    }

    #[test]
    fn rewrites_are_left_unmarked() {
        assert_eq!(changed("let total = 0;", "return self.items.len()"), None);
        assert_eq!(changed("", "x"), None);
    }
}
