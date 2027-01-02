//! What a `.vers` file says: what one has, where it is and who wears what.

use crate::cast::{Kind, Look};
use crate::catalog::{Catalog, On, Placed, Slot, fingerprint};
use crate::library::Library;
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// What everybody begins with, so that the shop can be tried at once.
const GIFT: [u64; 2] = [20, 20];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Home {
    pub version: u32,
    pub name: String,
    /// When it began, in seconds since 1970.
    pub began: u64,
    pub timber: u64,
    pub stardust: u64,
    /// How many of each item one has, placed or stored.
    pub owned: BTreeMap<String, u32>,
    pub clothes: BTreeSet<String>,
    /// Buildings that were bought.
    pub buildings: BTreeSet<String>,
    /// What each provider wears.
    pub wardrobe: BTreeMap<String, BTreeMap<Slot, String>>,
    /// What was counted already.
    pub counted: Counted,
    pub achievements: BTreeSet<String>,
    /// What is where, by place.
    pub places: BTreeMap<String, Vec<Placed>>,
    pub exhibits: Vec<Exhibit>,
}

/// What was turned into Timber and Stardust, and what achievements need.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Counted {
    /// Output tokens that are not worth a whole Stardust yet.
    pub tokens_left: u64,
    /// When the last request was made that was counted, in seconds.
    pub tokens_until: u64,
    pub commits: u64,
    /// For each repository, when its last counted commit was written, and
    /// those written at about the same time. The names are fingerprints, see
    /// `name_of`, as people may show or share the file.
    pub repositories: BTreeMap<String, Until>,
    pub most_chats: u64,
    pub commands: u64,
    pub files: u64,
    pub waited: u64,
    pub compactions: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Until {
    /// Those before never count.
    pub from: u64,
    pub time: u64,
    /// When they were written, as commits change their id when they are
    /// rebased. All of them are by the user.
    #[serde(deserialize_with = "times")]
    pub near: BTreeSet<u64>,
}

/// What a repository is called in the file, which does not tell where it is.
pub fn name_of(repository: &str) -> String {
    format!("{:016x}", fingerprint(repository))
}

/// Worlds from before had the address of the author behind each time.
fn times<'de, D: Deserializer<'de>>(from: D) -> Result<BTreeSet<u64>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Time {
        Now(u64),
        Before(String),
    }
    let all = Vec::<Time>::deserialize(from)?;
    let all = all.into_iter().filter_map(|time| match time {
        Time::Now(time) => Some(time),
        Time::Before(text) => text.split(' ').next()?.parse().ok(),
    });
    Ok(all.collect())
}

/// A pull request as a work of art.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Exhibit {
    /// Such as `github.com/owner/repository#12`.
    pub key: String,
    /// The one in the catalog. Kept, so that it never changes.
    pub art: String,
    pub title: String,
    pub about: String,
    pub author: String,
    /// The agent that the description names.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub with: Option<String>,
    pub state: String,
    pub favorite: bool,
    /// Where it is shown, if it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shown: Option<Shown>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Shown {
    pub place: String,
    pub at: [i32; 2],
    #[serde(default)]
    pub turn: u8,
}

impl Default for Home {
    fn default() -> Self {
        Self {
            version: 1,
            name: "Home".into(),
            began: 0,
            timber: GIFT[0],
            stardust: GIFT[1],
            owned: BTreeMap::new(),
            clothes: BTreeSet::new(),
            buildings: BTreeSet::new(),
            wardrobe: BTreeMap::new(),
            counted: Counted::default(),
            achievements: BTreeSet::new(),
            places: BTreeMap::new(),
            exhibits: Vec::new(),
        }
    }
}

/// Something that stands somewhere: an item, or a pull request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Piece {
    Item(usize),
    Exhibit(String),
}

impl Home {
    /// An empty file is a new world. `now` is in seconds since 1970.
    pub fn read(text: &str, catalog: &Catalog, now: u64) -> Result<Self, String> {
        let mut home: Self = toml::from_str(text).map_err(|error| error.to_string())?;
        if home.version > 1 {
            return Err("it was written by a newer Verso".into());
        }
        // Worlds from before had the folders themselves.
        let repositories = std::mem::take(&mut home.counted.repositories);
        let repositories = repositories.into_iter().map(|(name, until)| {
            let is_folder = name.contains(['/', '\\']);
            (if is_folder { name_of(&name) } else { name }, until)
        });
        home.counted.repositories = repositories.collect();
        if home.began == 0 {
            home.began = now;
        }
        for item in catalog.items.iter().filter(|item| item.starter) {
            home.owned.entry(item.id.clone()).or_insert(1);
        }
        for place in &catalog.places {
            if place.price == 0 || home.buildings.contains(&place.id) {
                let starter = || place.starter.clone();
                home.places.entry(place.id.clone()).or_insert_with(starter);
            }
        }
        Ok(home)
    }

    pub fn text(&self) -> String {
        // Fails only for values that TOML cannot have, and there are none.
        toml::to_string(self).unwrap_or_default()
    }

    /// What stands in a place, with the model that it has.
    pub fn pieces(&self, place: &str) -> Vec<(Piece, Placed)> {
        let items = self.places.get(place).into_iter().flatten();
        let items = items.enumerate();
        let mut all: Vec<_> = items
            .map(|(i, item)| (Piece::Item(i), item.clone()))
            .collect();
        for exhibit in &self.exhibits {
            if let Some(shown) = exhibit.shown.as_ref().filter(|shown| shown.place == place) {
                let placed = Placed {
                    item: exhibit.art.clone(),
                    at: shown.at,
                    turn: shown.turn,
                };
                all.push((Piece::Exhibit(exhibit.key.clone()), placed));
            }
        }
        all
    }

    /// How many of an item are not placed anywhere.
    pub fn stored(&self, item: &str) -> u32 {
        let placed = self.places.values().flatten();
        let placed = placed.filter(|placed| placed.item == item).count() as u32;
        let owned = self.owned.get(item).copied().unwrap_or(0);
        owned.saturating_sub(placed)
    }

    pub fn buy_item(&mut self, catalog: &Catalog, id: &str) -> Result<(), String> {
        let item = catalog.item(id).ok_or("There is no such item")?;
        if item.price == 0 {
            return Err("It is not for sale".into());
        }
        pay(&mut self.timber, item.price, "Timber")?;
        *self.owned.entry(id.to_owned()).or_default() += 1;
        Ok(())
    }

    pub fn buy_wear(&mut self, catalog: &Catalog, id: &str) -> Result<(), String> {
        let wear = catalog.wear(id).ok_or("There is no such thing to wear")?;
        if self.clothes.contains(id) {
            return Err("You have it already".into());
        }
        if wear.price == 0 {
            return Err("It is not for sale".into());
        }
        pay(&mut self.stardust, wear.price, "Stardust")?;
        self.clothes.insert(id.to_owned());
        Ok(())
    }

    pub fn buy_building(&mut self, catalog: &Catalog, id: &str) -> Result<(), String> {
        let place = catalog.place(id).ok_or("There is no such building")?;
        if self.places.contains_key(id) {
            return Err("You have it already".into());
        }
        pay(&mut self.timber, place.price, "Timber")?;
        self.buildings.insert(id.to_owned());
        self.places.insert(id.to_owned(), place.starter.clone());
        Ok(())
    }

    /// Everybody of a provider puts it on, or takes off what is there.
    pub fn wear(&mut self, provider: &str, slot: Slot, id: Option<&str>) {
        let worn = self.wardrobe.entry(provider.to_owned()).or_default();
        match id.filter(|id| self.clothes.contains(*id)) {
            Some(id) => worn.insert(slot, id.to_owned()),
            None => worn.remove(&slot),
        };
    }

    /// What everybody of a kind wears, as it is drawn.
    pub fn look(&self, library: &Library, kind: Kind) -> Look {
        let worn = self.wardrobe.get(kind.provider()).into_iter().flatten();
        let worn = worn.filter_map(|(slot, id)| {
            let model = library.model(id)?;
            Some((*slot, model.mesh_for(kind)))
        });
        worn.collect()
    }

    /// Puts an item from the storage somewhere. Whether it fits is for the
    /// room to say.
    pub fn place(&mut self, place: &str, placed: Placed) -> Result<(), String> {
        if self.stored(&placed.item) == 0 {
            return Err("There is none in the storage".into());
        }
        let pieces = self.places.get_mut(place).ok_or("There is no such place")?;
        pieces.push(placed);
        Ok(())
    }

    /// Moves a piece. Nothing happens if it is gone.
    pub fn move_to(&mut self, place: &str, piece: &Piece, to: [i32; 2], turned: u8) {
        match piece {
            Piece::Item(index) => {
                let pieces = self.places.get_mut(place);
                if let Some(placed) = pieces.and_then(|pieces| pieces.get_mut(*index)) {
                    (placed.at, placed.turn) = (to, turned);
                }
            }
            Piece::Exhibit(key) => {
                if let Some(exhibit) = self.exhibits.iter_mut().find(|e| e.key == *key) {
                    exhibit.shown = Some(Shown {
                        place: place.to_owned(),
                        at: to,
                        turn: turned,
                    });
                }
            }
        }
    }

    /// Takes a piece away, into the storage or the album.
    pub fn store(&mut self, catalog: &Catalog, place: &str, piece: &Piece) -> Result<(), String> {
        match piece {
            Piece::Item(index) => {
                let pieces = self.places.get_mut(place).ok_or("There is no such place")?;
                let Some(placed) = pieces.get(*index) else {
                    return Ok(());
                };
                let group = |id: &str| catalog.item(id).and_then(|item| item.group.clone());
                let own = group(&placed.item);
                let others = pieces.iter().enumerate().filter(|(i, _)| i != index);
                let mut others = others.map(|(_, other)| group(&other.item));
                if own.is_some() && !others.any(|other| other == own) {
                    return Err("Something else has to take its place first".into());
                }
                pieces.remove(*index);
            }
            Piece::Exhibit(key) => {
                if let Some(exhibit) = self.exhibits.iter_mut().find(|e| e.key == *key) {
                    exhibit.shown = None;
                }
            }
        }
        Ok(())
    }

    /// Takes in a pull request, or what changed about one. Returns whether it
    /// is new.
    pub fn collect(&mut self, catalog: &Catalog, new: Exhibit) -> bool {
        if let Some(known) = self.exhibits.iter_mut().find(|e| e.key == new.key) {
            (known.title, known.about) = (new.title, new.about);
            (known.author, known.with, known.state) = (new.author, new.with, new.state);
            return false;
        }
        let Some(art) = catalog.art_for(&new.key) else {
            return false;
        };
        self.exhibits.push(Exhibit {
            art: art.id.clone(),
            ..new
        });
        true
    }
}

fn pay(balance: &mut u64, price: u64, currency: &str) -> Result<(), String> {
    let left = balance.checked_sub(price);
    *balance = left.ok_or_else(|| {
        let missing = price - *balance;
        format!("You need {missing} more {currency}")
    })?;
    Ok(())
}

/// The tiles that something takes.
pub fn tiles([x, y]: [i32; 2], size: [i32; 2], turn: u8) -> impl Iterator<Item = [i32; 2]> {
    let [wide, deep] = turned(size, turn);
    (0..wide * deep).map(move |n| [x + n % wide, y + n / wide])
}

/// How large something is once it is turned.
pub fn turned([wide, deep]: [i32; 2], turn: u8) -> [i32; 2] {
    if turn.is_multiple_of(2) {
        [wide, deep]
    } else {
        [deep, wide]
    }
}

/// Whether something in the way matters for both of them.
pub fn collide(one: On, other: On) -> bool {
    match (one, other) {
        (On::Rug, On::Rug) | (On::Wall, On::Wall) => true,
        (On::Rug | On::Wall, _) | (_, On::Rug | On::Wall) => false,
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::catalog;

    #[test]
    fn a_world_is_written_and_read_again() {
        let catalog = catalog(&Default::default()).unwrap();
        let mut home = Home::read("", &catalog, 7).unwrap();
        assert_eq!(home.began, 7);
        assert!(!home.pieces("house").is_empty());
        home.collect(
            &catalog,
            Exhibit {
                key: "github.com/a/b#1".into(),
                title: "Fixes \"this\"".into(),
                ..Exhibit::default()
            },
        );
        let again = Home::read(&home.text(), &catalog, 9).unwrap();
        assert_eq!(again, home);
    }

    #[test]
    fn a_world_from_before_loses_addresses_and_folders() {
        let text = r#"
            [counted.repositories."/home/sam/project"]
            from = 5
            time = 20
            near = ["10 sam@example.com", "20 sam@example.com"]
        "#;
        let home = Home::read(text, &catalog(&Default::default()).unwrap(), 7).unwrap();
        let until = &home.counted.repositories[&name_of("/home/sam/project")];
        assert_eq!((until.from, until.time), (5, 20));
        assert_eq!(until.near, BTreeSet::from([10, 20]));
        assert!(!home.text().contains("sam"));
    }

    #[test]
    fn only_what_is_paid_for_is_there() {
        let catalog = catalog(&Default::default()).unwrap();
        let mut home = Home::read("", &catalog, 7).unwrap();
        let bought = catalog.items.iter().find(|item| item.price > 0).unwrap();
        home.timber = bought.price;
        home.buy_item(&catalog, &bought.id).unwrap();
        assert_eq!((home.timber, home.stardust), (0, GIFT[1]));
        assert!(home.buy_item(&catalog, &bought.id).is_err());
        assert_eq!(home.stored(&bought.id), 1);
        let placed = Placed {
            item: bought.id.clone(),
            at: [8, 8],
            turn: 0,
        };
        home.place("house", placed.clone()).unwrap();
        assert!(home.place("house", placed).is_err());

        // The fire needs a place.
        let pieces = home.pieces("house");
        let hearth = pieces.iter().find(|(_, placed)| placed.item == "hearth");
        let hearth = hearth.unwrap().0.clone();
        assert!(home.store(&catalog, "house", &hearth).is_err());
    }

    #[test]
    fn a_pull_request_keeps_its_art() {
        let catalog = catalog(&Default::default()).unwrap();
        let mut home = Home::read("", &catalog, 7).unwrap();
        let one = |title: &str| Exhibit {
            key: "github.com/a/b#1".into(),
            title: title.into(),
            ..Exhibit::default()
        };
        assert!(home.collect(&catalog, one("Old")));
        home.exhibits[0].favorite = true;
        let art = home.exhibits[0].art.clone();
        assert!(!home.collect(&catalog, one("New")));
        assert_eq!(home.exhibits.len(), 1);
        let kept = &home.exhibits[0];
        assert_eq!(
            (&*kept.title, kept.favorite, &kept.art),
            ("New", true, &art)
        );
    }
}
