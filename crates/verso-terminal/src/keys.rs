//! What keys and the mouse are to a program in a terminal. It follows xterm.

use alacritty_terminal::term::TermMode;

/// The modifier keys that are held.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Held {
    pub control: bool,
    pub alt: bool,
    pub shift: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    Press,
    Release,
    Move,
}

/// Something that was done with the mouse, in rows and columns from zero.
#[derive(Clone, Copy, Debug)]
pub struct Mouse {
    pub what: What,
    /// The one that is held while the mouse moves, if any.
    pub button: Option<Button>,
    pub row: usize,
    pub column: usize,
    pub held: Held,
}

/// The bytes for a key, unless it is text or means nothing. `text` is what it
/// would type.
pub fn encode(key: &str, text: Option<&str>, held: Held, mode: TermMode) -> Option<Vec<u8>> {
    let number = 1 + u8::from(held.shift) + 2 * u8::from(held.alt) + 4 * u8::from(held.control);
    // Keys that end with a letter, and those that end with a tilde.
    let letter = |letter: char, single: &str| match number {
        1 => format!("\x1b{single}{letter}"),
        _ => format!("\x1b[1;{number}{letter}"),
    };
    let arrow = if mode.contains(TermMode::APP_CURSOR) {
        "O"
    } else {
        "["
    };
    let tilde = |code: u8| match number {
        1 => format!("\x1b[{code}~"),
        _ => format!("\x1b[{code};{number}~"),
    };
    let alt = if held.alt { "\x1b" } else { "" };
    let named = match key {
        "up" => letter('A', arrow),
        "down" => letter('B', arrow),
        "right" => letter('C', arrow),
        "left" => letter('D', arrow),
        "home" => letter('H', arrow),
        "end" => letter('F', arrow),
        "f1" => letter('P', "O"),
        "f2" => letter('Q', "O"),
        "f3" => letter('R', "O"),
        "f4" => letter('S', "O"),
        "insert" => tilde(2),
        "delete" => tilde(3),
        "pageup" => tilde(5),
        "pagedown" => tilde(6),
        "f5" => tilde(15),
        "f6" => tilde(17),
        "f7" => tilde(18),
        "f8" => tilde(19),
        "f9" => tilde(20),
        "f10" => tilde(21),
        "f11" => tilde(23),
        "f12" => tilde(24),
        "enter" => format!("{alt}\r"),
        "escape" => format!("{alt}\x1b"),
        "tab" if held.shift => "\x1b[Z".into(),
        "tab" => format!("{alt}\t"),
        "backspace" if held.control => format!("{alt}\x08"),
        "backspace" => format!("{alt}\x7f"),
        _ => String::new(),
    };
    if !named.is_empty() {
        return Some(named.into_bytes());
    }
    let written = text.and_then(|text| text.chars().next());
    let typed = match key {
        "space" => ' ',
        _ => {
            let mut letters = key.chars();
            letters.next().filter(|_| letters.next().is_none())?
        }
    };
    if held.control {
        // AltGr, which Windows reports as both.
        if held.alt && written.is_some_and(|c| !c.is_control() && c != typed) {
            return None;
        }
        let byte = match typed {
            'a'..='z' | 'A'..='Z' => typed.to_ascii_lowercase() as u8 - b'a' + 1,
            ' ' | '@' | '2' => 0,
            '[' | '3' => 27,
            '\\' | '4' => 28,
            ']' | '5' => 29,
            '^' | '6' => 30,
            '_' | '/' | '-' | '7' => 31,
            '?' | '8' => 127,
            _ => return None,
        };
        let mut bytes = alt.as_bytes().to_vec();
        bytes.push(byte);
        return Some(bytes);
    }
    // On a Mac this key writes other letters.
    if held.alt && !cfg!(target_os = "macos") {
        let letter = match written.filter(|c| !c.is_control()) {
            Some(letter) => letter,
            None if held.shift => typed.to_ascii_uppercase(),
            None => typed,
        };
        return Some(format!("\x1b{letter}").into_bytes());
    }
    None
}

/// Pasted text cannot end the marks around it, which keep a shell from
/// running it at once.
pub fn paste(text: &str, mode: TermMode) -> String {
    let text = text.replace("\r\n", "\n").replace('\n', "\r");
    let text: String = text
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\r' | '\t'))
        .collect();
    match mode.contains(TermMode::BRACKETED_PASTE) {
        true => format!("\x1b[200~{text}\x1b[201~"),
        false => text,
    }
}

pub fn focus(on: bool, mode: TermMode) -> Option<&'static str> {
    let asked = mode.contains(TermMode::FOCUS_IN_OUT);
    asked.then_some(if on { "\x1b[I" } else { "\x1b[O" })
}

pub fn wants_mouse(mode: TermMode) -> bool {
    mode.intersects(TermMode::MOUSE_MODE)
}

fn report(code: u8, down: bool, row: usize, column: usize, held: Held, mode: TermMode) -> Vec<u8> {
    let code =
        code + 4 * u8::from(held.shift) + 8 * u8::from(held.alt) + 16 * u8::from(held.control);
    if mode.contains(TermMode::SGR_MOUSE) {
        let end = if down { 'M' } else { 'm' };
        return format!("\x1b[<{code};{};{}{end}", column + 1, row + 1).into_bytes();
    }
    // The old form does not say which button was released, and ends at 223.
    let code = if down { code } else { code | 3 };
    let place = |at: usize| u8::try_from(at + 33).ok();
    let (Some(x), Some(y)) = (place(column), place(row)) else {
        return Vec::new();
    };
    vec![0x1b, b'[', b'M', 32 + code, x, y]
}

/// The bytes for the mouse, if the program asked for this kind of event.
pub fn mouse(mouse: Mouse, mode: TermMode) -> Option<Vec<u8>> {
    let Mouse {
        what,
        button,
        row,
        column,
        held,
    } = mouse;
    let mut code = match button {
        Some(Button::Left) => 0,
        Some(Button::Middle) => 1,
        Some(Button::Right) => 2,
        None => 3,
    };
    if what == What::Move {
        let dragged = button.is_some() && mode.contains(TermMode::MOUSE_DRAG);
        if !dragged && !mode.contains(TermMode::MOUSE_MOTION) {
            return None;
        }
        code += 32;
    }
    Some(report(code, what != What::Release, row, column, held, mode))
}

/// The bytes for the wheel, unless it scrolls the output.
pub fn wheel(lines: i32, row: usize, column: usize, held: Held, mode: TermMode) -> Option<Vec<u8>> {
    let count = lines.unsigned_abs() as usize;
    if wants_mouse(mode) && !held.shift {
        let code = if lines > 0 { 64 } else { 65 };
        return Some(report(code, true, row, column, held, mode).repeat(count));
    }
    // Programs without a use for the mouse still scroll, such as `less`.
    if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) && !held.shift {
        let key = if lines > 0 { "up" } else { "down" };
        return Some(encode(key, None, Held::default(), mode)?.repeat(count));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONTROL: Held = Held {
        control: true,
        alt: false,
        shift: false,
    };
    const ALT: Held = Held {
        control: false,
        alt: true,
        shift: false,
    };

    #[test]
    fn keys_become_bytes() {
        let none = TermMode::NONE;
        let press = |key, text, held, mode| {
            encode(key, text, held, mode).map(|bytes| String::from_utf8(bytes).unwrap())
        };
        let plain = |key, mode| press(key, None, Held::default(), mode);
        assert_eq!(plain("up", none).as_deref(), Some("\x1b[A"));
        assert_eq!(plain("up", TermMode::APP_CURSOR).as_deref(), Some("\x1bOA"));
        assert_eq!(
            press("up", None, CONTROL, none).as_deref(),
            Some("\x1b[1;5A")
        );
        assert_eq!(plain("f5", none).as_deref(), Some("\x1b[15~"));
        assert_eq!(press("c", None, CONTROL, none).as_deref(), Some("\x03"));
        assert_eq!(
            press("space", Some(" "), CONTROL, none).as_deref(),
            Some("\0")
        );
        // Text comes by another way.
        assert_eq!(press("a", Some("a"), Held::default(), none), None);
        assert_eq!(plain("shift", none), None);
        let both = Held {
            control: true,
            ..ALT
        };
        assert_eq!(press("q", Some("@"), both, none), None);
        if !cfg!(target_os = "macos") {
            assert_eq!(press("b", Some("b"), ALT, none).as_deref(), Some("\x1bb"));
        }
    }

    #[test]
    fn pasted_text_stays_text() {
        assert_eq!(paste("a\r\nb\n\x1b[201~", TermMode::NONE), "a\rb\r[201~");
        let marked = paste("a\x1b[201~b", TermMode::BRACKETED_PASTE);
        assert_eq!(marked, "\x1b[200~a[201~b\x1b[201~");
    }

    #[test]
    fn the_mouse_is_reported_if_asked_for() {
        let mode = TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE;
        let event = |what| Mouse {
            what,
            button: Some(Button::Left),
            row: 1,
            column: 2,
            held: CONTROL,
        };
        let told = |what, mode| mouse(event(what), mode);
        assert_eq!(told(What::Press, mode).unwrap(), b"\x1b[<16;3;2M");
        assert_eq!(told(What::Release, mode).unwrap(), b"\x1b[<16;3;2m");
        assert_eq!(told(What::Move, mode), None);
        let old = TermMode::MOUSE_DRAG;
        assert_eq!(told(What::Press, old).unwrap(), b"\x1b[M\x30\x23\x22");
        assert!(told(What::Move, old).is_some());
        let turned = |lines, mode| wheel(lines, 0, 0, Held::default(), mode);
        assert_eq!(turned(2, TermMode::NONE), None);
        let full = TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL;
        assert_eq!(turned(-2, full).unwrap(), b"\x1b[B\x1b[B");
    }
}
