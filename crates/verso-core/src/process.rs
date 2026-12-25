use std::ffi::OsStr;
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
