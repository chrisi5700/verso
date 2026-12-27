//! Functions and tests of Python, by their indentation.

use crate::{Function, Runnable, Runs};

/// A class or function whose body is still going on.
struct Open {
    indent: usize,
    name: String,
    class: bool,
    /// Whether tests are looked for in it.
    tests: bool,
    start: usize,
}

/// The name after a keyword such as `def`.
fn name<'a>(line: &'a str, keyword: &str) -> Option<&'a str> {
    let rest = line.strip_prefix(keyword)?.strip_prefix([' ', '\t'])?;
    let rest = rest.trim_start();
    let end = rest.find(|c: char| !c.is_alphanumeric() && c != '_');
    Some(&rest[..end.unwrap_or(rest.len())]).filter(|name| !name.is_empty())
}

pub fn outline(text: &str) -> (Vec<Function>, Vec<Runnable>) {
    let (mut functions, mut runnables) = (Vec::new(), Vec::new());
    let mut open: Vec<Open> = Vec::new();
    let mut quote: Option<&str> = None;
    // Where the last line with code ends, and where the current one starts.
    let (mut end, mut at) = (0, 0);
    let close = |open: &mut Vec<Open>, indent, end, functions: &mut Vec<Function>| {
        while open.last().is_some_and(|last| last.indent >= indent) {
            let Some(done) = open.pop().filter(|done| !done.class) else {
                continue;
            };
            let owner = open.last().filter(|around| around.class);
            functions.push(Function {
                name: match owner {
                    Some(owner) => format!("{}.{}", owner.name, done.name),
                    None => done.name,
                },
                bytes: done.start..end,
            });
        }
    };
    for (number, full) in text.split_inclusive('\n').enumerate() {
        let start = at;
        at += full.len();
        let line = full.trim_end();
        let code = line.trim_start();
        let inside = quote.is_some();
        // Text over several lines can look like anything.
        let mut rest = code;
        loop {
            let found = match quote {
                Some(mark) => rest.find(mark),
                None => rest
                    .find("\"\"\"")
                    .into_iter()
                    .chain(rest.find("'''"))
                    .min(),
            };
            let Some(found) = found else {
                break;
            };
            quote = match quote {
                Some(_) => None,
                None if rest[found..].starts_with('"') => Some("\"\"\""),
                None => Some("'''"),
            };
            rest = &rest[found + 3..];
        }
        if inside || code.is_empty() || code.starts_with('#') {
            if inside {
                end = start + line.len();
            }
            continue;
        }
        let indent = line.len() - code.len();
        // The end of a list of arguments is not the end of a function.
        if !code.starts_with([')', ']', '}']) {
            close(&mut open, indent, end, &mut functions);
        }
        end = start + line.len();
        let mut add = |what| runnables.push(Runnable { line: number, what });
        if let Some(class) = name(code, "class") {
            let bases = code[class.len()..]
                .split_once('(')
                .map_or("", |(_, bases)| bases);
            let tests =
                open.is_empty() && (class.starts_with("Test") || bases.contains("TestCase"));
            if tests {
                add(Runs::Tests(class.to_owned()));
            }
            open.push(Open {
                indent,
                name: class.to_owned(),
                class: true,
                tests,
                start,
            });
            continue;
        }
        let function = code.strip_prefix("async").map_or(code, str::trim_start);
        if let Some(function) = name(function, "def") {
            if function.starts_with("test") {
                match &open[..] {
                    [] => add(Runs::Test(function.to_owned())),
                    [class] if class.tests => {
                        add(Runs::Test(format!("{}::{function}", class.name)));
                    }
                    _ => {}
                }
            }
            open.push(Open {
                indent,
                name: function.to_owned(),
                class: false,
                tests: false,
                start,
            });
        } else if indent == 0
            && code.starts_with("if ")
            && code.contains("__name__")
            && code.contains("__main__")
        {
            add(Runs::Main);
        }
    }
    close(&mut open, 0, end, &mut functions);
    functions.sort_by_key(|function| function.bytes.start);
    (functions, runnables)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = r#"import unittest

def add(a, b):
    """
def test_not():
    """
    def inner():
        return a

    return inner() + b

async def test_add(
    fixture,
):
    assert add(1, 2) == 3

class Sums(unittest.TestCase):
    # Why.
    def test_one(self):
        pass
    def helper(self): pass

class TestEmpty: pass
class Other:
    def test_no(self): pass

if __name__ == "__main__":
    unittest.main()
"#;

    #[test]
    fn functions_and_tests_are_found() {
        let (functions, runnables) = outline(TEXT);
        let functions: Vec<_> = functions
            .iter()
            .map(|f| {
                let lines = TEXT[f.bytes.clone()].lines().count();
                (&f.name[..], lines)
            })
            .collect();
        assert_eq!(
            functions,
            [
                ("add", 8),
                ("inner", 2),
                ("test_add", 4),
                ("Sums.test_one", 2),
                ("Sums.helper", 1),
                ("Other.test_no", 1),
            ]
        );
        let text = Runs::Test;
        let found: Vec<_> = crate::without_empty(runnables)
            .into_iter()
            .map(|r| (r.line, r.what))
            .collect();
        assert_eq!(
            found,
            [
                (11, text("test_add".into())),
                (16, Runs::Tests("Sums".into())),
                (18, text("Sums::test_one".into())),
                (26, Runs::Main),
            ]
        );
    }
}
