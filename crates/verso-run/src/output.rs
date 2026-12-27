//! What a line of output is about.

use regex::Regex;
use std::ops::Range;
use std::sync::LazyLock;

/// A place in a file that a line mentions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place<'a> {
    /// Which part of the line says so.
    pub range: Range<usize>,
    pub path: &'a str,
    /// Both start at one.
    pub line: usize,
    pub column: usize,
}

/// Compilers and test frameworks write `path:1:2`, `path(1,2)` or
/// `File "path", line 1`.
static PLACE: LazyLock<Regex> = LazyLock::new(|| {
    let path = r#"(?P<path>(?:[A-Za-z]:)?[^\s:"'()\[\]]+\.\w+)"#;
    let line = r#"(?::(\d+)(?::(\d+))?|\((\d+)(?:,(\d+))?\)|", line (\d+))"#;
    Regex::new(&format!("{path}{line}")).expect("the pattern is valid")
});

/// Finds the first place that a line mentions. The file may not exist.
pub fn place(text: &str) -> Option<Place<'_>> {
    let found = PLACE.captures(text)?;
    let number = |group: usize| found.get(group)?.as_str().parse().ok();
    Some(Place {
        range: found.get(0)?.range(),
        path: found.name("path")?.as_str(),
        line: number(2).or(number(4)).or(number(6))?,
        column: number(3).or(number(5)).unwrap_or(1),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_are_found() {
        let find = |text| place(text).map(|p| (p.path, p.line, p.column));
        assert_eq!(find("  --> src/a.rs:12:5"), Some(("src/a.rs", 12, 5)));
        let panic = "thread 'a::b' (7) panicked at crates/a/src/b.rs:3:9:";
        assert_eq!(find(panic), Some(("crates/a/src/b.rs", 3, 9)));
        assert_eq!(find("/x/a.cpp:4: Failure"), Some(("/x/a.cpp", 4, 1)));
        let windows = r"C:\x\a.cpp(4,7): error C2065: 'b'";
        assert_eq!(find(windows), Some((r"C:\x\a.cpp", 4, 7)));
        assert_eq!(find("  File \"t.py\", line 8"), Some(("t.py", 8, 1)));
        assert_eq!(find("finished in 0.35s: ok"), None);
        assert_eq!(find("version 1.2.3"), None);
    }
}
