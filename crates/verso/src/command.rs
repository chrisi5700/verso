//! Every command, defined once. Menus, buttons, hints and the command search
//! all read from here.

use crate::settings::{self, Settings};
use gpui::{
    Action, App, Global, KeyBinding, KeyBindingContextPredicate, Keystroke, NoAction,
    OperatingSystem, Unbind,
};
use gpui_component::kbd::Kbd;
use std::path::PathBuf;
use std::sync::LazyLock;

/// Runs a command. Shortcuts, menus and buttons all send this.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Action)]
#[action(namespace = verso, no_json)]
pub struct Run(pub Command);

/// Builds a project in another mode from now on. The project decides which
/// ones there are, so these are no commands.
#[derive(Clone, Debug, PartialEq, Eq, Action)]
#[action(namespace = verso, no_json)]
pub struct ChooseMode {
    pub project: String,
    pub mode: String,
}

/// Debugs a language with another debugger from now on. The definitions decide
/// which ones there are.
#[derive(Clone, Debug, PartialEq, Eq, Action)]
#[action(namespace = verso, no_json)]
pub struct ChooseDebugger {
    pub language: String,
    pub debugger: String,
}

/// Opens a folder that was open before. These are no commands either.
#[derive(Clone, Debug, PartialEq, Eq, Action)]
#[action(namespace = verso, no_json)]
pub struct OpenRecent(pub PathBuf);

/// The menu a command is found in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    File,
    Edit,
    Selection,
    View,
    Git,
    Run,
    Agent,
    Go,
}

macro_rules! commands {
    ($($group:ident { $($command:ident $name:literal $($keys:literal)?,)+ })+) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Command {
            $($($command,)+)+
        }

        impl Command {
            pub const ALL: &[Self] = &[$($(Self::$command,)+)+];

            pub fn group(self) -> Group {
                match self {
                    $($(Self::$command)|+ => Group::$group,)+
                }
            }

            pub fn name(self) -> &'static str {
                match self {
                    $($(Self::$command => $name,)+)+
                }
            }

            /// The shortcut before any changes by the user.
            pub fn default_keys(self) -> Option<&'static str> {
                let keys: &[&'static str] = match self {
                    $($(Self::$command => &[$($keys)?],)+)+
                };
                keys.first().copied()
            }
        }
    };
}

// `mod` stands for Cmd on macOS and Ctrl elsewhere.
commands! {
    File {
        OpenFolder "Open folder" "mod-o",
        NewFile "New file",
        NewFolder "New folder",
        RenameFile "Rename this file",
        Save "Save" "mod-s",
        SaveAll "Save all" "mod-alt-s",
        OpenSettings "Settings" "mod-,",
        OpenSettingsFile "Open settings file",
        CloseTab "Close tab" "mod-w",
        Quit "Quit" "mod-q",
    }
    Edit {
        Undo "Undo" "mod-z",
        Redo "Redo" "mod-shift-z",
        Cut "Cut" "mod-x",
        Copy "Copy" "mod-c",
        Paste "Paste" "mod-v",
        Find "Find" "mod-f",
        Replace "Replace" "mod-h",
        SearchFiles "Search in all files" "mod-shift-f",
        FindNext "Find next" "f3",
        FindPrevious "Find previous" "shift-f3",
        CopyPath "Copy path",
        CopyFullPath "Copy full path",
    }
    Selection {
        SelectAll "Select all" "mod-a",
        SelectLine "Select line" "mod-l",
        SelectWord "Select word" "mod-d",
    }
    View {
        SearchCommands "Search commands" "mod-shift-p",
        ShowFiles "Show all files" "mod-shift-e",
        ShowChanges "Show changes" "mod-shift-g",
        ShowBreakpoints "Show breakpoints" "mod-shift-d",
        ShowQueue "Show builds and tests in the queue" "mod-shift-j",
        OpenVers "Open your Vers world",
        ShowBranches "Show branches and worktrees" "mod-shift-b",
        ToggleSidebar "Show or hide the sidebar" "mod-b",
        ToggleIgnored "Show or hide files that Git ignores",
        ChangesAsList "Show changes as a list",
        ChangesAsTree "Show changes as a tree",
        ChangesByPurpose "Show changes by purpose",
        SortChanges "Sort new changes by purpose",
        ProposePurposes "Propose purposes again and sort all changes",
        LayoutCode "Show only code",
        LayoutBoth "Show code and agent",
        LayoutAgent "Show only the agent",
        ToggleOldCode "Show or hide old code" "alt-o",
        OldCodeBelow "Show old code below",
        OldCodeInPlace "Show old code in place",
        OldCodeUnfolded "Show old code unfolded",
        ToggleRendered "Show page rendered or as text" "alt-m",
        OpenInBrowser "Open page in browser",
        ShowUncommitted "Show uncommitted changes",
        ShowBranch "Show all changes of the branch or pull request",
        ShowCommits "Show the commits of the branch",
        ShowCommit "Find a commit" "mod-shift-h",
        EarlierCommit "Show the commit before this one" "alt-pagedown",
        LaterCommit "Show the commit after this one" "alt-pageup",
        ShowWorkingTree "Go back from a commit or another branch",
    }
    Git {
        MakeRepository "Create Git repository",
        Commit "Commit" "mod-alt-c",
        NewBranch "New branch" "mod-alt-n",
        Fetch "Fetch from all remotes",
        Pull "Pull",
        Push "Push",
    }
    Run {
        ChooseTask "Run a program, test or command" "mod-shift-r",
        RunAgain "Run again" "f5",
        RunHere "Run the test or program at the cursor" "mod-f5",
        StopRun "Stop what runs" "shift-f5",
        Configure "Configure",
        ConfigureAnew "Configure from scratch",
        DebugTask "Debug a program or test" "mod-alt-d",
        DebugAgain "Debug again" "shift-f9",
        DebugHere "Debug the test or program at the cursor" "mod-shift-f5",
        AttachTo "Debug a program that already runs",
        Continue "Continue the program" "f9",
        Pause "Pause the program",
        StepOver "Step over" "f10",
        StepInto "Step into" "f11",
        StepOut "Step out" "shift-f11",
        ChooseStep "Choose what to step into",
        RunToCursor "Run to the cursor" "alt-f9",
        SetNextLine "Go on from the cursor without running to it",
        StepBack "Step back",
        ContinueBack "Run backwards",
        WatchSelection "Watch the selected code",
        ToggleBreakpoint "Set or remove a breakpoint" "mod-f8",
        EditBreakpoint "Options of the breakpoint" "mod-shift-f8",
        AddFunctionBreakpoint "Stop at a function",
        MuteBreakpoints "Mute all breakpoints",
        ShowDebugLog "Show the log of the debugger",
        NewTerminal "New terminal" "mod-shift-t",
        ToggleOutput "Show or hide the terminal" "mod-j",
        SendOutput "Send the output to the agent",
    }
    Agent {
        WriteToAgent "Write to the agent" "mod-i",
        AddToMessage "Add this code to the message" "mod-shift-i",
        CommentOnCode "Comment on this code" "alt-c",
        SendComments "Send comments to the agent",
        StopAgent "Stop the agent" "mod-.",
        ChooseModel "Choose the model and effort" "alt-p",
        ChoosePermissions "Choose what the agent may do",
        NextPermissions "Switch to the next permissions" "shift-tab",
        UseSkill "Use a skill",
        OpenChat "Go on with an earlier chat" "mod-r",
        ForkChat "Ask on the side in a fork of this chat" "alt-i",
        NewConversation "Start a new conversation",
        NewClaudeChat "Start a conversation with Claude",
        NewCodexChat "Start a conversation with Codex",
        ShowStatistics "Show tokens and costs",
        ShowRemote "Remote control",
    }
    Go {
        GoToFile "Go to file" "mod-p",
        GoToSymbol "Go to symbol" "mod-t",
        GoToDefinition "Go to definition" "f12",
        FindReferences "Find references" "shift-f12",
        FindCallers "Find callers" "alt-f12",
        Back "Go back" "mod-alt-left",
        Forward "Go forward" "mod-alt-right",
        NextTab "Next tab" "ctrl-tab",
        PreviousTab "Previous tab" "ctrl-shift-tab",
        NextChange "Next change" "f7",
        PreviousChange "Previous change" "shift-f7",
        MarkReviewed "Mark change as reviewed" "alt-r",
        MarkAll "Mark all changes as reviewed",
    }
}

static IDS: LazyLock<Vec<String>> = LazyLock::new(|| {
    let ids = Command::ALL.iter().map(|command| {
        let mut id = String::new();
        for c in format!("{command:?}").chars() {
            if c.is_uppercase() && !id.is_empty() {
                id.push('-');
            }
            id.push(c.to_ascii_lowercase());
        }
        id
    });
    ids.collect()
});

impl Command {
    /// The name in the settings file, such as `go-to-file`.
    pub fn id(self) -> &'static str {
        &IDS[self as usize]
    }

    pub fn from_id(id: &str) -> Option<Self> {
        let index = IDS.iter().position(|known| known == id)?;
        Some(Self::ALL[index])
    }

    /// Whether it is listed in its menu. The others are at hand where they
    /// matter: in the panel of the debugger, beside the code, in the list of
    /// breakpoints or with a right click.
    pub fn in_menu(self) -> bool {
        !matches!(
            self,
            Self::Continue
                | Self::Pause
                | Self::StepOver
                | Self::StepInto
                | Self::StepOut
                | Self::ChooseStep
                | Self::RunToCursor
                | Self::SetNextLine
                | Self::StepBack
                | Self::ContinueBack
                | Self::WatchSelection
                | Self::ToggleBreakpoint
                | Self::EditBreakpoint
                | Self::AddFunctionBreakpoint
                | Self::MuteBreakpoints
                | Self::ShowDebugLog
        )
    }

    /// Whether a divider comes before it in its menu.
    pub fn starts_section(self) -> bool {
        matches!(
            self,
            Self::NewFile
                | Self::Save
                | Self::OpenSettings
                | Self::CloseTab
                | Self::Cut
                | Self::Find
                | Self::CopyPath
                | Self::ShowFiles
                | Self::ChangesAsList
                | Self::LayoutCode
                | Self::ToggleOldCode
                | Self::ShowUncommitted
                | Self::Fetch
                | Self::StopRun
                | Self::Configure
                | Self::DebugTask
                | Self::NewTerminal
                | Self::ChooseModel
                | Self::OpenChat
                | Self::ShowStatistics
                | Self::GoToDefinition
                | Self::Back
                | Self::NextTab
                | Self::NextChange
        )
    }

    /// Where the shortcut works. Text fields let keys through that they have no
    /// use for, and those must not reach the code from there.
    fn context(self) -> Option<&'static str> {
        if self == Self::NextPermissions {
            // Elsewhere it moves text to the left.
            return Some("Agent > Input");
        }
        let text = matches!(
            self,
            Self::Undo
                | Self::Redo
                | Self::Cut
                | Self::Copy
                | Self::Paste
                | Self::SelectAll
                | Self::SelectLine
                | Self::SelectWord
        );
        text.then_some("Code")
    }

    /// The current shortcut, as shown to the user. It comes from the settings
    /// and not from the window, which knows only those that work where the
    /// focus is.
    pub fn shortcut(self, cx: &App) -> Option<String> {
        let keys = settings::get(cx).shortcut(self)?;
        let keys = keys.split_whitespace().map(|key| {
            let key = Keystroke::parse_with_os(key, current_os()).ok()?;
            Some(Kbd::format(&key))
        });
        Some(keys.collect::<Option<Vec<_>>>()?.join(" "))
    }
}

pub fn current_os() -> OperatingSystem {
    if cfg!(target_os = "macos") {
        OperatingSystem::Mac
    } else if cfg!(target_os = "windows") {
        OperatingSystem::Windows
    } else {
        OperatingSystem::Linux
    }
}

/// Replaces `mod` with the main modifier key of this system.
pub fn expand(keys: &str) -> String {
    let modifier = if cfg!(target_os = "macos") {
        "cmd-"
    } else {
        "ctrl-"
    };
    keys.replace("mod-", modifier)
}

/// Where a shortcut leaves its key to the program in a terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Yields {
    Never,
    /// Only to one that uses the whole screen, such as an editor.
    FullScreen,
    Always,
}

/// Shells and editors use most keys with Ctrl or Alt. Those with two of the
/// modifier keys are left to Verso.
fn yields(command: Command, keys: &str) -> Yields {
    let first = keys.split_whitespace().next().unwrap_or_default();
    let Ok(key) = Keystroke::parse_with_os(first, current_os()) else {
        return Yields::Never;
    };
    let held = key.modifiers;
    // The way out of the terminal.
    if command == Command::ToggleOutput || held.platform {
        return Yields::Never;
    }
    let name = key.key.as_str();
    let letter = matches!(name.as_bytes(), [b'a'..=b'z' | b'[' | b']' | b'\\' | b'/']);
    match (held.control, held.alt, held.shift) {
        (true, false, false) | (false, true, false) if letter => match command {
            Command::Find => Yields::FullScreen,
            _ => Yields::Always,
        },
        // Such as F5.
        (false, false, _) => Yields::FullScreen,
        _ => Yields::Never,
    }
}

/// The shortcuts put in force last time.
struct Bound(Vec<(String, Option<&'static str>)>);

impl Global for Bound {}

/// Puts the shortcuts from the settings in force instead of earlier ones.
pub fn bind(settings: &Settings, cx: &mut App) {
    let earlier = cx.try_global::<Bound>().map_or(&[][..], |bound| &bound.0);
    let load = |keys: &str, context: Option<&str>, action: Box<dyn Action>| {
        let context = context.map(|context| {
            let parsed = KeyBindingContextPredicate::parse(context);
            parsed.expect("the names of contexts are valid").into()
        });
        KeyBinding::load(keys, action, context, false, None, cx).ok()
    };
    let unbind = |(keys, context): &(String, Option<&str>)| {
        // Only our commands: the keys may also mean something in a text field.
        load(keys, *context, Box::new(Unbind("verso::Run".into())))
    };
    let mut bindings: Vec<_> = earlier.iter().filter_map(unbind).collect();
    let mut bound = Vec::new();
    // After the others, as the last one counts.
    let mut in_terminal = Vec::new();
    for &command in Command::ALL {
        let Some(keys) = settings.shortcut(command) else {
            continue;
        };
        if let Some(binding) = load(&keys, command.context(), Box::new(Run(command))) {
            bindings.push(binding);
            bound.push((keys.clone(), command.context()));
        }
        if command.context().is_some() {
            continue;
        }
        let yields = yields(command, &keys);
        for (context, yields) in [
            ("Terminal", yields == Yields::Always),
            ("FullScreen", yields != Yields::Never),
        ] {
            // Said either way, as another command may have had the key.
            let action: Box<dyn Action> = match yields {
                true => Box::new(NoAction {}),
                false => Box::new(Run(command)),
            };
            in_terminal.extend(load(&keys, Some(context), action));
            bound.push((keys.clone(), Some(context)));
        }
    }
    bindings.append(&mut in_terminal);
    cx.bind_keys(bindings);
    cx.set_global(Bound(bound));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn a_terminal_gets_the_keys_that_shells_use() {
        let of = |command: Command| yields(command, &expand(command.default_keys().unwrap()));
        assert_eq!(of(Command::ToggleOutput), Yields::Never);
        assert_eq!(of(Command::NewTerminal), Yields::Never);
        assert_eq!(of(Command::RunAgain), Yields::FullScreen);
        if !cfg!(target_os = "macos") {
            assert_eq!(of(Command::OpenChat), Yields::Always);
            assert_eq!(of(Command::Find), Yields::FullScreen);
        }
    }

    #[test]
    fn names_and_default_shortcuts_are_unique() {
        let names: HashSet<_> = Command::ALL.iter().map(|c| c.name()).collect();
        assert_eq!(names.len(), Command::ALL.len());
        let mut used = HashSet::new();
        assert_eq!(Command::GoToFile.id(), "go-to-file");
        assert_eq!(Command::from_id("go-to-file"), Some(Command::GoToFile));
        for keys in Command::ALL.iter().filter_map(|c| c.default_keys()) {
            assert!(used.insert(keys), "{keys} is used twice");
        }
    }
}
