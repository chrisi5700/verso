//! Function ranges and token colours, derived from syntax alone.
//!
//! This layer works on old revisions, malformed code and files no language
//! server has indexed. Rust and C++ are read by hand here, which also finds their
//! functions. Those of Python are found by its indentation. The others are only
//! coloured: supporting another one means adding
//! its grammar in `queries`.

mod python;
mod queries;

pub use queries::Grammar;

use std::ops::Range;
use std::path::Path;
use tree_sitter::{Node, Parser, Tree};

/// What a piece of text is, for colouring. Text without a token is plain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Token {
    Keyword,
    Type,
    /// A string or character.
    Literal,
    Comment,
    Number,
    /// The name of a function or macro, where it is defined or called.
    Function,
    /// A line that a patch adds.
    Added,
    /// A line that a patch removes.
    Removed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Function {
    /// The name, qualified by its type where the source shows one.
    pub name: String,
    pub bytes: Range<usize>,
}

/// Where something is defined.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Definition {
    /// The bytes of its name.
    pub name: Range<usize>,
    /// The type it belongs to, without parameters.
    pub owner: Option<String>,
}

/// Something in a file that can be run by itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Runnable {
    /// The line with its name, starting at zero.
    pub line: usize,
    pub what: Runs,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Runs {
    /// The start of a program.
    Main,
    /// A test, by its path within the file.
    Test(String),
    /// Every test below this path within the file.
    Tests(String),
}

/// The result of parsing one version of a file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Syntax {
    /// In source order, without overlaps.
    pub tokens: Vec<(Range<usize>, Token)>,
    /// In source order. A nested function follows the one containing it.
    pub functions: Vec<Function>,
    /// In source order.
    pub runnables: Vec<Runnable>,
}

impl Syntax {
    /// The innermost function containing a byte offset.
    pub fn function_at(&self, offset: usize) -> Option<&Function> {
        let start = self.functions.partition_point(|f| f.bytes.start <= offset);
        self.functions[..start]
            .iter()
            .rev()
            .find(|function| function.bytes.contains(&offset))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    Cpp,
    Rust,
    Other(Grammar),
}

impl Language {
    /// The grammar for a file, or `None` if it should be shown as plain text.
    pub fn for_path(path: &Path) -> Option<Self> {
        let extension = path.extension().and_then(|extension| extension.to_str());
        match extension.unwrap_or("").to_ascii_lowercase().as_str() {
            "rs" => Some(Self::Rust),
            // C and Metal are close enough to C++ for colours and function ranges.
            "c" | "cc" | "cpp" | "cppm" | "cxx" | "h" | "hh" | "hpp" | "hxx" | "inl" | "ipp"
            | "ixx" | "metal" => Some(Self::Cpp),
            _ => Grammar::for_path(path).map(Self::Other),
        }
    }

    /// The language that a code block or another file calls by this name.
    fn named(name: &str) -> Option<Self> {
        let name = name.trim().to_ascii_lowercase();
        let extension = match name.as_str() {
            "markdown_inline" => return Some(Self::Other(Grammar::MarkdownInline)),
            "rust" => "rs",
            "c++" => "cpp",
            "bash" | "shell" | "console" | "shellsession" => "sh",
            "c#" | "csharp" => "cs",
            "docker" => "dockerfile",
            "golang" => "go",
            "javascript" | "node" => "js",
            "kotlin" => "kt",
            "make" | "makefile" => "mk",
            "powershell" | "pwsh" => "ps1",
            "protobuf" => "proto",
            "python" | "python3" => "py",
            "ruby" => "rb",
            "typescript" => "ts",
            name => name,
        };
        Self::for_path(Path::new(&format!("a.{extension}")))
    }

    /// Only for the languages that are read by hand.
    fn tree(self, text: &str) -> Option<Tree> {
        let grammar = match self {
            Self::Cpp => tree_sitter_cpp::LANGUAGE,
            Self::Rust => tree_sitter_rust::LANGUAGE,
            Self::Other(_) => return None,
        };
        let mut parser = Parser::new();
        parser
            .set_language(&grammar.into())
            .expect("the bundled grammars match this version of tree-sitter");
        parser.parse(text, None)
    }

    /// Finds what is defined as `word`, except for local variables and fields.
    pub fn definitions(self, text: &str, word: &str) -> Vec<Definition> {
        let mut found = Vec::new();
        let Some(tree) = self.tree(text).filter(|_| text.contains(word)) else {
            return found;
        };
        let mut cursor = tree.walk();
        loop {
            let node = cursor.node();
            // Most of a file cannot contain the word.
            let here = text[node.byte_range()].contains(word);
            if let Some(name) = self.defined_name(node).filter(|_| here) {
                let (scope, name) = match name.kind() {
                    "qualified_identifier" => last_part(name),
                    _ => (None, name),
                };
                if &text[name.byte_range()] == word {
                    let owner = scope.or_else(|| owner(node));
                    let owner = owner.map(|owner| &text[owner.byte_range()]);
                    let owner = owner.and_then(|owner| owner.split('<').next());
                    found.push(Definition {
                        name: name.byte_range(),
                        owner: owner.map(|owner| owner.trim().to_owned()),
                    });
                }
            }
            if here && cursor.goto_first_child() {
                continue;
            }
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    return found;
                }
            }
        }
    }

    /// The name that a node defines, if it is a definition.
    fn defined_name(self, node: Node<'_>) -> Option<Node<'_>> {
        let name = || node.child_by_field_name("name");
        match (self, node.kind()) {
            (
                Self::Rust,
                "function_item"
                | "function_signature_item"
                | "struct_item"
                | "enum_item"
                | "union_item"
                | "trait_item"
                | "type_item"
                | "const_item"
                | "static_item"
                | "mod_item"
                | "macro_definition"
                | "enum_variant",
            ) => name(),
            (Self::Cpp, "function_definition") => cpp_name(node),
            // Without a body it only says that the type exists.
            (
                Self::Cpp,
                "class_specifier" | "struct_specifier" | "union_specifier" | "enum_specifier",
            ) => node.child_by_field_name("body").and_then(|_| name()),
            (
                Self::Cpp,
                "namespace_definition"
                | "alias_declaration"
                | "concept_definition"
                | "preproc_def"
                | "preproc_function_def"
                | "enumerator",
            ) => name(),
            (Self::Cpp, "type_definition") => node.child_by_field_name("declarator"),
            _ => None,
        }
    }

    /// Parses `text`. Errors in the source leave gaps rather than failing.
    pub fn parse(self, text: &str) -> Syntax {
        if let Self::Other(grammar) = self {
            let mut syntax = grammar.parse(text);
            if grammar == Grammar::Python {
                let (functions, runnables) = python::outline(text);
                syntax.functions = functions;
                syntax.runnables = without_empty(runnables);
            }
            return syntax;
        }
        let Some(tree) = self.tree(text) else {
            return Syntax::default();
        };

        let mut syntax = Syntax::default();
        let mut cursor = tree.walk();
        // The nodes around the current one. Asking a node for its parent
        // searches from the root each time.
        let mut around: Vec<(&str, Option<&str>)> = Vec::new();
        loop {
            let node = cursor.node();
            if let Some(name) = self.function_name(node, text) {
                syntax.functions.push(Function {
                    name,
                    bytes: node.byte_range(),
                });
            }
            syntax.runnables.extend(self.runnable(node, text));
            let token = token(node).or_else(|| {
                let is_name = matches!(node.kind(), "identifier" | "field_identifier");
                (is_name && names_function(cursor.field_name(), &around)).then_some(Token::Function)
            });
            if let Some(token) = token {
                syntax.tokens.push((node.byte_range(), token));
            }
            // A classified node is coloured as a whole.
            let place = (node.kind(), cursor.field_name());
            if token.is_none() && cursor.goto_first_child() {
                around.push(place);
                continue;
            }
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    if self == Self::Cpp {
                        syntax.runnables.extend(cpp_tests(text));
                        syntax.runnables.sort_by_key(|runnable| runnable.line);
                    }
                    let runnables = std::mem::take(&mut syntax.runnables);
                    syntax.runnables = without_empty(runnables);
                    return syntax;
                }
                around.pop();
            }
        }
    }

    /// What a node defines that can be run. That includes modules, which may
    /// turn out to have no tests.
    fn runnable(self, node: Node<'_>, text: &str) -> Option<Runnable> {
        let name = match (self, node.kind()) {
            (Self::Rust, "function_item") => node.child_by_field_name("name")?,
            (Self::Rust, "mod_item") => {
                node.child_by_field_name("body")?;
                node.child_by_field_name("name")?
            }
            (Self::Cpp, "function_definition") => cpp_name(node)?,
            _ => return None,
        };
        let line = name.start_position().row;
        let name = &text[name.byte_range()];
        if self == Self::Cpp {
            let what = Runs::Main;
            return (name == "main").then_some(Runnable { line, what });
        }
        let around = std::iter::successors(node.parent(), Node::parent);
        let around = around.filter(|parent| parent.kind() == "mod_item");
        let mut path: Vec<_> = around
            .filter_map(|module| Some(&text[module.child_by_field_name("name")?.byte_range()]))
            .collect();
        path.reverse();
        let top = path.is_empty();
        path.push(name);
        let path = path.join("::");
        let what = if node.kind() == "mod_item" {
            Runs::Tests(path)
        } else if is_rust_test(node, text) {
            Runs::Test(path)
        } else if name == "main" && top && owner(node).is_none() {
            Runs::Main
        } else {
            return None;
        };
        Some(Runnable { line, what })
    }

    fn function_name(self, node: Node<'_>, text: &str) -> Option<String> {
        let (function, name) = match self {
            Self::Rust => ("function_item", node.child_by_field_name("name")),
            Self::Cpp => ("function_definition", cpp_name(node)),
            Self::Other(_) => return None,
        };
        if node.kind() != function {
            return None;
        }
        let name = &text[name?.byte_range()];
        let owner = owner(node);
        Some(match owner {
            Some(owner) => format!("{}::{name}", &text[owner.byte_range()]),
            None => name.to_owned(),
        })
    }
}

/// Whether a function has an attribute such as `#[test]` or `#[gpui::test]`.
fn is_rust_test(function: Node<'_>, text: &str) -> bool {
    let above = std::iter::successors(function.prev_sibling(), Node::prev_sibling);
    let mut above = above.take_while(|node| {
        matches!(
            node.kind(),
            "attribute_item" | "line_comment" | "block_comment"
        )
    });
    above.any(|node| {
        let attribute = text[node.byte_range()].trim_start_matches(['#', '[', ' ']);
        let path = attribute.split(['(', ']', ' ']).next().unwrap_or_default();
        let name = path.rsplit("::").next().unwrap_or_default();
        matches!(name, "test" | "rstest" | "test_case")
    })
}

/// Tests of GoogleTest, Catch2 and doctest, which are macros. They are named as
/// their frameworks tell CTest.
fn cpp_tests(text: &str) -> impl Iterator<Item = Runnable> {
    text.lines().enumerate().filter_map(|(line, text)| {
        let (macro_name, rest) = text.trim_start().split_once('(')?;
        let name = match macro_name.trim_end() {
            "TEST" | "TEST_F" | "TEST_P" => {
                let (suite, name) = rest.split_once(')')?.0.split_once(',')?;
                format!("{}.{}", suite.trim(), name.trim())
            }
            "TEST_CASE" | "SCENARIO" => {
                let name = rest.trim_start().strip_prefix('"')?.split_once('"')?.0;
                match macro_name.starts_with("SCENARIO") {
                    true => format!("Scenario: {name}"),
                    false => name.to_owned(),
                }
            }
            _ => return None,
        };
        let what = Runs::Test(name);
        Some(Runnable { line, what })
    })
}

/// Takes out modules without tests.
fn without_empty(all: Vec<Runnable>) -> Vec<Runnable> {
    let has_test = |module: &str| {
        all.iter().any(|other| match &other.what {
            Runs::Test(name) => name
                .strip_prefix(module)
                .is_some_and(|rest| rest.starts_with("::")),
            _ => false,
        })
    };
    let keeps = |runnable: &&Runnable| match &runnable.what {
        Runs::Tests(module) => has_test(module),
        _ => true,
    };
    all.iter().filter(keeps).cloned().collect()
}

/// The type that a definition is inside of.
fn owner(node: Node<'_>) -> Option<Node<'_>> {
    std::iter::successors(node.parent(), Node::parent).find_map(|parent| {
        let field = match parent.kind() {
            "impl_item" => "type",
            "trait_item" | "class_specifier" | "struct_specifier" | "enum_item"
            | "enum_specifier" => "name",
            _ => return None,
        };
        parent.child_by_field_name(field)
    })
}

/// Splits a C++ name such as `ui::Scene::find` into the innermost scope and
/// the name.
fn last_part(name: Node<'_>) -> (Option<Node<'_>>, Node<'_>) {
    let (mut scope, mut node) = (None, name);
    while node.kind() == "qualified_identifier" {
        let Some(name) = node.child_by_field_name("name") else {
            break;
        };
        scope = node.child_by_field_name("scope");
        node = name;
    }
    (scope, node)
}

/// Finds the name inside a C++ declarator such as `*Scene::find(int id) const`.
fn cpp_name(function: Node<'_>) -> Option<Node<'_>> {
    let mut node = function.child_by_field_name("declarator")?;
    loop {
        let inner = node.child_by_field_name("declarator").or_else(|| {
            // References keep their declarator in an unnamed field.
            (node.kind() == "reference_declarator")
                .then(|| node.named_child(0))
                .flatten()
        });
        match inner {
            Some(inner) => node = inner,
            None => return Some(node),
        }
    }
}

/// Whether a name in this field is that of a function or macro. `around` are the
/// kinds and fields of the nodes it is in, the innermost last.
fn names_function<'a>(mut field: Option<&'a str>, around: &[(&str, Option<&'a str>)]) -> bool {
    for &(kind, own) in around.iter().rev() {
        match (kind, field) {
            ("function_item" | "function_signature_item", Some("name"))
            | ("macro_definition", Some("name"))
            | ("macro_invocation", Some("macro"))
            | ("function_declarator", Some("declarator"))
            | ("call_expression", Some("function")) => return true,
            // The last part of a longer name, such as `b` in `a::b` or `a.b`.
            ("scoped_identifier" | "qualified_identifier" | "template_function", Some("name"))
            | ("template_method", Some("name"))
            | ("field_expression", Some("field"))
            | ("generic_function", Some("function")) => field = own,
            _ => return false,
        }
    }
    false
}

fn token(node: Node<'_>) -> Option<Token> {
    let kind = node.kind();
    match kind {
        "line_comment" | "block_comment" | "comment" => Some(Token::Comment),
        "string_literal" | "raw_string_literal" | "char_literal" | "system_lib_string" => {
            Some(Token::Literal)
        }
        "integer_literal" | "float_literal" | "number_literal" => Some(Token::Number),
        "type_identifier" | "namespace_identifier" => Some(Token::Type),
        "primitive_type" | "boolean_literal" | "self" | "super" | "crate" | "this" | "auto"
        | "true" | "false" | "mutable_specifier" => Some(Token::Keyword),
        _ if !node.is_named()
            && kind
                .bytes()
                .all(|b| b.is_ascii_lowercase() || matches!(b, b'#' | b'_')) =>
        {
            // Keywords are the unnamed nodes that are spelled with letters.
            kind.bytes()
                .any(|b| b.is_ascii_lowercase())
                .then_some(Token::Keyword)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(language: Language, text: &str) -> Vec<String> {
        let syntax = language.parse(text);
        syntax.functions.into_iter().map(|f| f.name).collect()
    }

    fn tokens(language: Language, text: &str) -> Vec<(&str, Token)> {
        let syntax = language.parse(text);
        let tokens = syntax.tokens.into_iter();
        tokens.map(|(range, token)| (&text[range], token)).collect()
    }

    #[test]
    fn what_can_be_run_is_found() {
        let shown = |language: Language, text: &str| -> Vec<String> {
            let found = language.parse(text).runnables.into_iter();
            found
                .map(|r| match r.what {
                    Runs::Main => format!("{} main", r.line),
                    Runs::Test(name) => format!("{} {name}", r.line),
                    Runs::Tests(name) => format!("{} all of {name}", r.line),
                })
                .collect()
        };
        let rust = "fn main() {}\nmod empty { fn main() {} }\nmod tests {\n\
                    #[test]\n// Why.\n#[ignore]\nfn one() {}\nfn no() {}\n\
                    mod inner {\n#[tokio::test(flavor = \"x\")]\nasync fn two() {}\n} }";
        assert_eq!(
            shown(Language::Rust, rust),
            [
                "0 main",
                "2 all of tests",
                "6 tests::one",
                "8 all of tests::inner",
                "10 tests::inner::two",
            ]
        );
        let cpp = "TEST(Shape, Area) {\n}\n  TEST_CASE(\"adds up\", \"[a]\") {}\n\
                   int main() { TEST(x); }\n";
        assert_eq!(
            shown(Language::Cpp, cpp),
            ["0 Shape.Area", "2 adds up", "3 main"]
        );
    }

    #[test]
    fn names_functions_with_their_owner() {
        let rust = "fn a() {}\nimpl<T> Foo<T> { fn b(&self) { fn c() {} } }\ntrait T { fn d() {} fn e(); }";
        assert_eq!(
            names(Language::Rust, rust),
            ["a", "Foo<T>::b", "Foo<T>::c", "T::d"]
        );
        let cpp = "int f() { return 1; }\nMesh* Scene::find(int i) const { }\nMesh& Scene::at() { }\nclass A { void g() {} void h(); };";
        assert_eq!(
            names(Language::Cpp, cpp),
            ["f", "Scene::find", "Scene::at", "A::g"]
        );
    }

    #[test]
    fn definitions_are_told_from_uses() {
        let find = |language: Language, text: &str, word: &str| {
            let found = language.definitions(text, word).into_iter();
            let found = found.map(|d| (text[..d.name.start].matches('\n').count(), d.owner));
            found.collect::<Vec<_>>()
        };
        let rust = "use a::Foo;\npub struct Foo<T>(T);\nimpl<T> Foo<T> { fn go() { Foo::go() } }\n\
                    // Foo\nenum E { Foo }\nfn go() { let go = 1; }\nmacro_rules! Foo { () => {} }";
        let own = |name: &str| Some(name.to_owned());
        assert_eq!(
            find(Language::Rust, rust, "Foo"),
            [(1, None), (4, own("E")), (6, None)]
        );
        assert_eq!(
            find(Language::Rust, rust, "go"),
            [(2, own("Foo")), (5, None)]
        );
        let cpp = "class Mesh;\nclass Mesh { void draw() {} };\nvoid ui::Mesh::hide() { Mesh m; }\n\
                   using Net = Mesh;\ntypedef int Id;\n#define MAX 3\nMesh make() { }";
        assert_eq!(find(Language::Cpp, cpp, "Mesh"), [(1, None)]);
        assert_eq!(find(Language::Cpp, cpp, "draw"), [(1, own("Mesh"))]);
        assert_eq!(find(Language::Cpp, cpp, "hide"), [(2, own("Mesh"))]);
        for (word, line) in [("Net", 3), ("Id", 4), ("MAX", 5), ("make", 6)] {
            assert_eq!(find(Language::Cpp, cpp, word), [(line, None)], "{word}");
        }
    }

    #[test]
    fn finds_the_innermost_function() {
        let text = "fn a() { fn b() { 1 } 2 }\n3";
        let syntax = Language::Rust.parse(text);
        let at = |needle| {
            let offset = text.find(needle).unwrap();
            syntax.function_at(offset).map(|f| f.name.as_str())
        };
        assert_eq!(at("1"), Some("b"));
        assert_eq!(at("2"), Some("a"));
        assert_eq!(at("3"), None);
    }

    #[test]
    fn classifies_tokens() {
        assert_eq!(
            tokens(Language::Rust, "let x: Foo = \"a b\"; // c"),
            [
                ("let", Token::Keyword),
                ("Foo", Token::Type),
                ("\"a b\"", Token::Literal),
                ("// c", Token::Comment)
            ]
        );
        let cpp = tokens(Language::Cpp, "#include <a.h>\nconst Mesh m = nullptr;");
        assert!(cpp.contains(&("<a.h>", Token::Literal)));
        assert!(cpp.contains(&("const", Token::Keyword)));
        assert!(cpp.contains(&("Mesh", Token::Type)));
        assert!(cpp.contains(&("nullptr", Token::Keyword)));
    }

    #[test]
    fn functions_are_told_from_other_names() {
        let functions = |language, text| {
            let tokens = tokens(language, text).into_iter();
            let names = tokens.filter(|(_, token)| *token == Token::Function);
            names.map(|(name, _)| name).collect::<Vec<_>>()
        };
        let rust = "fn a(x: u8) { b(x); c::d(1); x.e.f(); g::<u8>(); h!(y); let i = x.j; }";
        assert_eq!(
            functions(Language::Rust, rust),
            ["a", "b", "d", "f", "g", "h"]
        );
        let cpp = "int A::b(int x) { c(x); d.e(); f::g(2); h->i(); int j = d.k; }";
        assert_eq!(functions(Language::Cpp, cpp), ["b", "c", "e", "g", "i"]);
        assert!(tokens(Language::Cpp, "int a = 12;").contains(&("12", Token::Number)));
    }

    #[test]
    fn malformed_code_still_yields_what_it_can() {
        let text = "void ok() { }\nvoid broken( { if (\nint after() { return 1; }";
        assert!(names(Language::Cpp, text).contains(&"ok".to_owned()));
        assert_eq!(names(Language::Rust, ""), [""; 0]);
    }
}
