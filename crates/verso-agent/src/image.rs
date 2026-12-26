use serde::{Deserialize, Serialize};
use std::ops::Range;
use std::path::PathBuf;

const START: &str = "[Pasted Image #";

/// A picture that belongs to a conversation. It is sent with every message
/// whose text has its name in it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Image {
    pub number: u32,
    /// A PNG or JPEG file.
    pub file: PathBuf,
}

impl Image {
    pub fn name(&self) -> String {
        Self::name_of(self.number)
    }

    pub(crate) fn name_of(number: u32) -> String {
        format!("{START}{number}]")
    }
}

/// Where a text names pictures, and their numbers.
pub fn image_names(text: &str) -> impl Iterator<Item = (Range<usize>, u32)> {
    text.match_indices(START).filter_map(|(at, start)| {
        let (number, _) = text[at + start.len()..].split_once(']')?;
        let end = at + start.len() + number.len() + 1;
        let is_number = number.bytes().all(|byte| byte.is_ascii_digit());
        Some((at..end, number.parse().ok().filter(|_| is_number)?))
    })
}
