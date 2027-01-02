//! What is beside the picture: the storage, the shop, the wardrobe and the
//! album of pull requests.

use super::collect::{self, EARNED, Gain};
use super::file;
use super::view::{VersView, image, locks, use_of};
use crate::agent::framed;
use crate::theme::{self, rgb, ui};
use crate::usage;
use crate::window::{count, icon, segment, segments};
use gpui::{
    AnyElement, Context, FontWeight, RenderImage, SharedString, Stateful, Window, div, img,
    prelude::*, px, relative,
};
use gpui_component::input::{Input, InputState};
use gpui_component::tooltip::Tooltip;
use std::sync::Arc;
use verso_github::Hub;
use verso_vers::{Exhibit, Home, Kind, Look, Piece, Placed, Preview, View};

pub(super) const WIDTH: f32 = 352.;
/// How large a small picture is, in pixels of the screen.
const SHOT: usize = 208;
/// The colour behind them.
const UNDER: theme::Color = theme::EDITOR;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Panel {
    Decorate,
    Shop,
    Wardrobe,
    Album,
}

impl Panel {
    pub const ALL: [Self; 4] = [Self::Decorate, Self::Shop, Self::Wardrobe, Self::Album];

    pub fn name(self) -> &'static str {
        match self {
            Self::Decorate => "Decorate",
            Self::Shop => "Shop",
            Self::Wardrobe => "Wardrobe",
            Self::Album => "Album",
        }
    }
}

/// What a small picture is of: an item, a work of art or a building, or clothes
/// on somebody.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Shot {
    id: String,
    on: Option<Kind>,
    under: u32,
}

fn action(label: impl Into<SharedString>, can: bool) -> Stateful<gpui::Div> {
    let button = framed(segment(label, false)).justify_center();
    match can {
        true => button,
        false => button.text_color(rgb(theme::MUTED)).cursor_default(),
    }
}

fn title(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .pt_2()
        .font_weight(FontWeight::SEMIBOLD)
        .child(text.into())
}

fn small(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_size(ui(12.))
        .text_color(rgb(theme::MUTED))
        .child(text.into())
}

/// The text of a card, if it has one. It keeps the button at the bottom.
fn filling(text: impl Into<SharedString>) -> gpui::Div {
    let text = text.into();
    div()
        .flex_1()
        .children((!text.is_empty()).then(|| small(text)))
}

/// Cards, two in a row.
fn grid(cards: impl IntoIterator<Item = AnyElement>) -> gpui::Div {
    div().grid().grid_cols(2).gap_2().children(cards)
}

impl VersView {
    /// A small picture, once it has been drawn.
    fn shot(&mut self, id: &str, on: Option<Kind>, cx: &mut Context<Self>) -> AnyElement {
        let under = rgb(UNDER);
        let shot = Shot {
            id: id.to_owned(),
            on,
            under: u32::from(under),
        };
        let picture = self.shots.entry(shot).or_default().clone();
        if picture.is_none() {
            self.shoot(cx);
        }
        div()
            .w_full()
            .h(ui(104.))
            .flex()
            .items_center()
            .justify_center()
            .children(picture.map(|picture| img(picture).size(ui(104.))))
            .into_any_element()
    }

    /// Draws the small pictures that are missing.
    fn shoot(&mut self, cx: &mut Context<Self>) {
        let Some(card) = self.card.clone().filter(|_| self.shooting.is_none()) else {
            return;
        };
        self.shooting = Some(cx.spawn(async move |this, cx| {
            loop {
                let next = this.update(cx, |this, _| {
                    let mut waiting = this.shots.iter().filter(|(_, done)| done.is_none());
                    let next = waiting.next().map(|(shot, _)| shot.clone());
                    if next.is_none() {
                        this.shooting = None;
                    }
                    next
                });
                // Or the file has been closed.
                let Ok(Some(shot)) = next else {
                    return;
                };
                let (card, wanted) = (card.clone(), shot.clone());
                let drawn = cx.background_spawn(async move { draw(&card, &wanted) });
                let drawn = drawn.await;
                let done = this.update(cx, |this, cx| {
                    match drawn {
                        Some(picture) => drop(this.shots.insert(shot, Some(picture))),
                        // Or it would be tried forever.
                        None => drop(this.shots.remove(&shot)),
                    }
                    cx.notify();
                });
                if done.is_err() {
                    return;
                }
            }
        }));
    }

    pub(super) fn panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let panel = self.panel?;
        let home = self.home.clone()?;
        let content = match panel {
            Panel::Decorate => self.storage(&home, cx),
            Panel::Shop => self.shop(&home, cx),
            Panel::Wardrobe => self.wardrobe(&home, cx),
            Panel::Album => match self.reading.clone() {
                Some(key) => self.plaque(&key, cx)?,
                None => self.album(&home, window, cx),
            },
        };
        let panel = div()
            .id("vers-panel")
            .flex_none()
            .map(|panel| match self.is_narrow {
                true => panel.w_full().h(relative(0.6)).border_t_1(),
                false => panel.w(ui(WIDTH)).h_full().border_l_1(),
            })
            .p_3()
            .overflow_y_scroll()
            .border_color(rgb(theme::CONTROL_LINE))
            .bg(rgb(theme::PANEL))
            .flex()
            .flex_col()
            .gap_2()
            .child(content);
        Some(panel.into_any_element())
    }

    /// A card with a small picture.
    fn card(
        &mut self,
        id: &str,
        on: Option<Kind>,
        name: &str,
        chosen: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<gpui::Div> {
        let edge = if chosen {
            theme::ACCENT
        } else {
            theme::CONTROL_LINE
        };
        let library = self.card.as_ref().map(|card| card.library.clone());
        let uses = library.iter().flat_map(|library| library.uses(id));
        let uses = uses.map(|(what, count)| {
            let (name, text) = use_of(what, count);
            let text = SharedString::from(text);
            div()
                .id(name)
                .flex_none()
                .tooltip(move |window, cx| Tooltip::new(text.clone()).build(window, cx))
                .child(icon(name, 14., theme::MUTED))
        });
        let uses: Vec<_> = uses.collect();
        div()
            .id(SharedString::from(format!("card-{id}")))
            .min_w_0()
            .p_2()
            .flex()
            .flex_col()
            .gap_1()
            .rounded(px(6.))
            .border_1()
            .border_color(rgb(edge))
            .bg(rgb(UNDER))
            .child(self.shot(id, on, cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(div().flex_1().min_w_0().truncate().child(name.to_owned()))
                    .children(uses),
            )
    }

    /// What is not placed anywhere.
    fn storage(&mut self, home: &Home, cx: &mut Context<Self>) -> AnyElement {
        let Some(card) = self.card.clone() else {
            return div().into_any_element();
        };
        let catalog = &card.library.catalog;
        let held = self.held.as_ref().filter(|held| held.piece.is_none());
        let held = held.map(|held| held.placed.item.clone());
        let mut cards = Vec::new();
        for item in &catalog.items {
            let stored = home.stored(&item.id);
            if stored == 0 {
                continue;
            }
            let name = match stored {
                1 => item.name.clone(),
                _ => format!("{} \u{00d7}{stored}", item.name),
            };
            let chosen = held.as_ref() == Some(&item.id);
            let id = item.id.clone();
            let one = self.card(&item.id, None, &name, chosen, cx);
            let one = one
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.take(&id, None, cx);
                }));
            cards.push(one.into_any_element());
        }
        let mut exhibits = Vec::new();
        for exhibit in home
            .exhibits
            .iter()
            .filter(|exhibit| exhibit.shown.is_none())
        {
            exhibits.push(self.exhibit_card(exhibit, true, cx));
        }
        let nothing = cards
            .is_empty()
            .then(|| small("Everything you have is placed."));
        let art = (!exhibits.is_empty()).then(|| title("Pull requests"));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(title("Storage"))
            .children(nothing)
            .child(grid(cards))
            .children(art)
            .child(grid(exhibits))
            .into_any_element()
    }

    /// Takes something from the storage or the album to place it.
    fn take(&mut self, item: &str, piece: Option<Piece>, cx: &mut Context<Self>) {
        self.let_go(cx);
        let placed = Placed {
            item: item.to_owned(),
            at: [0, 0],
            turn: 0,
        };
        self.reading = None;
        self.hold(placed, piece.clone(), cx);
        // It is nowhere until the mouse has it.
        if let Some(held) = &mut self.held {
            held.hide();
        }
    }

    fn shop(&mut self, home: &Home, cx: &mut Context<Self>) -> AnyElement {
        let Some(card) = self.card.clone() else {
            return div().into_any_element();
        };
        let catalog = &card.library.catalog;
        let mut items = Vec::new();
        for item in catalog.items.iter().filter(|item| item.price > 0) {
            let owned = home.owned.get(&item.id).copied().unwrap_or(0);
            let id = item.id.clone();
            let can = home.timber >= item.price;
            let buy = action(format!("Buy for {} Timber", item.price), can);
            let buy = buy.when(can, |buy| {
                buy.on_click(cx.listener(move |this, _, _, cx| {
                    let (Some(card), bought) = (this.card.clone(), id.clone()) else {
                        return;
                    };
                    let done = this.change(
                        move |home| home.buy_item(&card.library.catalog, &bought),
                        cx,
                    );
                    if done {
                        this.take(&id, None, cx);
                    }
                }))
            });
            let about = match owned {
                0 => item.about.clone(),
                owned if item.about.is_empty() => format!("You have {owned}"),
                owned => format!("You have {owned}. {}", item.about),
            };
            let one = self.card(&item.id, None, &item.name, false, cx);
            let one = one.child(filling(about)).child(buy);
            items.push(one.into_any_element());
        }
        let mut buildings = Vec::new();
        for place in catalog.places.iter().filter(|place| place.price > 0) {
            let id = place.id.clone();
            let has = home.places.contains_key(&place.id);
            let can = !has && home.timber >= place.price;
            let buy = match has {
                true => action("Yours", false),
                false => action(format!("Buy for {} Timber", place.price), can),
            };
            let buy = buy.when(can, |buy| {
                buy.on_click(cx.listener(move |this, _, _, cx| {
                    let (Some(card), bought) = (this.card.clone(), id.clone()) else {
                        return;
                    };
                    let done = this.change(
                        move |home| home.buy_building(&card.library.catalog, &bought),
                        cx,
                    );
                    if done {
                        this.place.clone_from(&id);
                    }
                }))
            });
            let one = self.card(&place.id, None, &place.name, false, cx);
            let one = one.child(filling(place.about.clone())).child(buy);
            buildings.push(one.into_any_element());
        }
        let mut earned = Vec::new();
        for (id, why) in EARNED {
            let item = catalog.item(id).map(|item| (item.name.clone(), None));
            let wear = || {
                let wear = catalog.wear(id)?;
                Some((wear.name.clone(), Some(Kind::Claudlet)))
            };
            let Some((name, on)) = item.or_else(wear) else {
                continue;
            };
            let has = home.achievements.contains(id);
            let one = self.card(id, on, &name, false, cx);
            let one = one.child(filling(why));
            let one = one.child(small(if has { "Yours" } else { "Not yet" }));
            earned.push(one.into_any_element());
        }
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(title("Buildings"))
            .child(grid(buildings))
            .child(title("Furniture and garden"))
            .child(grid(items))
            .child(title("Achievement rewards"))
            .child(grid(earned))
            .into_any_element()
    }

    fn wardrobe(&mut self, home: &Home, cx: &mut Context<Self>) -> AnyElement {
        let Some(card) = self.card.clone() else {
            return div().into_any_element();
        };
        let kind = self.dressing;
        let who = |kind: Kind| match kind {
            Kind::Dot => "Codex",
            _ => "Claude",
        };
        let kinds = Kind::PROVIDERS.map(|one| {
            segment(who(one), one == kind).on_click(cx.listener(move |this, _, _, cx| {
                (this.dressing, this.trying) = (one, None);
                cx.notify();
            }))
        });
        let worn = home.wardrobe.get(kind.provider());
        let mut cards = Vec::new();
        for wear in &card.library.catalog.wears {
            let has = home.clothes.contains(&wear.id);
            if !has && wear.price == 0 {
                continue;
            }
            let on = worn.and_then(|worn| worn.get(&wear.slot)) == Some(&wear.id);
            let tries = self
                .trying
                .as_ref()
                .is_some_and(|(_, _, id)| *id == wear.id);
            let (id, slot) = (wear.id.clone(), wear.slot);
            let mut one = self.card(&wear.id, Some(kind), &wear.name, on || tries, cx);
            one = one.child(filling(wear.about.clone()));
            one = if has {
                let button = action(if on { "Take off" } else { "Put on" }, true);
                one.child(button.on_click(cx.listener(move |this, _, _, cx| {
                    this.trying = None;
                    let id = id.clone();
                    this.change(
                        move |home| {
                            home.wear(kind.provider(), slot, (!on).then_some(&*id));
                            Ok(())
                        },
                        cx,
                    );
                })))
            } else {
                let can = home.stardust >= wear.price;
                let bought = wear.id.clone();
                let buy = action(format!("Buy for {} Stardust", wear.price), can);
                let buy = buy.when(can, |buy| {
                    buy.on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        let (Some(card), id) = (this.card.clone(), bought.clone()) else {
                            return;
                        };
                        this.trying = None;
                        this.change(
                            move |home| {
                                home.buy_wear(&card.library.catalog, &id)?;
                                home.wear(kind.provider(), slot, Some(&id));
                                Ok(())
                            },
                            cx,
                        );
                    }))
                });
                // Everybody has it on until something else is clicked.
                one.child(buy)
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.trying = match tries {
                            true => None,
                            false => Some((kind, slot, id.clone())),
                        };
                        cx.notify();
                    }))
            };
            cards.push(one.into_any_element());
        }
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().flex().child(segments().children(kinds)))
            .child(small("Click something to try it on."))
            .child(grid(cards))
            .into_any_element()
    }

    fn exhibit_card(
        &mut self,
        exhibit: &Exhibit,
        place: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (key, art) = (exhibit.key.clone(), exhibit.art.clone());
        let id = format!("exhibit-{key}");
        let number = key.rsplit('/').next().unwrap_or(&key).to_owned();
        div()
            .id(SharedString::from(id))
            .min_w_0()
            .p_2()
            .flex()
            .flex_col()
            .gap_1()
            .rounded(px(6.))
            .border_1()
            .border_color(rgb(theme::CONTROL_LINE))
            .bg(rgb(UNDER))
            .cursor_pointer()
            .child(self.shot(&exhibit.art, None, cx))
            .child(div().line_clamp(2).child(exhibit.title.clone()))
            .child(
                small(number)
                    .flex()
                    .items_center()
                    .gap_1()
                    .children(exhibit.favorite.then(|| icon("star", 12., theme::ACCENT))),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if place {
                    this.take(&art, Some(Piece::Exhibit(key.clone())), cx);
                } else {
                    this.reading = Some(key.clone());
                    cx.notify();
                }
            }))
            .into_any_element()
    }

    fn album(&mut self, home: &Home, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let search = self.search.get_or_insert_with(|| {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
            // It is asked with every picture, so nothing has to be done.
            cx.observe(&input, |_, _, cx| cx.notify()).detach();
            input
        });
        let wanted = search.read(cx).value().trim().to_lowercase();
        let search = Input::new(search).h(ui(26.));
        let mut all: Vec<_> = home.exhibits.iter().collect();
        all.retain(|exhibit| {
            let text = format!("{} {}", exhibit.title, exhibit.key).to_lowercase();
            (exhibit.favorite || !self.favorites) && text.contains(&wanted)
        });
        let mut cards = Vec::new();
        for exhibit in all {
            cards.push(self.exhibit_card(exhibit, false, cx));
        }
        let favorites =
            framed(segment("Favorites", self.favorites)).on_click(cx.listener(|this, _, _, cx| {
                this.favorites = !this.favorites;
                cx.notify();
            }));
        let nothing = match home.exhibits.is_empty() {
            true => {
                "Collect makes a work of art of every pull request that you have opened in \
                     this repository."
            }
            false => "Nothing like that is here.",
        };
        let nothing = cards.is_empty().then(|| small(nothing));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(search))
                    .child(favorites),
            )
            .children(nothing)
            .child(grid(cards))
            .into_any_element()
    }

    /// All there is to read about a pull request.
    fn plaque(&mut self, key: &str, cx: &mut Context<Self>) -> Option<AnyElement> {
        let exhibit = self.exhibit(key)?.clone();
        let card = self.card.clone()?;
        let catalog = &card.library.catalog;
        let art = catalog.art(&exhibit.art)?;
        let rare = if art.rare { ", rare" } else { "" };
        let kind = format!("{} \u{00b7} {}{rare}", art.name, art.family);
        let name = key.split_once('/').map_or(key, |(_, name)| name).to_owned();
        let by = match &exhibit.with {
            Some(with) => format!("{}, by {} with {with}", exhibit.state, exhibit.author),
            None => format!("{}, by {}", exhibit.state, exhibit.author),
        };
        let shown = exhibit
            .shown
            .as_ref()
            .and_then(|shown| catalog.place(&shown.place));
        let place = match shown {
            Some(place) => format!("Shown in the {}", place.name.to_lowercase()),
            None => "Not shown anywhere".to_owned(),
        };
        let back = framed(segment("Back to the album", false));
        let back = back.on_click(cx.listener(|this, _, _, cx| {
            this.reading = None;
            cx.notify();
        }));
        let (one, other, art_id) = (key.to_owned(), key.to_owned(), art.id.clone());
        let favorite = exhibit.favorite;
        let star =
            framed(segment("Favorite", favorite)).on_click(cx.listener(move |this, _, _, cx| {
                let key = one.clone();
                this.change(
                    move |home| {
                        let known = home.exhibits.iter_mut().find(|e| e.key == key);
                        if let Some(known) = known {
                            known.favorite = !favorite;
                        }
                        Ok(())
                    },
                    cx,
                );
            }));
        let put = framed(segment(
            if shown.is_some() { "Move" } else { "Place" },
            false,
        ));
        let put = put.on_click(cx.listener(move |this, _, _, cx| {
            this.take(&art_id, Some(Piece::Exhibit(other.clone())), cx);
        }));
        let address = collect::address(&exhibit);
        let open = framed(segment("Open", false));
        let open = open.on_click(move |_, _, cx| cx.open_url(&address));
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(div().flex().child(back))
                .child(
                    div()
                        .p_2()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(rgb(theme::CONTROL_LINE))
                        .bg(rgb(UNDER))
                        .child(self.shot(&exhibit.art, None, cx)),
                )
                .child(title(exhibit.title.clone()).text_size(ui(15.)))
                .child(small(kind))
                .child(small(name))
                .child(small(by))
                .child(small(place))
                .child(div().flex().gap_2().child(put).child(star).child(open))
                .child(div().pt_2().child(exhibit.about.clone()))
                .into_any_element(),
        )
    }

    /// Turns what the user did since the last time into what they can spend.
    pub(super) fn collect(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let (Some(card), Some(home)) = (self.card.clone(), self.home.clone()) else {
            return;
        };
        let (path, root, locks) = (self.path.clone(), self.root.clone(), locks(cx));
        let history = usage::history(cx);
        let chats = self
            .who
            .iter()
            .filter(|who| who.guest.parent.is_none() && who.guest.kind != Kind::Parcel);
        let chats = chats.count() as u64;
        let found = cx.background_spawn(async move {
            let hub = Hub::new(&root);
            let found = collect::find(&root, &hub, history.as_ref(), chats, &home);
            let catalog = &card.library.catalog;
            let changed = file::change(&path, locks.as_deref(), catalog, |home| {
                Ok(collect::add(home, catalog, &found, file::now()))
            });
            changed.map(|(home, _, gain)| (home, gain, found.problem))
        });
        self.note = None;
        self.collecting = Some(cx.spawn(async move |this, cx| {
            let found = found.await;
            // Fails only if the file has been closed.
            let _ = this.update(cx, |this, cx| {
                this.collecting = None;
                this.note = Some(match found {
                    Ok((home, gain, problem)) => {
                        // A change that is not written yet reads it again.
                        if this.unwritten == 0 {
                            this.use_home(home, cx);
                        }
                        said(&gain, problem.as_deref()).into()
                    }
                    Err(problem) => format!("Nothing was collected: {problem}").into(),
                });
                cx.notify();
            });
        }));
        cx.notify();
    }
}

/// What was collected, for the user.
fn said(gain: &Gain, problem: Option<&str>) -> String {
    let mut parts = Vec::new();
    if gain.timber > 0 {
        parts.push(format!("{} Timber", gain.timber));
    }
    if gain.stardust > 0 {
        parts.push(format!("{} Stardust", gain.stardust));
    }
    if gain.pulls > 0 {
        parts.push(count(gain.pulls, "pull request"));
    }
    parts.extend(gain.earned.iter().cloned());
    let mut text = match parts.is_empty() {
        true => "Nothing new since the last time.".to_owned(),
        false => format!("New: {}.", parts.join(", ")),
    };
    if let Some(problem) = problem {
        text.push(' ');
        text.push_str(problem);
    }
    text
}

fn draw(card: &super::view::Card, shot: &Shot) -> Option<Arc<RenderImage>> {
    let library = &card.library;
    let look: Look;
    let what = match shot.on {
        None => Preview::Thing(&shot.id),
        Some(kind) => {
            let slot = library.catalog.wear(&shot.id)?.slot;
            look = vec![(slot, library.model(&shot.id)?.mesh_for(kind))];
            Preview::Worn(kind, &look)
        }
    };
    let size = [SHOT; 2];
    let (view, scene) = View::preview(&card.painter, library, what, size)?;
    let under = gpui::rgba(shot.under);
    let under = [under.r, under.g, under.b];
    let pixels = card.surface.picture(size, |encoder, texture| {
        view.draw(&card.painter, &scene, 1., under, encoder, texture);
    })?;
    image(pixels, size)
}
