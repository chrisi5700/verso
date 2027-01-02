//! Pull requests on GitHub, through `gh`, the tool the user has installed and
//! signed in with. Verso never sees the password or token.

mod answer;

pub use answer::{Check, Details, Method, Own, PullRequest, Review, Rules, State, Verdict};

use answer::{RawDetails, RawOwn, RawPull, RawRules};
use serde::de::DeserializeOwned;
use std::io::Write;
use std::path::PathBuf;
use std::process::Stdio;
use verso_core::background_command;

/// Why there is no answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trouble {
    NotInstalled,
    NotSignedIn,
    /// The repository is not on GitHub.
    Elsewhere,
    Other(String),
}

impl std::fmt::Display for Trouble {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotInstalled => "The GitHub tool gh is not installed.",
            Self::NotSignedIn => "gh is not signed in. Run gh auth login in a terminal.",
            Self::Elsewhere => "This repository is not on GitHub.",
            Self::Other(why) => why,
        })
    }
}

impl std::error::Error for Trouble {}

type Result<T> = std::result::Result<T, Trouble>;

/// A pull request that does not exist yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Draft {
    pub head: String,
    pub base: String,
    pub title: String,
    pub body: String,
    /// Whether it says that it is not ready yet.
    pub draft: bool,
}

/// The GitHub repository that a folder belongs to.
#[derive(Clone, Debug)]
pub struct Hub {
    program: PathBuf,
    folder: PathBuf,
}

impl Hub {
    pub fn new(folder: impl Into<PathBuf>) -> Self {
        Self::with_program("gh", folder)
    }

    /// Runs another program in place of `gh`.
    pub fn with_program(program: impl Into<PathBuf>, folder: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            folder: folder.into(),
        }
    }

    fn run(&self, args: &[&str], input: &str) -> Result<Vec<u8>> {
        let mut gh = background_command(&self.program);
        gh.args(args).current_dir(&self.folder);
        // It neither asks on a terminal nor adds colours or news.
        gh.env("GH_PROMPT_DISABLED", "1")
            .env("GH_NO_UPDATE_NOTIFIER", "1")
            .env("NO_COLOR", "1")
            .env_remove("GH_FORCE_TTY")
            .env_remove("CLICOLOR_FORCE")
            .env_remove("GIT_DIR")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let output = gh.spawn().and_then(|mut child| {
            if let Some(mut stdin) = child.stdin.take() {
                // It may end without reading, and then says why.
                let _ = stdin.write_all(input.as_bytes());
            }
            child.wait_with_output()
        });
        let output = output.map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound if self.folder.exists() => Trouble::NotInstalled,
            _ => Trouble::Other(format!("gh could not be started: {error}")),
        })?;
        if output.status.success() {
            return Ok(output.stdout);
        }
        let text = String::from_utf8_lossy(&output.stderr);
        let text = text.trim();
        Err(match text {
            // This one suggests to sign in as well.
            _ if text.contains("no git remotes found")
                || text.contains("none of the git remotes") =>
            {
                Trouble::Elsewhere
            }
            _ if output.status.code() == Some(4) || text.contains("gh auth login") => {
                Trouble::NotSignedIn
            }
            "" => Trouble::Other(format!("gh failed with {}", output.status)),
            text => Trouble::Other(text.to_owned()),
        })
    }

    fn read<T: DeserializeOwned>(&self, args: &[&str]) -> Result<T> {
        let output = self.run(args, "")?;
        let read = serde_json::from_slice(&output);
        read.map_err(|error| {
            Trouble::Other(format!("The answer of gh was not understood: {error}"))
        })
    }

    /// The open pull requests, latest first, up to a hundred.
    pub fn list(&self) -> Result<Vec<PullRequest>> {
        self.pulls("--state=open", "--limit=100")
    }

    /// Those that were merged last.
    pub fn merged(&self) -> Result<Vec<PullRequest>> {
        self.pulls("--state=merged", "--limit=40")
    }

    /// Those that the user has opened, in any state, latest first.
    pub fn own(&self) -> Result<Vec<Own>> {
        let args = ["pr", "list", "--author=@me", "--state=all", "--limit=200"];
        let raw: Vec<RawOwn> = self.read(&[&args[..], &["--json", RawOwn::FIELDS]].concat())?;
        Ok(raw.into_iter().map(Own::from).collect())
    }

    fn pulls(&self, state: &str, most: &str) -> Result<Vec<PullRequest>> {
        let args = ["pr", "list", state, most, "--json"];
        let raw: Vec<RawPull> = self.read(&[&args[..], &[RawPull::FIELDS]].concat())?;
        Ok(raw.into_iter().map(PullRequest::from).collect())
    }

    pub fn details(&self, number: u64) -> Result<Details> {
        let number = number.to_string();
        let args = ["pr", "view", &number, "--json", RawDetails::FIELDS];
        Ok(self.read::<RawDetails>(&args)?.into())
    }

    /// What the user may do, and how things are merged there.
    pub fn rules(&self) -> Result<Rules> {
        let args = ["repo", "view", "--json", RawRules::FIELDS];
        Ok(self.read::<RawRules>(&args)?.into())
    }

    /// Opens a pull request for a branch that was pushed, and returns its
    /// address.
    pub fn create(&self, new: &Draft) -> Result<String> {
        let (head, base) = (
            format!("--head={}", new.head),
            format!("--base={}", new.base),
        );
        let title = format!("--title={}", new.title);
        let mut args = vec!["pr", "create", &head, &base, &title, "--body-file=-"];
        if new.draft {
            args.push("--draft");
        }
        let output = self.run(&args, &new.body)?;
        let output = String::from_utf8_lossy(&output);
        Ok(output.lines().last().unwrap_or_default().trim().to_owned())
    }

    /// Merges a pull request if its branch is still at `head`. Rules of the
    /// repository are never bypassed.
    pub fn merge(&self, number: u64, method: Method, head: &str) -> Result<()> {
        let number = number.to_string();
        let method = match method {
            Method::Merge => "--merge",
            Method::Squash => "--squash",
            Method::Rebase => "--rebase",
        };
        let head = format!("--match-head-commit={head}");
        self.run(&["pr", "merge", &number, method, &head], "")?;
        Ok(())
    }

    /// Lets a pull request be merged into another branch than before.
    pub fn set_base(&self, number: u64, base: &str) -> Result<()> {
        let (number, base) = (number.to_string(), format!("--base={base}"));
        self.run(&["pr", "edit", &number, &base], "")?;
        Ok(())
    }

    /// Says that a draft is ready.
    pub fn ready(&self, number: u64) -> Result<()> {
        self.run(&["pr", "ready", &number.to_string()], "")?;
        Ok(())
    }

    pub fn comment(&self, number: u64, text: &str) -> Result<()> {
        let args = ["pr", "comment", &number.to_string(), "--body-file=-"];
        self.run(&args, text)?;
        Ok(())
    }
}
