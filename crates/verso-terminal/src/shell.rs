//! What is remembered of a shell, so that it can go on after a restart: its
//! folder, what was typed, what ran last and what it showed.
//!
//! Shells do not tell this by themselves. Those that are known get a small
//! script when they start, which marks each prompt and each command in the
//! output. The reader's own settings are read as usual.

use portable_pty::CommandBuilder;
use serde::{Deserialize, Serialize};
use std::hash::{BuildHasher, Hasher, RandomState};
use std::path::{Path, PathBuf};
use std::process::Command;

const MOST_COMMANDS: usize = 200;
/// A longer command is not remembered.
const LONGEST_COMMAND: usize = 8 << 10;
/// A mark that is longer than this is none.
const LONGEST_MARK: usize = 64 << 10;

const ZSH: &str = include_str!("shell/zsh.sh");
const BASH: &str = include_str!("shell/bash.sh");
const POWERSHELL: &str = include_str!("shell/powershell.ps1");

/// A shell as it was when it ended.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Kept {
    pub folder: PathBuf,
    /// The last one comes last.
    pub commands: Vec<String>,
    /// What still ran. The next shell offers it again, but does not start it.
    pub running: Option<String>,
    /// The end of what it showed, with colours.
    pub output: String,
}

/// What a shell says about itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mark {
    /// It asks for the next command, in this folder.
    Prompt(PathBuf),
    Run(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Zsh,
    Bash,
    PowerShell,
}

pub struct Shell {
    /// Only marks with this are believed, as any output can have some.
    start: Vec<u8>,
    key: String,
    /// The start of a mark that is not complete.
    begun: Vec<u8>,
    kind: Option<Kind>,
    files: Option<Files>,
    pub kept: Kept,
    /// What it offers still, and whether that has to be typed.
    offers: Option<String>,
    to_type: bool,
    /// Whether anything ran since it started.
    ran: bool,
    at_prompt: bool,
    /// How many marks there were.
    pub marks: u64,
}

/// A folder of its own, which is deleted with this.
struct Files(PathBuf);

impl Files {
    fn new(key: &str) -> std::io::Result<Self> {
        let folder = std::env::temp_dir().join(format!("verso-{}-{key}", std::process::id()));
        // Fails if something is there already.
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new().mode(0o700).create(&folder)?;
        }
        #[cfg(not(unix))]
        std::fs::create_dir(&folder)?;
        Ok(Self(folder))
    }

    fn write(&self, name: &str, text: impl AsRef<[u8]>) -> std::io::Result<PathBuf> {
        let file = self.0.join(name);
        std::fs::write(&file, text)?;
        Ok(file)
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        // What is left is small and in a folder that is emptied.
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn kind(program: &Path, arguments: &[String]) -> Option<Kind> {
    let name = program.file_stem()?.to_str()?.to_lowercase();
    let arguments: Vec<_> = arguments.iter().map(|a| a.to_lowercase()).collect();
    match &*name {
        "zsh" => Some(Kind::Zsh),
        // Others decide themselves which files are read.
        "bash" => arguments.iter().all(|a| a == "-i").then_some(Kind::Bash),
        "powershell" | "pwsh" => {
            let plain = ["-nologo", "-noexit", "-noprofile", "-nop"];
            let plain = arguments.iter().all(|a| plain.contains(&&**a));
            plain.then_some(Kind::PowerShell)
        }
        _ => None,
    }
}

/// As text that this shell takes literally.
fn quoted(text: &str, kind: Kind) -> String {
    let quote = match kind {
        Kind::PowerShell => "''",
        _ => r"'\''",
    };
    format!("'{}'", text.replace('\'', quote))
}

/// The commands as a file that the shell reads as its history.
fn history(commands: &[String], kind: Kind) -> Vec<u8> {
    let mut file = Vec::new();
    for command in commands {
        match kind {
            Kind::Zsh if !command.ends_with('\\') => {
                file.extend_from_slice(b": 0:0;");
                for byte in command.replace('\n', "\\\n").bytes() {
                    // Zsh writes some bytes as two.
                    match byte {
                        0x83..=0xa2 => file.extend([0x83, byte ^ 0x20]),
                        byte => file.push(byte),
                    }
                }
                file.push(b'\n');
            }
            // Its file has one line for each, and a number after this sign is
            // a time.
            Kind::Bash if !command.contains('\n') && !command.starts_with('#') => {
                file.extend_from_slice(command.as_bytes());
                file.push(b'\n');
            }
            _ => {}
        }
    }
    file
}

/// The reverse of what the scripts do to a text, so that it has no end marks.
fn plain(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut letters = text.chars();
    while let Some(letter) = letters.next() {
        plain.push(match letter {
            '\\' => match letters.next() {
                Some('n') => '\n',
                Some('r') => '\r',
                Some('e') => '\u{1b}',
                Some('a') => '\u{7}',
                Some(letter) => letter,
                None => '\\',
            },
            letter => letter,
        });
    }
    plain
}

impl Shell {
    /// A new one, or one that goes on.
    pub fn new(kept: Option<Kept>) -> Self {
        let key = format!("{:016x}", RandomState::new().build_hasher().finish());
        let mut kept = kept.unwrap_or_default();
        let offers = kept.running.take();
        Self {
            start: format!("\x1b]7707;{key};").into(),
            key,
            begun: Vec::new(),
            kind: None,
            files: None,
            kept,
            offers,
            to_type: false,
            ran: false,
            at_prompt: false,
            marks: 0,
        }
    }

    /// Prepares a command that starts the shell. It starts as usual if that is
    /// not possible.
    pub fn prepare(&mut self, command: &Command, builder: &mut CommandBuilder) {
        if let Some(folder) = command.get_current_dir() {
            self.kept.folder = folder.to_owned();
        }
        let arguments = command.get_args();
        let arguments: Vec<_> = arguments
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect();
        let Some(kind) = kind(Path::new(command.get_program()), &arguments) else {
            return;
        };
        if let Ok(files) = self.write_files(kind, builder) {
            self.kind = Some(kind);
            self.files = Some(files);
        }
    }

    fn write_files(&mut self, kind: Kind, builder: &mut CommandBuilder) -> std::io::Result<Files> {
        let files = Files::new(&self.key)?;
        let commands = &self.kept.commands;
        let with = |script: &str, history: &str| {
            script
                .replace("@KEY@", &self.key)
                .replace("@HISTORY@", history)
        };
        let path = |file: &Path| quoted(&file.to_string_lossy(), kind);
        match kind {
            Kind::Zsh => {
                let history = files.write("history", history(commands, kind))?;
                let offers = self.offers.as_deref().unwrap_or_default();
                let script = with(ZSH, &path(&history)).replace("@OFFERS@", &quoted(offers, kind));
                files.write(".zshenv", script)?;
                // The script puts it back before anything else is read.
                match builder.get_env("ZDOTDIR").map(ToOwned::to_owned) {
                    Some(own) => builder.env("VERSO_ZDOTDIR", own),
                    None => builder.env_remove("VERSO_ZDOTDIR"),
                }
                builder.env("ZDOTDIR", &files.0);
            }
            Kind::Bash => {
                let history = files.write("history", history(commands, kind))?;
                let script = files.write("bashrc", with(BASH, &path(&history)))?;
                let arguments = [script.as_os_str(), "-i".as_ref()];
                let place = builder.get_argv().len().min(1);
                builder.get_argv_mut().truncate(place);
                builder.arg("--init-file");
                builder.args(arguments);
                self.to_type = true;
            }
            Kind::PowerShell => {
                let commands = commands.iter().map(|command| quoted(command, kind));
                let commands = commands.collect::<Vec<_>>().join(",\n");
                let script = files.write("profile.ps1", with(POWERSHELL, &commands))?;
                // Running the file itself is not allowed on most computers.
                let read = format!(
                    "Invoke-Expression ([IO.File]::ReadAllText({}))",
                    path(&script)
                );
                builder.args(["-NoExit", "-Command", &read]);
                self.to_type = true;
            }
        }
        Ok(files)
    }

    /// Finds the marks in the output, with the place where each ends.
    pub fn find(&mut self, bytes: &[u8]) -> Vec<(usize, Mark)> {
        let mut found = Vec::new();
        let mut at = 0;
        while at < bytes.len() {
            if self.begun.is_empty() {
                let next = bytes[at..].iter().position(|&byte| byte == b'\x1b');
                let Some(next) = next else {
                    break;
                };
                at += next;
            }
            let byte = bytes[at];
            at += 1;
            let length = self.begun.len();
            if length >= self.start.len() {
                if byte == b'\x07' {
                    let text = String::from_utf8_lossy(&self.begun[self.start.len()..]);
                    let mark = match text.split_once(';') {
                        Some(("prompt", folder)) => Some(Mark::Prompt(plain(folder).into())),
                        Some(("run", command)) => Some(Mark::Run(plain(command))),
                        _ => None,
                    };
                    found.extend(mark.map(|mark| (at, mark)));
                    self.begun.clear();
                } else if length > LONGEST_MARK {
                    self.begun.clear();
                } else {
                    self.begun.push(byte);
                }
            } else if self.start[length] == byte {
                self.begun.push(byte);
            } else {
                self.begun.clear();
                if byte == self.start[0] {
                    self.begun.push(byte);
                }
            }
        }
        found
    }

    /// Notes a prompt. `output` is what was shown until then.
    pub fn prompts(&mut self, folder: PathBuf, output: impl FnOnce() -> String) {
        self.marks += 1;
        self.at_prompt = true;
        // They have been read. Nobody would delete them if Verso ends.
        self.files = None;
        self.kept.folder = folder;
        self.kept.running = None;
        // Otherwise each restart would add another empty prompt.
        if self.ran {
            self.kept.output = output();
        }
    }

    pub fn runs(&mut self, command: String) {
        self.marks += 1;
        self.at_prompt = false;
        self.ran = true;
        self.offers = None;
        // A space at the start asks shells to forget it.
        let private = command.starts_with(' ') || command.trim().is_empty();
        if private || command.len() > LONGEST_COMMAND {
            return;
        }
        let commands = &mut self.kept.commands;
        if commands.last() != Some(&command) {
            commands.push(command.clone());
            let extra = commands.len().saturating_sub(MOST_COMMANDS);
            commands.drain(..extra);
        }
        self.kept.running = Some(command);
    }

    /// What to type now, once the shell reads. `marks_paste` says whether it
    /// can take pasted text as such.
    pub fn types(&mut self, marks_paste: bool) -> Option<String> {
        let ready = self.kind == Some(Kind::PowerShell) || marks_paste;
        if !(self.at_prompt && self.to_type && ready) {
            return None;
        }
        self.to_type = false;
        // Where each line would run at once, it can still be found with a key.
        let offers = self.offers.clone();
        offers.filter(|text| marks_paste || !text.contains('\n'))
    }

    /// Whether what it shows now has to be read to remember it.
    pub fn shows_more(&self) -> bool {
        match self.marks {
            // It says nothing about itself.
            0 => true,
            _ => self.ran && !self.at_prompt,
        }
    }

    pub fn kept(&self) -> Kept {
        let mut kept = self.kept.clone();
        if kept.running.is_none() {
            kept.running.clone_from(&self.offers);
        }
        kept
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_are_found_in_pieces() {
        let mut shell = Shell::new(None);
        let key = shell.key.clone();
        let text = format!(
            "a\x1b[1mb\x1b]7707;{key};prompt;/a\\\\b\x07$ \x1b\x1b]7707;{key};run;x\\ny\x07\
             \x1b]7707;wrong;run;rm\x07"
        );
        let marks = [Mark::Prompt("/a\\b".into()), Mark::Run("x\ny".into())];
        let whole = shell.find(text.as_bytes());
        assert_eq!(
            whole
                .iter()
                .map(|(_, mark)| mark.clone())
                .collect::<Vec<_>>(),
            marks
        );
        assert!(text[whole[0].0..].starts_with("$ "));
        let pieces = text
            .as_bytes()
            .chunks(3)
            .flat_map(|piece| shell.find(piece));
        assert_eq!(pieces.map(|(_, mark)| mark).collect::<Vec<_>>(), marks);
    }

    #[test]
    fn commands_are_remembered_until_others_run() {
        let kept = Kept {
            running: Some("serve".into()),
            output: "old".into(),
            ..Kept::default()
        };
        let mut shell = Shell::new(Some(kept));
        shell.prompts("/a".into(), || unreachable!());
        // Nothing has changed if nothing ran.
        assert_eq!(shell.kept().running.as_deref(), Some("serve"));
        assert_eq!(shell.kept().output, "old");
        shell.runs(" secret".into());
        shell.prompts("/b".into(), || "new".into());
        for command in ["make", "make", "ls"] {
            shell.runs(command.into());
        }
        let kept = shell.kept();
        assert_eq!(kept.commands, ["make", "ls"]);
        assert_eq!(kept.running.as_deref(), Some("ls"));
        assert_eq!((kept.folder, &*kept.output), ("/b".into(), "new"));
    }
}
