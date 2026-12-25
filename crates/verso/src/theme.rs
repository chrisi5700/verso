//! Colours and sizes from the mockups.

use gpui::{App, Hsla, Pixels, Rgba, px, rgb};
use verso_review::BlockKind;
use verso_syntax::Token;

pub const UI_FONT: &str = "Inter";
pub const CODE_FONT: &str = "JetBrains Mono";
pub const CODE_SIZE: Pixels = px(14.);
pub const LINE_HEIGHT: Pixels = px(21.);

pub const CHROME: u32 = 0x2a2c31;
pub const PANEL: u32 = 0x232529;
pub const EDITOR: u32 = 0x1a1b1e;
pub const OLD_CODE: u32 = 0x211d1a;
pub const OLD_HEADING: u32 = 0x2e2620;
pub const BORDER: u32 = 0x17181b;
pub const ROW_LINE: u32 = 0x2f3238;
pub const CONTROL_LINE: u32 = 0x454952;

pub const TEXT: u32 = 0xd9dce1;
pub const MUTED: u32 = 0xa6acb6;
pub const LINE_NUMBER: u32 = 0x858c97;
pub const LINK: u32 = 0x8db9f5;
pub const OLD_TEXT: u32 = 0xd3b8a2;

pub const SELECTED: u32 = 0x2f4668;
pub const HOVERED: u32 = 0x33363c;
pub const PRESSED: u32 = 0x46536a;
pub const CURRENT_CHANGE: u32 = 0x282f3a;
pub const CHANGED_TEXT: u32 = 0x28486e;
pub const CHANGED_OLD_TEXT: u32 = 0x5a3a20;

pub const ADDED: u32 = 0x62c4ab;
pub const REMOVED: u32 = 0xf5a777;
pub const PARTIAL: u32 = 0xe0b050;
pub const ACCENT: u32 = 0x5b9bf0;

pub fn block(kind: BlockKind) -> Rgba {
    rgb(match kind {
        BlockKind::Added => 0x4fb39a,
        BlockKind::Removed => 0xf08a4b,
        BlockKind::Edited => ACCENT,
    })
}

pub fn token(token: Token) -> Rgba {
    rgb(match token {
        Token::Keyword => 0xc99be8,
        Token::Type => 0x79c0cf,
        Token::Literal => 0xc7b07a,
    })
}

/// Gives ready-made components such as menus the same look.
pub fn apply(cx: &mut App) {
    use gpui_component::{Theme, ThemeMode};
    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, |theme| {
        let color = |hex| Hsla::from(rgb(hex));
        theme.font_family = UI_FONT.into();
        theme.mono_font_family = CODE_FONT.into();
        theme.background = color(EDITOR);
        theme.foreground = color(TEXT);
        theme.border = color(CONTROL_LINE);
        theme.popover = color(HOVERED);
        theme.popover_foreground = color(TEXT);
        theme.accent = color(SELECTED);
        theme.accent_foreground = color(TEXT);
        theme.muted_foreground = color(MUTED);
        theme.caret = color(TEXT);
        theme.selection = color(SELECTED);
    });
}
