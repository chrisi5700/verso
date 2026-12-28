//! Pages of PDF files drawn as pictures.
//!
//! [`Pdf::read`] opens a file, [`Pdf::draw`] draws any part of a page at any size,
//! and [`compare`] finds what differs between two versions of a file.

mod compare;

pub use compare::{Row, compare};

use hayro::hayro_interpret::{InterpreterSettings, util::TransformExt};
use hayro::hayro_syntax::{DecryptionError, LoadPdfError, Pdf as File};
use hayro::kurbo::Affine;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::vello_cpu::{Pixmap, RasterizerSettings, RenderContext, Resources, TargetInit};
use hayro::{RenderCache, RenderSettings};
use std::panic::{AssertUnwindSafe, catch_unwind};

/// The part of a page to draw, in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    pub left: u32,
    pub top: u32,
    pub width: u16,
    pub height: u16,
}

/// A file whose pages can be drawn, also by several threads at once.
pub struct Pdf {
    file: File,
    sizes: Vec<[f32; 2]>,
}

impl Pdf {
    /// Fails with a message for the reader.
    pub fn read(bytes: Vec<u8>) -> Result<Self, String> {
        // It may fail in its own way on a damaged file.
        let file = catch_unwind(|| {
            let file = File::new(bytes)?;
            let sizes = file.pages().iter().map(|page| page.render_dimensions());
            let sizes = sizes.map(|(width, height)| [width.max(1.), height.max(1.)]);
            let sizes = sizes.collect();
            Ok(Self { file, sizes })
        });
        let pdf = match file.unwrap_or(Err(LoadPdfError::Invalid)) {
            Ok(pdf) => pdf,
            Err(LoadPdfError::Decryption(DecryptionError::PasswordProtected)) => {
                return Err("This PDF needs a password.".into());
            }
            Err(LoadPdfError::Decryption(_)) => {
                return Err("This PDF is encrypted in a way that is not known.".into());
            }
            Err(LoadPdfError::Invalid) => {
                return Err("This PDF cannot be read. It may be damaged.".into());
            }
        };
        match pdf.sizes.is_empty() {
            true => Err("This PDF has no pages.".into()),
            false => Ok(pdf),
        }
    }

    /// The width and height of each page, in points, of which an inch has 72.
    pub fn pages(&self) -> &[[f32; 2]] {
        &self.sizes
    }

    /// Draws a part of a page with `scale` pixels for each point. The pixels are
    /// opaque, and red comes first.
    ///
    /// `None` if there is no such page or it is damaged.
    pub fn draw(&self, page: usize, scale: f32, area: Area) -> Option<Vec<[u8; 4]>> {
        let page = self.file.pages().get(page)?;
        let Area {
            left,
            top,
            width,
            height,
        } = area;
        if width == 0 || height == 0 {
            return None;
        }
        let drawn = catch_unwind(AssertUnwindSafe(|| {
            let mut context = RenderContext::new(width, height);
            let place = Affine::translate((-f64::from(left), -f64::from(top)))
                * Affine::scale(f64::from(scale))
                * page.initial_transform(true).to_kurbo();
            hayro::render_into(
                page,
                &RenderCache::new(),
                &InterpreterSettings::default(),
                &RenderSettings::default(),
                &mut context,
                place,
            );
            context.flush();
            let mut pixels = Pixmap::new(width, height);
            let settings = RasterizerSettings {
                target_init: TargetInit::Clear(WHITE),
                ..Default::default()
            };
            context.render_with(&mut pixels, &mut Resources::default(), settings);
            pixels.data_as_u8_slice().as_chunks::<4>().0.to_vec()
        }));
        drawn.ok()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn sample(name: &str) -> Vec<u8> {
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/media/pdf/");
        std::fs::read(format!("{folder}{name}")).unwrap()
    }

    /// A file with these pages, each of which is what is drawn on it.
    pub(crate) fn pdf(pages: &[&str]) -> Pdf {
        let kids: Vec<_> = (0..pages.len())
            .map(|n| format!("{} 0 R", 2 * n + 3))
            .collect();
        let mut text = format!(
            "%PDF-1.4\n1 0 obj <</Type/Catalog/Pages 2 0 R>> endobj\n\
             2 0 obj <</Type/Pages/MediaBox[0 0 200 100]/Count {}/Kids[{}]>> endobj\n",
            pages.len(),
            kids.join(" ")
        );
        for (n, page) in pages.iter().enumerate() {
            let (page_id, content) = (2 * n + 3, 2 * n + 4);
            text += &format!(
                "{page_id} 0 obj <</Type/Page/Parent 2 0 R/Contents {content} 0 R>> endobj\n\
                 {content} 0 obj <</Length {}>> stream\n{page}\nendstream endobj\n",
                page.len()
            );
        }
        Pdf::read((text + "trailer <</Root 1 0 R>>\n%%EOF\n").into_bytes()).unwrap()
    }

    #[test]
    fn the_samples_are_read() {
        let paper = Pdf::read(sample("paper.pdf")).unwrap();
        assert!(paper.pages().len() >= 3);
        let turned = Pdf::read(sample("turned-page.pdf")).unwrap();
        assert!(turned.pages().iter().any(|[width, height]| width > height));
        let [width, height] = paper.pages()[0].map(|length| length as u16);
        let all = Area {
            left: 0,
            top: 0,
            width,
            height,
        };
        let drawn = paper.draw(0, 1., all).unwrap();
        assert_eq!(drawn.len(), usize::from(width) * usize::from(height));
        assert!(drawn.iter().any(|pixel| pixel[0] < 90));
        assert!(drawn.iter().all(|pixel| pixel[3] == 255));
        assert!(paper.draw(paper.pages().len(), 1., all).is_none());
    }

    #[test]
    fn a_part_is_the_same_as_in_the_whole() {
        // A red square, which is 10 points away from the left and the top.
        let pdf = pdf(&["1 0 0 rg 10 70 20 20 re f"]);
        assert_eq!(pdf.pages(), [[200., 100.]]);
        let area = |left, top, width, height| Area {
            left,
            top,
            width,
            height,
        };
        let all = pdf.draw(0, 2., area(0, 0, 400, 200)).unwrap();
        let red = |pixel: &[u8; 4]| *pixel == [255, 0, 0, 255];
        assert_eq!(all.iter().filter(|pixel| red(pixel)).count(), 40 * 40);
        let part = pdf.draw(0, 2., area(20, 20, 40, 40)).unwrap();
        assert!(part.iter().all(red));
        // Far more pixels away than a picture can have.
        let part = pdf.draw(0, 7000., area(70_000, 70_000, 9, 9)).unwrap();
        assert!(part.iter().all(red));
    }

    #[test]
    fn broken_files_say_so() {
        let paper = sample("paper.pdf");
        for bytes in [&b""[..], b"nothing", b"%PDF-1.7\n", &paper[..500]] {
            let problem = Pdf::read(bytes.to_vec()).err().unwrap();
            assert!(problem.ends_with('.'), "{problem}");
        }
    }
}
