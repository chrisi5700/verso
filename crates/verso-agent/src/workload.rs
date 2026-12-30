//! Whether a shell command keeps the whole computer busy, as far as its text
//! tells. It is read as a whole, because a build often follows an edit, and so
//! are the shell scripts it starts.

use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};

/// How deep commands within commands are looked at.
const DEEPEST: usize = 8;

/// Longer scripts are not read.
const LONGEST: u64 = 256 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Load {
    Light,
    /// It runs something that is not known here.
    Unknown,
    Heavy,
}

/// What a command needs, and the part of it that decides that.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Workload {
    pub load: Load,
    pub part: String,
}

/// These need little, whatever they are given.
const LIGHT: &[&str] = &[
    ":",
    "[",
    "[[",
    "alias",
    "awk",
    "basename",
    "break",
    "cat",
    "cd",
    "chmod",
    "clear",
    "cmp",
    "column",
    "comm",
    "continue",
    "cp",
    "curl",
    "cut",
    "date",
    "declare",
    "df",
    "diff",
    "dirname",
    "du",
    "echo",
    "egrep",
    "exit",
    "export",
    "false",
    "fd",
    "fgrep",
    "file",
    "find",
    "free",
    "gh",
    "git",
    "grep",
    "head",
    "hostname",
    "id",
    "jq",
    "kill",
    "less",
    "ln",
    "local",
    "ls",
    "lsof",
    "md5sum",
    "mkdir",
    "mktemp",
    "mv",
    "nl",
    "nproc",
    "patch",
    "pgrep",
    "popd",
    "printenv",
    "printf",
    "ps",
    "pushd",
    "pwd",
    "read",
    "readlink",
    "realpath",
    "return",
    "rg",
    "rm",
    "rmdir",
    "rsync",
    "rustfmt",
    "rustup",
    // What it runs keeps another computer busy.
    "scp",
    "sed",
    "seq",
    "set",
    "sha1sum",
    "sha256sum",
    "shift",
    "shopt",
    "sleep",
    "sort",
    "source",
    "ssh",
    ".",
    "stat",
    "strings",
    "tail",
    "tar",
    "tee",
    "test",
    "touch",
    "tr",
    "trap",
    "tree",
    "true",
    "type",
    "ulimit",
    "umask",
    "uname",
    "uniq",
    "unset",
    "unzip",
    "wait",
    "wc",
    "wget",
    "whereis",
    "which",
    "whoami",
    "yes",
];

const HEAVY: &[&str] = &[
    "bazel",
    "bazelisk",
    "buck2",
    "c++",
    "cc",
    "cl",
    "clang",
    "clang++",
    "clang-tidy",
    "ctest",
    "g++",
    "gcc",
    "gmake",
    "gradle",
    "gradlew",
    "jest",
    "make",
    "mingw32-make",
    "msbuild",
    "mvn",
    "mvnw",
    "ninja",
    "playwright",
    "pytest",
    "rustc",
    "tox",
    "tsc",
    "vitest",
    "webpack",
    "xcodebuild",
];

/// These start what follows them.
const WRAPPERS: &[&str] = &[
    "builtin", "command", "doas", "env", "exec", "ionice", "nice", "nohup", "setsid", "stdbuf",
    "sudo", "time", "timeout", "watch", "xargs",
];

const SHELLS: &[&str] = &["bash", "dash", "fish", "powershell", "pwsh", "sh", "zsh"];

/// Judges a command by its text alone.
pub fn workload(command: &str) -> Workload {
    workload_in(command, None)
}

/// Also reads the scripts that it starts, if it runs in the folder `root`.
pub fn workload_in(command: &str, root: Option<&Path>) -> Workload {
    let mut found = Workload {
        load: Load::Light,
        part: String::new(),
    };
    let mut scripts = Scripts {
        root,
        read: HashSet::new(),
    };
    judge(command, 0, &mut scripts, &mut found);
    found
}

struct Scripts<'a> {
    root: Option<&'a Path>,
    /// Each is only read once, as they may start each other.
    read: HashSet<PathBuf>,
}

impl Scripts<'_> {
    /// The text of a shell script. `shell` says that a shell was told to run
    /// it, so it need not say so itself.
    fn text(&mut self, path: &str, shell: bool) -> Option<String> {
        let path = self.root?.join(path);
        if self.read.contains(&path) {
            return Some(String::new());
        }
        // Reading anything else might never end.
        let about = path.metadata().ok()?;
        if !about.is_file() || about.len() > LONGEST {
            return None;
        }
        let mut text = String::new();
        let file = std::fs::File::open(&path).ok()?;
        file.take(LONGEST).read_to_string(&mut text).ok()?;
        let first = text.lines().next().and_then(|line| line.strip_prefix("#!"));
        let own = first.is_some_and(|line| {
            let mut words = line.split_whitespace();
            words.any(|word| SHELLS.contains(&name(word).as_str()))
        });
        (own || shell && first.is_none()).then(|| {
            self.read.insert(path);
            text
        })
    }
}

fn judge(script: &str, depth: usize, scripts: &mut Scripts, found: &mut Workload) {
    let mut reader = Reader {
        rest: script,
        commands: Vec::new(),
        open: Vec::new(),
        inner: Vec::new(),
    };
    reader.read();
    for command in &reader.commands {
        let (load, nested) = one(command, scripts);
        if load > found.load {
            found.load = load;
            found.part = command.words.join(" ");
        }
        reader.inner.extend(nested);
    }
    for script in &reader.inner {
        match depth < DEEPEST {
            true => judge(script, depth + 1, scripts, found),
            false => found.load = found.load.max(Load::Unknown),
        }
    }
}

/// What one command needs, and a script that it runs.
fn one(command: &Command, scripts: &mut Scripts) -> (Load, Option<String>) {
    let mut words = command.words.as_slice();
    loop {
        let Some((first, rest)) = words.split_first() else {
            return (Load::Light, None);
        };
        match first.as_str() {
            "if" | "then" | "elif" | "else" | "while" | "until" | "do" | "!" => words = rest,
            "for" | "case" | "select" | "function" | "fi" | "done" | "esac" | "in" => {
                return (Load::Light, None);
            }
            first if is_assignment(first) => words = rest,
            first if WRAPPERS.contains(&name(first).as_str()) => {
                // Its options, and values such as how long to wait.
                let own = |word: &&String| {
                    let number = word.starts_with(|c: char| c.is_ascii_digit());
                    number || word.starts_with(['-', '{']) || is_assignment(word)
                };
                words = &rest[rest.iter().take_while(own).count()..];
            }
            _ => break,
        }
    }
    let (program, arguments) = (name(&words[0]), &words[1..]);
    let has = |wanted: &[&str]| arguments.iter().any(|word| wanted.contains(&word.as_str()));
    // The first word that is not an option says what to do.
    let mut actions = arguments
        .iter()
        .filter(|word| !word.starts_with(['-', '+']));
    let action = actions.next().map_or("", String::as_str);
    let when = |heavy: bool| if heavy { Load::Heavy } else { Load::Light };
    if SHELLS.contains(&program.as_str()) {
        let is_script = |word: &String| {
            let short = word.starts_with('-') && !word.starts_with("--") && word.ends_with('c');
            short || word.eq_ignore_ascii_case("-command")
        };
        if let Some(index) = arguments.iter().position(is_script) {
            let script = arguments[index + 1..].first().cloned();
            return (Load::Light, script);
        }
        return match (&command.input, action) {
            (Some(input), "") => (Load::Light, Some(input.clone())),
            (_, "") => (Load::Unknown, None),
            (_, script) => match scripts.text(script, true) {
                Some(text) => (Load::Light, Some(text)),
                None => (Load::Unknown, None),
            },
        };
    }
    if !arguments.is_empty()
        && arguments
            .iter()
            .all(|a| ["--version", "-V", "--help"].contains(&a.as_str()))
    {
        return (Load::Light, None);
    }
    let load = match program.as_str() {
        "cargo" if has(&["--help"]) => Load::Light,
        "cargo" => match action {
            "b" | "bench" | "build" | "c" | "check" | "clippy" | "d" | "doc" | "fix"
            | "install" | "llvm-cov" | "miri" | "nextest" | "r" | "run" | "rustc" | "rustdoc"
            | "t" | "tarpaulin" | "test" => Load::Heavy,
            "" | "add" | "clean" | "fetch" | "fmt" | "generate-lockfile" | "help" | "info"
            | "init" | "locate-project" | "metadata" | "new" | "pkgid" | "remove" | "search"
            | "tree" | "update" | "version" => Load::Light,
            _ => Load::Unknown,
        },
        "cmake" => when(!has(&["-E", "--help"])),
        "meson" => when(["compile", "install", "setup", "test"].contains(&action)),
        "go" => when(["build", "generate", "install", "run", "test", "vet"].contains(&action)),
        "dotnet" | "swift" | "zig" => {
            when(["build", "publish", "restore", "run", "test"].contains(&action))
        }
        "docker" | "podman" => match action {
            "build" | "buildx" => Load::Heavy,
            "compose" | "run" | "exec" => Load::Unknown,
            _ => Load::Light,
        },
        "bun" | "npm" | "pnpm" | "yarn" => match (action, actions.next().map(String::as_str)) {
            ("build" | "ci" | "i" | "install" | "t" | "test", _) => Load::Heavy,
            ("run", Some("build" | "test" | "check" | "lint")) => Load::Heavy,
            ("info" | "list" | "ls" | "outdated" | "view" | "why", _) => Load::Light,
            _ => Load::Unknown,
        },
        name if HEAVY.contains(&name) => Load::Heavy,
        name if LIGHT.contains(&name) => Load::Light,
        _ => Load::Unknown,
    };
    if load == Load::Unknown
        && words[0].contains(['/', '\\'])
        && let Some(text) = scripts.text(&words[0], false)
    {
        return (Load::Light, Some(text));
    }
    (load, None)
}

fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        let plain = |c: char| c.is_ascii_alphanumeric() || c == '_';
        !name.is_empty() && name.chars().all(plain)
    })
}

/// A program without its folder and ending.
fn name(program: &str) -> String {
    let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
    let name = name.to_ascii_lowercase();
    let short = [".exe", ".bat", ".cmd"]
        .iter()
        .find_map(|end| name.strip_suffix(end));
    short.unwrap_or(&name).to_owned()
}

#[derive(Default)]
struct Command {
    words: Vec<String>,
    /// Text it is given in the script itself.
    input: Option<String>,
}

/// Splits a script into its commands. It need not be exact, but must not
/// overlook one.
struct Reader<'a> {
    rest: &'a str,
    commands: Vec<Command>,
    /// Texts that start on the next line: how each ends, and whose it is.
    open: Vec<(String, usize)>,
    /// Scripts within words, as in `$(…)`.
    inner: Vec<String>,
}

impl Reader<'_> {
    fn read(&mut self) {
        let mut command = Command::default();
        let mut word: Option<String> = None;
        // The name of a file follows, which is not a word of the command.
        let mut is_file = false;
        while let Some(c) = self.next() {
            match c {
                '\'' => {
                    let text = self.until('\'');
                    word.get_or_insert_default().push_str(&text);
                    continue;
                }
                '"' => {
                    let text = self.quoted();
                    word.get_or_insert_default().push_str(&text);
                    continue;
                }
                '\\' => {
                    // A line that goes on.
                    match self.next() {
                        Some('\n') | None => {}
                        Some(c) => word.get_or_insert_default().push(c),
                    }
                    continue;
                }
                '$' if self.rest.starts_with('(') => {
                    self.next();
                    self.nested();
                    word.get_or_insert_default().push_str("$()");
                    continue;
                }
                '`' => {
                    let script = self.until('`');
                    self.inner.push(script);
                    word.get_or_insert_default().push_str("$()");
                    continue;
                }
                '#' if word.is_none() => {
                    let end = self.rest.find('\n').unwrap_or(self.rest.len());
                    self.rest = &self.rest[end..];
                    continue;
                }
                _ => {}
            }
            let ends_word =
                c.is_whitespace() || matches!(c, ';' | '&' | '|' | '(' | ')' | '<' | '>');
            if !ends_word {
                word.get_or_insert_default().push(c);
                continue;
            }
            if let Some(done) = word.take() {
                let is_stream = matches!(c, '<' | '>') && done.chars().all(|c| c.is_ascii_digit());
                if !std::mem::take(&mut is_file) && !is_stream && !matches!(&*done, "{" | "}") {
                    command.words.push(done);
                }
            }
            match c {
                '<' if self.rest.starts_with("<<") => self.rest = &self.rest[2..],
                '<' if self.rest.starts_with('<') => {
                    self.rest = self.rest[1..].trim_start_matches('-');
                    let end = self.word();
                    self.open.push((end, self.commands.len()));
                }
                '<' | '>' => {
                    if let Some(rest) = self.rest.strip_prefix('(') {
                        self.rest = rest;
                        self.nested();
                    } else {
                        self.rest = self.rest.trim_start_matches(['>', '&', '|']);
                        is_file = true;
                    }
                }
                // As in `&> file`.
                '&' if self.rest.starts_with('>') => {}
                ';' | '&' | '|' | '(' | ')' | '\n' => {
                    self.commands.push(std::mem::take(&mut command));
                    if c == '\n' {
                        self.texts();
                    }
                }
                _ => {}
            }
        }
        if !is_file {
            command.words.extend(word);
        }
        self.commands.push(command);
    }

    fn next(&mut self) -> Option<char> {
        let c = self.rest.chars().next()?;
        self.rest = &self.rest[c.len_utf8()..];
        Some(c)
    }

    fn until(&mut self, end: char) -> String {
        let (text, rest) = self.rest.split_once(end).unwrap_or((self.rest, ""));
        self.rest = rest;
        text.to_owned()
    }

    fn quoted(&mut self) -> String {
        let mut text = String::new();
        while let Some(c) = self.next() {
            match c {
                '"' => break,
                '\\' => text.extend(self.next()),
                '$' if self.rest.starts_with('(') => {
                    self.next();
                    self.nested();
                }
                '`' => {
                    let script = self.until('`');
                    self.inner.push(script);
                }
                c => text.push(c),
            }
        }
        text
    }

    /// Takes what is within parentheses that were just opened.
    fn nested(&mut self) {
        let (start, mut depth) = (self.rest, 1);
        while let Some(c) = self.next() {
            match c {
                '\'' => drop(self.until('\'')),
                '"' => {
                    // Found again when the script is read.
                    let known = self.inner.len();
                    self.quoted();
                    self.inner.truncate(known);
                }
                '\\' => drop(self.next()),
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                break;
            }
        }
        let script = &start[..start.len() - self.rest.len()];
        self.inner
            .push(script.strip_suffix(')').unwrap_or(script).to_owned());
    }

    /// The word that ends a text.
    fn word(&mut self) -> String {
        self.rest = self.rest.trim_start_matches([' ', '\t']);
        let ends = |c: char| c.is_whitespace() || matches!(c, ';' | '&' | '|' | '<' | '>' | ')');
        let end = self.rest.find(ends).unwrap_or(self.rest.len());
        let (word, rest) = self.rest.split_at(end);
        self.rest = rest;
        word.replace(['\'', '"', '\\'], "")
    }

    /// Takes the texts that start here.
    fn texts(&mut self) {
        for (end, command) in std::mem::take(&mut self.open) {
            let mut text = String::new();
            while !self.rest.is_empty() {
                let (line, rest) = self.rest.split_once('\n').unwrap_or((self.rest, ""));
                self.rest = rest;
                if line.trim() == end {
                    break;
                }
                text.push_str(line);
                text.push('\n');
            }
            if let Some(command) = self.commands.get_mut(command) {
                command.input = Some(text);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_are_found_wherever_they_are() {
        for (command, part) in [
            ("cargo test -p verso", "cargo test -p verso"),
            (
                "cd a && cargo +nightly build 2>&1 | tail -3",
                "cargo +nightly build",
            ),
            (
                "python3 - <<'E'\nprint('cargo fmt')\nE\ncargo check",
                "cargo check",
            ),
            ("(cargo clippy & wait)", "cargo clippy"),
            ("echo \"$(cargo run)\"", "cargo run"),
            ("echo `make`", "make"),
            (
                "RUST_LOG=a timeout 20 nice -n 5 cargo t",
                "RUST_LOG=a timeout 20 nice -n 5 cargo t",
            ),
            ("bash -lc 'cd a; ninja -C out'", "ninja -C out"),
            ("bash <<E\nmake -j\nE", "make -j"),
            (
                "for i in 1 2; do cmake --build b; done",
                "do cmake --build b",
            ),
            (
                "if true; then /usr/bin/g++ a.cpp; fi",
                "then /usr/bin/g++ a.cpp",
            ),
            ("npm run build", "npm run build"),
            ("ls | xargs -I {} cargo test", "xargs -I {} cargo test"),
            ("ls # it's fine\ncargo doc", "cargo doc"),
            ("cat <(cargo bench)", "cargo bench"),
        ] {
            let found = workload(command);
            assert_eq!((found.load, &*found.part), (Load::Heavy, part), "{command}");
        }
    }

    #[test]
    fn reading_and_editing_is_light() {
        for command in [
            "",
            "cd /a; sed -n 1,20p b.rs; grep -rn \"cargo test\" . | head",
            "cat > run.sh <<'E'\ncargo test\nE",
            "git commit -qm 'Run cargo test; make'",
            "echo x > make; cat a 2>/dev/null",
            "cargo fmt && cargo metadata --format-version 1",
            "S=$PWD/a; mkdir -p $S && cp -r b $S",
            "for f in *.rs; do wc -l \"$f\"; done",
            "make --version",
            "echo done # cargo test",
            "ls &> out",
        ] {
            assert_eq!(workload(command).load, Load::Light, "{command}");
        }
    }

    #[test]
    fn scripts_are_read() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        for (name, text) in [
            (
                "wait.sh",
                "#!/bin/bash\nwhile [ $(date +%s) -lt $1 ]; do\n  ssh host 'make'; sleep 60\ndone\n",
            ),
            ("build.sh", "#!/usr/bin/env bash\ncd a && cargo build\n"),
            ("outer.sh", "./wait.sh 5\n./build.sh\n"),
            ("again.sh", "#!/bin/sh\n./again.sh; ./again.sh; sleep 1\n"),
            ("pass.sh", "#!/bin/sh\nexec nice \"$@\"\n"),
            ("tool.py", "#!/usr/bin/env python3\nprint(1)\n"),
        ] {
            std::fs::write(root.join(name), text).unwrap();
        }
        let full = root.join("wait.sh").display().to_string();
        for (command, load) in [
            ("./wait.sh 2700", Load::Light),
            (&format!("{full} 2700"), Load::Light),
            ("bash wait.sh 5 && ls", Load::Light),
            ("./build.sh", Load::Heavy),
            ("sh outer.sh", Load::Heavy),
            ("./again.sh", Load::Light),
            // What it runs is only known to its caller.
            ("./pass.sh ./x", Load::Unknown),
            ("./tool.py", Load::Unknown),
            ("bash tool.py", Load::Unknown),
            ("./missing.sh", Load::Unknown),
        ] {
            assert_eq!(workload_in(command, Some(root)).load, load, "{command}");
        }
        assert_eq!(workload("./wait.sh").load, Load::Unknown);
        assert_eq!(workload("watch -n 2 cargo check").load, Load::Heavy);
    }

    #[test]
    fn what_cannot_be_told_is_unknown() {
        for command in [
            "python3 - <<'E'\nimport subprocess\nE",
            "./build.sh",
            "bash run.sh p",
            "ls && target/debug/verso .",
            "npm run dev",
            "$TOOL build",
            "eval \"$X\"",
        ] {
            assert_eq!(workload(command).load, Load::Unknown, "{command}");
        }
        // Nothing here may take forever or panic.
        for odd in [
            "'", "\"$(", "`", "<<", "<<<", "$((1+2))", "a <<E", "\\", "$(((", "é 'ü",
        ] {
            workload(odd);
        }
        workload(&"$(".repeat(5000));
    }
}
