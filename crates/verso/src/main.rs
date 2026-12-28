#![cfg_attr(windows, windows_subsystem = "windows")]

use std::path::PathBuf;
use std::process::ExitCode;
use verso_git::Repository;

fn main() -> ExitCode {
    // Codex runs this program before every command.
    if std::env::args_os()
        .nth(1)
        .is_some_and(|first| first == verso_agent::HOOK)
    {
        verso_agent::relay();
        return ExitCode::SUCCESS;
    }
    // It starts itself for files that might be its end.
    if std::env::args_os()
        .nth(1)
        .is_some_and(|first| first == verso_mesh::READ_CAD)
    {
        verso_mesh::serve();
        return ExitCode::SUCCESS;
    }
    let path = std::env::args_os()
        .nth(1)
        .map_or_else(|| PathBuf::from("."), PathBuf::from);
    match Repository::open(&path) {
        Ok(repository) => {
            verso::run(repository);
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("verso: {error}");
            ExitCode::FAILURE
        }
    }
}
