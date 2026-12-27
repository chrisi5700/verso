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
        for piece in bytes.split_inclusive(|&byte| byte == b'\n') {
            self.0.extend_from_slice(piece);
            if piece.ends_with(b"\n") || self.0.len() > LONGEST {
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
                // Titles and links end with a bell or a backslash.
                Some(']') => drop(letters.find(|c| matches!(c, '\u{7}' | '\\'))),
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
    }
}
