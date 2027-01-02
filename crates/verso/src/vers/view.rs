//! A `.vers` file on screen: one of its places with those who are there, and
//! what can be done with it. This keeps it moving while it is seen.
//!
//! Pictures come back from the graphics card and are shown like any other
//! image, as GPUI cannot show our texture. See `verso_vers::Surface`.

use super::collect::TOKENS;
use super::file::{self, Stamp};
use super::panel::{Panel, Shot, WIDTH};
use super::{library, workspaces};
use crate::agent::framed;
use crate::settings;
use crate::theme::{self, rgb, ui};
use crate::times;
use crate::window::{icon, muted, segment, segments};
use crate::workspaces::Resident;
use gpui::{
    AnyElement, App, Bounds, Context, Corners, Entity, FocusHandle, FontWeight, KeyDownEvent,
    MouseButton, MouseMoveEvent, Pixels, Point, Render, RenderImage, SharedString, Stateful, Task,
    Window, canvas, div, point, prelude::*, px, size,
};
use gpui_component::ActiveTheme;
use gpui_component::input::InputState;
use gpui_component::tooltip::Tooltip;
use image::{Frame, RgbaImage};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use verso_vers::{
    Exhibit, Files, Ghost, HOUSE, Home, Kind, Library, Life, Live, Look, Mood, On, Painter, Piece,
    Placed, Room, Seen, Slot, Surface, View, turned,
};

/// Time between two pictures.
const STEP: Duration = Duration::from_millis(33);
/// How long the size has to stay the same before the light is worked out.
const REST: Duration = Duration::from_millis(30);
/// How often the file is looked at, as others can change it.
const LOOK: Duration = Duration::from_secs(2);
/// Larger pictures are stretched, as copying them takes too long.
const MOST_PIXELS: f32 = 4_000_000.;

/// What the light depends on.
#[derive(Clone, Debug, PartialEq)]
struct Wish {
    size: [usize; 2],
    mood: Mood,
    place: String,
    /// Counts up whenever something is moved.
    layout: usize,
}

/// Our connection to the graphics card, and the models in it.
pub(super) struct Card {
    pub surface: Arc<Surface>,
    pub painter: Painter,
    pub library: Arc<Library>,
}

impl Card {
    /// Uses `surface` if there is one already.
    fn new(files: &Files, stamp: u64, surface: Option<Arc<Surface>>) -> Result<Self, String> {
        let library = library(files, stamp)?;
        let surface = match surface {
            Some(surface) => surface,
            None => Arc::new(Surface::new()?),
        };
        let (device, queue) = (surface.device(), surface.queue());
        let painter = Painter::new(device, queue, Surface::FORMAT, &library)?;
        Ok(Self {
            surface,
            painter,
            library,
        })
    }
}

/// How often models and shaders are looked at while somebody works on them.
/// They are read once they stay the same for as long.
const WATCH: Duration = Duration::from_millis(200);

/// How often drawing may fail before we stop trying.
const TRIES: u32 = 3;

/// What is being arranged, and where the mouse has it.
pub(super) struct Held {
    pub placed: Placed,
    /// Where it was taken from. An item from the storage was nowhere.
    pub piece: Option<Piece>,
    /// Why it cannot be there.
    refused: Option<&'static str>,
    in_the_way: Vec<[i32; 2]>,
    /// Whether the mouse has been over the room since.
    seen: bool,
}

impl Held {
    /// Does not show it until the mouse is over the room.
    pub fn hide(&mut self) {
        self.seen = false;
    }
}

pub(crate) struct VersView {
    /// Where the file is.
    pub(super) path: PathBuf,
    pub(super) root: PathBuf,
    pub(super) card: Option<Arc<Card>>,
    failed: u32,
    problem: Option<String>,
    /// Where models and shaders are from, how they were when they were read
    /// last, and when they were looked at last.
    files: Files,
    read: u64,
    saw: u64,
    watching: Option<Task<()>>,
    /// What is wrong with them. Those from before are shown then.
    mistake: Option<SharedString>,
    /// Gets the card and the models.
    preparing: Option<Task<()>>,

    /// What the file says.
    pub(super) home: Option<Home>,
    stamp: Option<Stamp>,
    looked: Option<Instant>,
    looking: Task<()>,
    /// Writes changes one after the other.
    pub(super) writing: Option<Task<()>>,
    /// How many of them are not written yet.
    pub(super) unwritten: usize,

    pub(super) rooms: BTreeMap<String, Room>,
    pub(super) place: String,
    /// The panel is below the picture then.
    pub(super) is_narrow: bool,
    layout: usize,
    life: Life,
    pub(super) who: Vec<Resident>,
    seen: Vec<Seen>,

    world: Option<(Wish, Arc<View>)>,
    /// What is being prepared.
    making: Option<(Wish, Task<()>)>,
    drawing: Option<Task<()>>,
    picture: Option<Arc<RenderImage>>,
    /// Where everything and the picture in it are on screen.
    area: Bounds<Pixels>,
    shown: Bounds<Pixels>,
    began: Instant,
    pub(super) focus: FocusHandle,

    /// Who the mouse or the keys are at.
    hovered: Option<u64>,
    /// The exhibit that the mouse is at.
    hovered_piece: Option<Piece>,
    mouse: Point<Pixels>,
    pub(super) panel: Option<Panel>,
    pub(super) held: Option<Held>,
    /// What somebody has on to see how it looks.
    pub(super) trying: Option<(Kind, Slot, String)>,
    /// Whose clothes are chosen.
    pub(super) dressing: Kind,
    /// The exhibit whose plaque is read.
    pub(super) reading: Option<String>,
    pub(super) search: Option<Entity<InputState>>,
    pub(super) favorites: bool,
    /// What to tell the user, such as what was collected.
    pub(super) note: Option<SharedString>,
    pub(super) collecting: Option<Task<()>>,
    /// Small pictures. `None` if they are being drawn.
    pub(super) shots: HashMap<Shot, Option<Arc<RenderImage>>>,
    pub(super) shooting: Option<Task<()>>,
}

pub(crate) fn is_vers(path: &str) -> bool {
    let extension = path.rsplit_once('.').map(|(_, extension)| extension);
    extension.is_some_and(|extension| extension.eq_ignore_ascii_case("vers"))
}

/// A picture as GPUI shows it. Blue comes first, as it wants that.
pub(super) fn image(pixels: Vec<u8>, size: [usize; 2]) -> Option<Arc<RenderImage>> {
    let [width, height] = size.map(|length| length as u32);
    let picture = RgbaImage::from_raw(width, height, pixels)?;
    Some(Arc::new(RenderImage::new(vec![Frame::new(picture)])))
}

impl VersView {
    pub fn new(root: &Path, path: PathBuf, focus: FocusHandle) -> Self {
        Self {
            // The full one stays as it is.
            path: root.join(path),
            root: root.to_owned(),
            card: None,
            failed: 0,
            problem: None,
            files: Files::new(),
            read: 0,
            saw: 0,
            watching: None,
            mistake: None,
            preparing: None,
            home: None,
            stamp: None,
            looked: None,
            looking: Task::ready(()),
            writing: None,
            unwritten: 0,
            rooms: BTreeMap::new(),
            place: HOUSE.into(),
            is_narrow: false,
            layout: 0,
            life: Life::default(),
            who: Vec::new(),
            seen: Vec::new(),
            world: None,
            making: None,
            drawing: None,
            picture: None,
            area: Bounds::default(),
            shown: Bounds::default(),
            began: Instant::now(),
            focus,
            hovered: None,
            hovered_piece: None,
            mouse: Point::default(),
            panel: None,
            held: None,
            trying: None,
            dressing: Kind::Claudlet,
            reading: None,
            search: None,
            favorites: false,
            note: None,
            collecting: None,
            shots: HashMap::new(),
            shooting: None,
        }
    }

    /// Called with each picture on screen, so that nothing is done for a
    /// world that nobody sees.
    fn place(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        self.area = bounds;
        let beside = self.panel.is_some() && !self.is_narrow;
        let panel = ui(WIDTH);
        let whole = bounds.size.width + if beside { panel } else { px(0.) };
        if self.is_narrow != (whole < panel * 2.) {
            self.is_narrow = !self.is_narrow;
            cx.notify();
        }
        self.watch(window, cx);
        if self.problem.is_some() {
            return;
        }
        if self.card.is_none() {
            self.prepare(window, cx);
            return;
        }
        self.look(cx);
        if self.home.is_none() {
            return;
        }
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
            place: self.place.clone(),
            layout: self.layout,
        };
        if wish.size.contains(&0) {
            return;
        }
        let has = self.world.as_ref().map(|(has, _)| has);
        let makes = self.making.as_ref().map(|(makes, _)| makes);
        if makes.or(has) != Some(&wish) {
            self.make(wish, window, cx);
        }
        self.draw(window, cx);
    }

    fn prepare(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.preparing.is_some() {
            return;
        }
        let files = self.files.clone();
        let card = cx.background_spawn(async move {
            let stamp = files.stamp();
            (stamp, Card::new(&files, stamp, None).map(Arc::new))
        });
        self.preparing = Some(cx.spawn_in(window, async move |this, cx| {
            let (stamp, card) = card.await;
            // Fails only if the file or the window has been closed.
            let _ = this.update(cx, |this, cx| {
                this.preparing = None;
                (this.read, this.saw) = (stamp, stamp);
                match card {
                    Ok(card) => this.card = Some(card),
                    Err(problem) => this.problem = Some(problem),
                }
                cx.notify();
            });
        }));
    }

    /// Reads models and shaders again if somebody has changed them.
    fn watch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.files.can_change() || self.watching.is_some() || self.preparing.is_some() {
            return;
        }
        let (files, read, saw) = (self.files.clone(), self.read, self.saw);
        let surface = self.card.as_ref().map(|card| card.surface.clone());
        let pause = cx.background_executor().timer(WATCH);
        let found = cx.background_spawn(async move {
            pause.await;
            let stamp = files.stamp();
            let is_new = stamp == saw && stamp != read;
            (
                stamp,
                is_new.then(|| Card::new(&files, stamp, surface).map(Arc::new)),
            )
        });
        self.watching = Some(cx.spawn_in(window, async move |this, cx| {
            let (stamp, card) = found.await;
            // Fails only if the file or the window has been closed.
            let _ = this.update_in(cx, |this, window, cx| {
                this.watching = None;
                this.saw = stamp;
                // Looks again, also while there is nothing to draw.
                cx.notify();
                let Some(card) = card else {
                    return;
                };
                this.read = stamp;
                match card {
                    Ok(card) => this.use_card(card, window, cx),
                    Err(mistake) => this.mistake = Some(mistake.trim().to_owned().into()),
                }
            });
        }));
    }

    /// Shows the same world with other models and shaders.
    fn use_card(&mut self, card: Arc<Card>, window: &mut Window, cx: &mut Context<Self>) {
        self.card = Some(card);
        (self.problem, self.mistake, self.failed) = (None, None, 0);
        // The last picture stays until there is a new one.
        (self.world, self.making) = (None, None);
        self.shooting = None;
        for picture in self.shots.drain().filter_map(|(_, picture)| picture) {
            cx.drop_image(picture, Some(window));
        }
        // The rooms are made of the models.
        if let Some(home) = self.home.take() {
            self.use_home(home, cx);
        }
    }

    /// Reads the file if it has changed.
    fn look(&mut self, cx: &mut Context<Self>) {
        let recent = self.looked.is_some_and(|looked| looked.elapsed() < LOOK);
        let Some(card) = self.card.clone().filter(|_| !recent && self.unwritten == 0) else {
            return;
        };
        self.looked = Some(Instant::now());
        let (path, known) = (self.path.clone(), self.stamp);
        let read = cx.background_spawn(async move {
            if known.is_some() && file::stamp(&path) == known {
                return None;
            }
            Some(file::read(&path, &card.library.catalog))
        });
        self.looking = cx.spawn(async move |this, cx| {
            let Some(read) = read.await else {
                return;
            };
            // Fails only if the file has been closed.
            let _ = this.update(cx, |this, cx| {
                match read {
                    Ok((home, stamp)) if this.unwritten == 0 => {
                        this.stamp = stamp;
                        this.use_home(home, cx);
                    }
                    Ok(_) => {}
                    Err(problem) if this.home.is_none() => this.problem = Some(problem),
                    // Somebody is in the middle of writing it.
                    Err(problem) => {
                        this.note = Some(format!("The file cannot be read: {problem}").into());
                    }
                }
                cx.notify();
            });
        });
    }

    /// Shows another state of the world.
    pub(super) fn use_home(&mut self, home: Home, cx: &mut Context<Self>) {
        let Some(card) = &self.card else {
            return;
        };
        let moved = self.home.as_ref().is_none_or(|old| {
            let all = card.library.catalog.places.iter();
            old.places.len() != home.places.len()
                || all.clone().any(|p| old.pieces(&p.id) != home.pieces(&p.id))
        });
        if moved {
            let rooms = home.places.keys().filter_map(|id| {
                let room = Room::new(&card.library, &home, id)?;
                Some((id.clone(), room))
            });
            self.rooms = rooms.collect();
            self.layout += 1;
            if !self.rooms.contains_key(&self.place) {
                self.place = HOUSE.into();
            }
        }
        self.home = Some(home);
        cx.notify();
    }

    /// Changes the world: here at once, and in the file as soon as it can be.
    pub(super) fn change(
        &mut self,
        change: impl Fn(&mut Home) -> Result<(), String> + Send + 'static,
        cx: &mut Context<Self>,
    ) -> bool {
        let (Some(card), Some(mut home)) = (self.card.clone(), self.home.clone()) else {
            return false;
        };
        if let Err(problem) = change(&mut home) {
            self.note = Some(problem.into());
            cx.notify();
            return false;
        }
        self.use_home(home, cx);
        let before = self.writing.take();
        let (path, locks) = (self.path.clone(), locks(cx));
        self.unwritten += 1;
        self.writing = Some(cx.spawn(async move |this, cx| {
            if let Some(before) = before {
                before.await;
            }
            let written = cx.background_spawn(async move {
                file::change(&path, locks.as_deref(), &card.library.catalog, change)
            });
            let written = written.await;
            // Fails only if the file has been closed.
            let _ = this.update(cx, |this, cx| {
                this.unwritten -= 1;
                match written {
                    Ok((home, stamp, ())) if this.unwritten == 0 => {
                        this.stamp = stamp;
                        this.use_home(home, cx);
                    }
                    Ok(_) => {}
                    Err(problem) => {
                        this.note = Some(format!("That was not saved: {problem}").into());
                        // Shows again what is in the file.
                        (this.stamp, this.looked) = (None, None);
                    }
                }
                cx.notify();
            });
        }));
        true
    }

    /// Works out the light.
    fn make(&mut self, wish: Wish, window: &mut Window, cx: &mut Context<Self>) {
        let same_size = self
            .world
            .as_ref()
            .is_some_and(|(has, _)| has.size == wish.size);
        let (Some(card), Some(room)) = (self.card.clone(), self.rooms.get(&self.place)) else {
            return;
        };
        let room = room.clone();
        let without = self.held.as_ref().and_then(|held| held.piece.clone());
        let next = wish.clone();
        let Wish { size, mood, .. } = wish;
        let making = cx.spawn_in(window, async move |this, cx| {
            if !same_size {
                cx.background_executor().timer(REST).await;
            }
            let made = cx.background_spawn(async move {
                let (painter, library) = (&card.painter, &card.library);
                let view = View::new(painter, library, &room, mood, size, without.as_ref());
                view.map(Arc::new)
            });
            let made = made.await;
            // Fails only if the file or the window has been closed.
            let _ = this.update(cx, |this, cx| {
                this.making = None;
                match made {
                    Some(view) => this.world = Some((next, view)),
                    None => this.problem = Some("This place has no model".into()),
                }
                cx.notify();
            });
        });
        self.making = Some((wish, making));
    }

    /// Draws the next picture, unless that is being done.
    fn draw(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.drawing.is_some() {
            return;
        }
        let (Some(card), Some((wish, view))) = (self.card.clone(), &self.world) else {
            return;
        };
        let view = view.clone();
        // For the moment at which it will be seen.
        let time = (self.began.elapsed() + STEP).as_secs_f32();
        let (live, who) = match workspaces(window, cx) {
            Some(workspaces) => workspaces.read(cx).guests(cx),
            None => (Live::default(), Vec::new()),
        };
        self.who = who;
        self.life.go_on(time, &live, &self.rooms);
        let looks = [Kind::Claudlet, Kind::Dot, Kind::Parcel];
        let looks: [Look; 3] = looks.map(|kind| self.look_of(kind, &card.library));
        let Some(room) = self.rooms.get(&wish.place) else {
            return;
        };
        let (mut scene, seen) = self.life.play(&wish.place, room, &looks);
        view.add_moving(&mut scene, time, live.burns);
        if let Some(held) = self.held.as_ref().filter(|held| held.seen) {
            let ghost = Ghost {
                placed: &held.placed,
                fits: held.refused.is_none(),
                in_the_way: &held.in_the_way,
            };
            view.add_ghost(&mut scene, &card.library, &ghost);
        }
        self.seen = seen;
        let flame = self.life.flame(&wish.place);
        let under = rgb(theme::EDITOR);
        let pause = match self.picture {
            Some(_) => cx.background_executor().timer(STEP),
            None => Task::ready(()),
        };
        let drawn = cx.background_spawn(async move {
            let under = [under.r, under.g, under.b];
            let size = view.size();
            let pixels = card.surface.picture(size, |encoder, texture| {
                view.draw(&card.painter, &scene, flame, under, encoder, texture);
            })?;
            let picture = image(pixels, size)?;
            pause.await;
            Some(picture)
        });
        self.drawing = Some(cx.spawn_in(window, async move |this, cx| {
            let drawn = drawn.await;
            // Fails only if the file or the window has been closed.
            let _ = this.update_in(cx, |this, window, cx| {
                this.drawing = None;
                cx.notify();
                let Some(drawn) = drawn else {
                    // The card may have been away. All of it is made again.
                    (this.card, this.world, this.making) = (None, None, None);
                    this.failed += 1;
                    if this.failed == TRIES {
                        this.problem = Some("the graphics card stopped drawing".into());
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

    /// What everybody of a kind has on, also if that is only tried.
    fn look_of(&self, kind: Kind, library: &Library) -> Look {
        let home = self.home.as_ref();
        let mut look = home
            .map(|home| home.look(library, kind))
            .unwrap_or_default();
        if let Some((tried, slot, id)) = &self.trying
            && *tried == kind
            && let Some(model) = library.model(id)
        {
            look.retain(|(worn, _)| worn != slot);
            look.push((*slot, model.mesh_for(kind)));
        }
        look
    }

    /// The pixel of the picture that is under the mouse.
    fn pixel(&self, at: Point<Pixels>) -> Option<[f32; 2]> {
        let (_, view) = self.world.as_ref()?;
        if !self.shown.contains(&at) {
            return None;
        }
        let [width, height] = view.size().map(|length| length as f32);
        let from = at - self.shown.origin;
        Some([
            from.x / self.shown.size.width * width,
            from.y / self.shown.size.height * height,
        ])
    }

    fn mouse_moved(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.mouse = event.position;
        let pixel = self.pixel(event.position);
        if self.held.is_some() {
            if let Some(pixel) = pixel {
                self.carry(pixel);
            }
            cx.notify();
            return;
        }
        let (Some(pixel), Some((_, view)), Some(card)) = (pixel, &self.world, &self.card) else {
            return;
        };
        self.hovered = match self.panel {
            Some(Panel::Decorate) => None,
            _ => view.who_at(&self.seen, pixel),
        };
        let piece = || {
            let room = self.rooms.get(&self.place)?;
            view.piece_at(&card.library, room, pixel)
        };
        self.hovered_piece = match (self.hovered, self.panel) {
            (None, Some(Panel::Decorate)) => piece(),
            // What is only for decoration says nothing.
            (None, _) => piece().filter(|piece| match piece {
                Piece::Exhibit(_) => true,
                Piece::Item(index) => {
                    let room = self.rooms.get(&self.place);
                    let found = room.and_then(|room| room.pieces.get(*index));
                    found.is_some_and(|(_, placed)| !card.library.uses(&placed.item).is_empty())
                }
            }),
            _ => None,
        };
        cx.notify();
    }

    /// Moves what is held to where the mouse is.
    fn carry(&mut self, pixel: [f32; 2]) {
        let (Some(held), Some((_, view)), Some(card)) = (&mut self.held, &self.world, &self.card)
        else {
            return;
        };
        let Some((size, on)) = card.library.catalog.shape(&held.placed.item) else {
            return;
        };
        let old = held.placed.clone();
        if on == On::Wall {
            let (wall, along) = view.wall_at(pixel);
            held.placed.turn = wall;
            let along = along - size[0] / 2;
            held.placed.at = if wall == 0 { [along, 0] } else { [0, along] };
        } else {
            let [x, y] = view.tile_at(pixel);
            let [wide, deep] = turned(size, held.placed.turn);
            held.placed.at = [x - wide / 2, y - deep / 2];
        }
        if old != held.placed || !held.seen {
            held.seen = true;
            self.check();
        }
    }

    /// Finds out whether what is held can stay where it is.
    fn check(&mut self) {
        if let (Some(held), Some(room), Some(card)) =
            (&mut self.held, self.rooms.get(&self.place), &self.card)
        {
            let (library, piece) = (&card.library, held.piece.as_ref());
            held.refused = room.refuses(library, &held.placed, piece);
            held.in_the_way = room.in_the_way(library, &held.placed, piece);
        }
    }

    pub(super) fn turn(&mut self, cx: &mut Context<Self>) {
        let Some(held) = &mut self.held else {
            return;
        };
        let shape = self.card.as_ref();
        let shape = shape.and_then(|card| card.library.catalog.shape(&held.placed.item));
        if let Some((size, on)) = shape
            && on != On::Wall
        {
            // Around its middle.
            let [x, y] = held.placed.at;
            let [wide, deep] = turned(size, held.placed.turn);
            let by = (wide - deep) / 2;
            held.placed.turn = (held.placed.turn + 1) % 4;
            held.placed.at = [x + by, y - by];
            self.check();
        }
        cx.notify();
    }

    /// Takes something to place it.
    pub(super) fn hold(&mut self, placed: Placed, piece: Option<Piece>, cx: &mut Context<Self>) {
        self.held = Some(Held {
            placed,
            seen: piece.is_some(),
            piece,
            refused: None,
            in_the_way: Vec::new(),
        });
        self.panel = Some(Panel::Decorate);
        self.hovered_piece = None;
        self.note = None;
        // Its light goes away with it.
        self.layout += 1;
        self.check();
        cx.notify();
    }

    /// Puts it back where it was.
    pub(super) fn let_go(&mut self, cx: &mut Context<Self>) {
        if self.held.take().is_some() {
            self.layout += 1;
        }
        cx.notify();
    }

    fn put_down(&mut self, cx: &mut Context<Self>) {
        let Some(held) = &self.held else {
            return;
        };
        if let Some(reason) = held.refused {
            self.note = Some(reason.into());
            cx.notify();
            return;
        }
        let Some(Held { placed, piece, .. }) = self.held.take() else {
            return;
        };
        self.note = None;
        let (place, old) = (self.place.clone(), self.home.as_ref());
        let old = old.and_then(|home| found(home, &place, piece.as_ref()?));
        let again = piece.is_none().then(|| placed.clone());
        let done = self.change(
            move |home| match &piece {
                None => home.place(&place, placed.clone()),
                Some(piece) => {
                    let piece = still(home, &place, piece, old.as_ref())?;
                    home.move_to(&place, &piece, placed.at, placed.turn);
                    Ok(())
                }
            },
            cx,
        );
        self.layout += 1;
        // The next one of the same kind, if there is one.
        if let Some(placed) = again.filter(|_| done)
            && self
                .home
                .as_ref()
                .is_some_and(|home| home.stored(&placed.item) > 0)
        {
            self.hold(placed, None, cx);
        }
    }

    /// Puts what is held into the storage, or the album.
    pub(super) fn store(&mut self, cx: &mut Context<Self>) {
        let (Some(held), Some(card)) = (self.held.take(), self.card.clone()) else {
            return;
        };
        self.layout += 1;
        let (Some(piece), place) = (held.piece, self.place.clone()) else {
            cx.notify();
            return;
        };
        let old = self
            .home
            .as_ref()
            .and_then(|home| found(home, &place, &piece));
        self.change(
            move |home| {
                let piece = still(home, &place, &piece, old.as_ref())?;
                home.store(&card.library.catalog, &place, &piece)
            },
            cx,
        );
    }

    fn clicked(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        if self.held.is_some() {
            return self.put_down(cx);
        }
        if self.panel == Some(Panel::Decorate) {
            let pixel = self.pixel(at);
            let piece = self.hovered_piece.clone().filter(|_| pixel.is_some());
            let room = self.rooms.get(&self.place);
            let taken = piece.and_then(|piece| {
                let pieces = room?.pieces.iter();
                pieces.clone().find(|(known, _)| *known == piece).cloned()
            });
            if let Some((piece, placed)) = taken {
                self.hold(placed, Some(piece), cx);
            }
            return;
        }
        if let Some(id) = self.hovered {
            return self.visit(id, window, cx);
        }
        if let Some(Piece::Exhibit(key)) = self.hovered_piece.clone() {
            self.reading = Some(key);
            self.panel = Some(Panel::Album);
            cx.notify();
        }
    }

    /// Goes to the chat of somebody.
    fn visit(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let who = self.who.iter().find(|who| who.guest.id == id);
        let go = who.map(|who| who.go.clone());
        if let (Some(go), Some(workspaces)) = (go, workspaces(window, cx)) {
            // It shows something else then, which must not happen while this is
            // in use.
            window.defer(cx, move |window, cx| {
                workspaces.update(cx, |all, cx| all.go_to_guest(&go, window, cx));
            });
        }
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keys = &event.keystroke;
        if keys.modifiers.control || keys.modifiers.alt || keys.modifiers.platform {
            return;
        }
        match &*keys.key {
            "escape" if self.held.is_some() => self.let_go(cx),
            "escape" if self.reading.is_some() => self.reading = None,
            "escape" if self.panel.is_some() => self.close_panel(cx),
            "r" if self.held.is_some() => self.turn(cx),
            "delete" | "backspace" if self.held.is_some() => self.store(cx),
            // From one to the next, as with the mouse.
            "left" | "right" if !self.seen.is_empty() && self.held.is_none() => {
                let now = self.hovered;
                let index = self.seen.iter().position(|seen| Some(seen.id) == now);
                let last = self.seen.len() - 1;
                let next = match (index, &*keys.key) {
                    (None, _) => 0,
                    (Some(index), "right") if index < last => index + 1,
                    (Some(_), "right") => 0,
                    (Some(index), _) => index.checked_sub(1).unwrap_or(last),
                };
                let next = self.seen[next].clone();
                self.hovered = Some(next.id);
                self.hovered_piece = None;
                if let Some(at) = self.on_screen(next.middle) {
                    self.mouse = at;
                }
            }
            "enter" => match self.hovered {
                Some(id) => self.visit(id, window, cx),
                None => return,
            },
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn on_screen(&self, at: verso_vers::V) -> Option<Point<Pixels>> {
        let (_, view) = self.world.as_ref()?;
        let [x, y] = view.pixel(at);
        let [width, height] = view.size().map(|length| length as f32);
        let size = self.shown.size;
        Some(self.shown.origin + point(size.width * (x / width), size.height * (y / height)))
    }

    pub(super) fn close_panel(&mut self, cx: &mut Context<Self>) {
        self.let_go(cx);
        (self.panel, self.trying, self.reading) = (None, None, None);
        self.hovered_piece = None;
    }

    pub(super) fn open_panel(&mut self, panel: Panel, cx: &mut Context<Self>) {
        let was = self.panel;
        self.close_panel(cx);
        self.note = None;
        if was != Some(panel) {
            self.panel = Some(panel);
        }
    }

    /// Who or what the mouse is at.
    fn card_at_mouse(&self) -> Option<AnyElement> {
        let mut uses = Vec::new();
        let (title, lines): (SharedString, Vec<SharedString>) = match &self.hovered_piece {
            Some(Piece::Exhibit(key)) => {
                let exhibit = self.exhibit(key)?;
                let card = self.card.as_ref()?;
                let art = card.library.catalog.art(&exhibit.art);
                let name = art.map_or("", |art| &*art.name).to_owned();
                (exhibit.title.clone().into(), vec![name.into()])
            }
            Some(Piece::Item(index)) => {
                let room = self.rooms.get(&self.place)?;
                let (_, placed) = room.pieces.get(*index)?;
                let card = self.card.as_ref()?;
                let item = card.library.catalog.item(&placed.item)?;
                uses = card.library.uses(&placed.item);
                (item.name.clone().into(), vec![item.about.clone().into()])
            }
            None => {
                let id = self.hovered?;
                // It may have gone since.
                self.seen.iter().find(|seen| seen.id == id)?;
                let who = self.who.iter().find(|who| who.guest.id == id)?;
                let doing = match who.since {
                    Some(since) => {
                        let long = times::duration(since.elapsed().as_secs());
                        format!("{}, for {long}", who.doing).into()
                    }
                    None => who.doing.clone(),
                };
                (who.title.clone(), vec![doing, who.place.clone()])
            }
        };
        if self.held.is_some() {
            return None;
        }
        const WIDTH: f32 = 280.;
        let from = self.mouse - self.area.origin;
        let (x, y) = (f32::from(from.x), f32::from(from.y));
        let (wide, high) = (
            f32::from(self.area.size.width),
            f32::from(self.area.size.height),
        );
        let card = div()
            .absolute()
            .left(px((x + 16.).min(wide - WIDTH - 8.).max(8.)))
            .w(px(WIDTH))
            .px_3()
            .py_2()
            .flex()
            .flex_col()
            .gap_1()
            .rounded(px(6.))
            .border_1()
            .border_color(rgb(theme::CONTROL_LINE))
            .bg(rgb(theme::PANEL))
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .line_clamp(2)
                    .child(title),
            )
            .children(
                lines
                    .into_iter()
                    .filter(|line| !line.is_empty())
                    .map(|line| {
                        div()
                            .line_clamp(2)
                            .text_color(rgb(theme::MUTED))
                            .child(line)
                    }),
            )
            .children(uses.into_iter().map(|(what, count)| {
                let (name, text) = use_of(what, count);
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_color(rgb(theme::MUTED))
                    .child(icon(name, 14., theme::MUTED))
                    .child(text)
            }));
        // Above the mouse if there is no room below it.
        let card = if y > high * 0.7 {
            card.bottom(px(high - y + 12.))
        } else {
            card.top(px(y + 16.))
        };
        Some(card.into_any_element())
    }

    pub(super) fn exhibit(&self, key: &str) -> Option<&Exhibit> {
        let home = self.home.as_ref()?;
        home.exhibits.iter().find(|exhibit| exhibit.key == key)
    }

    /// What can be done with what is held, and what there is to tell.
    fn footer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let held = self.held.as_ref();
        let note = match held {
            Some(held) if held.seen && held.refused.is_some() => held.refused.map(Into::into),
            Some(_) if self.note.is_none() => Some("Click where it should be".into()),
            None if self.note.is_none() && self.panel == Some(Panel::Decorate) => {
                Some("Click something to move it".into())
            }
            _ => self.note.clone(),
        }?;
        let button = |label: &'static str| framed(segment(label, false));
        let turn = button("Turn (R)").on_click(cx.listener(|this, _, _, cx| this.turn(cx)));
        let store = button("Store (Del)").on_click(cx.listener(|this, _, _, cx| this.store(cx)));
        let cancel = button("Cancel (Esc)").on_click(cx.listener(|this, _, _, cx| this.let_go(cx)));
        let close = framed(segment("OK", false)).on_click(cx.listener(|this, _, _, cx| {
            this.note = None;
            cx.notify();
        }));
        let bar = div()
            .id("vers-footer")
            .occlude()
            .min_w_0()
            .flex()
            .flex_wrap()
            .justify_center()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .rounded(px(6.))
            .border_1()
            .border_color(rgb(theme::CONTROL_LINE))
            .bg(rgb(theme::PANEL))
            .child(div().min_w_0().child(note))
            .when(held.is_some(), |bar| bar.child(turn))
            .when(held.is_some_and(|held| held.piece.is_some()), |bar| {
                bar.child(store)
            })
            .when(held.is_some(), |bar| bar.child(cancel))
            .when(held.is_none() && self.note.is_some(), |bar| {
                bar.child(close)
            });
        let row = div().absolute().bottom_3().left_0().right_0().px_3();
        Some(row.flex().justify_center().child(bar).into_any_element())
    }

    /// The places and what can be done, above the picture.
    fn bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (card, home) = (self.card.as_ref()?, self.home.as_ref()?);
        let places = card.library.catalog.places.iter();
        let places: Vec<_> = places
            .filter(|place| home.places.contains_key(&place.id))
            .collect();
        let tabs = places.iter().map(|place| {
            let count = self.life.count(&place.id);
            let label = match count {
                0 => place.name.clone(),
                _ => format!("{} {count}", place.name),
            };
            let id = place.id.clone();
            segment(label, place.id == self.place).on_click(cx.listener(move |this, _, _, cx| {
                this.place.clone_from(&id);
                this.let_go(cx);
                (this.hovered, this.hovered_piece) = (None, None);
            }))
        });
        let tabs = (places.len() > 1).then(|| segments().children(tabs));
        let panels = Panel::ALL.map(|panel| {
            segment(panel.name(), self.panel == Some(panel))
                .on_click(cx.listener(move |this, _, _, cx| this.open_panel(panel, cx)))
        });
        let is_own = super::own_file(cx).as_ref() == Some(&self.path);
        let collect = match (is_own, &self.collecting) {
            (true, Some(_)) => framed(segment("Collecting\u{2026}", false)),
            (true, None) => framed(segment("Collect", false))
                .on_click(cx.listener(|this, _, window, cx| this.collect(window, cx))),
            // A world that is only looked at earns nothing.
            (false, _) => framed(segment("Make this my world", false)).on_click(cx.listener(
                |this, _, _, cx| {
                    super::use_file(&this.path, cx);
                    cx.notify();
                },
            )),
        };
        let timber = "1 for each of your commits".to_owned();
        let stardust = format!("1 for {},000 tokens that models write", TOKENS / 1000);
        let bar = div()
            .flex_none()
            .px_3()
            .py(ui(6.))
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(rgb(theme::CONTROL_LINE))
            .justify_between()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .max_w_full()
                    .gap_2()
                    .children(tabs)
                    .child(segments().children(panels)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_4()
                    .child(amount("trees", home.timber, "Timber", timber))
                    .child(amount("sparkles", home.stardust, "Stardust", stardust))
                    .child(collect),
            );
        Some(bar.into_any_element())
    }
}

/// The icon and the words for what can be done at furniture.
pub(super) fn use_of(what: &str, count: usize) -> (&'static str, String) {
    let (icon, text) = match what {
        "think" => ("brain", "Thinking"),
        "read" => ("book-open", "Reading and searching"),
        "edit" => ("pencil", "Editing files"),
        "write" => ("message-square", "Writing answers"),
        "command" => ("terminal", "Commands outside the queue"),
        "tend" => ("flame", "Running the queue"),
        "queue" => ("list-ordered", "Waiting in the queue"),
        "rest" => ("bed", "Waiting for a usage limit"),
        "idle" => ("coffee", "Idle"),
        "light" => ("lamp", "Light"),
        _ => ("circle", "Something else"),
    };
    match count {
        0 | 1 => (icon, text.to_owned()),
        _ => (icon, format!("{text}, {count} places")),
    }
}

/// How much there is of a currency, and what it is for.
fn amount(name: &str, much: u64, of: &'static str, from: String) -> Stateful<gpui::Div> {
    let from = SharedString::from(from);
    div()
        .id(of)
        .tooltip(move |window, cx| Tooltip::new(from.clone()).build(window, cx))
        .flex()
        .flex_none()
        .items_center()
        .gap_1()
        .child(icon(name, 14., theme::MUTED))
        .child(format!("{much} {of}"))
}

/// Where the lock for these files is. Tests have none.
pub(super) fn locks(cx: &App) -> Option<PathBuf> {
    Some(
        settings::path(cx)
            .and(dirs::data_local_dir())?
            .join("verso"),
    )
}

fn found(home: &Home, place: &str, piece: &Piece) -> Option<Placed> {
    let pieces = home.pieces(place).into_iter();
    pieces
        .map(|(known, placed)| (known == *piece, placed))
        .find(|(is, _)| *is)
        .map(|(_, p)| p)
}

/// The same piece, also if others were added or removed before it in the file.
fn still(home: &Home, place: &str, piece: &Piece, old: Option<&Placed>) -> Result<Piece, String> {
    let (Piece::Item(_), Some(old)) = (piece, old) else {
        return Ok(piece.clone());
    };
    if found(home, place, piece).as_ref() == Some(old) {
        return Ok(piece.clone());
    }
    let pieces = home.pieces(place).into_iter();
    let same = pieces.filter(|(piece, _)| matches!(piece, Piece::Item(_)));
    let mut same = same.filter(|(_, placed)| placed == old);
    same.next()
        .map(|(piece, _)| piece)
        .ok_or("It was moved elsewhere".into())
}

impl Render for VersView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let problem = self.problem.as_ref();
        let note = match problem {
            Some(problem) => Some(format!("This world cannot be shown: {problem}")),
            None => self
                .picture
                .is_none()
                .then(|| "Lighting the fire".to_owned()),
        };
        let picture = self.picture.clone().filter(|_| problem.is_none());
        let size_of = picture.as_ref().map(|picture| picture.size(0));
        let view = cx.entity();
        let area = canvas(
            move |bounds, window, cx| {
                // All of it is seen, also while the size changes.
                let shown = size_of.map(|pixels| {
                    let (wide, tall) = (pixels.width.0 as f32, pixels.height.0 as f32);
                    let room = bounds.size;
                    let scale = (f32::from(room.width) / wide).min(f32::from(room.height) / tall);
                    let shown = size(px(wide * scale), px(tall * scale));
                    let corner = point(
                        (room.width - shown.width) / 2.,
                        (room.height - shown.height) / 2.,
                    );
                    Bounds::new(bounds.origin + corner, shown)
                });
                view.update(cx, |view, cx| {
                    view.shown = shown.unwrap_or_default();
                    view.place(bounds, window, cx);
                });
                shown
            },
            move |bounds, shown, window, _| {
                if let (Some(picture), Some(shown)) = (picture, shown) {
                    // Fails only if there is no room for the picture on the
                    // graphics card. The next one may fit.
                    let _ =
                        window.paint_image(bounds, shown, Corners::default(), picture, 0, false);
                }
            },
        );
        let points = match &self.hovered_piece {
            Some(Piece::Item(_)) => self.panel == Some(Panel::Decorate),
            Some(Piece::Exhibit(_)) => true,
            None => self.hovered.is_some(),
        };
        let area = div()
            .id("vers-area")
            .debug_selector(|| "vers-area".into())
            .relative()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .when(points && self.held.is_none(), |area| area.cursor_pointer())
            .on_mouse_move(cx.listener(Self::mouse_moved))
            .on_hover(cx.listener(|this, inside: &bool, _, cx| {
                if !inside {
                    (this.hovered, this.hovered_piece) = (None, None);
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| this.turn(cx)),
            )
            .on_click(cx.listener(|this, event: &gpui::ClickEvent, window, cx| {
                this.clicked(event.position(), window, cx);
            }))
            .child(area.size_full())
            .children(self.card_at_mouse())
            .children(self.footer(cx))
            .children(self.mistake.clone().map(|mistake| {
                div()
                    .absolute()
                    .top_3()
                    .left_3()
                    .right_3()
                    .p_3()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(rgb(theme::CONTROL_LINE))
                    .bg(rgb(theme::PANEL))
                    .font_family(theme::code_font())
                    .text_size(ui(12.))
                    .line_clamp(20)
                    .child(mistake)
            }))
            .children(note.map(|note| {
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(muted(note))
            }));
        let panel = self.panel(window, cx);
        div()
            .id("vers")
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .bg(rgb(theme::EDITOR))
            .children(self.bar(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .when(self.is_narrow, |both| both.flex_col())
                    .child(area)
                    .children(panel),
            )
    }
}

#[cfg(test)]
mod tests {
    use crate::code::tests::{open, settle};
    use gpui::TestAppContext;
    use std::path::Path;
    use verso_core::RepoPath;
    use verso_vers::{Files, Home, Placed};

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

    fn copy(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in from.read_dir().unwrap().map(Result::unwrap) {
            let to = to.join(entry.file_name());
            match entry.file_type().unwrap().is_dir() {
                true => copy(&entry.path(), &to),
                false => drop(std::fs::copy(entry.path(), to).unwrap()),
            }
        }
    }

    #[gpui::test]
    fn changed_models_and_shaders_show_at_once(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("home.vers"), "").unwrap();
        let (view, cx) = open(directory.path(), ["old\n", "new\n"], cx);
        view.update(cx, |view, cx| {
            view.open_path(&RepoPath::new("home.vers"), cx)
        });
        settle(cx);
        let house = view.read_with(cx, |view, _| view.code().page.vers.get().unwrap().clone());

        let files = tempfile::tempdir().unwrap();
        let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("../verso-vers");
        for folder in ["models", "shaders"] {
            copy(&from.join(folder), &files.path().join(folder));
        }
        house.update(cx, |house, cx| {
            house.files = Files::from_folder(files.path());
            cx.notify();
        });
        let mut wait = || {
            for _ in 0..6 {
                cx.executor().advance_clock(super::WATCH);
                settle(cx);
            }
            house.read_with(cx, |house, _| {
                let card = house.card.clone().unwrap();
                let name = card.library.catalog.item("bed").unwrap().name.clone();
                (card, name, house.mistake.clone())
            })
        };
        let (first, name, _) = wait();
        assert_eq!(name, "Bed");
        assert!(first.library.files.can_change());

        // A mistake changes nothing but says where it is.
        let shader = files.path().join("shaders/still.wgsl");
        let good = std::fs::read_to_string(&shader).unwrap();
        std::fs::write(&shader, format!("// One\n{{\n{good}")).unwrap();
        let (second, _, mistake) = wait();
        assert!(std::sync::Arc::ptr_eq(&first, &second));
        let mistake = mistake.unwrap();
        assert!(mistake.starts_with("still.wgsl:2:1: "), "{mistake}");

        std::fs::write(&shader, good + "\n").unwrap();
        let catalog = files.path().join("models/catalog.toml");
        let text = std::fs::read_to_string(&catalog).unwrap();
        std::fs::write(&catalog, text.replace("\"Bed\"", "\"Cot\"")).unwrap();
        let (_, name, mistake) = wait();
        assert_eq!((&*name, mistake), ("Cot", None));
        house.read_with(cx, |house, _| assert!(house.world.is_some()));
    }

    #[gpui::test]
    fn what_is_placed_is_written_to_the_file(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("home.vers");
        std::fs::write(&file, "timber = 5").unwrap();
        let (view, cx) = open(directory.path(), ["old\n", "new\n"], cx);
        view.update(cx, |view, cx| {
            view.open_path(&RepoPath::new("home.vers"), cx)
        });
        settle(cx);
        let house = view.read_with(cx, |view, _| view.code().page.vers.get().unwrap().clone());
        cx.executor().advance_clock(super::REST);
        settle(cx);

        let plant = |at| Placed {
            item: "plant".into(),
            at,
            turn: 0,
        };
        let count = |home: &Home| {
            let placed = home.places["house"].iter();
            placed.filter(|placed| placed.item == "plant").count()
        };
        house.update(cx, |house, cx| {
            let catalog = house.card.as_ref().unwrap().library.catalog.clone();
            let buy = move |home: &mut Home| home.buy_item(&catalog, "plant");
            assert!(house.change(buy.clone(), cx));
            // There is not enough for another one.
            assert!(!house.change(buy, cx));

            // The hearth is there.
            let hearth = house.home.as_ref().unwrap().places["house"].iter();
            let hearth = hearth.clone().find(|placed| placed.item == "hearth");
            house.hold(plant(hearth.unwrap().at), None, cx);
            house.put_down(cx);
            let held = house.held.as_ref().unwrap();
            assert!(held.refused.is_some() && !held.in_the_way.is_empty());

            house.hold(plant([14, 14]), None, cx);
            house.put_down(cx);
            assert!(house.held.is_none());
            assert_eq!(count(house.home.as_ref().unwrap()), 1);
        });
        settle(cx);
        let (home, library) = house.read_with(cx, |house, _| {
            let card = house.card.as_ref().unwrap();
            (house.home.clone().unwrap(), card.library.clone())
        });
        let text = std::fs::read_to_string(&file).unwrap();
        let written = Home::read(&text, &library.catalog, 1).unwrap();
        assert_eq!(written, home);
        assert_eq!((written.timber, count(&written)), (1, 1));
    }
}
