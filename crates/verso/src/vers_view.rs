//! `.vers` files: a little house with those who work in Verso. `verso-vers`
//! draws it; this keeps it moving while it is on screen.

use crate::theme::{self, rgb};
use gpui::{
    Bounds, Context, Corners, FocusHandle, Pixels, Render, RenderImage, Task, Window, canvas, div,
    point, prelude::*, px, size,
};
use gpui_component::ActiveTheme;
use image::{Frame, RgbaImage};
use std::sync::Arc;
use std::time::{Duration, Instant};
use verso_vers::{Mood, World};

/// Time between two pictures. More of them would look a little smoother, but
/// builds need the processor too.
const STEP: Duration = Duration::from_millis(50);
/// How long the size has to stay the same before the light is worked out.
const REST: Duration = Duration::from_millis(120);
/// Larger pictures are stretched, as they would take too long.
const MOST_PIXELS: f32 = 2_400_000.;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Wish {
    size: [usize; 2],
    mood: Mood,
}

pub(crate) struct VersView {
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
        if wish.size.contains(&0) {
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
                let world = cx.background_spawn(async move {
                    let [width, height] = wish.size;
                    Arc::new(World::new(width, height, wish.mood, quick))
                });
                let world = world.await;
                // Fails only if the file or the window has been closed.
                let _ = this.update_in(cx, |this, _, cx| {
                    this.world = Some((wish, world));
                    cx.notify();
                });
            }
            let _ = this.update(cx, |this, _| this.making = None);
        });
        self.making = Some((wish, making));
    }

    /// Draws the next picture, unless that is being done.
    fn draw(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, world)) = self.world.as_ref().filter(|_| self.drawing.is_none()) else {
            return;
        };
        let (world, began) = (world.clone(), self.began);
        let under = rgb(theme::EDITOR);
        let under = [under.b, under.g, under.r].map(|part| (part * 255.) as u32);
        let pause = match self.picture {
            Some(_) => cx.background_executor().timer(STEP),
            None => Task::ready(()),
        };
        let drawn = cx.background_spawn(async move {
            // For the moment at which it will be seen.
            let time = began.elapsed() + STEP;
            let mut pixels = world.draw(time.as_secs_f32());
            for pixel in &mut pixels {
                let [red, green, blue, cover] = *pixel;
                let left = 255 - u32::from(cover);
                // The library wants blue first.
                let on = |part: u8, under: u32| part.saturating_add((under * left / 255) as u8);
                *pixel = [
                    on(blue, under[0]),
                    on(green, under[1]),
                    on(red, under[2]),
                    u8::MAX,
                ];
            }
            let [width, height] = world.size().map(|length| length as u32);
            let picture = RgbaImage::from_raw(width, height, pixels.into_flattened())?;
            pause.await;
            Some(Arc::new(RenderImage::new(vec![Frame::new(picture)])))
        });
        self.drawing = Some(cx.spawn_in(window, async move |this, cx| {
            let drawn = drawn.await;
            // Fails only if the file or the window has been closed.
            let _ = this.update_in(cx, |this, window, cx| {
                this.drawing = None;
                let old = std::mem::replace(&mut this.picture, drawn);
                if let Some(old) = old {
                    cx.drop_image(old, Some(window));
                }
                cx.notify();
            });
        }));
    }
}

impl Render for VersView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let picture = self.picture.clone();
        let is_empty = picture.is_none();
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
            .children(is_empty.then(|| {
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(rgb(theme::MUTED))
                    .child("Lighting the fire")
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
