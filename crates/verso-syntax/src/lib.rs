//! Function ranges and token colours, derived from syntax alone.
//!
//! This layer works on old revisions, malformed code and files no language
//! server has indexed. Rust and C++ are read by hand here, which also finds their
//! functions. The others are only coloured: supporting another one means adding
//! its grammar in `queries`.

mod queries;

pub use queries::Grammar;
use std::ops::Range;
use std::path::Path;
use tree_sitter::{Node, Parser};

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

/// The result of parsing one version of a file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Syntax {
    /// In source order, without overlaps.
    pub tokens: Vec<(Range<usize>, Token)>,
    /// In source order. A nested function follows the one containing it.
    pub functions: Vec<Function>,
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
            // C is close enough to C++ for colours and function ranges.
            "c" | "cc" | "cpp" | "cppm" | "cxx" | "h" | "hh" | "hpp" | "hxx" | "inl" | "ipp"
            | "ixx" => Some(Self::Cpp),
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

    /// Parses `text`. Errors in the source leave gaps rather than failing.
    pub fn parse(self, text: &str) -> Syntax {
        let grammar = match self {
            Self::Cpp => tree_sitter_cpp::LANGUAGE,
            Self::Rust => tree_sitter_rust::LANGUAGE,
            Self::Other(grammar) => return grammar.parse(text),
        };
        let mut parser = Parser::new();
        parser
            .set_language(&grammar.into())
            .expect("the bundled grammars match this version of tree-sitter");
        let Some(tree) = parser.parse(text, None) else {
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
                    return syntax;
                }
                around.pop();
            }
        }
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
        let owner = std::iter::successors(node.parent(), Node::parent).find_map(|parent| {
            let field = match parent.kind() {
                "impl_item" => "type",
                "trait_item" | "class_specifier" | "struct_specifier" => "name",
                _ => return None,
            };
            parent.child_by_field_name(field)
        });
        Some(match owner {
            Some(owner) => format!("{}::{name}", &text[owner.byte_range()]),
            None => name.to_owned(),
        })
    }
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
