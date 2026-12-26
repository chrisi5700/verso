use std::ffi::OsStr;
use std::path::Path;
use std::process::Command;

/// A command for a helper process that the user should not see.
///
/// Windows opens a console window for every console program started by a
/// graphical one unless told not to.
pub fn background_command(program: impl AsRef<OsStr>) -> Command {
    #[allow(unused_mut, reason = "only changed on Windows")]
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// Variables that would point Git at another repository or alter its output.
/// They are set when Verso is started from a Git hook, for example.
const CLEARED: &[&str] = &[
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_DIFF_OPTS",
    "GIT_DIR",
    "GIT_GLOB_PATHSPECS",
    "GIT_ICASE_PATHSPECS",
    "GIT_INDEX_FILE",
    "GIT_LITERAL_PATHSPECS",
    "GIT_NAMESPACE",
    "GIT_NOGLOB_PATHSPECS",
    "GIT_OBJECT_DIRECTORY",
    "GIT_PREFIX",
    "GIT_WORK_TREE",
];

/// The user's `git`, run in a folder, with messages in English and without
/// questions on a terminal.
pub fn git_command(directory: &Path) -> Command {
    let mut command = background_command("git");
    command.arg("-C").arg(directory);
    for name in CLEARED {
        command.env_remove(name);
    }
    command.env("GIT_TERMINAL_PROMPT", "0").env("LC_ALL", "C");
    command
}
