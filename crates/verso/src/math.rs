//! Draws LaTeX formulas. Nothing else knows which library does it.

use ratex_layout::{LayoutOptions, layout, to_display_list, validate_layout};
use ratex_svg::{SvgOptions, render_to_svg};
use ratex_types::MathStyle;
use std::panic::catch_unwind;
use std::sync::Arc;

/// Units of the drawing in one em.
const UNITS: f64 = 100.;
/// Room around the formula for strokes that stick out, in ems.
const MARGIN: f64 = 0.04;
/// Longer ones are not worth the wait.
const MAX_SOURCE: usize = 20_000;

/// A formula as a picture. Lengths are in ems.
#[derive(Clone, Debug)]
pub(crate) struct Formula {
    pub svg: Arc<[u8]>,
    pub width: f32,
    pub height: f32,
    /// From the top to the line that the text stands on.
    pub baseline: f32,
}

/// Draws a formula, large if it has lines of its own (`display`). `None` if it
/// is unfinished or uses something unknown.
pub(crate) fn typeset(source: &str, display: bool) -> Option<Formula> {
    if source.trim().is_empty() || source.len() > MAX_SOURCE {
        return None;
    }
    // One odd formula must not take the whole answer with it.
    catch_unwind(|| draw(source, display)).ok().flatten()
}

fn draw(source: &str, display: bool) -> Option<Formula> {
    let nodes = ratex_parser::parser::parse(source).ok()?;
    let style = if display {
        MathStyle::Display
    } else {
        MathStyle::Text
    };
    let boxes = layout(&nodes, &LayoutOptions::default().with_style(style));
    validate_layout(&boxes).ok()?;
    let list = to_display_list(&boxes);
    let options = SvgOptions {
        font_size: UNITS,
        padding: MARGIN * UNITS,
        embed_glyphs: true,
        ..SvgOptions::default()
    };
    let lengths = [
        list.width + 2. * MARGIN,
        list.height + list.depth + 2. * MARGIN,
        list.height + MARGIN,
    ];
    if !lengths.iter().all(|length| length.is_finite()) || list.width <= 0. {
        return None;
    }
    let [width, height, baseline] = lengths.map(|length| length as f32);
    Some(Formula {
        svg: render_to_svg(&list, &options).into_bytes().into(),
        width,
        height,
        baseline,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formulas_are_measured_and_drawn_without_font_files() {
        let inline = typeset(r"\sum_{i=1}^n x_i", false).unwrap();
        let display = typeset(r"\sum_{i=1}^n x_i", true).unwrap();
        assert!(display.height > inline.height);
        assert!(inline.baseline > 0. && inline.baseline < inline.height);
        let svg = std::str::from_utf8(&inline.svg).unwrap();
        assert!(svg.contains("<path") && !svg.contains("<text"), "{svg}");
    }

    #[test]
    fn what_cannot_be_drawn_is_refused() {
        for source in [
            "",
            "  ",
            r"\frac{a}{",
            r"\notacommand{x}",
            r"\begin{cases} a",
        ] {
            assert!(typeset(source, true).is_none(), "{source}");
        }
    }
}
