//! Colours, fonts and sizes. They come from the settings and are read while
//! drawing and by background threads, so they are kept outside the app state.

pub mod built_in;
pub mod file;

use file::Palette;
use gpui::{App, Hsla, Pixels, Rgba, SharedString, Window, px};
use std::path::PathBuf;
use std::sync::RwLock;
use std::sync::atomic::{AtomicU32, Ordering};
use verso_review::BlockKind;
use verso_syntax::Token;

pub const DEFAULT_UI_FONT: &str = "Inter";
pub const DEFAULT_CODE_FONT: &str = "JetBrains Mono";
pub const DEFAULT_UI_SIZE: f32 = 13.;
pub const DEFAULT_CODE_SIZE: f32 = 14.;

/// A colour that depends on the theme.
#[derive(Clone, Copy, Debug)]
pub struct Color(usize);

macro_rules! colors {
    ($($constant:ident $name:literal $dark:literal $light:literal,)+) => {
        colors!(@constants 0usize; $($constant)+);
        /// The name in the settings file, and the dark and light values.
        pub const COLORS: [(&str, u32, u32); [$($name),+].len()] =
            [$(($name, $dark, $light)),+];
    };
    (@constants $index:expr; $constant:ident $($rest:ident)*) => {
        pub const $constant: Color = Color($index);
        colors!(@constants $index + 1; $($rest)*);
    };
    (@constants $index:expr;) => {};
}

colors! {
    CHROME "chrome" 0x2a2c31 0xe9eaed,
    PANEL "panel" 0x232529 0xf3f4f6,
    EDITOR "editor" 0x1a1b1e 0xffffff,
    OLD_CODE "old-code" 0x211d1a 0xfbf5ee,
    OLD_HEADING "old-heading" 0x2e2620 0xf3e6d8,
    BORDER "border" 0x17181b 0xd5d7dc,
    ROW_LINE "row-line" 0x2f3238 0xe4e6ea,
    CONTROL_LINE "control-line" 0x454952 0xc3c7ce,
    TEXT "text" 0xd9dce1 0x1f2328,
    MUTED "muted" 0xa6acb6 0x59616d,
    LINE_NUMBER "line-number" 0x858c97 0x767e8a,
    LINK "link" 0x8db9f5 0x1f5fbf,
    OLD_TEXT "old-text" 0xd3b8a2 0x8a5a33,
    SELECTED "selected" 0x2f4668 0xcfe0f7,
    HOVERED "hovered" 0x33363c 0xe2e5ea,
    PRESSED "pressed" 0x46536a 0xc9d3e3,
    CURRENT_CHANGE "current-change" 0x282f3a 0xeef4fc,
    CHANGED_TEXT "changed-text" 0x28486e 0xbcd8fb,
    CHANGED_OLD_TEXT "changed-old-text" 0x5a3a20 0xf6cfa8,
    ADDED "added" 0x62c4ab 0x1a7f64,
    REMOVED "removed" 0xf5a777 0xb3541e,
    PARTIAL "partial" 0xe0b050 0x9a6b00,
    ACCENT "accent" 0x5b9bf0 0x2f6fd0,
    AGENT "agent" 0xd97757 0xc4633f,
    CODEX "codex" 0x9a9dff 0x4a4fe0,
    CONFLICT "conflict" 0xff8d80 0xc4372b,
    CONFLICT_BACK "conflict-background" 0x43262a 0xfbe3e0,
    UNCOMMITTED "uncommitted" 0x6e4623 0xf6d6b0,
    BAR_ADDED "bar-added" 0x4fb39a 0x3aa588,
    BAR_REMOVED "bar-removed" 0xf08a4b 0xe07a35,
    KEYWORD "keyword" 0xc99be8 0x8a3fb5,
    TYPE "type" 0x79c0cf 0x1c7a8c,
    LITERAL "literal" 0xc7b07a 0x8a6a12,
    COMMENT "comment" 0x858c97 0x68717d,
    NUMBER "number" 0xe39a78 0xa84a1f,
    FUNCTION "function" 0x86b4f2 0x2a5db0,
}

struct Fonts {
    ui: SharedString,
    code: SharedString,
    ui_size: f32,
    code_size: f32,
}

/// What is in force.
struct Current {
    colors: [AtomicU32; COLORS.len()],
    fonts: RwLock<Fonts>,
}

impl Current {
    fn new() -> Self {
        Self {
            colors: std::array::from_fn(|index| AtomicU32::new(COLORS[index].1)),
            fonts: RwLock::new(Fonts {
                ui: DEFAULT_UI_FONT.into(),
                code: DEFAULT_CODE_FONT.into(),
                ui_size: DEFAULT_UI_SIZE,
                code_size: DEFAULT_CODE_SIZE,
            }),
        }
    }
}

#[cfg(not(test))]
fn in_force() -> &'static Current {
    static CURRENT: std::sync::LazyLock<Current> = std::sync::LazyLock::new(Current::new);
    &CURRENT
}

/// Tests run at the same time, each on a thread of its own.
#[cfg(test)]
fn in_force() -> &'static Current {
    thread_local! {
        static CURRENT: &'static Current = Box::leak(Box::new(Current::new()));
    }
    CURRENT.with(|current| *current)
}

fn fonts() -> std::sync::RwLockReadGuard<'static, Fonts> {
    in_force()
        .fonts
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub fn rgb(color: Color) -> Rgba {
    gpui::rgb(in_force().colors[color.0].load(Ordering::Relaxed))
}

/// The colours in force.
pub fn current() -> Palette {
    std::array::from_fn(|index| in_force().colors[index].load(Ordering::Relaxed))
}

/// A length on something that can be zoomed. It is not rounded, so that things
/// keep their distances on the way.
pub fn zoomed(length: f32, zoom: f32) -> Pixels {
    px(length * zoom * fonts().ui_size / DEFAULT_UI_SIZE)
}

/// A length in the interface, which grows and shrinks with its font.
pub fn ui(length: f32) -> Pixels {
    px((length * fonts().ui_size / DEFAULT_UI_SIZE).round())
}

pub fn ui_font() -> SharedString {
    fonts().ui.clone()
}

pub fn code_font() -> SharedString {
    fonts().code.clone()
}

pub fn code_size() -> Pixels {
    px(fonts().code_size)
}

/// The height of a line of code, as it is drawn. Heights are whole pixels of
/// the display, which on a scaled one is not what was asked for, and the
/// difference adds up over the lines of a file.
pub fn line_height(window: &Window) -> Pixels {
    window.pixel_snap(px((fonts().code_size * 1.5).round()))
}

pub fn block(kind: BlockKind) -> Rgba {
    rgb(match kind {
        BlockKind::Added => BAR_ADDED,
        BlockKind::Removed => BAR_REMOVED,
        BlockKind::Edited => ACCENT,
    })
}

pub fn token(token: Token) -> Rgba {
    rgb(match token {
        Token::Keyword => KEYWORD,
        Token::Type => TYPE,
        Token::Literal => LITERAL,
        Token::Comment => COMMENT,
        Token::Number => NUMBER,
        Token::Function => FUNCTION,
        Token::Added => ADDED,
        Token::Removed => REMOVED,
    })
}

/// What the settings say about the look.
#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    pub dark: bool,
    /// The colours of a theme other than Verso's own.
    pub theme: Option<Palette>,
    /// Colours that replace those of the theme, by position in [`COLORS`].
    pub colors: Vec<(usize, u32)>,
    pub ui_font: String,
    pub code_font: String,
    pub ui_size: f32,
    pub code_size: f32,
}

pub fn apply(look: &Look, cx: &mut App) {
    let own = COLORS.map(|(_, dark, light)| if look.dark { dark } else { light });
    for (current, color) in in_force().colors.iter().zip(look.theme.unwrap_or(own)) {
        current.store(color, Ordering::Relaxed);
    }
    for &(index, color) in &look.colors {
        in_force().colors[index].store(color, Ordering::Relaxed);
    }
    *in_force()
        .fonts
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Fonts {
        ui: look.ui_font.clone().into(),
        code: look.code_font.clone().into(),
        ui_size: look.ui_size,
        code_size: look.code_size,
    };

    // Ready-made components such as menus get the same look.
    use gpui_component::{Theme, ThemeMode};
    let mode = if look.dark {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    };
    Theme::change(mode, None, cx);
    Theme::update(cx, |theme| {
        let color = |color| Hsla::from(rgb(color));
        theme.font_family = ui_font();
        theme.mono_font_family = code_font();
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
        theme.muted = color(CHROME);
        theme.input = color(CONTROL_LINE);
        theme.ring = color(ACCENT);
        theme.secondary = color(CHROME);
        theme.secondary_hover = color(HOVERED);
        theme.secondary_active = color(PRESSED);
        theme.secondary_foreground = color(TEXT);
        theme.button_foreground = color(TEXT);
        theme.button_secondary_foreground = color(TEXT);
        theme.scrollbar_thumb = color(CONTROL_LINE);
        theme.scrollbar_thumb_hover = color(LINE_NUMBER);
        theme.link = color(LINK);
        theme.link_hover = color(LINK);
        theme.table = color(EDITOR);
        theme.table_even = color(EDITOR);
        theme.table_hover = color(PANEL);
        theme.table_head = color(CHROME);
        theme.table_head_foreground = color(TEXT);
        // Code in answers looks like code in files.
        let style = |color: Color| {
            let value = in_force().colors[color.0].load(Ordering::Relaxed);
            serde_json::json!({ "color": format!("#{value:06x}") })
        };
        let syntax = serde_json::json!({
            "keyword": style(KEYWORD),
            "boolean": style(KEYWORD),
            "type": style(TYPE),
            "string": style(LITERAL),
            "comment": style(COMMENT),
            "comment_doc": style(COMMENT),
            "number": style(NUMBER),
            "function": style(FUNCTION),
            "tag": style(KEYWORD),
            "attribute": style(TYPE),
        });
        if let Ok(syntax) = serde_json::from_value(syntax) {
            let mut highlight = (*theme.highlight_theme).clone();
            highlight.style.syntax = syntax;
            theme.highlight_theme = highlight.into();
        }
    });
}

/// Ready-made components measure in multiples of this.
pub fn set_component_scale(window: &mut Window) {
    window.set_rem_size(ui(15.));
}
