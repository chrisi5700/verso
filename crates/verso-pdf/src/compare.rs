use crate::{Area, Pdf};
use rayon::prelude::*;
use similar::{Algorithm, capture_diff_slices_deadline};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::{Duration, Instant};

/// How long may be searched for the pages that are the same.
const PATIENCE: Duration = Duration::from_secs(1);
/// Changes with less than this between them are one, in points.
const GAP: usize = 8;
/// The longest side that is compared, in points.
const MOST: f32 = 4000.;
/// Of more changed pages than this, it is not looked for those that are alike.
const MOST_PAIRS: usize = 4_000_000;

/// Pages that belong beside each other.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub before: Option<usize>,
    pub after: Option<usize>,
    /// Where the two differ, as distances from the upper edge in points. Of a
    /// page that is only in one version, this is all of it.
    pub changed: Vec<[f32; 2]>,
}

/// What each line of pixels looks like. Those without anything on them are 0.
type Lines = Vec<u64>;

/// Draws one pixel for each point. That shows if a comma is another one.
fn lines(pdf: &Pdf, page: usize) -> Lines {
    let [width, height] = pdf.pages()[page].map(|length| length.min(MOST).ceil() as u16);
    let area = Area {
        left: 0,
        top: 0,
        width,
        height,
    };
    let Some(pixels) = pdf.draw(page, 1., area) else {
        // All pages that cannot be drawn look the same.
        return vec![1];
    };
    let lines = pixels.chunks(usize::from(width)).map(|line| {
        if line.iter().all(|pixel| *pixel == [255; 4]) {
            return 0;
        }
        let mut hasher = DefaultHasher::new();
        line.hash(&mut hasher);
        hasher.finish().max(1)
    });
    lines.collect()
}

fn all_lines(pdf: &Pdf) -> Vec<Lines> {
    let pages = 0..pdf.pages().len();
    pages.into_par_iter().map(|page| lines(pdf, page)).collect()
}

/// How much of two pages is the same: 1 if it is all.
fn likeness(before: &Lines, after: &Lines) -> f32 {
    let pairs = before.iter().zip(after);
    let (mut same, mut all) = (0, before.len().abs_diff(after.len()));
    for (before, after) in pairs.filter(|(before, after)| **before != 0 || **after != 0) {
        all += 1;
        same += usize::from(before == after);
    }
    same as f32 / all.max(1) as f32
}

/// Finds which of some changed pages belong together: as many as possible, and
/// those that are most alike.
fn pair(before: &[Lines], after: &[Lines]) -> Vec<(Option<usize>, Option<usize>)> {
    let (old, new) = (before.len(), after.len());
    if old * new > MOST_PAIRS {
        let pages = 0..old.max(new);
        let pair = |page| ((page < old).then_some(page), (page < new).then_some(page));
        return pages.map(pair).collect();
    }
    let alike: Vec<f32> = (0..old * new)
        .into_par_iter()
        .map(|at| likeness(&before[at / new], &after[at % new]))
        .collect();
    // The best that can be done with what is left of both, from the end.
    let mut best = vec![vec![0_f32; new + 1]; old + 1];
    let with = |best: &[Vec<f32>], a: usize, b: usize| {
        // A little for each pair, even if nothing is alike.
        best[a + 1][b + 1] + alike[a * new + b] + 0.01
    };
    for a in (0..old).rev() {
        for b in (0..new).rev() {
            let without = best[a + 1][b].max(best[a][b + 1]);
            best[a][b] = with(&best, a, b).max(without);
        }
    }
    let (mut a, mut b) = (0, 0);
    let mut pairs = Vec::new();
    while a < old || b < new {
        if a < old && b < new && best[a][b] == with(&best, a, b) {
            pairs.push((Some(a), Some(b)));
            (a, b) = (a + 1, b + 1);
        } else if b == new || (a < old && best[a][b] == best[a + 1][b]) {
            pairs.push((Some(a), None));
            a += 1;
        } else {
            pairs.push((None, Some(b)));
            b += 1;
        }
    }
    pairs
}

/// Where two pages differ.
fn changes(before: &Lines, after: &Lines) -> Vec<[f32; 2]> {
    let mut changes: Vec<[usize; 2]> = Vec::new();
    for line in 0..before.len().max(after.len()) {
        if before.get(line) == after.get(line) {
            continue;
        }
        match changes.last_mut() {
            Some(last) if line <= last[1] + GAP => last[1] = line + 1,
            _ => changes.push([line, line + 1]),
        }
    }
    let changes = changes.into_iter();
    changes.map(|lines| lines.map(|l| l as f32)).collect()
}

/// Finds which pages of two versions belong together, and where they differ. It
/// draws all of them, so this may take seconds.
pub fn compare(before: &Pdf, after: &Pdf) -> Vec<Row> {
    let (old, new) = rayon::join(|| all_lines(before), || all_lines(after));
    let until = Instant::now() + PATIENCE;
    let mut rows = Vec::new();
    for part in capture_diff_slices_deadline(Algorithm::Myers, &old, &new, Some(until)) {
        let (_, olds, news) = part.as_tag_tuple();
        for (a, b) in pair(&old[olds.clone()], &new[news.clone()]) {
            let (a, b) = (a.map(|a| a + olds.start), b.map(|b| b + news.start));
            rows.push(Row {
                before: a,
                after: b,
                changed: match (a, b) {
                    (Some(a), Some(b)) => changes(&old[a], &new[b]),
                    _ => vec![[0., f32::INFINITY]],
                },
            });
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{pdf, sample};

    #[test]
    fn a_new_page_does_not_change_those_after_it() {
        let square = |top: u32| format!("10 {} 20 20 re f", 80 - top);
        let pages = [square(0), square(10), square(20), square(30)];
        let [a, b, c, d] = pages.each_ref().map(String::as_str);
        let both = format!("{c} 60 0 9 9 re f");
        let rows = compare(&pdf(&[a, b, c]), &pdf(&[a, d, b, &both]));
        let row = |before, after, changed: &[[f32; 2]]| Row {
            before,
            after,
            changed: changed.to_vec(),
        };
        let all = [[0., f32::INFINITY]];
        assert_eq!(
            rows,
            [
                row(Some(0), Some(0), &[]),
                row(None, Some(1), &all),
                row(Some(1), Some(2), &[]),
                row(Some(2), Some(3), &[[91., 100.]]),
            ]
        );
    }

    #[test]
    fn page_numbers_do_not_matter_much() {
        let page = |top: u32, number: u32| {
            let foot = 10 + 9 * number;
            format!("10 {} 20 30 re f {foot} 0 5 5 re f", 60 - top)
        };
        let old = [page(0, 1), page(20, 2), page(40, 3)];
        // One is added after the first, and one after the second.
        let new = [
            page(0, 1),
            page(50, 2),
            page(20, 3),
            page(10, 4),
            page(40, 5),
        ];
        let [old, new] = [&old[..], &new[..]].map(|pages| {
            let pages: Vec<_> = pages.iter().map(String::as_str).collect();
            pdf(&pages)
        });
        let pairs = |before: &Pdf, after: &Pdf| {
            let rows = compare(before, after).into_iter();
            rows.map(|row| (row.before, row.after)).collect::<Vec<_>>()
        };
        let there = pairs(&old, &new);
        let expected = [
            (Some(0), Some(0)),
            (None, Some(1)),
            (Some(1), Some(2)),
            (None, Some(3)),
            (Some(2), Some(4)),
        ];
        assert_eq!(there, expected);
        assert_eq!(pairs(&new, &old), expected.map(|(old, new)| (new, old)));
    }

    #[test]
    fn the_same_file_has_no_changes() {
        let paper = crate::Pdf::read(sample("paper.pdf")).unwrap();
        let rows = compare(&paper, &paper);
        assert_eq!(rows.len(), paper.pages().len());
        assert!(rows.iter().all(|row| row.changed.is_empty()));
    }
}
