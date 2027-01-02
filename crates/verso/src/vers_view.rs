//! `.vers` files: a little house with those who work in Verso. `verso-vers`
//! draws it; this keeps it moving while it is on screen.
//!
//! Pictures come back from the graphics card and are shown like any other
//! image, as GPUI cannot show our texture. See `verso_vers::Surface`.

use crate::theme::{self, rgb};
use gpui::{
    Bounds, Context, Corners, FocusHandle, Pixels, Render, RenderImage, Task, Window, canvas, div,
    point, prelude::*, px, size,
};
use gpui_component::ActiveTheme;
use image::{Frame, RgbaImage};
use std::sync::Arc;
use std::time::{Duration, Instant};
use verso_vers::{Mood, Painter, Surface, World};

/// Time between two pictures.
const STEP: Duration = Duration::from_millis(33);
/// How long the size has to stay the same before the light is worked out.
const REST: Duration = Duration::from_millis(120);
/// Larger pictures are stretched, as their light would take too long.
const MOST_PIXELS: f32 = 2_400_000.;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Wish {
    size: [usize; 2],
    mood: Mood,
}

/// Our connection to the graphics card.
struct Card {
    surface: Surface,
    painter: Painter,
}

impl Card {
    fn new() -> Result<Self, String> {
        let surface = Surface::new()?;
        let painter = Painter::new(surface.device(), surface.queue(), Surface::FORMAT)?;
        Ok(Self { surface, painter })
    }
}

/// How often drawing may fail before we stop trying.
const TRIES: u32 = 3;

pub(crate) struct VersView {
    card: Option<Arc<Card>>,
    failed: u32,
    problem: Option<String>,
    world: Option<(Wish, Arc<World>)>,
    /// What is being prepared.
    making: Option<(Wish, Task<()>)>,
    drawing: Option<Task<()>>,
    picture: Option<Arc<RenderImage>>,
    began: Instant,
    focus: FocusHandle,
}

pub(crate) fn is_vers(path: &str) -> bool {
    let extension = path.rsplit_once('.').map(|(_, extension)| extension);
    extension.is_some_and(|extension| extension.eq_ignore_ascii_case("vers"))
}

impl VersView {
    pub fn new(focus: FocusHandle) -> Self {
        Self {
            card: None,
            failed: 0,
            problem: None,
            world: None,
            making: None,
            drawing: None,
            picture: None,
            began: Instant::now(),
            focus,
        }
    }

    /// Called with each picture on screen, so that nothing is done for a
    /// world that nobody sees.
    fn place(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let scale = window.scale_factor();
        let [width, height] =
            [bounds.size.width, bounds.size.height].map(|l| (f32::from(l) * scale).max(0.));
        let less = (MOST_PIXELS / (width * height).max(1.)).sqrt().min(1.);
        let wish = Wish {
            size: [width, height].map(|length| (length * less).round() as usize),
            mood: match cx.theme().mode.is_dark() {
                true => Mood::Evening,
                false => Mood::Day,
            },
        };
        if wish.size.contains(&0) || self.problem.is_some() {
            return;
        }
        let has = self.world.as_ref().map(|(has, _)| *has);
        let makes = self.making.as_ref().map(|(makes, _)| *makes);
        if makes.or(has) != Some(wish) {
            self.make(wish, window, cx);
        }
        self.draw(window, cx);
    }

    /// Works out the light: first roughly, and then as it should be.
    fn make(&mut self, wish: Wish, window: &mut Window, cx: &mut Context<Self>) {
        let making = cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(REST).await;
            for quick in [true, false] {
                let Ok(card) = this.read_with(cx, |this, _| this.card.clone()) else {
                    return;
                };
                let made = cx.background_spawn(async move {
                    let card = match card {
                        Some(card) => card,
                        None => Arc::new(Card::new()?),
                    };
                    let world = World::new(&card.painter, wish.size, wish.mood, quick)?;
                    Ok::<_, String>((card, Arc::new(world)))
                });
                let made = made.await;
                // Fails only if the file or the window has been closed.
                let _ = this.update(cx, |this, cx| {
                    match made {
                        Ok((card, world)) => {
                            this.card = Some(card);
                            this.world = Some((wish, world));
                        }
                        Err(problem) => this.problem = Some(problem),
                    }
                    cx.notify();
                });
            }
            let _ = this.update(cx, |this, _| this.making = None);
        });
        self.making = Some((wish, making));
    }

    /// Draws the next picture, unless that is being done.
    fn draw(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.drawing.is_some() {
            return;
        }
        let (Some(card), Some((_, world))) = (self.card.clone(), &self.world) else {
            return;
        };
        let (world, began) = (world.clone(), self.began);
        let under = rgb(theme::EDITOR);
        let pause = match self.picture {
            Some(_) => cx.background_executor().timer(STEP),
            None => Task::ready(()),
        };
        let drawn = cx.background_spawn(async move {
            // For the moment at which it will be seen.
            let time = (began.elapsed() + STEP).as_secs_f32();
            let under = [under.r, under.g, under.b];
            let size = world.size();
            let pixels = card.surface.picture(size, |encoder, texture| {
                world.draw(&card.painter, time, under, encoder, texture);
            })?;
            let [width, height] = size.map(|length| length as u32);
            // Blue comes first, as the library wants it.
            let picture = RgbaImage::from_raw(width, height, pixels)?;
            pause.await;
            Some(Arc::new(RenderImage::new(vec![Frame::new(picture)])))
        });
        self.drawing = Some(cx.spawn_in(window, async move |this, cx| {
            let drawn = drawn.await;
            // Fails only if the file or the window has been closed.
            let _ = this.update_in(cx, |this, window, cx| {
                this.drawing = None;
                cx.notify();
                let Some(drawn) = drawn else {
                    // The card may have been away. All of it is made again.
                    (this.card, this.world) = (None, None);
                    this.failed += 1;
                    if this.failed == TRIES {
                        this.problem = Some("The graphics card stopped drawing.".into());
                    }
                    return;
                };
                this.failed = 0;
                let old = this.picture.replace(drawn);
                if let Some(old) = old {
                    cx.drop_image(old, Some(window));
                }
            });
        }));
    }
}

impl Render for VersView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let problem = self.problem.as_ref();
        let note = match problem {
            Some(problem) => Some(format!("The house cannot be drawn: {problem}")),
            None => self
                .picture
                .is_none()
                .then(|| "Lighting the fire".to_owned()),
        };
        let picture = self.picture.clone().filter(|_| problem.is_none());
        let view = cx.entity();
        let area = canvas(
            move |bounds, window, cx| view.update(cx, |view, cx| view.place(bounds, window, cx)),
            move |bounds, (), window, _| {
                let Some(picture) = picture else {
                    return;
                };
                // All of it is seen, also while the size changes.
                let pixels = picture.size(0);
                let (wide, tall) = (pixels.width.0 as f32, pixels.height.0 as f32);
                let room = bounds.size;
                let scale = (f32::from(room.width) / wide).min(f32::from(room.height) / tall);
                let shown = size(px(wide * scale), px(tall * scale));
                let corner = point(
                    (room.width - shown.width) / 2.,
                    (room.height - shown.height) / 2.,
                );
                let image = Bounds::new(bounds.origin + corner, shown);
                // Fails only if there is no room for the picture on the
                // graphics card. The next one may fit.
                let _ = window.paint_image(bounds, image, Corners::default(), picture, 0, false);
            },
        );
        div()
            .id("vers")
            .relative()
            .size_full()
            .overflow_hidden()
            .track_focus(&self.focus)
            .bg(rgb(theme::EDITOR))
            .child(area.size_full())
            .children(note.map(|note| {
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(rgb(theme::MUTED))
                    .child(note)
            }))
    }
}

#[cfg(test)]
mod tests {
    use crate::code::tests::{open, settle};
    use gpui::TestAppContext;
    use verso_core::RepoPath;

    #[gpui::test]
    fn an_empty_file_shows_the_house(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("home.vers"), "").unwrap();
        let (view, cx) = open(directory.path(), ["old\n", "new\n"], cx);
        view.update(cx, |view, cx| {
            view.open_path(&RepoPath::new("home.vers"), cx)
        });
        settle(cx);
        let house = view.read_with(cx, |view, _| {
            // Although the file is new.
            assert!(view.code().is_rendered());
            view.code().page.vers.get().unwrap().clone()
        });
        cx.executor().advance_clock(super::REST);
        settle(cx);
        let first = house.read_with(cx, |house, _| house.picture.clone().unwrap());
        cx.executor().advance_clock(super::STEP);
        settle(cx);
        let second = house.read_with(cx, |house, _| house.picture.clone().unwrap());
        assert!(first.id != second.id, "nobody moves");

        // Nothing is drawn while its text is shown instead.
        cx.simulate_keystrokes("alt-m");
        view.read_with(cx, |view, _| assert!(!view.code().is_rendered()));
        for _ in 0..3 {
            cx.executor().advance_clock(super::STEP);
            settle(cx);
        }
        house.read_with(cx, |house, _| assert!(house.drawing.is_none()));
    }
}
