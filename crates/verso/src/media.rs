//! Files that are not text. Pictures are shown, with the old version beside or
//! under the new one, and so are the pages of PDF files, and 3D models, which can
//! be turned. Of all others there is only what to say about them.

mod pages;

use crate::agent::relay_program;
use crate::project::ChangedFile;
use crate::theme::{self, rgb, ui};
use crate::window::{icon, icon_segment, muted, segment, segments};
use gpui::{
    Bounds, Context, FocusHandle, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    ObjectFit, PinchEvent, Pixels, Point, RenderImage, ScrollEvent, SharedString, Size,
    SvgRenderer, Task, Window, canvas, checkerboard, div, img, point, prelude::*, px, relative,
    size,
};
use gpui_component::scroll::{ScrollableElement, ScrollbarAxis};
use gpui_component::tooltip::Tooltip;
use image::codecs::{gif::GifDecoder, webp::WebPDecoder};
use image::imageops::FilterType;
use image::{
    AnimationDecoder, DynamicImage, Frame, ImageDecoder, ImageFormat, ImageReader, RgbaImage,
};
use pages::Paper;
use std::f32::consts::FRAC_PI_2;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::Arc;
use verso_git::{FileVersion, Repository};
use verso_mesh::{Mesh, View};
use verso_pdf::Pdf;

/// Larger files are not read.
const MAX_BYTES: u64 = 256 << 20;
/// Pictures with more pixels are not unpacked, as each takes four bytes.
const MAX_PIXELS: u64 = 150_000_000;
/// How much the frames of an animation may take. The rest is left out.
const MAX_ANIMATION: usize = 256 << 20;
/// The longest side that fits on every graphics card.
const MAX_SIDE: u32 = 8192;
/// How long the longer side of an SVG is drawn, so that it stays sharp.
const SVG_SIDE: f32 = 2048.;
/// How far a picture can be zoomed out and in.
const ZOOM: std::ops::RangeInclusive<f32> = 0.01..=64.;
/// The room around a picture.
const MARGIN: f32 = 24.;
/// How close to the line between two versions the mouse takes hold of it.
const REACH: f32 = 8.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Picture,
    Pdf,
    Sound,
    Video,
    Model,
    Other,
}

impl Kind {
    fn of(path: &str) -> Self {
        match extension(path).as_str() {
            "png" | "apng" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "tif" | "tiff"
            | "tga" | "qoi" | "dds" | "hdr" | "exr" | "ff" | "pbm" | "pgm" | "ppm" | "pnm"
            | "pam" => Self::Picture,
            "pdf" => Self::Pdf,
            "mp3" | "wav" | "flac" | "ogg" | "oga" | "opus" | "m4a" | "aac" | "aiff" => Self::Sound,
            "mp4" | "webm" | "mov" | "mkv" | "avi" | "m4v" => Self::Video,
            "stl" | "obj" | "glb" | "gltf" | "ply" | "3mf" | "fbx" | "step" | "stp" | "iges"
            | "igs" => Self::Model,
            _ => Self::Other,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Picture => "Pictures",
            Self::Pdf => "PDF files",
            Self::Sound => "Sound files",
            Self::Video => "Videos",
            Self::Model => "3D models",
            Self::Other => "Binary files",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::Picture => "file-image",
            Self::Pdf => "file-text",
            Self::Sound => "file-headphone",
            Self::Video => "file-video-camera",
            Self::Model => "file-box",
            Self::Other => "file-digit",
        }
    }
}

fn extension(path: &str) -> String {
    let extension = path.rsplit_once('.').map(|(_, extension)| extension);
    extension.unwrap_or_default().to_ascii_lowercase()
}

/// Whether a file is not read as text, whatever its first bytes look like. That
/// some 3D models are written as text helps nobody.
pub(crate) fn is_media(path: &str) -> bool {
    match Kind::of(path) {
        Kind::Model => Mesh::can_read(&extension(path)),
        kind => kind != Kind::Other,
    }
}

pub(crate) fn is_svg(path: &str) -> bool {
    extension(path) == "svg"
}

struct Picture {
    image: Arc<RenderImage>,
    /// What it measures, which is not always how large it was drawn.
    size: Size<f32>,
    format: String,
    /// Whether something behind it can be seen.
    see_through: bool,
}

impl Picture {
    /// How far it can be enlarged before it blurs.
    fn detail(&self) -> f32 {
        (self.image.size(0).width.0 as f32 / self.size.width).max(1.)
    }

    fn new(mut frames: Vec<Frame>, size: Size<f32>, format: String) -> Self {
        let mut see_through = false;
        for frame in &mut frames {
            for pixel in frame.buffer_mut().as_chunks_mut::<4>().0 {
                see_through |= pixel[3] < u8::MAX;
                // The library wants blue first.
                pixel.swap(0, 2);
            }
        }
        Self {
            image: Arc::new(RenderImage::new(frames)),
            size,
            format,
            see_through,
        }
    }

    /// Fails with a message for the reader.
    fn read(bytes: &[u8], path: &str) -> Result<Self, String> {
        let broken = |error: image::ImageError| format!("This picture cannot be read: {error}");
        let reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format();
        let mut reader = reader.map_err(|error| error.to_string())?;
        if reader.format().is_none()
            && let Ok(format) = ImageFormat::from_path(path)
        {
            // Some formats cannot be told by their first bytes.
            reader.set_format(format);
        }
        let format = reader.format().ok_or("This is not a known picture.")?;
        let name = format.extensions_str().first().copied().unwrap_or_default();
        let name = name.to_uppercase();
        let mut decoder = reader.into_decoder().map_err(broken)?;
        let (width, height) = decoder.dimensions();
        if u64::from(width) * u64::from(height) > MAX_PIXELS {
            return Err(format!(
                "This picture is too large to show: {width} \u{d7} {height}"
            ));
        }
        let frames = match format {
            ImageFormat::Gif => frames(GifDecoder::new(Cursor::new(bytes)).map_err(broken)?),
            ImageFormat::WebP => {
                let decoder = WebPDecoder::new(Cursor::new(bytes)).map_err(broken)?;
                match decoder.has_animation() {
                    true => frames(decoder),
                    false => Vec::new(),
                }
            }
            _ => Vec::new(),
        };
        if frames.len() > 1 && width.max(height) <= MAX_SIDE {
            return Ok(Self::new(frames, size(width as f32, height as f32), name));
        }
        let turned = decoder.orientation().map_err(broken)?;
        let mut picture = DynamicImage::from_decoder(decoder).map_err(broken)?;
        picture.apply_orientation(turned);
        let measures = size(picture.width() as f32, picture.height() as f32);
        if picture.width().max(picture.height()) > MAX_SIDE {
            picture = picture.resize(MAX_SIDE, MAX_SIDE, FilterType::Triangle);
        }
        let frame = Frame::new(picture.into_rgba8());
        Ok(Self::new(vec![frame], measures, name))
    }

    fn draw(svg: &[u8], renderer: &SvgRenderer) -> Result<Self, String> {
        let broken = |error| format!("This SVG cannot be drawn: {error}");
        let parsed = renderer.parse_svg(svg).map_err(broken)?;
        let pixels = |scale: f32| {
            // It draws twice as large as it is told.
            let image = renderer
                .render_parsed(&parsed, scale / 2.)
                .map_err(broken)?;
            let pixels = image.size(0);
            Ok::<_, String>((image, size(pixels.width.0 as f32, pixels.height.0 as f32)))
        };
        let (small, measures) = pixels(1.)?;
        let scale = SVG_SIDE / measures.width.max(measures.height);
        let image = if scale > 1. { pixels(scale)?.0 } else { small };
        Ok(Self {
            image,
            size: measures,
            format: "SVG".into(),
            see_through: true,
        })
    }
}

fn frames<'a>(decoder: impl AnimationDecoder<'a>) -> Vec<Frame> {
    let mut room = MAX_ANIMATION;
    let good = decoder.into_frames().map_while(Result::ok);
    let fitting = good.take_while(|frame| {
        let taken = frame.buffer().as_raw().len();
        let fits = taken <= room;
        room = room.saturating_sub(taken);
        fits
    });
    fitting.collect()
}

fn is_in_lfs(bytes: &[u8]) -> bool {
    bytes.starts_with(b"version https://git-lfs")
}

fn file_size(bytes: u64) -> String {
    let units = ["KB", "MB", "GB"];
    if bytes < 1000 {
        return format!("{bytes} bytes");
    }
    let mut size = bytes as f64 / 1000.;
    let mut unit = 0;
    while size >= 999.5 && unit + 1 < units.len() {
        size /= 1000.;
        unit += 1;
    }
    match size < 9.95 {
        true => format!("{size:.1} {}", units[unit]),
        false => format!("{size:.0} {}", units[unit]),
    }
}

/// A length without digits that say nothing.
fn length(value: f32) -> String {
    let digits = match value.abs() {
        1000.0.. => 0,
        100.0.. => 1,
        10.0.. => 2,
        1.0.. => 3,
        _ => 5,
    };
    let text = format!("{value:.digits$}");
    match text.contains('.') {
        true => text.trim_end_matches('0').trim_end_matches('.').to_owned(),
        false => text,
    }
}

/// A length that is not known exactly, with three digits.
fn rough(value: f32) -> String {
    let digits = match value.abs() {
        100.0.. => 0,
        10.0.. => 1,
        1.0.. => 2,
        _ => 3,
    };
    let text = format!("{value:.digits$}");
    text.parse().map_or(text, length)
}

/// A number with its thousands apart.
pub(crate) fn thousands(number: usize) -> String {
    let digits = number.to_string();
    let mut text = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push('\u{202f}');
        }
        text.push(digit);
    }
    text
}

enum Shown {
    Picture(Picture),
    Model(Arc<Mesh>, String),
    Pages(Arc<Pdf>),
    /// Why it cannot be shown.
    Problem(SharedString),
    /// Files of this kind never are.
    Nothing,
}

/// One version of a file.
struct Version {
    bytes: u64,
    shown: Shown,
}

impl Version {
    fn read(repository: &Repository, file: &ChangedFile, of: &FileVersion) -> Result<Self, String> {
        let text = |error: &dyn std::fmt::Display| error.to_string();
        let path = of.path.to_string();
        let outside = file.outside.then(|| of.path.to_path());
        let outside = outside.map(|path| path.ok_or("This path is not valid."));
        let outside = outside.transpose()?;
        let bytes = match &outside {
            Some(path) => std::fs::metadata(path).map_err(|e| text(&e))?.len(),
            None => repository.size(of).map_err(|e| text(&e))?,
        };
        let kind = Kind::of(&path);
        let is_model = kind == Kind::Model && is_media(&path);
        if !matches!(kind, Kind::Picture | Kind::Pdf) && !is_model {
            return Ok(Self {
                bytes,
                shown: Shown::Nothing,
            });
        }
        if bytes > MAX_BYTES {
            let shown = Shown::Problem("This file is too large to show.".into());
            return Ok(Self { bytes, shown });
        }
        let read = match &outside {
            Some(path) => std::fs::read(path).map_err(|e| text(&e))?,
            None => repository.read(of).map_err(|e| text(&e))?,
        };
        let shown = match (is_in_lfs(&read), is_model) {
            (true, _) => Err("This file is kept in Git LFS and was not downloaded.".into()),
            (_, true) => {
                let format = extension(&path);
                // Tests are programs that cannot help.
                let helper = relay_program().filter(|_| !cfg!(test));
                let model = Mesh::read(&read, &format, helper.as_deref());
                model.map(|model| Shown::Model(model.into(), format.to_uppercase()))
            }
            _ if kind == Kind::Pdf => Pdf::read(read).map(|file| Shown::Pages(file.into())),
            _ => Picture::read(&read, &path).map(Shown::Picture),
        };
        let shown = shown.unwrap_or_else(|problem: String| Shown::Problem(problem.into()));
        Ok(Self { bytes, shown })
    }

    fn draw(svg: &str, renderer: &SvgRenderer) -> Self {
        let picture = Picture::draw(svg.as_bytes(), renderer);
        Self {
            bytes: svg.len() as u64,
            shown: match picture {
                Ok(picture) => Shown::Picture(picture),
                Err(problem) => Shown::Problem(problem.into()),
            },
        }
    }

    fn picture(&self) -> Option<&Picture> {
        match &self.shown {
            Shown::Picture(picture) => Some(picture),
            _ => None,
        }
    }

    fn model(&self) -> Option<&Arc<Mesh>> {
        match &self.shown {
            Shown::Model(model, _) => Some(model),
            _ => None,
        }
    }

    fn pdf(&self) -> Option<&Arc<Pdf>> {
        match &self.shown {
            Shown::Pages(file) => Some(file),
            _ => None,
        }
    }

    fn describe(&self) -> String {
        let size = file_size(self.bytes);
        match &self.shown {
            Shown::Pages(file) => {
                let pages = file.pages();
                let count = match pages.len() {
                    1 => "1 page".into(),
                    count => format!("{} pages", thousands(count)),
                };
                // An inch has 72 points, or 25.4 millimetres.
                let [width, height] = pages[0].map(|side| (side * 25.4 / 72.).round());
                format!("PDF, {count}, {width} \u{d7} {height} mm, {size}")
            }
            Shown::Picture(picture) => {
                let Size { width, height } = picture.size;
                format!("{}, {width} \u{d7} {height}, {size}", picture.format)
            }
            Shown::Model(model, format) => {
                // Round sides were measured between the corners of triangles.
                let (about, side) = match model.unit() {
                    Some(_) => ("about ", rough as fn(f32) -> String),
                    None => ("", length as fn(f32) -> String),
                };
                let sides = model.size().map(side).join(" \u{d7} ");
                let count = thousands(model.triangles());
                let unit = model.unit().map(|unit| format!(" {unit}"));
                let unit = unit.unwrap_or_default();
                format!("{format}, {about}{sides}{unit}, {count} triangles, {size}")
            }
            Shown::Problem(_) | Shown::Nothing => size,
        }
    }
}

/// What a file that is not text holds.
pub(crate) struct Media {
    kind: Kind,
    /// The old version, if there is one that differs.
    before: Option<Version>,
    after: Option<Version>,
    is_new: bool,
    /// The file on disk, if that is what is shown.
    path: Option<PathBuf>,
}

impl Media {
    /// Fails with a message for the reader.
    pub fn load(repository: &Repository, file: &ChangedFile) -> Result<Self, String> {
        let read = |version: &Option<FileVersion>| {
            let version = version.as_ref();
            version
                .map(|version| Version::read(repository, file, version))
                .transpose()
        };
        let on_disk = file.commit.is_none() && file.after.is_some();
        let path = file.path.to_path().filter(|_| on_disk);
        Ok(Self {
            kind: Kind::of(&file.path.to_string()),
            before: read(&file.before)?,
            after: read(&file.after)?,
            is_new: file.kind == verso_git::ChangeKind::Added,
            path: path.map(|path| repository.root().join(path)),
        })
    }

    fn versions(&self) -> impl Iterator<Item = &Version> {
        self.before.iter().chain(&self.after)
    }

    /// The box around both versions of a model.
    fn model_bounds(&self) -> Option<[verso_mesh::Vector; 2]> {
        let bounds = self.versions().filter_map(Version::model);
        bounds.map(|model| model.bounds()).reduce(|a, b| {
            [
                std::array::from_fn(|axis| a[0][axis].min(b[0][axis])),
                std::array::from_fn(|axis| a[1][axis].max(b[1][axis])),
            ]
        })
    }

    fn describe(&self) -> String {
        match (&self.before, &self.after) {
            (Some(before), Some(after)) => {
                format!("{} \u{2192} {}", before.describe(), after.describe())
            }
            (Some(before), None) => format!("Deleted file, {}", before.describe()),
            (None, Some(after)) if self.is_new => format!("New file, {}", after.describe()),
            (None, Some(after)) => after.describe(),
            (None, None) => String::new(),
        }
    }
}

/// The text of the old and the new version of an SVG.
pub(crate) type Drawing = [Option<Arc<String>>; 2];

#[derive(Clone, Copy, PartialEq)]
enum Drag {
    /// Where the picture would be if the mouse were in the corner.
    Picture(Point<Pixels>),
    /// A model is turned. This is where the mouse was last.
    Turn(Point<Pixels>),
    /// The pages of a file are moved, and the mouse was here last.
    Pages(Point<Pixels>),
    Line,
}

/// From where a model is seen: how far around it, and how far above.
type Side = (f32, f32);

/// The sides to choose from. Zero is in front.
const SIDES: [(&str, Side); 4] = [
    ("3D", (-0.6, 0.5)),
    ("Front", (0., 0.)),
    ("Right", (FRAC_PI_2, 0.)),
    ("Top", (0., FRAC_PI_2)),
];

/// How a model is drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Look {
    view: View,
    size: [usize; 2],
    samples: usize,
}

/// The pictures of the old and the new version of a model.
#[derive(Default)]
struct Drawn {
    pictures: [Option<Arc<RenderImage>>; 2],
    /// What they show, unless the file is another one now.
    look: Option<Look>,
    drawing: Option<Task<()>>,
}

pub(crate) struct MediaView {
    /// `None` until an SVG was drawn.
    media: Option<Media>,
    /// The SVG that is shown or being drawn.
    drawing: Drawing,
    working: Option<Task<()>>,
    /// Whether the versions lie on each other, and not side by side.
    swipes: bool,
    /// How much of the width shows the old version then.
    split: f32,
    /// Pixels of the display for each of the picture. `None` to fit it in.
    zoom: Option<f32>,
    moved: Point<Pixels>,
    side: Side,
    drawn: Drawn,
    paper: Paper,
    dragged: Option<Drag>,
    bounds: Bounds<Pixels>,
    focus: FocusHandle,
}

impl MediaView {
    pub fn new(media: Option<Media>, focus: FocusHandle) -> Self {
        Self {
            media,
            drawing: [None, None],
            working: None,
            swipes: false,
            split: 0.5,
            zoom: None,
            moved: Point::default(),
            side: SIDES[0].1,
            drawn: Drawn::default(),
            paper: Paper::default(),
            dragged: None,
            bounds: Bounds::default(),
            focus,
        }
    }

    /// Shows a newer version of the file in the same place.
    pub fn set(&mut self, media: Media, cx: &mut Context<Self>) {
        self.media = Some(media);
        self.drawn.look = None;
        // It would be of the earlier version.
        self.drawn.drawing = None;
        self.paper.is_current = false;
        cx.notify();
    }

    /// Takes the SVG to show, and draws it if it is another one.
    pub fn set_drawing(&mut self, drawing: Drawing, path: Option<PathBuf>, cx: &mut Context<Self>) {
        let is_same = |(a, b): (&Option<Arc<String>>, &Option<Arc<String>>)| match (a, b) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (a, b) => a.is_none() && b.is_none(),
        };
        if self.drawing.iter().zip(&drawing).all(is_same) {
            return;
        }
        self.drawing = drawing.clone();
        let renderer = cx.svg_renderer();
        let drawn = cx.background_spawn(async move {
            let [before, after] = drawing.map(|svg| svg.map(|svg| Version::draw(&svg, &renderer)));
            Media {
                kind: Kind::Picture,
                before,
                after,
                is_new: false,
                path,
            }
        });
        self.working = Some(cx.spawn(async move |this, cx| {
            let media = drawn.await;
            // Fails only if the file has been closed.
            let _ = this.update(cx, |this, cx| {
                this.working = None;
                this.set(media, cx);
            });
        }));
    }

    fn compares(&self) -> bool {
        let media = self.media.as_ref();
        media.is_some_and(|m| m.before.is_some() && m.after.is_some())
    }

    /// The room for one version.
    fn room(&self) -> Size<Pixels> {
        let Size { width, height } = self.bounds.size;
        match self.compares() && !self.swipes {
            true => size(width / 2., height),
            false => size(width, height),
        }
    }

    /// A size that no version exceeds.
    fn largest(&self) -> Size<f32> {
        let versions = self.media.iter().flat_map(Media::versions);
        let sizes = versions.filter_map(Version::picture).map(|p| p.size);
        sizes.fold(Size::default(), |a, b| {
            size(a.width.max(b.width), a.height.max(b.height))
        })
    }

    /// The zoom at which all of every version can be seen, but none is blurred.
    fn fitting(&self, scale: f32) -> f32 {
        if let Some(fitting) = self.fitting_pages() {
            return fitting;
        }
        let room = self.room();
        if let Some([low, high]) = self.media.as_ref().and_then(Media::model_bounds) {
            // It fits in however it is turned.
            let sides = [0, 1, 2].map(|axis| high[axis] - low[axis]);
            let across = sides.iter().map(|side| side * side).sum::<f32>().sqrt();
            let room = f32::from(room.width.min(room.height)) - MARGIN;
            return room.max(1.) * scale / across.max(f32::MIN_POSITIVE);
        }
        let along = |room: Pixels, length: f32| {
            let room = (f32::from(room) - 2. * MARGIN).max(1.);
            room * scale / length
        };
        let pictures = self.media.iter().flat_map(Media::versions);
        let pictures = pictures.filter_map(Version::picture);
        let zooms = pictures.map(|picture| {
            let Size { width, height } = picture.size;
            along(room.width, width)
                .min(along(room.height, height))
                .min(picture.detail())
        });
        zooms.reduce(f32::min).unwrap_or(1.)
    }

    fn zoom(&self, scale: f32) -> f32 {
        self.zoom.unwrap_or_else(|| self.fitting(scale))
    }

    /// `mouse` is what stays in its place, or the middle if it is `None`.
    fn zoom_by(
        &mut self,
        factor: f32,
        mouse: Option<Point<Pixels>>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let old = self.zoom(window.scale_factor());
        let new = match self.shows_model() {
            true => {
                let fitting = self.fitting(window.scale_factor());
                (old * factor).clamp(fitting * 0.1, fitting * 1000.)
            }
            // One that fits in may be smaller than one can zoom out to.
            false => (old * factor).clamp(ZOOM.start().min(old), *ZOOM.end()),
        };
        if self.shows_pages() {
            self.zoom_pages(Some(new), mouse, cx);
            return;
        }
        if let Some(mouse) = mouse {
            let room = self.room();
            let mut inside = mouse - self.bounds.origin;
            if inside.x > room.width {
                inside.x -= room.width;
            }
            let middle = point(room.width / 2., room.height / 2.);
            let from_picture = inside - middle - self.moved;
            self.moved += from_picture * (1. - new / old);
        } else {
            self.moved *= new / old;
        }
        self.zoom = Some(new);
        cx.notify();
    }

    fn fit(&mut self, cx: &mut Context<Self>) {
        if self.shows_pages() {
            self.zoom_pages(None, None, cx);
            return;
        }
        (self.zoom, self.moved) = (None, Point::default());
        cx.notify();
    }

    fn shows_model(&self) -> bool {
        let mut versions = self.media.iter().flat_map(Media::versions);
        versions.any(|version| version.model().is_some())
    }

    fn look_from(&mut self, side: Side, cx: &mut Context<Self>) {
        self.side = side;
        self.fit(cx);
    }

    /// Has the models drawn the way they should be seen now, unless that is
    /// being done or was.
    fn draw_models(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(media) = &self.media else {
            return;
        };
        let Some([low, high]) = media.model_bounds() else {
            return;
        };
        let (scale, room) = (window.scale_factor(), self.room());
        let pixels = |length: Pixels| f32::from(length) * scale;
        let size = [room.width, room.height].map(|l| pixels(l).round().max(0.) as usize);
        let view = View {
            around: self.side.0,
            above: self.side.1,
            center: std::array::from_fn(|axis| low[axis].midpoint(high[axis])),
            middle: [
                pixels(room.width / 2. + self.moved.x),
                pixels(room.height / 2. + self.moved.y),
            ],
            scale: self.zoom(scale),
        };
        let look = Look {
            view,
            size,
            // While it moves, it matters more that it is quick.
            samples: if self.dragged.is_some() { 1 } else { 2 },
        };
        if self.drawn.look == Some(look) || self.drawn.drawing.is_some() || size.contains(&0) {
            return;
        }
        let models = [&media.before, &media.after]
            .map(|version| version.as_ref().and_then(Version::model).cloned());
        let drawn = cx.background_spawn(async move {
            models.map(|model| {
                let model = model?;
                let mut pixels = verso_mesh::draw(&model, &look.view, size, look.samples);
                for pixel in &mut pixels {
                    // The library wants blue first.
                    pixel.swap(0, 2);
                }
                let [width, height] = size.map(|length| length as u32);
                let picture = RgbaImage::from_raw(width, height, pixels.into_flattened())?;
                Some(Arc::new(RenderImage::new(vec![Frame::new(picture)])))
            })
        });
        self.drawn.drawing = Some(cx.spawn_in(window, async move |this, cx| {
            let drawn = drawn.await;
            // Fails only if the file or the window has been closed.
            let _ = this.update_in(cx, |this, window, cx| {
                this.drawn.drawing = None;
                this.drawn.look = Some(look);
                let old = std::mem::replace(&mut this.drawn.pictures, drawn);
                for picture in old.into_iter().flatten() {
                    cx.drop_image(picture, Some(window));
                }
                cx.notify();
            });
        }));
    }

    fn full_size(&mut self, cx: &mut Context<Self>) {
        if self.shows_pages() {
            self.zoom_pages(Some(1.), None, cx);
            return;
        }
        (self.zoom, self.moved) = (Some(1.), Point::default());
        cx.notify();
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keys = &event.keystroke;
        let modifiers = keys.modifiers;
        if modifiers.control || modifiers.alt || modifiers.platform {
            return;
        }
        if self.shows_pages() && self.page_key(&keys.key, modifiers.shift, cx) {
            cx.stop_propagation();
            return;
        }
        let step = ui(40.);
        match keys.key.as_str() {
            "+" | "=" => self.zoom_by(1.25, None, window, cx),
            "-" => self.zoom_by(0.8, None, window, cx),
            "0" => self.fit(cx),
            "1" if !self.shows_model() => self.full_size(cx),
            "left" => self.moved.x += step,
            "right" => self.moved.x -= step,
            "up" => self.moved.y += step,
            "down" => self.moved.y -= step,
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn line(&self) -> Pixels {
        self.bounds.size.width * self.split
    }

    fn press(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        let from_line = event.position.x - self.bounds.origin.x - self.line();
        if self.compares() && self.swipes && from_line.abs() <= px(REACH) {
            self.dragged = Some(Drag::Line);
            return;
        }
        if event.click_count == 2 && event.button == MouseButton::Left {
            match self.shows_model() {
                true => self.look_from(SIDES[0].1, cx),
                false => self.fit(cx),
            }
        }
        let turns = event.button == MouseButton::Left && !event.modifiers.shift;
        self.dragged = Some(match turns && self.shows_model() {
            true => Drag::Turn(event.position),
            false if self.shows_pages() => Drag::Pages(event.position),
            false => Drag::Picture(event.position - self.moved),
        });
    }

    fn drag(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(drag) = self.dragged else {
            return;
        };
        if event.pressed_button.is_none() {
            self.release(cx);
            return;
        }
        match drag {
            Drag::Picture(start) => self.moved = event.position - start,
            Drag::Turn(last) => {
                let by = event.position - last;
                // Half a turn takes about the width of a hand.
                let turn = |length: Pixels| f32::from(length) * 0.008;
                self.side.0 -= turn(by.x);
                self.side.1 = (self.side.1 + turn(by.y)).clamp(-FRAC_PI_2, FRAC_PI_2);
                self.dragged = Some(Drag::Turn(event.position));
            }
            Drag::Pages(last) => self.drag_pages(last, event.position, cx),
            Drag::Line => {
                let along = event.position.x - self.bounds.origin.x;
                self.split = (along / self.bounds.size.width).clamp(0., 1.);
            }
        }
        cx.notify();
    }

    fn release(&mut self, cx: &mut Context<Self>) {
        if self.dragged.take().is_some() {
            cx.notify();
        }
    }

    fn place(&mut self, bounds: Bounds<Pixels>, cx: &mut Context<Self>) {
        if self.bounds != bounds {
            self.bounds = bounds;
            // A notice has no effect while drawing.
            let this = cx.weak_entity();
            cx.defer(move |cx| drop(this.update(cx, |_, cx| cx.notify())));
        }
    }

    /// One version in the middle of the room for it.
    fn version(&self, is_new: bool, version: &Version, scale: f32) -> gpui::Div {
        let room = self.room();
        let area = div().absolute().top_0().w(room.width).h(room.height);
        let picture = match &version.shown {
            Shown::Picture(picture) => picture,
            Shown::Model(model, _) => {
                let [missing, all] = model.missing();
                let warning = (missing > 0).then(|| {
                    div()
                        .absolute()
                        .bottom(ui(8.))
                        .left(ui(8.))
                        .px(ui(8.))
                        .py(ui(2.))
                        .rounded(px(4.))
                        .bg(rgb(theme::PANEL))
                        .border_1()
                        .border_color(rgb(theme::REMOVED))
                        .text_color(rgb(theme::REMOVED))
                        .child(format!(
                            "Not complete: {missing} of {all} surfaces could not be read"
                        ))
                });
                let picture = self.drawn.pictures[usize::from(is_new)].clone();
                return area
                    .children(picture.map(|picture| {
                        let picture = img(picture).absolute().size_full();
                        picture.object_fit(ObjectFit::Fill)
                    }))
                    .children(warning);
            }
            Shown::Pages(file) => {
                return area
                    .overflow_hidden()
                    .children(self.pages(is_new, file, scale));
            }
            Shown::Problem(problem) => {
                return area
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(px(MARGIN))
                    .text_color(rgb(theme::MUTED))
                    .child(problem.clone());
            }
            Shown::Nothing => return area,
        };
        let zoom = self.zoom(scale) / scale;
        let zoomed = |size: Size<f32>| size.map(|length| px(length * zoom));
        let shown = zoomed(picture.size);
        // Both versions start in the same corner, as most often something was
        // added or cut off at the other end.
        let largest = zoomed(self.largest());
        let corner = point(
            (room.width - largest.width) / 2. + self.moved.x,
            (room.height - largest.height) / 2. + self.moved.y,
        );
        let picture_area = div()
            .absolute()
            .left(corner.x)
            .top(corner.y)
            .w(shown.width)
            .h(shown.height)
            .when(picture.see_through, |area| {
                // Black and white can both be told from this in any theme.
                area.bg(gpui::rgb(0xc4c4c4)).child(
                    div()
                        .absolute()
                        .size_full()
                        .bg(checkerboard(gpui::rgb(0xacacac), 8.)),
                )
            })
            .child(
                img(picture.image.clone())
                    .id(if is_new { "new" } else { "old" })
                    .absolute()
                    .size_full()
                    .object_fit(ObjectFit::Fill),
            );
        area.overflow_hidden().child(picture_area)
    }

    fn stage(&self, media: &Media, scale: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let label = |text: String| {
            div()
                .absolute()
                .top(ui(8.))
                .max_w(relative(0.96))
                .truncate()
                .px(ui(8.))
                .py(ui(2.))
                .rounded(px(4.))
                .bg(rgb(theme::PANEL))
                .border_1()
                .border_color(rgb(theme::BORDER))
                .text_color(rgb(theme::MUTED))
                .child(text)
        };
        let half = |left: f32, width: f32| {
            div()
                .absolute()
                .top_0()
                .left(relative(left))
                .w(relative(width))
                .h_full()
                .overflow_hidden()
        };
        let shown = match (&media.before, &media.after) {
            (Some(before), Some(after)) => {
                let split = if self.swipes { self.split } else { 0.5 };
                let line = div().absolute().top_0().left(relative(split)).h_full();
                let old = self.version(false, before, scale).left_0();
                let new = self.version(true, after, scale);
                let new = match self.swipes {
                    true => new.left(-self.line()),
                    false => new.left_0(),
                };
                vec![
                    half(0., split)
                        .child(old)
                        .child(label(format!("Before: {}", before.describe())).left(ui(8.))),
                    half(split, 1. - split)
                        .child(new)
                        .child(label(format!("After: {}", after.describe())).right(ui(8.))),
                    line.w(px(1.))
                        .bg(rgb(theme::BORDER))
                        .when(self.swipes, |line| {
                            line.w(px(2.)).bg(rgb(theme::ACCENT)).child(
                                div()
                                    .absolute()
                                    .left(px(-REACH))
                                    .w(px(2. * REACH))
                                    .h_full()
                                    .cursor_col_resize(),
                            )
                        }),
                ]
            }
            (Some(only), None) => vec![self.version(false, only, scale).left_0()],
            (None, Some(only)) => vec![self.version(true, only, scale).left_0()],
            (None, None) => Vec::new(),
        };
        let view = cx.entity();
        div()
            .id("media")
            .flex_1()
            .min_h_0()
            .w_full()
            .relative()
            .overflow_hidden()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::press))
            .on_mouse_move(cx.listener(|this, event, _, cx| this.drag(event, cx)))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::press))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::press))
            .capture_any_mouse_up(cx.listener(|this, _, _, cx| this.release(cx)))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, window, cx| {
                let delta = event.delta.pixel_delta(ui(18.));
                let modifiers = event.modifiers;
                if this.shows_pages() && !modifiers.control && !modifiers.platform {
                    // One notch is three lines.
                    this.scroll_pages(event.delta.pixel_delta(ui(24.)), cx);
                    return;
                }
                if delta.x.abs() > delta.y.abs() {
                    this.moved.x += delta.x;
                    cx.notify();
                } else {
                    // The same way back leads to the same size.
                    let factor = (f32::from(delta.y) * 0.004).exp();
                    this.zoom_by(factor, Some(event.position), window, cx);
                }
            }))
            .on_pinch(cx.listener(|this, event: &PinchEvent, window, cx| {
                let factor = (1. + event.delta).max(0.1);
                this.zoom_by(factor, Some(event.position), window, cx);
            }))
            .child(
                canvas(
                    move |bounds, _, cx| view.update(cx, |view, cx| view.place(bounds, cx)),
                    |_, (), _, _| {},
                )
                .absolute()
                .size_full(),
            )
            // Nothing can be placed before the room for it is known.
            .when(!self.bounds.is_empty(), |stage| stage.children(shown))
            .when(self.shows_pages(), |stage| {
                stage.scrollbar(self.page_bar(), ScrollbarAxis::Vertical)
            })
    }

    fn bar(&self, media: &Media, scale: f32, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let turns = self.shows_model();
        let pages = self.shows_pages();
        let shows = turns || pages || media.versions().any(|version| version.picture().is_some());
        let compares = self.compares() && shows;
        // Each version says it itself otherwise.
        let about = if compares {
            String::new()
        } else {
            media.describe()
        };
        let zoom = self.zoom(scale) * 100.;
        let zoom = match zoom < 9.95 {
            true => format!("{zoom:.1} %"),
            false => format!("{zoom:.0} %"),
        };
        let hint = |text: &'static str| {
            move |window: &mut Window, cx: &mut gpui::App| Tooltip::new(text).build(window, cx)
        };
        div()
            .h(ui(34.))
            .flex_none()
            .px(ui(10.))
            .flex()
            .items_center()
            .gap_2()
            .bg(rgb(theme::PANEL))
            .border_b_1()
            .border_color(rgb(theme::BORDER))
            .child(crate::window::ellipsis(about).text_color(rgb(theme::MUTED)))
            .children(pages.then(|| self.page_controls(cx)).into_iter().flatten())
            .children(compares.then(|| {
                let choose = |swipes| {
                    cx.listener(move |this: &mut Self, _: &_, _: &mut _, cx| {
                        this.swipes = swipes;
                        cx.notify();
                    })
                };
                segments()
                    .child(segment("Side by side", !self.swipes).on_click(choose(false)))
                    .child(segment("Swipe", self.swipes).on_click(choose(true)))
            }))
            .children(turns.then(|| {
                SIDES.iter().fold(segments(), |sides, &(name, side)| {
                    let look = cx.listener(move |this, _, _, cx| this.look_from(side, cx));
                    sides.child(segment(name, self.side == side).on_click(look))
                })
            }))
            .children(shows.then(|| {
                segments()
                    .child(
                        icon_segment("zoom-out", "zoom-out", false)
                            .tooltip(hint("Zoom out (-)"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.zoom_by(0.8, None, window, cx);
                            })),
                    )
                    .child(
                        icon_segment("zoom-in", "zoom-in", false)
                            .tooltip(hint("Zoom in (+)"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.zoom_by(1.25, None, window, cx);
                            })),
                    )
                    .child(
                        segment("Fit", self.zoom.is_none())
                            .tooltip(hint(match pages {
                                true => "Fill the width (0)",
                                false => "Show all of it (0)",
                            }))
                            .on_click(cx.listener(|this, _, _, cx| this.fit(cx))),
                    )
                    .when(!turns, |zooms| {
                        zooms.child(
                            segment("100 %", self.zoom == Some(1.))
                                .tooltip(hint("Show it in its full size (1)"))
                                .on_click(cx.listener(|this, _, _, cx| this.full_size(cx))),
                        )
                    })
            }))
            .children((shows && !turns).then(|| muted(zoom).w(ui(48.)).text_right()))
            .children(media.path.clone().map(open_button))
    }
}

fn open_button(path: PathBuf) -> impl IntoElement {
    let button = icon_segment("open-outside", "external-link", false);
    segments().child(
        button
            .tooltip(|window, cx| Tooltip::new("Open in the default program").build(window, cx))
            .on_click(move |_, _, cx| cx.open_with_system(&path)),
    )
}

impl Render for MediaView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = div()
            .flex_1()
            .min_h_0()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(theme::EDITOR));
        self.draw_models(window, cx);
        self.draw_pages(window, cx);
        let Some(media) = &self.media else {
            return view;
        };
        let is_shown = !media.versions().all(|v| matches!(v.shown, Shown::Nothing));
        let scale = window.scale_factor();
        let view = view.child(self.bar(media, scale, cx));
        if is_shown {
            return view.child(self.stage(media, scale, cx));
        }
        let open = media.path.clone().map(|path| {
            let button = segment("Open in the default program", false);
            segments().child(button.on_click(move |_, _, cx| cx.open_with_system(&path)))
        });
        view.child(
            div()
                .id("media")
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .track_focus(&self.focus)
                .text_color(rgb(theme::MUTED))
                .child(icon(media.kind.icon(), 48., theme::LINE_NUMBER))
                .child(format!("{} cannot be shown here", media.kind.name()))
                .children(open),
        )
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::code::tests::{git, open, settle};
    use crate::window::VersoWindow;
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
    use image::Rgba;
    use std::path::Path;
    use verso_core::RepoPath;

    fn picture(width: u32, height: u32) -> DynamicImage {
        RgbaImage::from_pixel(width, height, Rgba([200, 100, 50, 255])).into()
    }

    fn encoded(width: u32, height: u32, format: ImageFormat) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        let picture = picture(width, height).into_rgb8();
        picture.write_to(&mut bytes, format).unwrap();
        bytes.into_inner()
    }

    pub(crate) fn show(view: &Entity<VersoWindow>, path: &str, cx: &mut VisualTestContext) {
        view.update(cx, |view, cx| view.open_path(&RepoPath::new(path), cx));
        settle(cx);
        settle(cx);
    }

    pub(crate) fn media(
        view: &Entity<VersoWindow>,
        cx: &mut VisualTestContext,
    ) -> Entity<MediaView> {
        view.read_with(cx, |view, _| view.code().media().unwrap().clone())
    }

    pub(crate) fn write(directory: &Path, name: &str, bytes: &[u8]) {
        std::fs::write(directory.join(name), bytes).unwrap();
    }

    #[test]
    fn sizes_are_short() {
        let sizes = [0, 999, 1000, 9_940, 34_400, 999_600, 5_200_000];
        let shown = sizes.map(file_size);
        assert_eq!(
            shown,
            [
                "0 bytes",
                "999 bytes",
                "1.0 KB",
                "9.9 KB",
                "34 KB",
                "1.0 MB",
                "5.2 MB"
            ]
        );
    }

    #[test]
    fn every_kind_of_picture_is_read() {
        for (format, name) in [
            (ImageFormat::Png, "PNG"),
            (ImageFormat::Jpeg, "JPG"),
            (ImageFormat::Gif, "GIF"),
            (ImageFormat::WebP, "WEBP"),
            (ImageFormat::Bmp, "BMP"),
            (ImageFormat::Tiff, "TIFF"),
            (ImageFormat::Tga, "TGA"),
            (ImageFormat::Qoi, "QOI"),
        ] {
            let path = format!("a.{}", name.to_lowercase());
            assert!(is_media(&path));
            let read = Picture::read(&encoded(30, 20, format), &path).unwrap();
            assert_eq!((read.size, &*read.format), (size(30., 20.), name));
            assert!(!read.see_through);
        }
        assert!(Picture::read(b"nothing", "a.png").is_err());
        assert!(is_in_lfs(b"version https://git-lfs.github.com/spec/v1\n"));
    }

    #[test]
    fn the_samples_are_read() {
        let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/media/pictures");
        let read = |name: &str| {
            let bytes = std::fs::read(samples.join(name)).unwrap();
            Picture::read(&bytes, name).unwrap()
        };
        for sample in std::fs::read_dir(&samples).unwrap() {
            let name = sample.unwrap().file_name().into_string().unwrap();
            if !is_svg(&name) {
                assert!(is_media(&name), "{name}");
                read(&name);
            }
        }
        assert_eq!(read("animated.gif").image.frame_count(), 24);
        assert_eq!(read("animated.webp").image.frame_count(), 24);
        assert!(read("chart-transparent.png").see_through);
        // It is stored on its side.
        assert_eq!(read("turned-by-exif.jpg").size, size(640., 400.));
    }

    #[test]
    fn a_picture_is_shrunk_to_what_can_be_drawn() {
        let bytes = encoded(MAX_SIDE + 808, 10, ImageFormat::Png);
        let read = Picture::read(&bytes, "a.png").unwrap();
        assert_eq!(read.size, size(9000., 10.));
        assert_eq!(read.image.size(0).width.0, MAX_SIDE as i32);
    }

    #[gpui::test]
    fn an_old_picture_is_compared_with_the_new_one(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        write(root, "logo.png", &encoded(40, 20, ImageFormat::Png));
        write(root, "same.png", &encoded(10, 10, ImageFormat::Png));
        write(root, "song.mp3", b"ID3\0\0");
        let (view, cx) = open(root, ["old\n", "new\n"], cx);
        write(root, "logo.png", &encoded(80, 60, ImageFormat::Png));
        cx.executor().advance_clock(crate::window::REFRESH);
        settle(cx);

        show(&view, "logo.png", cx);
        let logo = media(&view, cx);
        logo.read_with(cx, |logo, _| {
            let text = logo.media.as_ref().unwrap().describe();
            assert!(logo.compares());
            assert!(text.contains("40 \u{d7} 20") && text.contains("80 \u{d7} 60"));
            // Small pictures are not blown up.
            assert_eq!(logo.zoom(1.), 1.);
        });
        // What is under the mouse stays there.
        let mouse = logo.read_with(cx, |logo, _| logo.bounds.origin + point(px(90.), px(70.)));
        let under = |logo: &MediaView| {
            let room = logo.room();
            let middle = point(room.width / 2., room.height / 2.);
            let from = mouse - logo.bounds.origin - middle - logo.moved;
            from.map(|length| (f32::from(length) / logo.zoom(1.)).round())
        };
        let before = logo.read_with(cx, |logo, _| under(logo));
        logo.update_in(cx, |logo, window, cx| {
            logo.zoom_by(3., Some(mouse), window, cx);
            assert_eq!(under(logo), before);
            logo.fit(cx);
            logo.swipes = true;
            cx.notify();
        });
        settle(cx);

        // The line between them follows the mouse.
        let area = logo.read_with(cx, |logo, _| logo.bounds);
        let none = Modifiers::default();
        cx.simulate_mouse_down(area.center(), MouseButton::Left, none);
        let quarter = point(area.left() + area.size.width / 4., area.center().y);
        cx.simulate_mouse_move(quarter, MouseButton::Left, none);
        cx.simulate_mouse_up(quarter, MouseButton::Left, none);
        logo.read_with(cx, |logo, _| {
            assert!((logo.split - 0.25).abs() < 0.01);
            assert!(logo.dragged.is_none() && logo.zoom.is_none());
        });

        // The view stays as it is when the file changes again.
        write(root, "logo.png", &encoded(90, 60, ImageFormat::Png));
        cx.executor().advance_clock(crate::window::REFRESH);
        settle(cx);
        settle(cx);
        assert_eq!(media(&view, cx), logo);
        logo.read_with(cx, |logo, _| {
            assert!(logo.swipes);
            let text = logo.media.as_ref().unwrap().describe();
            assert!(text.contains("90 \u{d7} 60"));
        });

        show(&view, "same.png", cx);
        media(&view, cx).read_with(cx, |same, _| assert!(!same.compares()));
        show(&view, "song.mp3", cx);
        media(&view, cx).read_with(cx, |song, _| {
            let song = song.media.as_ref().unwrap();
            assert_eq!(
                (song.kind, song.describe()),
                (Kind::Sound, "5 bytes".into())
            );
        });

        // Of a deleted file, the old version is left.
        std::fs::remove_file(root.join("logo.png")).unwrap();
        git(root, &["add", "-A"]);
        cx.executor().advance_clock(crate::window::REFRESH);
        settle(cx);
        show(&view, "logo.png", cx);
        media(&view, cx).read_with(cx, |logo, _| {
            let text = logo.media.as_ref().unwrap().describe();
            assert!(text.starts_with("Deleted file") && !logo.compares());
        });
    }

    #[test]
    fn numbers_are_easy_to_read() {
        let lengths = [0., 0.0125, 2., 12.3456, 120.04, 25400.];
        assert_eq!(
            lengths.map(length),
            ["0", "0.0125", "2", "12.35", "120", "25400"]
        );
        let sizes = [79.94, 30.004, 1312.9, 5.0203, 0.10098].map(rough);
        assert_eq!(sizes, ["79.9", "30", "1313", "5.02", "0.101"]);
        let shown = [7, 1856, 1_234_567].map(thousands);
        assert_eq!(shown, ["7", "1\u{202f}856", "1\u{202f}234\u{202f}567"]);
    }

    #[gpui::test]
    fn a_model_is_turned_and_compared(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let model = |height: f32| {
            let points = format!("v 0 0 0\nv 4 0 0\nv 0 {height} 0\nv 0 0 2\n");
            points + "f 1 3 2\nf 1 2 4\nf 2 3 4\nf 3 1 4\n"
        };
        write(root, "part.obj", model(3.).as_bytes());
        let (view, cx) = open(root, ["old\n", "new\n"], cx);
        write(root, "part.obj", model(6.).as_bytes());
        cx.executor().advance_clock(crate::window::REFRESH);
        settle(cx);
        show(&view, "part.obj", cx);
        settle(cx);

        let part = media(&view, cx);
        let look = |cx: &mut VisualTestContext| {
            part.read_with(cx, |part, _| {
                assert!(part.drawn.pictures.iter().all(Option::is_some));
                part.drawn.look.unwrap()
            })
        };
        part.read_with(cx, |part, _| {
            let text = part.media.as_ref().unwrap().describe();
            assert!(part.compares());
            assert!(text.contains("4 \u{d7} 2 \u{d7} 3, 4 triangles"), "{text}");
            assert!(text.contains("4 \u{d7} 2 \u{d7} 6"), "{text}");
        });
        let first = look(cx);
        assert_eq!((first.view.around, first.view.above), SIDES[0].1);

        // Drag to turn it, and with Shift to move it.
        let from = part.read_with(cx, |part, _| part.bounds.center());
        let to = from + point(px(50.), px(20.));
        for modifiers in [Modifiers::default(), Modifiers::shift()] {
            cx.simulate_mouse_down(from, MouseButton::Left, modifiers);
            cx.simulate_mouse_move(to, MouseButton::Left, modifiers);
            settle(cx);
            assert_eq!(look(cx).samples, 1);
            cx.simulate_mouse_up(to, MouseButton::Left, modifiers);
            settle(cx);
        }
        let second = look(cx);
        assert!((second.view.around - (first.view.around - 0.4)).abs() < 1e-4);
        assert!((second.view.above - (first.view.above + 0.16)).abs() < 1e-4);
        let scale = cx.update(|window, _| window.scale_factor());
        assert_eq!(second.view.middle[0] - first.view.middle[0], 50. * scale);
        assert_eq!(second.samples, 2);

        part.update(cx, |part, cx| part.look_from(SIDES[3].1, cx));
        settle(cx);
        let top = look(cx).view;
        assert_eq!((top.above, top.middle), (FRAC_PI_2, first.view.middle));
    }

    #[gpui::test]
    fn an_svg_is_a_picture_and_text(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let svg = |width| {
            format!(
                "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"24\">\
                 <rect width=\"9\" height=\"9\"/></svg>\n"
            )
        };
        write(directory.path(), "a.svg", svg(24).as_bytes());
        let (view, cx) = open(directory.path(), ["old\n", "new\n"], cx);
        show(&view, "a.svg", cx);
        let shown = |cx: &mut VisualTestContext| {
            view.read_with(cx, |view, cx| {
                let drawn = view.code().page.svg.get()?.read(cx);
                Some((drawn.media.as_ref()?.describe(), drawn.compares()))
            })
        };
        view.read_with(cx, |view, _| assert!(view.code().is_rendered()));
        let (text, compares) = shown(cx).unwrap();
        assert!(text.starts_with("SVG, 24 \u{d7} 24") && !compares, "{text}");

        // A change is shown as text first, and both versions as pictures.
        write(directory.path(), "a.svg", svg(48).as_bytes());
        cx.executor().advance_clock(crate::window::REFRESH);
        settle(cx);
        settle(cx);
        let (text, compares) = shown(cx).unwrap();
        assert!(text.contains("48 \u{d7} 24") && compares, "{text}");
        view.update(cx, |view, cx| view.toggle_rendered(cx));
        settle(cx);
        view.read_with(cx, |view, _| assert!(view.reads_code()));
    }
}
