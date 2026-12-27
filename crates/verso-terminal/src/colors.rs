//! The colours that programs choose from.

use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};

/// Colours as `0xrrggbb`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Palette {
    pub text: u32,
    pub background: u32,
    /// Black, red, green, yellow, blue, magenta, cyan and white, and then a
    /// brighter one of each.
    pub basic: [u32; 16],
}

fn parts(color: u32) -> Rgb {
    let [_, r, g, b] = color.to_be_bytes();
    Rgb { r, g, b }
}

fn whole(color: Rgb) -> u32 {
    u32::from_be_bytes([0, color.r, color.g, color.b])
}

/// Mixes two colours, with a third of the second one.
fn faint(color: u32, back: u32) -> u32 {
    let (color, back) = (color.to_be_bytes(), back.to_be_bytes());
    let mix = |index| ((u16::from(color[index]) * 2 + u16::from(back[index])) / 3) as u8;
    u32::from_be_bytes(std::array::from_fn(mix))
}

impl Palette {
    /// One of the 256 colours, or of the ones with a name that follow them.
    pub(crate) fn numbered(&self, index: usize) -> Rgb {
        let level = |step: usize| if step == 0 { 0 } else { step as u8 * 40 + 55 };
        match index {
            0..16 => parts(self.basic[index]),
            16..=231 => {
                let index = index - 16;
                Rgb {
                    r: level(index / 36),
                    g: level(index / 6 % 6),
                    b: level(index % 6),
                }
            }
            232..=255 => {
                let grey = (index - 232) as u8 * 10 + 8;
                Rgb {
                    r: grey,
                    g: grey,
                    b: grey,
                }
            }
            // Background and dim background.
            257 | 268 => parts(self.background),
            259..=266 => parts(faint(self.basic[index - 259], self.background)),
            _ => parts(self.text),
        }
    }

    /// What a program asked for. It may have replaced some of the colours.
    pub(crate) fn color(&self, color: Color, replaced: &Colors) -> u32 {
        let index = match color {
            Color::Spec(color) => return whole(color),
            Color::Indexed(index) => usize::from(index),
            Color::Named(name) => name as usize,
        };
        whole(replaced[index].unwrap_or_else(|| self.numbered(index)))
    }

    pub(crate) fn faint(&self, color: u32) -> u32 {
        faint(color, self.background)
    }
}

pub(crate) fn is_background(color: Color) -> bool {
    color == Color::Named(NamedColor::Background)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_are_found_by_number() {
        let palette = Palette {
            text: 0xffffff,
            background: 0,
            basic: std::array::from_fn(|index| index as u32),
        };
        let color = |index| whole(palette.numbered(index));
        assert_eq!(color(9), 9);
        assert_eq!((color(16), color(196), color(231)), (0, 0xff0000, 0xffffff));
        assert_eq!((color(232), color(255)), (0x080808, 0xeeeeee));
        assert_eq!((color(256), color(257)), (0xffffff, 0));
        assert_eq!(palette.faint(0x090909), 0x060606);
    }
}
