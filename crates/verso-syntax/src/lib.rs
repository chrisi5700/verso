//! Function ranges and token colours, derived from syntax alone.
//!
//! This layer works on old revisions, malformed code and files no language
//! server has indexed. Supporting another language means adding a grammar and
//! an entry in [`Language::for_path`].

use std::ops::Range;
use std::path::Path;
use tree_sitter::{Node, Parser, Tree};

/// What a piece of text is, for colouring. Text without a token is plain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Token {
    Keyword,
    Type,
    /// A string, character or comment.
    Literal,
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
}

impl Language {
    /// The grammar for a file, or `None` if it should be shown as plain text.
    pub fn for_path(path: &Path) -> Option<Self> {
        let extension = path.extension()?.to_str()?.to_ascii_lowercase();
        match extension.as_str() {
            "rs" => Some(Self::Rust),
            // C is close enough to C++ for colours and function ranges.
            "c" | "cc" | "cpp" | "cppm" | "cxx" | "h" | "hh" | "hpp" | "hxx" | "inl" | "ipp"
            | "ixx" => Some(Self::Cpp),
            _ => None,
        }
    }

    fn tree(self, text: &str) -> Option<Tree> {
        let grammar = match self {
            Self::Cpp => tree_sitter_cpp::LANGUAGE,
            Self::Rust => tree_sitter_rust::LANGUAGE,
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
        let Some(tree) = self.tree(text) else {
            return Syntax::default();
        };

        let mut syntax = Syntax::default();
        let mut cursor = tree.walk();
        loop {
            let node = cursor.node();
            if let Some(name) = self.function_name(node, text) {
                syntax.functions.push(Function {
                    name,
                    bytes: node.byte_range(),
                });
            }
            let token = token(node);
            if let Some(token) = token {
                syntax.tokens.push((node.byte_range(), token));
            }
            // A classified node is coloured as a whole.
            if token.is_none() && cursor.goto_first_child() {
                continue;
            }
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    return syntax;
                }
            }
        }
    }

    fn function_name(self, node: Node<'_>, text: &str) -> Option<String> {
        let (function, name) = match self {
            Self::Rust => ("function_item", node.child_by_field_name("name")),
            Self::Cpp => ("function_definition", cpp_name(node)),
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

fn token(node: Node<'_>) -> Option<Token> {
    let kind = node.kind();
    match kind {
        "line_comment" | "block_comment" | "comment" | "string_literal" | "raw_string_literal"
        | "char_literal" | "system_lib_string" => Some(Token::Literal),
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
                ("// c", Token::Literal)
            ]
        );
        let cpp = tokens(Language::Cpp, "#include <a.h>\nconst Mesh m = nullptr;");
        assert!(cpp.contains(&("<a.h>", Token::Literal)));
        assert!(cpp.contains(&("const", Token::Keyword)));
        assert!(cpp.contains(&("Mesh", Token::Type)));
        assert!(cpp.contains(&("nullptr", Token::Keyword)));
    }

    #[test]
    fn malformed_code_still_yields_what_it_can() {
        let text = "void ok() { }\nvoid broken( { if (\nint after() { return 1; }";
        assert!(names(Language::Cpp, text).contains(&"ok".to_owned()));
        assert_eq!(names(Language::Rust, ""), [""; 0]);
    }
}
