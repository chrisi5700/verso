use crate::{Error, Oid, Result};
use std::ops::Range;
use verso_core::{LineRange, RepoPath};

/// The changes between two endpoints, and the patch text they refer to.
#[derive(Clone, Debug)]
pub struct ChangeSet {
    output: Vec<u8>,
    pub files: Vec<FileChange>,
    /// Files with unresolved merge conflicts. Working tree comparisons also
    /// list them in `files`, with their conflict markers.
    pub conflicted: Vec<RepoPath>,
}

impl ChangeSet {
    /// A hunk as Git printed it, including its `@@` line.
    pub fn raw(&self, hunk: &Hunk) -> &[u8] {
        &self.output[hunk.raw.clone()]
    }

    /// A line without its `+`, `-` or space marker and without its newline.
    pub fn text(&self, line: &DiffLine) -> &[u8] {
        &self.output[line.text.clone()]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeKind {
    Added,
    Deleted,
    Modified,
    Renamed,
    Copied,
    /// For example, a regular file replaced by a symbolic link.
    TypeChanged,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileChange {
    pub kind: ChangeKind,
    pub before: Option<FileVersion>,
    pub after: Option<FileVersion>,
    pub body: Body,
}

/// One side of a changed file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileVersion {
    pub path: RepoPath,
    pub mode: u32,
    pub content: Content,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Content {
    Blob(Oid),
    /// The file on disk. `compared` is its hash when the diff ran, or `None`
    /// if Git did not report one.
    WorkTree {
        compared: Option<Oid>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Body {
    /// Empty when only the mode or path changed.
    Text(Vec<Hunk>),
    Binary,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hunk {
    pub before: LineRange,
    pub after: LineRange,
    pub lines: Vec<DiffLine>,
    raw: Range<usize>,
}

/// Where a line exists, with its zero-based number on each side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineOrigin {
    Context { before: usize, after: usize },
    Removed { before: usize },
    Added { after: usize },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffLine {
    pub origin: LineOrigin,
    /// False only for a last line with no newline at the end of the file.
    pub newline: bool,
    text: Range<usize>,
}

/// Parses the output of `git diff --patch-with-raw -z --no-abbrev`.
///
/// The raw records say which files changed; the patch sections that follow say
/// how. Sections are matched to records by path, because Git emits a record but
/// no section for a file whose timestamp changed and whose text did not.
pub(crate) fn parse(output: Vec<u8>, after_is_work_tree: bool) -> Result<ChangeSet> {
    let mut cursor = Cursor {
        bytes: &output,
        at: 0,
    };
    let mut records = Vec::new();
    while cursor.rest().starts_with(b":") {
        records.push(Record::parse(&mut cursor)?);
    }
    // An empty field separates the records from the patch.
    if cursor.rest().starts_with(b"\0") {
        cursor.at += 1;
    }

    let mut files = Vec::new();
    let mut conflicted = Vec::new();
    for record in records {
        if record.status == b'U' {
            cursor.line_starting(b"* Unmerged path ")?;
            conflicted.push(record.after_path);
        } else if let Some(change) = parse_file(&mut cursor, record, after_is_work_tree)? {
            files.push(change);
        }
    }
    if !cursor.rest().is_empty() {
        return Err(cursor.error("a patch section matches no changed file"));
    }
    Ok(ChangeSet {
        output,
        files,
        conflicted,
    })
}

struct Record {
    before_mode: u32,
    after_mode: u32,
    before_oid: Oid,
    after_oid: Oid,
    status: u8,
    before_path: RepoPath,
    after_path: RepoPath,
}

impl Record {
    fn parse(cursor: &mut Cursor<'_>) -> Result<Self> {
        let start = cursor.at;
        let header = cursor.field()?;
        let mut fields = header[1..].split(|&b| b == b' ');
        let mut next = || fields.next().unwrap_or_default();
        let (before_mode, after_mode) = (parse_mode(next()), parse_mode(next()));
        let (before_oid, after_oid) = (Oid::parse(next()), Oid::parse(next()));
        let status = next().first().copied();
        let (Some(before_mode), Some(after_mode), Some(before_oid), Some(after_oid), Some(status)) =
            (before_mode, after_mode, before_oid, after_oid, status)
        else {
            cursor.at = start;
            return Err(cursor.error("malformed raw record"));
        };
        let before_path = RepoPath::new(cursor.field()?);
        let after_path = match status {
            b'R' | b'C' => RepoPath::new(cursor.field()?),
            _ => before_path.clone(),
        };
        Ok(Self {
            before_mode,
            after_mode,
            before_oid,
            after_oid,
            status,
            before_path,
            after_path,
        })
    }

    fn section_header(&self) -> Vec<u8> {
        let mut header = b"diff --git ".to_vec();
        push_quoted(&mut header, b"a/", self.before_path.as_bytes());
        header.push(b' ');
        push_quoted(&mut header, b"b/", self.after_path.as_bytes());
        header.push(b'\n');
        header
    }
}

fn parse_file(
    cursor: &mut Cursor<'_>,
    record: Record,
    after_is_work_tree: bool,
) -> Result<Option<FileChange>> {
    let kind = match record.status {
        b'A' => ChangeKind::Added,
        b'D' => ChangeKind::Deleted,
        b'M' => ChangeKind::Modified,
        b'R' => ChangeKind::Renamed,
        b'C' => ChangeKind::Copied,
        b'T' => ChangeKind::TypeChanged,
        _ => return Err(cursor.error("unknown change status")),
    };

    // A type change is printed as a deletion followed by an addition.
    let expected = if kind == ChangeKind::TypeChanged {
        2
    } else {
        1
    };
    let header = record.section_header();
    let mut hunks = Vec::new();
    let mut binary = false;
    let mut compared = None;
    let mut found = 0;
    while found < expected && cursor.rest().starts_with(&header) {
        cursor.at += header.len();
        let section = Section::parse(cursor)?;
        hunks.extend(section.hunks);
        binary |= section.binary;
        compared = section.after_oid;
        found += 1;
    }
    if found == 0 && kind == ChangeKind::Modified && record.before_mode == record.after_mode {
        return Ok(None);
    }
    if found != expected {
        return Err(cursor.error(&format!("missing patch for {}", record.after_path)));
    }

    let before = (kind != ChangeKind::Added).then_some(FileVersion {
        path: record.before_path,
        mode: record.before_mode,
        content: Content::Blob(record.before_oid),
    });
    let after = (kind != ChangeKind::Deleted).then_some(FileVersion {
        path: record.after_path,
        mode: record.after_mode,
        content: if after_is_work_tree {
            Content::WorkTree { compared }
        } else {
            Content::Blob(record.after_oid)
        },
    });
    Ok(Some(FileChange {
        kind,
        before,
        after,
        body: if binary {
            Body::Binary
        } else {
            Body::Text(hunks)
        },
    }))
}

#[derive(Default)]
struct Section {
    hunks: Vec<Hunk>,
    binary: bool,
    after_oid: Option<Oid>,
}

impl Section {
    fn parse(cursor: &mut Cursor<'_>) -> Result<Self> {
        let mut section = Self::default();
        while !cursor.rest().is_empty() {
            let rest = cursor.rest();
            if rest.starts_with(b"diff --git ") || rest.starts_with(b"* Unmerged path ") {
                break;
            }
            if rest.starts_with(b"@@ ") {
                section.hunks.push(parse_hunk(cursor)?);
                continue;
            }
            let line = &cursor.bytes[cursor.line()?];
            if let Some(index) = line.strip_prefix(b"index ") {
                section.after_oid = parse_after_oid(index);
            } else if line.starts_with(b"Binary files ") {
                section.binary = true;
            }
        }
        Ok(section)
    }
}

fn parse_hunk(cursor: &mut Cursor<'_>) -> Result<Hunk> {
    let start = cursor.at;
    let header = cursor.line()?;
    let Some((before, after)) = parse_hunk_header(&cursor.bytes[header]) else {
        cursor.at = start;
        return Err(cursor.error("malformed hunk header"));
    };

    let mut lines: Vec<DiffLine> = Vec::new();
    let (mut old, mut new) = (before.start, after.start);
    loop {
        // The header's counts, not the text, decide where a hunk ends, so a
        // changed line may itself look like patch syntax.
        if cursor.rest().starts_with(b"\\") {
            cursor.line()?;
            match lines.last_mut() {
                Some(line) => line.newline = false,
                None => return Err(cursor.error("misplaced end-of-file marker")),
            }
            continue;
        }
        if old == before.end() && new == after.end() {
            break;
        }
        let line = cursor.line()?;
        let origin = match cursor.bytes.get(line.start) {
            Some(b' ') => LineOrigin::Context {
                before: old,
                after: new,
            },
            Some(b'-') => LineOrigin::Removed { before: old },
            Some(b'+') => LineOrigin::Added { after: new },
            _ => return Err(cursor.error("unexpected line in hunk")),
        };
        old += usize::from(!matches!(origin, LineOrigin::Added { .. }));
        new += usize::from(!matches!(origin, LineOrigin::Removed { .. }));
        if old > before.end() || new > after.end() {
            return Err(cursor.error("hunk is longer than its header says"));
        }
        lines.push(DiffLine {
            origin,
            newline: true,
            text: line.start + 1..line.end,
        });
    }
    Ok(Hunk {
        before,
        after,
        lines,
        raw: start..cursor.at,
    })
}

/// Parses `@@ -12,3 +12,4 @@ optional heading`.
fn parse_hunk_header(line: &[u8]) -> Option<(LineRange, LineRange)> {
    let mut fields = line.strip_prefix(b"@@ -")?.splitn(3, |&b| b == b' ');
    let before = parse_line_range(fields.next()?)?;
    let after = parse_line_range(fields.next()?.strip_prefix(b"+")?)?;
    fields.next()?.starts_with(b"@@").then_some((before, after))
}

fn parse_line_range(range: &[u8]) -> Option<LineRange> {
    let (start, len) = std::str::from_utf8(range)
        .ok()?
        .split_once(',')
        .map_or_else(
            || Some((std::str::from_utf8(range).ok()?, 1)),
            |(start, len)| Some((start, len.parse().ok()?)),
        )?;
    let start: usize = start.parse().ok()?;
    // Git counts from one, but names the preceding line when the range is empty.
    let start = if len == 0 {
        start
    } else {
        start.checked_sub(1)?
    };
    Some(LineRange { start, len })
}

/// Reads the second name from `<before>..<after>[ <mode>]`.
fn parse_after_oid(index: &[u8]) -> Option<Oid> {
    let names = index.split(|&b| b == b' ').next()?;
    let separator = names.windows(2).position(|pair| pair == b"..")?;
    Oid::parse(&names[separator + 2..]).filter(|oid| !oid.is_zero())
}

fn parse_mode(mode: &[u8]) -> Option<u32> {
    u32::from_str_radix(std::str::from_utf8(mode).ok()?, 8).ok()
}

/// Writes a path as Git does in patch headers with `core.quotePath=false`.
fn push_quoted(out: &mut Vec<u8>, prefix: &[u8], path: &[u8]) {
    let special = |b: u8| b < 0x20 || matches!(b, 0x7f | b'"' | b'\\');
    if !path.iter().copied().any(special) {
        out.extend_from_slice(prefix);
        out.extend_from_slice(path);
        return;
    }
    out.push(b'"');
    out.extend_from_slice(prefix);
    for &byte in path {
        let escape = match byte {
            0x07 => b'a',
            0x08 => b'b',
            b'\t' => b't',
            b'\n' => b'n',
            0x0b => b'v',
            0x0c => b'f',
            b'\r' => b'r',
            b'"' | b'\\' => byte,
            _ if special(byte) => {
                out.extend_from_slice(format!("\\{byte:03o}").as_bytes());
                continue;
            }
            _ => {
                out.push(byte);
                continue;
            }
        };
        out.extend_from_slice(&[b'\\', escape]);
    }
    out.push(b'"');
}

struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn rest(&self) -> &'a [u8] {
        &self.bytes[self.at..]
    }

    /// Consumes a NUL-terminated field.
    fn field(&mut self) -> Result<&'a [u8]> {
        let rest = self.rest();
        let Some(len) = rest.iter().position(|&b| b == 0) else {
            return Err(self.error("unterminated field"));
        };
        self.at += len + 1;
        Ok(&rest[..len])
    }

    /// Consumes a line and returns its range without the newline.
    fn line(&mut self) -> Result<Range<usize>> {
        let start = self.at;
        let Some(len) = self.rest().iter().position(|&b| b == b'\n') else {
            return Err(self.error("truncated patch"));
        };
        self.at += len + 1;
        Ok(start..start + len)
    }

    fn line_starting(&mut self, prefix: &[u8]) -> Result<()> {
        if !self.rest().starts_with(prefix) {
            return Err(self.error("missing conflict notice"));
        }
        self.line().map(drop)
    }

    fn error(&self, problem: &str) -> Error {
        let near = &self.rest()[..self.rest().len().min(80)];
        Error::Parse {
            command: "diff",
            detail: format!(
                "{problem} at byte {}, near {:?}",
                self.at,
                String::from_utf8_lossy(near)
            ),
        }
    }
}
