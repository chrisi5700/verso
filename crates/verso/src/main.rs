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
    let path = std::env::args_os()
        .nth(1)
        .map_or_else(|| PathBuf::from("."), PathBuf::from);
    match Repository::discover(&path) {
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
