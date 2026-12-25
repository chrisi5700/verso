//! Every command, defined once. Menus, buttons, hints and the command search
//! all read from here.

use gpui::{Action, App, KeyBinding, Window};
use gpui_component::kbd::Kbd;

/// Runs a command. Shortcuts, menus and buttons all send this.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Action)]
#[action(namespace = verso, no_json)]
pub struct Run(pub Command);

/// The menu a command is found in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    File,
    Edit,
    View,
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
            fn default_keys(self) -> Option<&'static str> {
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
        Quit "Quit" "mod-q",
    }
    Edit {
        CopyPath "Copy path",
        CopyFullPath "Copy full path",
    }
    View {
        SearchCommands "Search commands" "mod-shift-p",
        ShowFiles "Show all files" "mod-shift-e",
        ShowChanges "Show changes" "mod-shift-g",
        ToggleSidebar "Show or hide the sidebar" "mod-b",
        ChangesAsList "Show changes as a list",
        ChangesAsTree "Show changes as a tree",
        ShowGitStatus "Show Git status",
        LayoutCode "Show only code",
        LayoutBoth "Show code and agent",
        LayoutAgent "Show only the agent",
        ToggleOldCode "Show or hide old code" "alt-o",
        OldCodeBelow "Show old code below",
        OldCodeInPlace "Show old code in place",
        OldCodeUnfolded "Show old code unfolded",
        CompareWithLastCommit "Compare with the last commit",
        CompareWithMain "Compare with the main branch",
    }
    Go {
        GoToFile "Go to file" "mod-p",
        NextChange "Next change" "f7",
        PreviousChange "Previous change" "shift-f7",
    }
}

impl Command {
    /// The current shortcut, as shown to the user.
    pub fn shortcut(self, window: &Window) -> Option<String> {
        let binding = window.highest_precedence_binding_for_action(&Run(self))?;
        let keys = binding.keystrokes().iter();
        let keys: Vec<_> = keys.map(|key| Kbd::format(key.inner())).collect();
        Some(keys.join(" "))
    }
}

pub fn bind_defaults(cx: &mut App) {
    let modifier = if cfg!(target_os = "macos") {
        "cmd-"
    } else {
        "ctrl-"
    };
    let bindings = Command::ALL.iter().filter_map(|&command| {
        let keys = command.default_keys()?.replace("mod-", modifier);
        let action = Box::new(Run(command));
        let binding = KeyBinding::load(&keys, action, None, false, None, cx);
        Some(binding.expect("the default shortcuts are valid"))
    });
    let bindings: Vec<_> = bindings.collect();
    cx.bind_keys(bindings);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn names_and_default_shortcuts_are_unique() {
        let names: HashSet<_> = Command::ALL.iter().map(|c| c.name()).collect();
        assert_eq!(names.len(), Command::ALL.len());
        let mut used = HashSet::new();
        for keys in Command::ALL.iter().filter_map(|c| c.default_keys()) {
            assert!(used.insert(keys), "{keys} is used twice");
        }
    }
}
