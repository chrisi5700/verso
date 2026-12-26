//! Pictures in messages to the agent: pasted or dropped, kept as files, and
//! shown small.

use crate::agent::AgentPane;
use crate::theme::{self, rgb, ui};
use crate::window::warn;
use gpui::{
    AnyElement, ClipboardEntry, Context, Entity, ExternalPaths, Focusable, ObjectFit, SharedString,
    Window, div, img, prelude::*, px,
};
use gpui_component::input::{InlineToken, InputContent, TextareaState};
use gpui_component::tooltip::Tooltip;
use image::{DynamicImage, ImageFormat, ImageReader};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use verso_agent::{Image, image_names};

/// Larger pictures are scaled down, as the agent would do it anyway.
const MAX_SIDE: u32 = 2000;
/// The agent accepts no more than 5 MB, encoded as text.
const MAX_BYTES: usize = 3_500_000;
/// The side of the small version.
const SMALL: u32 = 480;
/// Pictures that no message names any more are kept this long, as another
/// window may have added them.
const KEEP: Duration = Duration::from_secs(24 * 60 * 60);

pub(crate) enum Source {
    Bytes(Vec<u8>),
    File(PathBuf),
}

/// Saves a picture and its small version in `folder`.
fn store(source: Source, folder: &Path) -> Result<PathBuf, String> {
    let text = |error: std::io::Error| error.to_string();
    let bytes = match source {
        Source::Bytes(bytes) => bytes,
        Source::File(file) => std::fs::read(file).map_err(text)?,
    };
    let reader = ImageReader::new(Cursor::new(&bytes)).with_guessed_format();
    let reader = reader.map_err(text)?;
    let format = reader.format();
    let picture = reader.decode().map_err(|error| error.to_string())?;
    let fits = picture.width().max(picture.height()) <= MAX_SIDE;
    let (extension, bytes) = match format {
        Some(ImageFormat::Png) if fits && bytes.len() <= MAX_BYTES => ("png", bytes),
        Some(ImageFormat::Jpeg) if fits && bytes.len() <= MAX_BYTES => ("jpg", bytes),
        _ => {
            let scaled = match fits {
                true => picture.clone(),
                false => picture.thumbnail(MAX_SIDE, MAX_SIDE),
            };
            let png = encode(&scaled, ImageFormat::Png)?;
            match png.len() <= MAX_BYTES {
                true => ("png", png),
                false => {
                    let opaque = DynamicImage::from(scaled.to_rgb8());
                    ("jpg", encode(&opaque, ImageFormat::Jpeg)?)
                }
            }
        }
    };
    let name = crate::reviewed::Fingerprint::new([&bytes[..]]);
    let file = folder.join(format!("{name}.{extension}"));
    let small = match picture.width().max(picture.height()) <= SMALL {
        true => picture,
        false => picture.thumbnail(SMALL, SMALL),
    };
    std::fs::create_dir_all(folder).map_err(text)?;
    std::fs::write(small_version(&file), encode(&small, ImageFormat::Png)?).map_err(text)?;
    std::fs::write(&file, bytes).map_err(text)?;
    Ok(file)
}

fn encode(picture: &DynamicImage, format: ImageFormat) -> Result<Vec<u8>, String> {
    let mut bytes = Cursor::new(Vec::new());
    let written = picture.write_to(&mut bytes, format);
    written.map_err(|error| error.to_string())?;
    Ok(bytes.into_inner())
}

fn small_version(file: &Path) -> PathBuf {
    file.with_extension("small.png")
}

/// Deletes old pictures in `folder` that are not among `kept`.
pub(crate) fn tidy(folder: &Path, kept: &[Image]) {
    let Ok(files) = std::fs::read_dir(folder) else {
        return;
    };
    for file in files.flatten() {
        let path = file.path();
        let is_kept = |image: &Image| image.file == path || small_version(&image.file) == path;
        let changed = file.metadata().and_then(|data| data.modified());
        let age = changed.map(|at| SystemTime::now().duration_since(at).unwrap_or_default());
        if !kept.iter().any(is_kept) && age.is_ok_and(|age| age > KEEP) {
            // One that cannot be deleted now is tried again next time.
            let _ = std::fs::remove_file(path);
        }
    }
}

fn is_picture(path: &Path) -> bool {
    ImageFormat::from_path(path).is_ok_and(|format| format.can_read())
}

/// Makes the names of pictures in a text field units of their own.
pub(crate) fn mark_names(
    field: &mut TextareaState,
    images: &[Image],
    cx: &mut Context<TextareaState>,
) {
    let text = field.value();
    let mut content = InputContent::new(text.clone());
    for (range, number) in image_names(&text) {
        if images.iter().any(|image| image.number == number) {
            let name = text[range.clone()].to_owned();
            let token = InlineToken::new(name.clone(), name);
            // Fails only for ranges that are not in the text.
            if let Ok(marked) = content.clone().with_token(range, token) {
                content = marked;
            }
        }
    }
    // Fails while a character is being composed, and is then done afterwards.
    let _ = field.set_tokens(content, cx);
}

impl AgentPane {
    /// Takes pictures from the clipboard. Returns whether there were any.
    pub(crate) fn paste_images(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(clipboard) = cx.read_from_clipboard() else {
            return false;
        };
        let mut found = Vec::new();
        for entry in clipboard.entries() {
            match entry {
                // Text that is also there as a picture is wanted as text.
                ClipboardEntry::String(text) if !text.text().trim().is_empty() => return false,
                ClipboardEntry::String(_) => {}
                ClipboardEntry::Image(image) => found.push(Source::Bytes(image.bytes.clone())),
                ClipboardEntry::ExternalPaths(paths) => found.extend(pictures(paths)),
            }
        }
        self.add_images(found, window, cx)
    }

    pub(crate) fn drop_images(
        &mut self,
        paths: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.add_images(pictures(paths).collect(), window, cx);
    }

    fn add_images(
        &mut self,
        sources: Vec<Source>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if sources.is_empty() {
            return false;
        }
        let editing = self.editing.as_ref().map(|(_, field, _)| field.clone());
        let focused = |field: &Entity<_>| field.focus_handle(cx).is_focused(window);
        let field = editing.filter(focused).unwrap_or(self.message.clone());
        let folder = self.images.clone();
        let stored = cx.background_executor().spawn(async move {
            let stored = sources.into_iter().map(|source| store(source, &folder));
            stored.collect::<Vec<_>>()
        });
        self.adding += 1;
        cx.spawn_in(window, async move |this, cx| {
            let stored = stored.await;
            // Fails only if the window has closed.
            let _ = this.update_in(cx, |this, window, cx| {
                this.adding -= 1;
                for result in stored {
                    match result {
                        Ok(file) => this.name_image(file, &field, window, cx),
                        Err(error) => {
                            warn("The picture could not be added", &error, window, cx);
                            // It would be sent without the picture.
                            this.send_when_added = false;
                        }
                    }
                }
                if this.adding == 0 && std::mem::take(&mut this.send_when_added) {
                    this.send(window, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
        true
    }

    fn name_image(
        &mut self,
        file: PathBuf,
        field: &Entity<TextareaState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let image = self.talk.add_image(file);
        field.update(cx, |field, cx| {
            let before = field.value()[..field.selected_range().start].to_owned();
            let apart = before.is_empty() || before.ends_with(char::is_whitespace);
            let space = if apart { "" } else { " " };
            field.insert(format!("{space}{} ", image.name()), window, cx);
            mark_names(field, self.talk.images(), cx);
        });
        if *field == self.message {
            self.talk.draft = field.read(cx).value().to_string();
        }
        self.save_soon(cx);
    }

    /// Takes a picture out of the message being written.
    fn remove_image(&mut self, image: &Image, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.message.read(cx).value();
        let names: Vec<_> = image_names(&text).collect();
        self.message.update(cx, |field, cx| {
            for (mut range, number) in names.into_iter().rev() {
                if number == image.number {
                    range.end += usize::from(text[range.end..].starts_with(' '));
                    field.set_selected_range(range, cx);
                    field.replace("", window, cx);
                }
            }
        });
        self.talk.draft = self.message.read(cx).value().to_string();
        self.save_soon(cx);
        self.focus(window, cx);
        cx.notify();
    }

    /// The pictures of the message being written.
    pub(crate) fn draft_images(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let images = self.talk.images_in(&self.talk.draft);
        if images.is_empty() && self.adding == 0 {
            return None;
        }
        let adding = (self.adding > 0).then(|| {
            frame(56.)
                .px_2()
                .flex()
                .items_center()
                .text_size(ui(12.))
                .text_color(rgb(theme::MUTED))
                .child("Adding")
        });
        let tiles = images.into_iter().map(|image| {
            let id = image.number as usize;
            let remove = div()
                .id(("remove-image", id))
                .absolute()
                .top(ui(2.))
                .right(ui(2.))
                .size(ui(16.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(3.))
                .bg(rgb(theme::CHROME))
                .text_size(ui(12.))
                .line_height(ui(16.))
                .cursor_pointer()
                .hover(|style| style.bg(rgb(theme::PRESSED)))
                .child("\u{d7}");
            let number = div()
                .absolute()
                .bottom(ui(2.))
                .left(ui(2.))
                .px(ui(3.))
                .rounded(px(3.))
                .bg(rgb(theme::CHROME))
                .text_size(ui(10.))
                .line_height(ui(14.))
                .child(SharedString::from(format!("#{}", image.number)));
            let tile = tile(("draft-image", id), &image, 56.)
                .relative()
                .child(number);
            tile.child(remove.on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.remove_image(&image, window, cx);
            })))
        });
        let row = div().flex().flex_wrap().gap_2().children(tiles);
        Some(row.children(adding).into_any_element())
    }

    /// The pictures of a message that was sent.
    pub(crate) fn sent_images(&self, item: usize, text: &str) -> Option<impl IntoElement + use<>> {
        let images = self.talk.images_in(text);
        (!images.is_empty()).then(|| {
            let id = |image: &Image| SharedString::from(format!("image-{item}-{}", image.number));
            let tiles = images.iter().map(|image| tile(id(image), image, 120.));
            div().pt_2().flex().flex_wrap().gap_2().children(tiles)
        })
    }
}

fn pictures(paths: &ExternalPaths) -> impl Iterator<Item = Source> {
    let paths = paths.paths().iter().filter(|path| is_picture(path));
    paths.map(|path| Source::File(path.clone()))
}

fn frame(height: f32) -> gpui::Div {
    div()
        .flex_none()
        .h(ui(height))
        .rounded(px(4.))
        .border_1()
        .border_color(rgb(theme::CONTROL_LINE))
        .overflow_hidden()
}

/// A small picture that opens the whole one.
fn tile(id: impl Into<gpui::ElementId>, image: &Image, height: f32) -> gpui::Stateful<gpui::Div> {
    let file = image.file.clone();
    let name = image.name();
    let name = SharedString::from(format!("Open {}", name.trim_matches(['[', ']'])));
    frame(height)
        .id(id)
        .min_w(ui(40.))
        .max_w(ui(height * 3.))
        .flex()
        .justify_center()
        .cursor_pointer()
        .hover(|style| style.border_color(rgb(theme::ACCENT)))
        .tooltip(move |window, cx| Tooltip::new(name.clone()).build(window, cx))
        .on_click(move |_, _, cx| cx.open_with_system(&file))
        .child(
            img(small_version(&image.file))
                // The border takes some.
                .h(ui(height) - px(2.))
                .max_w(ui(height * 3.))
                .object_fit(ObjectFit::Contain),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::tests::{open, settle};
    use gpui::{ClipboardItem, TestAppContext};

    fn picture(width: u32, height: u32, format: ImageFormat) -> Vec<u8> {
        encode(&DynamicImage::new_rgb8(width, height), format).unwrap()
    }

    #[test]
    fn pictures_are_kept_in_a_form_the_agent_takes() {
        let folder = tempfile::tempdir().unwrap();
        for (format, extension) in [
            (ImageFormat::Png, "png"),
            (ImageFormat::Jpeg, "jpg"),
            (ImageFormat::Bmp, "png"),
        ] {
            let bytes = picture(30, 20, format);
            let file = store(Source::Bytes(bytes), folder.path()).unwrap();
            assert_eq!(file.extension().unwrap(), extension);
        }
        let large = picture(4000, 1000, ImageFormat::Png);
        let file = store(Source::Bytes(large), folder.path()).unwrap();
        assert_eq!(image::image_dimensions(&file).unwrap(), (2000, 500));
        assert_eq!(
            image::image_dimensions(small_version(&file)).unwrap(),
            (480, 120)
        );
        assert!(store(Source::Bytes(b"no picture".to_vec()), folder.path()).is_err());
        // They are too new to be deleted.
        tidy(folder.path(), &[]);
        assert!(file.exists());
    }

    #[gpui::test]
    fn pasted_pictures_are_named_shown_and_taken_out(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let (view, cx) = open(directory.path(), ["a\n", "b\n"], cx);
        let agent = view.read_with(cx, |view, _| view.agent().clone());
        agent.update(cx, |agent, _| agent.images = folder.path().to_owned());
        cx.simulate_keystrokes("ctrl-i");
        let paste = |cx: &mut gpui::VisualTestContext| {
            let bytes = picture(30, 20, ImageFormat::Png);
            let image = gpui::Image::from_bytes(gpui::ImageFormat::Png, bytes);
            cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_image(&image)));
            cx.simulate_keystrokes("ctrl-v");
        };
        let draft = |cx: &mut gpui::VisualTestContext| {
            agent.read_with(cx, |agent, _| agent.talk.draft.clone())
        };
        settle(cx);
        cx.simulate_input("see");
        paste(cx);
        settle(cx);
        paste(cx);
        settle(cx);
        assert_eq!(draft(cx), "see [Pasted Image #1] [Pasted Image #2] ");
        // A name goes as a whole.
        cx.simulate_keystrokes("backspace backspace");
        settle(cx);
        assert_eq!(draft(cx), "see [Pasted Image #1] ");
        agent.update_in(cx, |agent, window, cx| {
            let image = agent.talk.images()[0].clone();
            agent.remove_image(&image, window, cx);
        });
        settle(cx);
        assert_eq!(draft(cx), "see ");

        // Sending waits for a picture that is still being added.
        paste(cx);
        cx.simulate_keystrokes("enter");
        settle(cx);
        assert_eq!(draft(cx), "");
        agent.read_with(cx, |agent, _| {
            let text = "see [Pasted Image #3]";
            assert_eq!(agent.talk.items(), [verso_agent::Item::User(text.into())]);
            assert_eq!(agent.talk.images_in(text).len(), 1);
        });

        // Text is still pasted as text.
        cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("word".into())));
        cx.simulate_keystrokes("ctrl-v");
        assert_eq!(draft(cx), "word");
    }
}
