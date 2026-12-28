//! The lines of the output as text, for counting tests and finding problems.

/// A longer line is cut into pieces of this many bytes.
const LONGEST: usize = 16 << 10;

/// Puts lines together from the pieces in which output arrives.
#[derive(Default)]
pub struct Lines(Vec<u8>);

impl Lines {
    /// Returns the lines that are complete now.
    pub fn read(&mut self, bytes: &[u8]) -> Vec<String> {
        let mut lines = Vec::new();
        for piece in bytes.split_inclusive(|byte| matches!(byte, b'\n' | b'H')) {
            self.0.extend_from_slice(piece);
            let jump = jump(&self.0);
            if let Some(start) = jump {
                self.0.truncate(start);
            }
            if jump.is_some() || piece.ends_with(b"\n") || self.0.len() > LONGEST {
                lines.extend(self.rest());
            }
        }
        lines
    }

    /// The line that was begun, if any.
    pub fn rest(&mut self) -> Option<String> {
        let bytes = std::mem::take(&mut self.0);
        (!bytes.is_empty()).then(|| plain(&String::from_utf8_lossy(&bytes)))
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }
}

/// Where a move to the start of a row begins, if the bytes end with one.
/// Windows writes that instead of the end of a line.
fn jump(bytes: &[u8]) -> Option<usize> {
    let bytes = bytes.strip_suffix(b"H")?;
    // Only looks back over the numbers, as a line can have many of this letter.
    let number = |byte: &u8| byte.is_ascii_digit() || *byte == b';';
    let place = bytes.iter().rposition(|byte| !number(byte))? + 1;
    let start = bytes[..place].strip_suffix(b"\x1b[")?.len();
    let place = &bytes[place..];
    let column = place.iter().position(|&byte| byte == b';');
    let column = column.map_or(&b""[..], |end| &place[end + 1..]);
    let first = matches!(column, b"" | b"0" | b"1");
    first.then_some(start)
}

/// Takes out colours, and what a line shows only until it is written over.
fn plain(line: &str) -> String {
    let line = line.trim_end_matches(['\n', '\r']);
    let line = line.rsplit('\r').next().unwrap_or(line);
    let mut text = String::with_capacity(line.len());
    let mut letters = line.chars();
    while let Some(letter) = letters.next() {
        match letter {
            '\u{1b}' => match letters.next() {
                Some('[') => {
                    let mut count = 0;
                    for letter in letters.by_ref() {
                        match letter {
                            '0'..='9' => count = (count * 10 + letter as usize - 48).min(500),
                            // Windows moves on instead of writing spaces.
                            'C' => {
                                text.extend(std::iter::repeat_n(' ', count.max(1)));
                                break;
                            }
                            '@'..='~' => break,
                            _ => count = 0,
                        }
                    }
                }
                // Titles and links end with a bell or with an escape and a
                // backslash. One alone can be part of a path.
                Some(']') => {
                    let end = letters.find(|c| matches!(c, '\u{7}' | '\u{1b}'));
                    if end == Some('\u{1b}') {
                        letters.next();
                    }
                }
                // Chooses a set of letters, whose name is one more.
                Some('(' | ')' | '*' | '+') => drop(letters.next()),
                _ => {}
            },
            '\t' => text.push_str("    "),
            letter if letter.is_control() => {}
            letter => text.push(letter),
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_made_plain() {
        assert_eq!(plain("\u{1b}[1;31merror\u{1b}[0m:\tno\r\n"), "error:    no");
        assert_eq!(plain("10%\r20%\rdone\n"), "done");
        assert_eq!(plain("\u{1b}]8;;http://a\u{1b}\\link"), "link");
        assert_eq!(plain("\u{1b}]0;C:\\a\\cmd.exe\u{7}text"), "text");
        assert_eq!(plain("no\u{1b}(B\u{1b}[m."), "no.");
        assert_eq!(plain("a\u{1b}[3X\u{1b}[3Cb"), "a   b");
    }

    #[test]
    fn lines_are_put_together() {
        let mut lines = Lines::default();
        assert!(lines.read(b"on").is_empty());
        assert_eq!(lines.read(b"e\r\ntwo\r\nth"), ["one", "two"]);
        assert_eq!(lines.rest().as_deref(), Some("th"));
        assert_eq!(lines.rest(), None);
        // Moves to another row, one of them in two pieces.
        assert_eq!(lines.read(b"HI\x1b[m\x1b[9;1HTHE\x1b[11"), ["HI"]);
        assert_eq!(lines.read(b";1Hend\x1b[11;9H.\n"), ["THE", "end."]);
    }
}
