//! Languages whose colours come from the queries their grammars bring along.
//!
//! A query marks nodes with names such as `keyword.function`, and [`role`] says
//! what these are here. The grammars do not agree on all names, nor on which of
//! two patterns wins, so names without a colour are passed over: a plain
//! `variable` never hides the `function` that another pattern found.

use crate::{Language, Syntax, Token};
use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::ops::Range;
use std::path::Path;
use std::sync::OnceLock;
use tree_sitter::{Node, Parser, Query, QueryCursor, QueryMatch, StreamingIterator as _};

/// Larger files are shown plain. They are generated, and take seconds to parse.
const MAX_BYTES: usize = 2 << 20;
/// How deep languages are followed into each other, such as a script in a page
/// in a Markdown file.
const MAX_DEPTH: usize = 4;
/// How many unfinished matches are followed at once.
const MAX_MATCHES: u32 = 512;

macro_rules! grammars {
    ($($grammar:ident)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
        pub enum Grammar { $($grammar),* }

        impl Grammar {
            pub const ALL: &[Self] = &[$(Self::$grammar),*];
        }
    };
}

grammars! {
    Bash CMake CSharp Containerfile Css Diff Glsl Go Hlsl Html Ini Java JavaScript Json Kotlin Lua
    Make Markdown MarkdownInline Php PowerShell Proto Python Ruby Scss Slang Sql Swift Toml Tsx
    TypeScript Wgsl Xml Yaml Zig
}

/// What a grammar crate offers.
struct Source {
    language: tree_sitter::Language,
    /// Where two patterns mark the same node, the later one wins.
    highlights: Vec<&'static str>,
    /// Finds text in other languages.
    injections: &'static str,
    /// Whether a `property` is a key, rather than a member as in `a.b`.
    keys: bool,
}

/// What a capture says about its node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    Token(Token),
    /// Not part of the token around it, such as code in a string.
    Plain,
}

/// A grammar with its queries, which take a while to prepare.
struct Ready {
    language: tree_sitter::Language,
    highlights: Query,
    /// By the index of the capture.
    roles: Vec<Option<Role>>,
    injections: Query,
    content: Option<u32>,
    name: Option<u32>,
}

/// A marked node. Of two on the same text, the greater one shows.
struct Span {
    bytes: Range<usize>,
    /// How many languages are around this one, and the position of the pattern.
    rank: (usize, usize),
    role: Role,
}

/// Text in another language.
struct Injection {
    language: Language,
    ranges: Vec<tree_sitter::Range>,
}

impl Grammar {
    pub fn for_path(path: &Path) -> Option<Self> {
        let name = path.file_name()?.to_str()?.to_ascii_lowercase();
        let by_name = match name.as_str() {
            "cmakelists.txt" => Self::CMake,
            "makefile" | "gnumakefile" | "makefile.am" | "makefile.in" => Self::Make,
            "dockerfile" | "containerfile" => Self::Containerfile,
            "cargo.lock" | "poetry.lock" | "uv.lock" | "pdm.lock" | "pipfile" => Self::Toml,
            "composer.lock" | "flake.lock" | "pipfile.lock" | "deno.lock" => Self::Json,
            ".babelrc" | ".eslintrc" | ".prettierrc" | ".watchmanconfig" => Self::Json,
            ".clang-format" | ".clang-tidy" | ".clangd" => Self::Yaml,
            ".editorconfig" | ".gitconfig" | ".gitmodules" | ".npmrc" | ".flake8" => Self::Ini,
            ".bashrc" | ".bash_profile" | ".bash_aliases" | ".bash_logout" | ".profile"
            | ".zshrc" | ".zshenv" | ".zprofile" | ".envrc" | ".env" | "pkgbuild" => Self::Bash,
            "gemfile" | "rakefile" | "podfile" | "vagrantfile" | "brewfile" | "fastfile" => {
                Self::Ruby
            }
            "sconstruct" | "sconscript" => Self::Python,
            name if name.starts_with("dockerfile.") || name.starts_with(".env.") => {
                if name.starts_with('.') {
                    Self::Bash
                } else {
                    Self::Containerfile
                }
            }
            _ => return Self::for_extension(name.rsplit_once('.')?.1),
        };
        Some(by_name)
    }

    fn for_extension(extension: &str) -> Option<Self> {
        Some(match extension {
            "sh" | "bash" | "zsh" | "ksh" | "bats" | "ebuild" => Self::Bash,
            "cmake" => Self::CMake,
            "cs" | "csx" => Self::CSharp,
            "dockerfile" | "containerfile" => Self::Containerfile,
            "css" => Self::Css,
            "diff" | "patch" => Self::Diff,
            "glsl" | "vert" | "frag" | "geom" | "tesc" | "tese" | "comp" | "rgen" | "rchit"
            | "rahit" | "rmiss" | "rint" | "rcall" | "vsh" | "fsh" | "gsh" | "glslv" | "glslf" => {
                Self::Glsl
            }
            "go" => Self::Go,
            "hlsl" | "hlsli" | "fx" | "fxh" | "usf" | "ush" | "cginc" | "compute" => Self::Hlsl,
            // Components are pages with scripts and styles, more or less.
            "html" | "htm" | "xhtml" | "vue" | "svelte" => Self::Html,
            "ini" | "cfg" | "conf" | "desktop" | "service" | "socket" | "timer" | "properties" => {
                Self::Ini
            }
            "java" => Self::Java,
            "js" | "jsx" | "mjs" | "cjs" => Self::JavaScript,
            "json" | "jsonc" | "json5" | "jsonl" | "ndjson" | "geojson" | "webmanifest"
            | "ipynb" | "code-workspace" => Self::Json,
            "kt" | "kts" => Self::Kotlin,
            "lua" => Self::Lua,
            "mk" | "mak" => Self::Make,
            "md" | "markdown" | "mdx" => Self::Markdown,
            "php" | "phtml" => Self::Php,
            "ps1" | "psm1" | "psd1" => Self::PowerShell,
            "proto" => Self::Proto,
            "py" | "pyi" | "pyw" => Self::Python,
            "rb" | "rake" | "gemspec" | "ru" => Self::Ruby,
            "scss" => Self::Scss,
            "slang" | "slangh" => Self::Slang,
            "sql" => Self::Sql,
            "swift" => Self::Swift,
            "toml" => Self::Toml,
            "tsx" => Self::Tsx,
            "ts" | "mts" | "cts" => Self::TypeScript,
            // WESL is WGSL with imports and conditions.
            "wgsl" | "wesl" => Self::Wgsl,
            "xml" | "svg" | "xsd" | "xsl" | "xslt" | "xaml" | "axaml" | "plist" | "csproj"
            | "fsproj" | "vcxproj" | "props" | "targets" | "resx" | "ui" | "qrc" | "rss"
            | "atom" => Self::Xml,
            "yaml" | "yml" => Self::Yaml,
            "zig" | "zon" => Self::Zig,
            _ => return None,
        })
    }

    fn source(self) -> Source {
        fn source(
            language: impl Into<tree_sitter::Language>,
            highlights: &[&'static str],
        ) -> Source {
            Source {
                language: language.into(),
                highlights: highlights.to_vec(),
                injections: "",
                keys: false,
            }
        }
        let data = |language, highlights| Source {
            keys: true,
            ..source(language, &[highlights])
        };
        match self {
            // The names of variables, which stand apart from the words of a command.
            Self::Bash => data(
                tree_sitter_bash::LANGUAGE,
                tree_sitter_bash::HIGHLIGHT_QUERY,
            ),
            Self::CMake => source(
                tree_sitter_cmake::LANGUAGE,
                &[tree_sitter_cmake::HIGHLIGHTS_QUERY],
            ),
            Self::CSharp => source(
                tree_sitter_c_sharp::LANGUAGE,
                &[tree_sitter_c_sharp::HIGHLIGHTS_QUERY, CSHARP_STRINGS],
            ),
            Self::Containerfile => Source {
                injections: tree_sitter_containerfile::INJECTIONS_QUERY,
                ..data(
                    tree_sitter_containerfile::LANGUAGE,
                    tree_sitter_containerfile::HIGHLIGHTS_QUERY,
                )
            },
            Self::Css => data(tree_sitter_css::LANGUAGE, tree_sitter_css::HIGHLIGHTS_QUERY),
            Self::Diff => source(tree_sitter_diff::LANGUAGE, &[DIFF]),
            Self::Glsl => source(
                tree_sitter_glsl::LANGUAGE_GLSL,
                &[tree_sitter_glsl::HIGHLIGHTS_QUERY, GLSL_WORDS],
            ),
            Self::Go => source(
                tree_sitter_go::LANGUAGE,
                &[tree_sitter_go::HIGHLIGHTS_QUERY],
            ),
            Self::Hlsl => source(tree_sitter_hlsl::LANGUAGE_HLSL, &[HLSL]),
            Self::Html => Source {
                injections: tree_sitter_html::INJECTIONS_QUERY,
                ..source(
                    tree_sitter_html::LANGUAGE,
                    &[tree_sitter_html::HIGHLIGHTS_QUERY, HTML_DOCTYPE],
                )
            },
            Self::Ini => data(tree_sitter_ini::LANGUAGE, tree_sitter_ini::HIGHLIGHTS_QUERY),
            Self::Java => source(
                tree_sitter_java::LANGUAGE,
                &[tree_sitter_java::HIGHLIGHTS_QUERY],
            ),
            Self::JavaScript => Source {
                injections: tree_sitter_javascript::INJECTIONS_QUERY,
                ..source(
                    tree_sitter_javascript::LANGUAGE,
                    &[
                        tree_sitter_javascript::HIGHLIGHT_QUERY,
                        tree_sitter_javascript::JSX_HIGHLIGHT_QUERY,
                    ],
                )
            },
            Self::Json => source(
                tree_sitter_json::LANGUAGE,
                &[tree_sitter_json::HIGHLIGHTS_QUERY, JSON_KEYS],
            ),
            Self::Kotlin => source(tree_sitter_kotlin_ng::LANGUAGE, &[KOTLIN]),
            Self::Lua => source(
                tree_sitter_lua::LANGUAGE,
                &[tree_sitter_lua::HIGHLIGHTS_QUERY, LUA_TABLES],
            ),
            Self::Make => source(
                tree_sitter_make::LANGUAGE,
                &[tree_sitter_make::HIGHLIGHTS_QUERY],
            ),
            Self::Markdown => Source {
                injections: tree_sitter_md::INJECTION_QUERY_BLOCK,
                ..source(
                    tree_sitter_md::LANGUAGE,
                    &[tree_sitter_md::HIGHLIGHT_QUERY_BLOCK, MARKDOWN_MARKS],
                )
            },
            Self::MarkdownInline => Source {
                injections: tree_sitter_md::INJECTION_QUERY_INLINE,
                ..source(
                    tree_sitter_md::INLINE_LANGUAGE,
                    &[tree_sitter_md::HIGHLIGHT_QUERY_INLINE],
                )
            },
            Self::Php => Source {
                injections: PHP_TEXT,
                ..source(
                    tree_sitter_php::LANGUAGE_PHP,
                    &[tree_sitter_php::HIGHLIGHTS_QUERY],
                )
            },
            Self::PowerShell => source(
                tree_sitter_powershell::LANGUAGE,
                &[tree_sitter_powershell::HIGHLIGHTS_QUERY],
            ),
            Self::Proto => source(
                tree_sitter_proto::LANGUAGE,
                &[tree_sitter_proto::HIGHLIGHTS_QUERY],
            ),
            Self::Python => source(
                tree_sitter_python::LANGUAGE,
                &[tree_sitter_python::HIGHLIGHTS_QUERY],
            ),
            Self::Ruby => source(
                tree_sitter_ruby::LANGUAGE,
                &[tree_sitter_ruby::HIGHLIGHTS_QUERY],
            ),
            Self::Scss => Source {
                keys: true,
                ..source(
                    tree_sitter_scss::language(),
                    &[
                        tree_sitter_css::HIGHLIGHTS_QUERY,
                        tree_sitter_scss::HIGHLIGHTS_QUERY,
                    ],
                )
            },
            Self::Slang => source(tree_sitter_slang::LANGUAGE_SLANG, &[HLSL, SLANG]),
            Self::Sql => source(
                tree_sitter_sequel::LANGUAGE,
                &[tree_sitter_sequel::HIGHLIGHTS_QUERY],
            ),
            Self::Swift => source(
                tree_sitter_swift::LANGUAGE,
                &[tree_sitter_swift::HIGHLIGHTS_QUERY],
            ),
            Self::Toml => source(
                tree_sitter_toml_ng::LANGUAGE,
                &[tree_sitter_toml_ng::HIGHLIGHTS_QUERY, TOML_KEYS],
            ),
            Self::Tsx => source(
                tree_sitter_typescript::LANGUAGE_TSX,
                &[
                    tree_sitter_javascript::HIGHLIGHT_QUERY,
                    tree_sitter_javascript::JSX_HIGHLIGHT_QUERY,
                    tree_sitter_typescript::HIGHLIGHTS_QUERY,
                ],
            ),
            Self::TypeScript => source(
                tree_sitter_typescript::LANGUAGE_TYPESCRIPT,
                &[
                    tree_sitter_javascript::HIGHLIGHT_QUERY,
                    tree_sitter_typescript::HIGHLIGHTS_QUERY,
                ],
            ),
            Self::Wgsl => source(
                tree_sitter_wesl::LANGUAGE,
                &[tree_sitter_wesl::HIGHLIGHTS_QUERY],
            ),
            Self::Xml => data(
                tree_sitter_xml::LANGUAGE_XML,
                tree_sitter_xml::XML_HIGHLIGHT_QUERY,
            ),
            Self::Yaml => data(
                tree_sitter_yaml::LANGUAGE,
                tree_sitter_yaml::HIGHLIGHTS_QUERY,
            ),
            Self::Zig => source(
                tree_sitter_zig::LANGUAGE,
                &[tree_sitter_zig::HIGHLIGHTS_QUERY],
            ),
        }
    }

    fn ready(self) -> &'static Ready {
        static READY: [OnceLock<Ready>; Grammar::ALL.len()] =
            [const { OnceLock::new() }; Grammar::ALL.len()];
        READY[self as usize].get_or_init(|| {
            Ready::new(self.source())
                .unwrap_or_else(|error| panic!("the bundled queries for {self:?} fit: {error}"))
        })
    }

    pub fn parse(self, text: &str) -> Syntax {
        let mut syntax = Syntax::default();
        if text.len() <= MAX_BYTES {
            let mut spans = Vec::new();
            self.mark(&mut Parser::new(), text, &[], 0, &mut spans);
            syntax.tokens = flatten(spans);
        }
        syntax
    }

    /// Marks the parts of `text` in `ranges`, or all of it if there are none.
    fn mark(
        self,
        parser: &mut Parser,
        text: &str,
        ranges: &[tree_sitter::Range],
        depth: usize,
        spans: &mut Vec<Span>,
    ) {
        let ready = self.ready();
        parser
            .set_language(&ready.language)
            .expect("the bundled grammars match this version of tree-sitter");
        if parser.set_included_ranges(ranges).is_err() {
            return;
        }
        let Some(tree) = parser.parse(text, None) else {
            return;
        };
        let mut cursor = QueryCursor::new();
        cursor.set_match_limit(MAX_MATCHES);
        let mut matches = cursor.matches(&ready.highlights, tree.root_node(), text.as_bytes());
        while let Some(found) = matches.next() {
            for capture in found.captures() {
                let bytes = capture.node.byte_range();
                if let Some(role) = ready.roles[capture.index as usize]
                    && !bytes.is_empty()
                {
                    spans.push(Span {
                        bytes,
                        rank: (depth, found.pattern_index),
                        role,
                    });
                }
            }
        }
        if depth == MAX_DEPTH {
            return;
        }
        for injection in ready.injections(&mut cursor, tree.root_node(), text) {
            match injection.language {
                Language::Other(grammar) => {
                    grammar.mark(parser, text, &injection.ranges, depth + 1, spans);
                }
                language => {
                    let ranges = injection.ranges.iter();
                    for range in ranges.map(|range| range.start_byte..range.end_byte) {
                        let tokens = language.parse(&text[range.clone()]).tokens.into_iter();
                        spans.extend(tokens.map(|(bytes, token)| Span {
                            bytes: bytes.start + range.start..bytes.end + range.start,
                            rank: (depth + 1, 0),
                            role: Role::Token(token),
                        }));
                    }
                }
            }
        }
    }
}

impl Ready {
    fn new(source: Source) -> Result<Self, tree_sitter::QueryError> {
        // Some queries are written for Neovim, which matches with Lua's patterns.
        let highlights = source.highlights.join("\n");
        let highlights = highlights
            .replace("#lua-match?", "#match?")
            .replace("%u", "A-Z")
            .replace("%d", "0-9");
        let mut highlights = Query::new(&source.language, &highlights)?;
        for pattern in 0..highlights.pattern_count() {
            // These hold for names that are not local, which is not known here.
            if !highlights.property_predicates(pattern).is_empty() {
                highlights.disable_pattern(pattern);
            }
        }
        let injections = Query::new(&source.language, source.injections)?;
        let names = highlights.capture_names().iter();
        Ok(Self {
            roles: names.map(|name| role(name, source.keys)).collect(),
            content: injections.capture_index_for_name("injection.content"),
            name: injections.capture_index_for_name("injection.language"),
            language: source.language,
            highlights,
            injections,
        })
    }

    fn injections(&self, cursor: &mut QueryCursor, root: Node<'_>, text: &str) -> Vec<Injection> {
        let Some(content) = self.content else {
            return Vec::new();
        };
        let mut injections = Vec::new();
        // The parts of one document that is spread over the file.
        let mut combined = BTreeMap::<Grammar, Vec<tree_sitter::Range>>::new();
        let mut matches = cursor.matches(&self.injections, root, text.as_bytes());
        while let Some(found) = matches.next() {
            let settings = self.injections.property_settings(found.pattern_index);
            let setting = |key| settings.iter().find(|setting| &*setting.key == key);
            let name = match setting("injection.language") {
                Some(setting) => setting.value.as_deref(),
                None => (self.name)
                    .and_then(|name| captured(found, name))
                    .map(|node| &text[node.byte_range()]),
            };
            let Some(language) = name.and_then(Language::named) else {
                continue;
            };
            let Some(ranges) = captured(found, content).map(own_ranges) else {
                continue;
            };
            match language {
                Language::Other(grammar) if setting("injection.combined").is_some() => {
                    combined.entry(grammar).or_default().extend(ranges);
                }
                _ if ranges.is_empty() => {}
                _ => injections.push(Injection { language, ranges }),
            }
        }
        for (grammar, mut ranges) in combined {
            ranges.sort_by_key(|range| range.start_byte);
            ranges.dedup();
            injections.push(Injection {
                language: Language::Other(grammar),
                ranges,
            });
        }
        injections
    }
}

fn captured<'tree>(found: &QueryMatch<'_, 'tree>, index: u32) -> Option<Node<'tree>> {
    let mut captures = found.captures().iter();
    captures
        .find(|capture| capture.index == index)
        .map(|capture| capture.node)
}

/// The text of a node without that of its named children, such as the marks of a quote
/// that the lines of a paragraph start with.
fn own_ranges(node: Node<'_>) -> Vec<tree_sitter::Range> {
    let mut ranges = Vec::new();
    let mut rest = node.range();
    let mut push = |range: tree_sitter::Range| {
        if range.start_byte < range.end_byte {
            ranges.push(range);
        }
    };
    for child in node.named_children(&mut node.walk()) {
        let child = child.range();
        push(tree_sitter::Range {
            end_byte: child.start_byte,
            end_point: child.start_point,
            ..rest
        });
        rest.start_byte = child.end_byte;
        rest.start_point = child.end_point;
    }
    push(rest);
    ranges
}

/// What a name in a query stands for, or `None` if it has no colour.
fn role(name: &str, keys: bool) -> Option<Role> {
    let token = match name {
        "string.special.key" => Token::Function,
        "constant.builtin" | "variable.builtin" | "function.macro.builtin" => Token::Keyword,
        "text.title" => Token::Keyword,
        "text.literal" => Token::Literal,
        "text.uri" | "text.reference" => Token::Function,
        "text.strong" | "text.emphasis" => Token::Type,
        "property" | "field" if keys => Token::Function,
        // The brackets around code in a string.
        "punctuation.special" => return Some(Role::Plain),
        _ => match name.split('.').next().unwrap_or(name) {
            "keyword" | "conditional" | "repeat" | "include" | "exception" | "storageclass"
            | "preproc" | "boolean" | "tag" => Token::Keyword,
            // Rules of style sheets, which are marked with their own names.
            "import" | "charset" | "media" | "supports" | "namespace" | "keyframes" | "while"
            | "warn" | "use" | "return" | "mixin" | "forward" | "for" | "extend" | "error"
            | "each" | "debug" | "at-root" => Token::Keyword,
            "type" | "constructor" | "module" | "attribute" | "label" => Token::Type,
            "string" | "character" | "escape" => Token::Literal,
            "comment" => Token::Comment,
            "number" | "float" | "constant" => Token::Number,
            "function" | "method" => Token::Function,
            "added" => Token::Added,
            "removed" => Token::Removed,
            "embedded" | "none" => return Some(Role::Plain),
            _ => return None,
        },
    };
    Some(Role::Token(token))
}

/// Has the innermost span show where several are on the same text.
fn flatten(mut spans: Vec<Span>) -> Vec<(Range<usize>, Token)> {
    fn show(tokens: &mut Vec<(Range<usize>, Token)>, bytes: Range<usize>, role: Role) {
        let Role::Token(token) = role else {
            return;
        };
        if bytes.is_empty() {
            return;
        }
        match tokens.last_mut() {
            Some((last, same)) if last.end == bytes.start && *same == token => last.end = bytes.end,
            _ => tokens.push((bytes, token)),
        }
    }

    spans.sort_by_key(|span| (span.bytes.start, Reverse(span.bytes.end), span.rank));
    let mut tokens = Vec::with_capacity(spans.len());
    let mut at = 0;
    // The spans around the current place, by their ends.
    let mut around: Vec<(usize, Role)> = Vec::new();
    let ends = usize::MAX;
    let last = Span {
        bytes: ends..ends,
        rank: (0, 0),
        role: Role::Plain,
    };
    for span in spans.into_iter().chain([last]) {
        let Range { start, mut end } = span.bytes;
        while let Some(&(until, role)) = around.last()
            && until <= start
        {
            show(&mut tokens, at..until, role);
            at = at.max(until);
            around.pop();
        }
        if let Some(&(until, role)) = around.last() {
            show(&mut tokens, at..start, role);
            end = end.min(until);
        }
        at = start;
        around.push((end, span.role));
    }
    tokens
}

/// The grammar's own query marks added lines as strings.
const DIFF: &str = r#"
[(addition) (new_file)] @added
[(deletion) (old_file)] @removed
(commit) @constant
(location) @type
(command) @keyword
"#;

/// The grammar's own query puts this first, for tools where the first one wins.
const JSON_KEYS: &str = "(pair key: (_) @string.special.key)";

/// The grammar's own query marks a pair as a whole.
const TOML_KEYS: &str = r#"
(pair) @none
(pair [(bare_key) (quoted_key)] @string.special.key)
(pair (dotted_key [(bare_key) (quoted_key)] @string.special.key))
"#;

const CSHARP_STRINGS: &str = "(interpolation) @embedded";
const HTML_DOCTYPE: &str = "(doctype) @keyword";
const LUA_TABLES: &str = r#"(table_constructor ["{" "}"] @none)"#;

/// The page around the code, which is one document.
const PHP_TEXT: &str = r#"
((text) @injection.content
  (#set! injection.language "html")
  (#set! injection.combined))
"#;

const MARKDOWN_MARKS: &str = r#"
[
  (atx_h1_marker) (atx_h2_marker) (atx_h3_marker) (atx_h4_marker) (atx_h5_marker) (atx_h6_marker)
  (setext_h1_underline) (setext_h2_underline) (thematic_break) (block_quote_marker)
  (list_marker_plus) (list_marker_minus) (list_marker_star) (list_marker_dot)
  (list_marker_parenthesis)
] @keyword
"#;

/// The grammar brings no query.
const KOTLIN: &str = r##"
[
  "abstract" "actual" "annotation" "as" "as?" "by" "catch" "class" "companion" "const"
  "constructor" "crossinline" "data" "do" "dynamic" "else" "enum" "expect" "external" "final"
  "finally" "for" "fun" "get" "if" "import" "in" "infix" "init" "inline" "inner" "interface"
  "internal" "is" "lateinit" "noinline" "object" "open" "operator" "out" "override" "package"
  "private" "protected" "public" "return" "return@" "sealed" "set" "super" "super@" "suspend"
  "tailrec" "this" "this@" "throw" "try" "typealias" "val" "value" "var" "vararg" "when" "where"
  "while"
] @keyword
(reification_modifier) @keyword
((identifier) @keyword (#any-of? @keyword "true" "false" "null"))
[(line_comment) (block_comment) (shebang)] @comment
[(string_literal) (multiline_string_literal) (character_literal)] @string
(interpolation) @embedded
[(number_literal) (float_literal)] @number
(user_type (identifier) @type)
(class_declaration name: (identifier) @type)
(object_declaration name: (identifier) @type)
(annotation) @attribute
(label) @label
(enum_entry (identifier) @constant)
(function_declaration name: (identifier) @function)
(call_expression . (identifier) @function)
(call_expression . (navigation_expression (identifier) @function .))
"##;

/// The grammar's own query marks these as types, and leaves some out.
const GLSL_WORDS: &str = r##"
[
  "in" "out" "inout" "uniform" "shared" "layout" "attribute" "varying" "buffer" "coherent"
  "readonly" "writeonly" "precision" "highp" "mediump" "lowp" "centroid" "sample" "patch"
  "smooth" "flat" "noperspective" "invariant" "precise" "restrict" "#elifdef" "#elifndef"
  "defined"
] @keyword
[(true) (false)] @boolean
((identifier) @keyword (#any-of? @keyword "discard" "demote"))
((identifier) @variable.builtin (#match? @variable.builtin "^gl_"))
"##;

/// The grammar brings no query. That of Slang extends it.
const HLSL: &str = r##"
[
  "break" "case" "cbuffer" "class" "const" "constexpr" "continue" "default" "defined" "discard"
  "do" "else" "enum" "export" "extern" "for" "goto" "if" "in" "inline" "inout" "namespace"
  "operator" "out" "private" "protected" "public" "register" "return" "sizeof" "static" "struct"
  "switch" "template" "typedef" "typename" "union" "using" "virtual" "volatile" "while"
  "#define" "#elif" "#elifdef" "#elifndef" "#else" "#endif" "#if" "#ifdef" "#ifndef" "#include"
] @keyword
[(qualifiers) (preproc_directive) (this)] @keyword
[(true) (false)] @boolean
(null) @constant.builtin
(comment) @comment
[(string_literal) (raw_string_literal) (system_lib_string) (char_literal)] @string
(number_literal) @number
[(type_identifier) (primitive_type) (sized_type_specifier) (namespace_identifier)] @type
(cbuffer_specifier name: (_) @type)
(attribute name: (_) @attribute)
((identifier) @constant (#match? @constant "^[A-Z][A-Z0-9_]+$"))
(function_declarator declarator: [(identifier) (field_identifier)] @function)
(function_declarator declarator: (qualified_identifier name: (identifier) @function))
(call_expression function: (identifier) @function)
(call_expression function: (field_expression field: (field_identifier) @function))
(call_expression function: (qualified_identifier name: (identifier) @function))
(template_function name: (identifier) @function)
(template_method name: (field_identifier) @function)
(preproc_function_def name: (identifier) @function)
(semantics (identifier) @attribute)
; What a field is for looks like its width in bits.
(bitfield_clause (identifier) @attribute)
(semantics (call_expression
  function: (identifier) @keyword
  arguments: (argument_list (identifier) @attribute)))
(hlsl_attribute (identifier) @attribute)
(hlsl_attribute (call_expression function: (identifier) @attribute))
; A buffer with a register is not known to the grammar, which sees a variable.
(declaration
  type: (type_identifier) @keyword
  declarator: (identifier) @type
  (#any-of? @keyword "cbuffer" "tbuffer"))
(function_definition
  type: (type_identifier) @keyword
  declarator: (identifier) @type
  (#any-of? @keyword "cbuffer" "tbuffer"))
"##;

const SLANG: &str = r##"
[
  "This" "__exported" "__init" "__subscript" "as" "associatedtype" "dyn" "extension" "get"
  "import" "interface" "is" "let" "module" "property" "set" "some" "var" "where"
] @keyword
(interface_requirements (identifier) @type)
"##;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_query_fits_its_grammar() {
        let failed = Grammar::ALL.iter().filter_map(|grammar| {
            let error = Ready::new(grammar.source()).err()?;
            Some(format!("{grammar:?}: {error}"))
        });
        assert_eq!(failed.collect::<Vec<_>>(), [""; 0]);
    }

    fn tokens(path: &str, text: &str) -> Vec<(String, Token)> {
        let grammar = Grammar::for_path(Path::new(path)).unwrap();
        let tokens = grammar.parse(text).tokens;
        let ordered = tokens.windows(2).all(|two| two[0].0.end <= two[1].0.start);
        assert!(ordered, "{path}: {tokens:?}");
        let tokens = tokens.into_iter();
        tokens
            .map(|(bytes, token)| (text[bytes].to_owned(), token))
            .collect()
    }

    /// A path, its text and some of the tokens in it.
    type Sample = (&'static str, &'static str, &'static [(&'static str, Token)]);

    #[test]
    fn every_language_has_its_colours() {
        use Token::*;
        let samples: &[Sample] = &[
            (
                "a.sh",
                "if a -b; then X=\"c $D\"; fi # e",
                &[
                    ("if", Keyword),
                    ("a", Function),
                    ("X", Function),
                    ("# e", Comment),
                ],
            ),
            (
                "CMakeLists.txt",
                "if(NOT A)\n  set(B \"c\")\nendif()",
                &[("if", Keyword), ("set", Function), ("\"c\"", Literal)],
            ),
            (
                "a.cs",
                "class A { int F() { return $\"b {c} d\"; } }",
                &[
                    ("class", Keyword),
                    ("A", Type),
                    ("F", Function),
                    ("$\"b ", Literal),
                    (" d\"", Literal),
                ],
            ),
            (
                "Dockerfile",
                "FROM a\nRUN cargo build && echo \"b\"",
                &[("FROM", Keyword), ("cargo", Function), ("\"b\"", Literal)],
            ),
            (
                "a.css",
                "@media (a: 1px) { p { color: \"b\"; } }",
                &[("@media", Keyword), ("p", Keyword), ("color", Function)],
            ),
            (
                "a.patch",
                "@@ -1 +1 @@\n-a\n+b\n",
                &[("-a", Removed), ("+b", Added)],
            ),
            (
                "a.frag",
                "#version 450\nlayout(location = 0) in vec3 a;\nvoid main() { gl_FragDepth = b(a); discard; } // c",
                &[
                    ("#version", Keyword),
                    ("layout", Keyword),
                    ("in", Keyword),
                    ("vec3", Type),
                    ("main", Function),
                    ("gl_FragDepth", Keyword),
                    ("b", Function),
                    ("discard", Keyword),
                    ("// c", Comment),
                ],
            ),
            (
                "a.go",
                "func a(b string) { c.D(1) }",
                &[
                    ("func", Keyword),
                    ("a", Function),
                    ("string", Type),
                    ("D", Function),
                ],
            ),
            (
                "a.hlsl",
                "cbuffer Ab : register(b0) { float4x4 c; };\nstruct H { float3 i : NORMAL; };\nfloat4 d(float2 e : TEXCOORD0) : SV_Target { return f.Sample(g, e) * 2.0; }",
                &[
                    ("cbuffer", Keyword),
                    ("Ab", Type),
                    ("register", Keyword),
                    ("b0", Type),
                    ("float4", Type),
                    ("d", Function),
                    ("return", Keyword),
                    ("NORMAL", Type),
                    ("SV_Target", Type),
                    ("Sample", Function),
                    ("2.0", Number),
                ],
            ),
            (
                "a.html",
                "<p id=\"a\">b</p><script>let c = 1</script><style>q { top: 0 }</style>",
                &[
                    ("p", Keyword),
                    ("id", Type),
                    ("let", Keyword),
                    ("top", Function),
                ],
            ),
            ("a.ini", "[a]\nb = c\n", &[("a", Type), ("b", Function)]),
            (
                "A.java",
                "class Ab { int c() { return 1; } }",
                &[("class", Keyword), ("Ab", Type), ("c", Function)],
            ),
            (
                "a.jsx",
                "const a = () => <p>{b(`c ${d} e`)}</p>",
                &[
                    ("const", Keyword),
                    ("a", Function),
                    ("p", Keyword),
                    ("`c ", Literal),
                    (" e`", Literal),
                ],
            ),
            (
                "a.json",
                "{\"a\": [\"b\", 1, null]}",
                &[
                    ("\"a\"", Function),
                    ("\"b\"", Literal),
                    ("1", Number),
                    ("null", Keyword),
                ],
            ),
            (
                "a.kt",
                "fun a(b: Int) = if (b > 1) c.d(\"e\") else null",
                &[
                    ("fun", Keyword),
                    ("a", Function),
                    ("Int", Type),
                    ("d", Function),
                    ("\"e\"", Literal),
                    ("null", Keyword),
                ],
            ),
            (
                "a.lua",
                "local a = b('c') -- d",
                &[("local", Keyword), ("b", Function), ("-- d", Comment)],
            ),
            (
                "Makefile",
                "include a\n# b\nall: c\n",
                &[("include", Keyword), ("# b", Comment)],
            ),
            (
                "a.php",
                "<p>a</p><?php function b() { return 'c'; } ?><p>d</p>",
                &[("p", Keyword), ("function", Keyword), ("b", Function)],
            ),
            (
                "a.ps1",
                "if ($a) { Write-Host 'b' }",
                &[("if", Keyword), ("Write-Host", Function), ("'b'", Literal)],
            ),
            (
                "a.proto",
                "message Ab { string c = 1; }",
                &[("message", Keyword), ("Ab", Type), ("1", Number)],
            ),
            (
                "a.py",
                "def a(b: int): return f\"c {d} e\"",
                &[
                    ("def", Keyword),
                    ("a", Function),
                    ("int", Type),
                    ("f\"c ", Literal),
                    (" e\"", Literal),
                ],
            ),
            (
                "Gemfile",
                "def a\n  b = c\n  puts 'd'\nend",
                &[("def", Keyword), ("a", Function), ("puts", Function)],
            ),
            (
                "a.scss",
                "@mixin a { color: #fff; } // b",
                &[("@mixin", Keyword), ("color", Function), ("// b", Comment)],
            ),
            (
                "a.slang",
                "import a;\ninterface IB { float c(); }\n[shader(\"vertex\")]\nfloat4 d(float2 e) { let f = g(e); return f; }",
                &[
                    ("import", Keyword),
                    ("interface", Keyword),
                    ("IB", Type),
                    ("\"vertex\"", Literal),
                    ("d", Function),
                    ("let", Keyword),
                    ("g", Function),
                ],
            ),
            (
                "a.sql",
                "SELECT count(*) FROM a WHERE b = 'c'",
                &[("SELECT", Keyword), ("count", Function), ("'c'", Literal)],
            ),
            (
                "a.swift",
                "func a(b: Int) -> Bool { c(\"d\") }",
                &[("func", Keyword), ("a", Function), ("Int", Type)],
            ),
            (
                "Cargo.lock",
                "[a]\nb = { c = 1 }",
                &[("a", Type), ("b", Function), ("c", Function), ("1", Number)],
            ),
            (
                "a.tsx",
                "const a = (b: C) => <p>{d(b)}</p>",
                &[("const", Keyword), ("C", Type), ("d", Function)],
            ),
            (
                "a.ts",
                "interface Ab { c: number } function d() {}",
                &[
                    ("interface", Keyword),
                    ("Ab", Type),
                    ("number", Type),
                    ("d", Function),
                ],
            ),
            (
                "a.wgsl",
                "const a = 1u;\n@vertex fn b(c: vec4<f32>) -> vec3f { return d(c); } // e",
                &[
                    ("const", Keyword),
                    ("1u", Number),
                    ("fn", Keyword),
                    ("b", Function),
                    ("vec4", Type),
                    ("f32", Type),
                    ("d", Function),
                    ("// e", Comment),
                ],
            ),
            (
                "a.svg",
                "<a b=\"c\"/>",
                &[("a", Keyword), ("b", Function), ("\"c\"", Literal)],
            ),
            (
                "a.yml",
                "a: b\nc: [1, true]",
                &[
                    ("a", Function),
                    ("b", Literal),
                    ("1", Number),
                    ("true", Keyword),
                ],
            ),
            (
                "a.zig",
                "pub fn a() void { b(1); }",
                &[("fn", Keyword), ("a", Function), ("void", Type)],
            ),
        ];
        for (path, text, expected) in samples {
            let tokens = tokens(path, text);
            for (text, token) in *expected {
                let found = tokens.iter().any(|(t, k)| t == text && k == token);
                assert!(found, "{path}: no {token:?} {text:?} in {tokens:?}");
            }
        }
    }

    #[test]
    fn markdown_shows_the_languages_in_it() {
        let text = "---\na: 1\n---\n# B\n\n> c `d\n> e` **f**\n\n```rust\nfn g() {}\n```\n\n> ```json\n> {\"h\":\n> 1}\n> ```\n\n```what\nif i\n```\n";
        let tokens = tokens("a.md", text);
        for (text, token) in [
            ("a", Token::Function),
            ("B", Token::Keyword),
            ("`d\n", Token::Literal),
            ("e`", Token::Literal),
            ("**f**", Token::Type),
            ("fn", Token::Keyword),
            ("g", Token::Function),
            ("\"h\"", Token::Function),
        ] {
            let found = tokens.iter().any(|(t, k)| t == text && *k == token);
            assert!(found, "no {token:?} {text:?} in {tokens:?}");
        }
        assert!(tokens.iter().all(|(text, _)| !text.contains("if i")));
    }

    #[test]
    fn unfinished_and_odd_text_does_no_harm() {
        let texts = [
            "",
            "\n",
            "\"",
            "<é",
            "{ [ (",
            "```",
            "é: \"ü",
            "\u{feff}a",
            "<?php \"$",
        ];
        for grammar in Grammar::ALL {
            for text in texts {
                for (bytes, _) in grammar.parse(text).tokens {
                    assert!(text.get(bytes).is_some(), "{grammar:?}: {text:?}");
                }
            }
        }
        let long = "a: 1\n".repeat(MAX_BYTES / 5 + 1);
        assert_eq!(Grammar::Yaml.parse(&long), Syntax::default());
    }

    #[test]
    fn inner_spans_cover_outer_ones() {
        let span = |bytes, rank, role| Span { bytes, rank, role };
        let token = Role::Token;
        let spans = vec![
            span(4..6, (0, 2), Role::Plain),
            span(0..10, (0, 1), token(Token::Literal)),
            span(6..12, (1, 0), token(Token::Number)),
            span(20..22, (0, 1), token(Token::Type)),
            span(20..22, (0, 3), token(Token::Keyword)),
        ];
        assert_eq!(
            flatten(spans),
            [
                (0..4, Token::Literal),
                (6..10, Token::Number),
                (20..22, Token::Keyword)
            ]
        );
    }

    #[test]
    fn files_are_known_by_name_or_extension() {
        let grammar = |path| Grammar::for_path(Path::new(path));
        assert_eq!(grammar("a/Dockerfile.dev"), Some(Grammar::Containerfile));
        assert_eq!(grammar(".env.local"), Some(Grammar::Bash));
        assert_eq!(grammar("A.YML"), Some(Grammar::Yaml));
        assert_eq!(grammar("cmake/a.cmake"), Some(Grammar::CMake));
        assert_eq!(grammar("LICENSE"), None);
        assert_eq!(grammar("a.txt"), None);
    }
}
