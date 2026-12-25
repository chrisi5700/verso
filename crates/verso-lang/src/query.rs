use crate::client::{Client, Document, Shared};
use crate::text::Text;
use crate::{Cancel, Error, Result, uri};
use lsp_types::request;
use lsp_types::{
    GotoDefinitionResponse, OneOf, TextDocumentIdentifier, TextDocumentPositionParams,
    WorkspaceSymbolResponse,
};
use std::collections::{BTreeSet, HashMap};
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;

/// What a server found, and what it named that could not be located.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answer<T> {
    pub found: Vec<T>,
    /// Resources with results that were left out, because they could not be
    /// read or no longer match what the server described.
    pub skipped: Vec<String>,
}

/// A place in a file, which may be outside the project.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Location {
    pub path: PathBuf,
    pub bytes: Range<usize>,
    /// The zero-based line on which `bytes` starts.
    pub line: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SymbolKind {
    Module,
    Type,
    Function,
    Variable,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Symbol {
    pub name: String,
    /// The enclosing type or module, if the server names it.
    pub container: Option<String>,
    pub kind: SymbolKind,
    pub location: Location,
}

/// A function and the places where it makes the call in question.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Caller {
    pub function: Symbol,
    pub calls: Vec<Location>,
}

impl Client {
    /// Finds symbols by name throughout the project. How names match, and how
    /// many results come back, is up to the server.
    pub fn symbols(&self, name: &str, cancel: &Cancel) -> Result<Answer<Symbol>> {
        require(self.capabilities().symbols, "symbol search")?;
        self.shared.current(|shared| {
            let params = lsp_types::WorkspaceSymbolParams {
                query: name.to_owned(),
                ..lsp_types::WorkspaceSymbolParams::default()
            };
            let reply = shared.request::<request::WorkspaceSymbolRequest>(params, cancel)?;
            let mut decoder = Decoder::new(shared);
            let mut found = Vec::new();
            match reply {
                None => {}
                Some(WorkspaceSymbolResponse::Flat(symbols)) => {
                    for symbol in symbols {
                        let location = decoder.lsp_location(&symbol.location);
                        found.extend(location.map(|location| Symbol {
                            name: symbol.name,
                            container: symbol.container_name,
                            kind: symbol.kind.into(),
                            location,
                        }));
                    }
                }
                Some(WorkspaceSymbolResponse::Nested(symbols)) => {
                    for symbol in symbols {
                        let location = match &symbol.location {
                            OneOf::Left(location) => decoder.lsp_location(location),
                            OneOf::Right(file) => decoder.skip(file.uri.as_str()),
                        };
                        found.extend(location.map(|location| Symbol {
                            name: symbol.name,
                            container: symbol.container_name,
                            kind: symbol.kind.into(),
                            location,
                        }));
                    }
                }
            }
            Ok(decoder.answer(found))
        })
    }
}

impl Document {
    /// Where the symbol at a byte offset is defined.
    pub fn definition(&self, offset: usize, cancel: &Cancel) -> Result<Answer<Location>> {
        require(self.shared.negotiated().0.definition, "go to definition")?;
        self.shared.current(|shared| {
            let params = lsp_types::GotoDefinitionParams {
                text_document_position_params: self.position(offset)?,
                work_done_progress_params: Default::default(),
                partial_result_params: Default::default(),
            };
            let reply = shared.request::<request::GotoDefinition>(params, cancel)?;
            let mut decoder = Decoder::new(shared);
            let found = match reply {
                None => Vec::new(),
                Some(GotoDefinitionResponse::Scalar(location)) => {
                    decoder.lsp_location(&location).into_iter().collect()
                }
                Some(GotoDefinitionResponse::Array(locations)) => locations
                    .iter()
                    .filter_map(|location| decoder.lsp_location(location))
                    .collect(),
                Some(GotoDefinitionResponse::Link(links)) => links
                    .iter()
                    .filter_map(|link| {
                        decoder.location(link.target_uri.as_str(), link.target_selection_range)
                    })
                    .collect(),
            };
            Ok(decoder.answer(found))
        })
    }

    /// Every use of the symbol at a byte offset, without its declarations.
    pub fn references(&self, offset: usize, cancel: &Cancel) -> Result<Answer<Location>> {
        require(self.shared.negotiated().0.references, "find references")?;
        self.shared.current(|shared| {
            let params = lsp_types::ReferenceParams {
                text_document_position: self.position(offset)?,
                work_done_progress_params: Default::default(),
                partial_result_params: Default::default(),
                context: lsp_types::ReferenceContext {
                    include_declaration: false,
                },
            };
            let reply = shared.request::<request::References>(params, cancel)?;
            let mut decoder = Decoder::new(shared);
            let found = reply
                .iter()
                .flatten()
                .filter_map(|location| decoder.lsp_location(location))
                .collect();
            Ok(decoder.answer(found))
        })
    }

    /// The functions that call the function at a byte offset.
    pub fn callers(&self, offset: usize, cancel: &Cancel) -> Result<Answer<Caller>> {
        require(self.shared.negotiated().0.callers, "call hierarchy")?;
        self.shared.current(|shared| {
            let params = lsp_types::CallHierarchyPrepareParams {
                text_document_position_params: self.position(offset)?,
                work_done_progress_params: Default::default(),
            };
            let items = shared.request::<request::CallHierarchyPrepare>(params, cancel)?;
            let mut decoder = Decoder::new(shared);
            let mut found = Vec::new();
            for item in items.into_iter().flatten() {
                let params = lsp_types::CallHierarchyIncomingCallsParams {
                    item,
                    work_done_progress_params: Default::default(),
                    partial_result_params: Default::default(),
                };
                let calls =
                    shared.request::<request::CallHierarchyIncomingCalls>(params, cancel)?;
                for call in calls.into_iter().flatten() {
                    let uri = call.from.uri.as_str();
                    let Some(location) = decoder.location(uri, call.from.selection_range) else {
                        continue;
                    };
                    found.push(Caller {
                        calls: call
                            .from_ranges
                            .iter()
                            .filter_map(|&range| decoder.location(uri, range))
                            .collect(),
                        function: Symbol {
                            name: call.from.name,
                            container: None,
                            kind: call.from.kind.into(),
                            location,
                        },
                    });
                }
            }
            Ok(decoder.answer(found))
        })
    }

    fn position(&self, offset: usize) -> Result<TextDocumentPositionParams> {
        let position = self
            .shared
            .open_text(self.path())
            .and_then(|text| text.position(offset, self.shared.negotiated().1))
            .ok_or(Error::InvalidOffset(offset))?;
        Ok(TextDocumentPositionParams {
            text_document: TextDocumentIdentifier::new(self.uri.clone()),
            position,
        })
    }
}

impl Shared {
    /// Runs a query and rejects its answer if a document was edited meanwhile.
    fn current<T>(&self, query: impl FnOnce(&Self) -> Result<T>) -> Result<T> {
        let edits = self.edits();
        let answer = query(self)?;
        if self.edits() == edits {
            Ok(answer)
        } else {
            Err(Error::Outdated)
        }
    }
}

/// Converts the locations in one answer, reading each file at most once.
struct Decoder<'a> {
    shared: &'a Shared,
    texts: HashMap<PathBuf, Option<Arc<Text>>>,
    skipped: BTreeSet<String>,
}

impl<'a> Decoder<'a> {
    fn new(shared: &'a Shared) -> Self {
        Self {
            shared,
            texts: HashMap::new(),
            skipped: BTreeSet::new(),
        }
    }

    fn lsp_location(&mut self, location: &lsp_types::Location) -> Option<Location> {
        self.location(location.uri.as_str(), location.range)
    }

    fn location(&mut self, uri: &str, range: lsp_types::Range) -> Option<Location> {
        let Some(path) = uri::to_path(uri) else {
            return self.skip(uri);
        };
        let text = self.texts.entry(path).or_insert_with_key(|path| {
            self.shared
                .open_text(path)
                .or_else(|| Some(Arc::new(Text::new(std::fs::read(path).ok()?))))
        });
        let encoding = self.shared.negotiated().1;
        let bytes = text.as_ref().and_then(|text| {
            let start = text.offset(range.start, encoding)?;
            let end = text.offset(range.end, encoding)?;
            (start <= end).then_some(start..end)
        });
        match bytes {
            Some(bytes) => Some(Location {
                path: uri::to_path(uri)?,
                bytes,
                line: range.start.line as usize,
            }),
            None => self.skip(uri),
        }
    }

    fn skip(&mut self, uri: &str) -> Option<Location> {
        self.skipped.insert(uri.to_owned());
        None
    }

    fn answer<T>(self, found: Vec<T>) -> Answer<T> {
        Answer {
            found,
            skipped: self.skipped.into_iter().collect(),
        }
    }
}

impl From<lsp_types::SymbolKind> for SymbolKind {
    fn from(kind: lsp_types::SymbolKind) -> Self {
        use lsp_types::SymbolKind as Lsp;
        match kind {
            Lsp::FILE | Lsp::MODULE | Lsp::NAMESPACE | Lsp::PACKAGE => Self::Module,
            Lsp::CLASS | Lsp::STRUCT | Lsp::ENUM | Lsp::INTERFACE | Lsp::TYPE_PARAMETER => {
                Self::Type
            }
            Lsp::FUNCTION | Lsp::METHOD | Lsp::CONSTRUCTOR | Lsp::OPERATOR => Self::Function,
            Lsp::VARIABLE | Lsp::CONSTANT | Lsp::FIELD | Lsp::PROPERTY | Lsp::ENUM_MEMBER => {
                Self::Variable
            }
            _ => Self::Other,
        }
    }
}

fn require(supported: bool, feature: &'static str) -> Result<()> {
    supported.then_some(()).ok_or(Error::Unsupported(feature))
}
