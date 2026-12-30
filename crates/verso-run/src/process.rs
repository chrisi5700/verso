//! Starts programs with the environment that they need.

use crate::{Step, visual_studio};
use std::process::Command;
use verso_core::background_command;
use verso_terminal::Terminal;

/// Takes out what Cargo tells the programs it runs, as Verso may be one of
/// them. It would build others anew.
fn clean(command: &mut Command) {
    for (name, _) in std::env::vars_os() {
        let text = name.to_string_lossy();
        if ["CARGO_PKG_", "CARGO_MANIFEST_", "CARGO_BIN_"]
            .iter()
            .any(|start| text.starts_with(start))
        {
            command.env_remove(&name);
        }
    }
}

/// Everything but where the output goes. This can take seconds.
pub(crate) fn set_up(command: &mut Command, step: &Step) {
    command.args(&step.arguments).current_dir(&step.folder);
    if let Some(target) = &step.visual_studio {
        command.envs(visual_studio::environment(target));
    }
    clean(command);
}

/// Makes the file that asks for something, if there is one.
pub(crate) fn ask(step: &Step) -> Result<(), String> {
    let Some(file) = &step.asks else {
        return Ok(());
    };
    let folder = file.parent().unwrap_or(file);
    let made = std::fs::create_dir_all(folder).and_then(|()| std::fs::write(file, ""));
    made.map_err(|error| format!("{}: {error}", file.display()))
}

/// Runs one step to its end, as [`Terminal::run`] does.
pub fn run(
    step: &Step,
    terminal: &Terminal,
    heard: &mut dyn FnMut(Vec<String>),
) -> Result<bool, String> {
    ask(step)?;
    let mut command = background_command(&step.program);
    set_up(&mut command, step);
    terminal.run(&command, heard)
}
