//! Themes made for Visual Studio Code, read from their JSON files.
//!
//! They have hundreds of colours, for parts that are not here, and often leave
//! out some that are. So only the few that give a theme its character are
//! read, and the shades between them are mixed.

use super::*;
use serde_json::Value;
use std::path::Path;

/// A value for each of [`COLORS`].
pub type Palette = [u32; COLORS.len()];

#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    /// For one from a file, that of the file without the ending.
    pub name: String,
    pub dark: bool,
    pub colors: Palette,
}

impl Theme {
    pub fn colour(&self, colour: Color) -> u32 {
        self.colors[colour.0]
    }
}

/// How many files may include each other.
const MOST_INCLUDED: usize = 8;

/// The least contrast of text, and of signs and lines that mean something.
const FOR_TEXT: f32 = 4.5;
const FOR_SIGNS: f32 = 3.;

/// The files in a folder that may be themes.
pub fn files_in(folder: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let files = entries.map(|entry| entry.path());
    let mut files: Vec<_> = files
        .filter(|path| {
            let extension = path.extension().and_then(|extension| extension.to_str());
            matches!(extension, Some("json" | "jsonc"))
        })
        .collect();
    files.sort();
    files
}

pub fn read(path: &Path) -> Result<Theme, String> {
    let mut parts = Vec::new();
    let mut next = Some(path.to_owned());
    while let Some(path) = next.take() {
        if parts.len() == MOST_INCLUDED {
            return Err("includes too many other files".into());
        }
        let text = std::fs::read_to_string(&path)
            .map_err(|error| format!("could not be read: {}: {error}", path.display()))?;
        let part: Value = serde_json::from_str(&plain_json(&text))
            .map_err(|error| format!("is not valid JSON: {error}"))?;
        let folder = path.parent().unwrap_or(Path::new(""));
        next = part["include"].as_str().map(|other| folder.join(other));
        parts.push(part);
    }
    // What includes a file goes before what is in it.
    parts.reverse();
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    parse(&name, &parts).ok_or_else(|| "is not a Visual Studio Code theme".into())
}

/// Later parts replace what is in earlier ones.
fn parse(name: &str, parts: &[Value]) -> Option<Theme> {
    let listed = |key: &str| {
        let values = parts.iter().rev().map(|part| &part["colors"][key]);
        values.filter_map(Value::as_str).find_map(hex)
    };
    let is_theme = |part: &Value| part["colors"].is_object() || part["tokenColors"].is_array();
    if !parts.iter().any(is_theme) {
        return None;
    }
    let says_light = parts.iter().rev().find_map(|part| part["type"].as_str());
    let says_light = says_light.is_some_and(|kind| kind.contains("light"));
    let default = |color: Color| {
        let (_, dark, light) = COLORS[color.0];
        if says_light { light } else { dark }
    };
    let editor = listed("editor.background").map_or(default(EDITOR), |(color, _)| color);
    let dark = is_dark(editor);
    let get = |keys: &[&str]| {
        let (color, alpha) = keys.iter().find_map(|key| listed(key))?;
        Some(mix(editor, color, alpha))
    };
    let far = if dark { 0xffffff } else { 0x000000 };
    let text = get(&["editor.foreground", "foreground"]).unwrap_or(mix(editor, far, 0.85));
    let text = readable(text, editor, FOR_TEXT, far);
    let sign =
        |keys: &[&str], other: u32| readable(get(keys).unwrap_or(other), editor, FOR_SIGNS, text);

    let link = readable(
        get(&["textLink.foreground"]).unwrap_or(default(LINK)),
        editor,
        FOR_TEXT,
        text,
    );
    let accent = sign(
        &[
            "button.background",
            "activityBarBadge.background",
            "progressBar.background",
        ],
        link,
    );
    let added = [
        "gitDecoration.addedResourceForeground",
        "terminal.ansiGreen",
    ];
    let added = sign(&added, default(ADDED));
    let removed = [
        "gitDecoration.deletedResourceForeground",
        "terminal.ansiRed",
    ];
    let removed = sign(&removed, default(REMOVED));
    let conflict = ["editorError.foreground", "errorForeground"];
    let conflict = sign(&conflict, default(CONFLICT));
    let token = |scopes: &[&str]| {
        let color = scopes.iter().find_map(|scope| scoped(parts, scope));
        color.map_or(text, |(color, alpha)| mix(editor, color, alpha))
    };

    let basis = Basis {
        editor,
        panel: get(&["sideBar.background"]).unwrap_or(mix(editor, text, 0.04)),
        text,
        link,
        accent,
        added,
        removed,
        partial: sign(
            &["editorWarning.foreground", "terminal.ansiYellow"],
            default(PARTIAL),
        ),
        conflict,
        code: [
            token(&["keyword.control", "keyword", "storage.type", "storage"]),
            token(&["entity.name.type", "support.type", "support.class"]),
            token(&["string.quoted"]),
            token(&["comment.line"]),
            token(&["constant.numeric"]),
            token(&["entity.name.function", "support.function"]),
        ],
    };
    let mut theme = basis.theme(name);
    for (color, key) in [
        (BAR_ADDED, "editorGutter.addedBackground"),
        (BAR_REMOVED, "editorGutter.deletedBackground"),
    ] {
        if let Some(value) = get(&[key]) {
            theme.colors[color.0] = value;
        }
    }
    Some(theme)
}

/// The colours that give a theme its character. The others are mixed from them.
pub(super) struct Basis {
    pub editor: u32,
    pub panel: u32,
    pub text: u32,
    pub link: u32,
    pub accent: u32,
    pub added: u32,
    pub removed: u32,
    pub partial: u32,
    pub conflict: u32,
    /// Keywords, types, strings, comments, numbers and functions.
    pub code: [u32; 6],
}

/// Has everything but code stand out enough from the background.
pub(super) fn readable_basis(basis: Basis) -> Basis {
    let Basis { editor, text, .. } = basis;
    let far = if is_dark(editor) { 0xffffff } else { 0x000000 };
    let text = readable(text, editor, FOR_TEXT, far);
    let sign = |color| readable(color, editor, FOR_SIGNS, text);
    Basis {
        text,
        link: readable(basis.link, editor, FOR_TEXT, text),
        accent: sign(basis.accent),
        added: sign(basis.added),
        removed: sign(basis.removed),
        partial: sign(basis.partial),
        conflict: sign(basis.conflict),
        ..basis
    }
}

fn is_dark(editor: u32) -> bool {
    luminance(editor) < 0.18
}

impl Basis {
    pub fn theme(self, name: &str) -> Theme {
        let Self {
            editor,
            panel,
            text,
            link,
            accent,
            added,
            removed,
            partial,
            conflict,
            code: [keyword, kind, literal, comment, number, function],
        } = self;
        let dark = is_dark(editor);
        let quiet = |part| readable(mix(text, editor, part), editor, FOR_TEXT, text);
        let edge = mix(editor, 0x000000, if dark { 0.25 } else { 0.12 });
        let mut colors = COLORS.map(|(_, own, light)| if dark { own } else { light });
        for (color, value) in [
            (EDITOR, editor),
            (TEXT, text),
            (PANEL, panel),
            (CHROME, mix(editor, text, 0.09)),
            (OLD_CODE, mix(editor, removed, 0.06)),
            (OLD_HEADING, mix(editor, removed, 0.14)),
            (OLD_TEXT, mix(text, removed, 0.35)),
            (BORDER, edge),
            (ROW_LINE, mix(editor, text, 0.12)),
            (CONTROL_LINE, mix(editor, text, 0.24)),
            (MUTED, quiet(0.3)),
            (LINE_NUMBER, quiet(0.45)),
            (LINK, link),
            (SELECTED, mix(editor, accent, 0.3)),
            (HOVERED, mix(editor, text, 0.13)),
            (PRESSED, mix(mix(editor, text, 0.16), accent, 0.2)),
            (CURRENT_CHANGE, mix(editor, accent, 0.1)),
            (CHANGED_TEXT, mix(editor, accent, 0.35)),
            (CHANGED_OLD_TEXT, mix(editor, removed, 0.35)),
            (ADDED, added),
            (REMOVED, removed),
            (PARTIAL, partial),
            (ACCENT, accent),
            (CONFLICT, conflict),
            (CONFLICT_BACK, mix(editor, conflict, 0.2)),
            (UNCOMMITTED, mix(editor, removed, 0.4)),
            (BAR_ADDED, added),
            (BAR_REMOVED, removed),
            (KEYWORD, keyword),
            (TYPE, kind),
            (LITERAL, literal),
            (COMMENT, comment),
            (NUMBER, number),
            (FUNCTION, function),
        ] {
            colors[color.0] = value;
        }
        Theme {
            name: name.to_owned(),
            dark,
            colors,
        }
    }
}

/// The colour for a kind of code. The most exact rule wins, and of several the
/// last. Rules that also ask what is around it are left out.
fn scoped(parts: &[Value], wanted: &str) -> Option<(u32, f32)> {
    let rules = parts
        .iter()
        .filter_map(|part| part["tokenColors"].as_array());
    let mut best = None;
    for rule in rules.flatten() {
        let Some(color) = rule["settings"]["foreground"].as_str().and_then(hex) else {
            continue;
        };
        let scopes = match &rule["scope"] {
            Value::String(scopes) => scopes.split(',').collect(),
            Value::Array(scopes) => scopes.iter().filter_map(Value::as_str).collect(),
            _ => Vec::new(),
        };
        for scope in scopes.into_iter().map(str::trim) {
            let rest = wanted.strip_prefix(scope);
            let fits = rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('.'));
            if fits && !scope.is_empty() && best.is_none_or(|(length, _)| scope.len() >= length) {
                best = Some((scope.len(), color));
            }
        }
    }
    best.map(|(_, color)| color)
}

/// Theme files may have comments and commas after the last item.
fn plain_json(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    // A comma that is only kept if something follows it.
    let mut comma = false;
    let mut rest = text.trim_start_matches('\u{feff}');
    while let Some(c) = rest.chars().next() {
        if rest.starts_with("//") {
            rest = rest.find('\n').map_or("", |end| &rest[end..]);
            continue;
        }
        if rest.starts_with("/*") {
            rest = rest[2..].find("*/").map_or("", |end| &rest[end + 4..]);
            continue;
        }
        if c == ',' {
            comma = true;
            rest = &rest[1..];
            continue;
        }
        if !c.is_whitespace() && std::mem::take(&mut comma) && !matches!(c, '}' | ']') {
            plain.push(',');
        }
        let length = if c == '"' {
            string_length(rest)
        } else {
            c.len_utf8()
        };
        plain.push_str(&rest[..length]);
        rest = &rest[length..];
    }
    plain
}

/// How long the string at the start is, with its quotes.
fn string_length(text: &str) -> usize {
    let mut escaped = false;
    for (at, byte) in text.bytes().enumerate().skip(1) {
        match byte {
            _ if escaped => escaped = false,
            b'\\' => escaped = true,
            b'"' => return at + 1,
            _ => {}
        }
    }
    text.len()
}

/// Reads `#rgb`, `#rgba`, `#rrggbb` and `#rrggbbaa` as a colour and how opaque
/// it is.
fn hex(text: &str) -> Option<(u32, f32)> {
    let digits = text.trim().strip_prefix('#')?;
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let long = match digits.len() {
        3 | 4 => digits.chars().flat_map(|digit| [digit, digit]).collect(),
        6 | 8 => digits.to_owned(),
        _ => return None,
    };
    let color = u32::from_str_radix(&long[..6], 16).ok()?;
    let alpha = match &long[6..] {
        "" => 255,
        alpha => u8::from_str_radix(alpha, 16).ok()?,
    };
    Some((color, f32::from(alpha) / 255.))
}

fn channels(color: u32) -> [f32; 3] {
    [16, 8, 0].map(|shift| (color >> shift & 0xff) as f32)
}

/// Goes a part of the way from one colour to another.
fn mix(from: u32, to: u32, part: f32) -> u32 {
    let (from, to) = (channels(from), channels(to));
    let mixed = from.iter().zip(to).map(|(a, b)| a + (b - a) * part);
    mixed.fold(0, |color, channel| color << 8 | channel.round() as u32)
}

/// How bright a colour looks, from 0 to 1, as defined for the web.
fn luminance(color: u32) -> f32 {
    let [red, green, blue] = channels(color).map(|channel| match channel / 255. {
        dark @ ..0.04045 => dark / 12.92,
        light => ((light + 0.055) / 1.055).powf(2.4),
    });
    0.2126 * red + 0.7152 * green + 0.0722 * blue
}

pub(super) fn contrast(a: u32, b: u32) -> f32 {
    let (a, b) = (luminance(a) + 0.05, luminance(b) + 0.05);
    a.max(b) / a.min(b)
}

/// Moves a colour towards another until it stands out enough.
fn readable(color: u32, back: u32, least: f32, towards: u32) -> u32 {
    let steps = (0..=10).map(|step| mix(color, towards, step as f32 / 10.));
    let mut steps = steps.skip_while(|color| contrast(*color, back) < least);
    steps.next().unwrap_or(towards)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_theme_with_comments_and_an_included_file_is_read() {
        let folder = tempfile::tempdir().unwrap();
        let base = r##"{
            "colors": { "editor.background": "#002b36", "editor.foreground": "#123" },
            "tokenColors": [
                { "scope": "comment", "settings": { "foreground": "#586e75" } },
                { "scope": "keyword", "settings": { "foreground": "#859900" } }
            ]
        }"##;
        let theme = r##"{
            // A comment, and "quotes" in it
            "include": "./base.json", /* , */
            "colors": { "button.background": "#ff000080", "x": "// no, comment\"," },
            "tokenColors": [
                { "scope": ["string", "keyword.control"], "settings": { "foreground": "#abc" }, },
                { "scope": "a entity.name.function", "settings": { "foreground": "#ffffff" } },
            ],
        }"##;
        std::fs::write(folder.path().join("base.json"), base).unwrap();
        std::fs::write(folder.path().join("mine.json"), theme).unwrap();
        std::fs::write(folder.path().join("other.txt"), "").unwrap();
        assert_eq!(files_in(folder.path()).len(), 2);

        let theme = read(&folder.path().join("mine.json")).unwrap();
        let get = |color: Color| theme.colors[color.0];
        assert_eq!((theme.name.as_str(), theme.dark), ("mine", true));
        assert_eq!(get(EDITOR), 0x002b36);
        assert_eq!(get(COMMENT), 0x586e75);
        assert_eq!((get(KEYWORD), get(LITERAL)), (0xaabbcc, 0xaabbcc));
        // It has no rule for these by themselves.
        assert_eq!(get(FUNCTION), get(TEXT));
        // Its text could not be read on its background.
        for text in [TEXT, MUTED, LINE_NUMBER, LINK] {
            assert!(contrast(get(text), get(EDITOR)) >= FOR_TEXT);
        }
        assert!(contrast(get(ACCENT), get(EDITOR)) >= FOR_SIGNS);
    }

    #[test]
    fn other_files_are_refused() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.json");
        for text in ["{", "{}", "[1]", r#"{ "include": "a.json" }"#] {
            std::fs::write(&path, text).unwrap();
            assert!(read(&path).is_err(), "{text}");
        }
        assert!(read(&folder.path().join("none.json")).is_err());
    }

    #[test]
    fn light_themes_are_told_by_their_background() {
        let theme = serde_json::json!({ "colors": { "editor.background": "#fdf6e3" } });
        let theme = parse("a", &[theme]).unwrap();
        assert!(!theme.dark);
        assert!(contrast(theme.colors[TEXT.0], theme.colors[EDITOR.0]) >= FOR_TEXT);
    }

    #[test]
    fn the_built_in_colours_can_be_read() {
        for (name, dark, light) in COLORS {
            let is_text = ["text", "muted", "line-number", "link", "comment"].contains(&name);
            let is_code = ["keyword", "type", "literal", "number", "function"].contains(&name);
            if is_text || is_code {
                let (_, dark_back, light_back) = COLORS[EDITOR.0];
                assert!(contrast(dark, dark_back) >= FOR_TEXT, "{name}, dark");
                assert!(contrast(light, light_back) >= 4., "{name}, light");
            }
        }
    }
}
