//! What there is to have, from `models/catalog.toml`.

use serde::Deserialize;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Catalog {
    #[serde(rename = "place")]
    pub places: Vec<PlaceInfo>,
    #[serde(rename = "item")]
    pub items: Vec<Item>,
    #[serde(rename = "wear")]
    pub wears: Vec<Wear>,
    #[serde(rename = "art")]
    pub arts: Vec<Art>,
}

/// A building that is shown by itself.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlaceInfo {
    pub id: String,
    pub name: String,
    /// Only what its name and what it is used for do not say.
    #[serde(default)]
    pub about: String,
    /// In Timber. Free places are there from the beginning.
    #[serde(default)]
    pub price: u64,
    pub tiles: [i32; 2],
    #[serde(default)]
    pub yard: i32,
    /// What is in it at first.
    #[serde(default)]
    pub starter: Vec<Placed>,
}

/// An item or a work of art, and where it is.
#[derive(Clone, Debug, PartialEq, Deserialize, serde::Serialize)]
pub struct Placed {
    pub item: String,
    /// The tile in its corner that is nearest to 0.
    pub at: [i32; 2],
    /// How many quarters it is turned. 0 has its back to the wall at the left,
    /// and 1 to the one at the right.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub turn: u8,
}

fn is_zero(turn: &u8) -> bool {
    *turn == 0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum On {
    Floor,
    /// Flat on the floor, so that others can be on it.
    Rug,
    Wall,
    /// Outside on the grass.
    Yard,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Item {
    pub id: String,
    pub name: String,
    /// Only what its name and what it is used for do not say.
    #[serde(default)]
    pub about: String,
    /// In Timber. What costs nothing is not for sale.
    #[serde(default)]
    pub price: u64,
    pub size: [i32; 2],
    pub on: On,
    /// Of those in the same group, one always has to be there.
    #[serde(default)]
    pub group: Option<String>,
    /// Whether everybody has one from the beginning.
    #[serde(default)]
    pub starter: bool,
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Deserialize, serde::Serialize,
)]
#[serde(rename_all = "lowercase")]
pub enum Slot {
    Head,
    Face,
    Neck,
    Body,
}

impl Slot {
    pub const ALL: [Self; 4] = [Self::Head, Self::Face, Self::Neck, Self::Body];

    pub fn name(self) -> &'static str {
        match self {
            Self::Head => "Head",
            Self::Face => "Face",
            Self::Neck => "Neck",
            Self::Body => "Body",
        }
    }
}

/// Something that all agents of a provider put on.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wear {
    pub id: String,
    pub name: String,
    /// Only what its name and what it is used for do not say.
    #[serde(default)]
    pub about: String,
    /// In Stardust. What costs nothing is not for sale.
    #[serde(default)]
    pub price: u64,
    pub slot: Slot,
}

/// What a pull request can become.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Art {
    pub id: String,
    pub name: String,
    pub family: String,
    #[serde(default)]
    pub rare: bool,
    pub size: [i32; 2],
    pub on: On,
}

/// FNV-1a, which is the same everywhere and forever.
pub(crate) fn fingerprint(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

impl Catalog {
    pub fn read(text: &str) -> Result<Self, String> {
        toml::from_str(text).map_err(|error| format!("catalog.toml: {error}"))
    }

    pub fn place(&self, id: &str) -> Option<&PlaceInfo> {
        self.places.iter().find(|place| place.id == id)
    }

    pub fn item(&self, id: &str) -> Option<&Item> {
        self.items.iter().find(|item| item.id == id)
    }

    pub fn wear(&self, id: &str) -> Option<&Wear> {
        self.wears.iter().find(|wear| wear.id == id)
    }

    pub fn art(&self, id: &str) -> Option<&Art> {
        self.arts.iter().find(|art| art.id == id)
    }

    /// How much room something takes, and what it is on.
    pub fn shape(&self, id: &str) -> Option<([i32; 2], On)> {
        let item = self.item(id).map(|item| (item.size, item.on));
        item.or_else(|| self.art(id).map(|art| (art.size, art.on)))
    }

    /// The work of art for this key. It is always the same one, as long as
    /// the catalog does not change.
    pub fn art_for(&self, key: &str) -> Option<&Art> {
        let hash = fingerprint(key);
        // One in eight is rare.
        let rare = hash >> 40 & 7 == 0;
        let mut of_kind: Vec<_> = self.arts.iter().filter(|art| art.rare == rare).collect();
        if of_kind.is_empty() {
            of_kind = self.arts.iter().collect();
        }
        let count = of_kind.len() as u64;
        (count > 0).then(|| of_kind[((hash ^ hash >> 32) % count) as usize])
    }
}
