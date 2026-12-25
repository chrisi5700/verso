//! Prints a summary of the working tree. The GPUI window will replace this.

use std::path::PathBuf;
use std::process::ExitCode;
use verso_git::{Body, ChangeSet, Comparison, Endpoint, LineOrigin, Repository};

fn main() -> ExitCode {
    let path = std::env::args_os()
        .nth(1)
        .map_or_else(|| PathBuf::from("."), PathBuf::from);
    match summarize(&path) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("verso: {error}");
            ExitCode::FAILURE
        }
    }
}

fn summarize(path: &std::path::Path) -> verso_git::Result<()> {
    let repository = Repository::discover(path)?;
    let status = repository.status()?;
    let staged = Comparison::new(Endpoint::Revision(repository.head()?), Endpoint::Index)?;

    println!("{}", repository.root().display());
    println!("Branch: {}", status.branch.as_deref().unwrap_or("detached"));
    print_changes("Staged", &repository.diff(&staged)?);
    print_changes("Unstaged", &repository.diff(&Comparison::unstaged())?);
    print_paths("Untracked", &status.untracked);
    print_paths("Conflicted", &status.conflicted);
    Ok(())
}

fn print_changes(title: &str, changes: &ChangeSet) {
    println!("\n{title}: {}", changes.files.len());
    for file in &changes.files {
        let Some(version) = file.after.as_ref().or(file.before.as_ref()) else {
            continue;
        };
        let summary = match &file.body {
            Body::Binary => "binary".to_owned(),
            Body::Text(hunks) => {
                let origins = || hunks.iter().flat_map(|h| &h.lines).map(|l| l.origin);
                let added = origins()
                    .filter(|o| matches!(o, LineOrigin::Added { .. }))
                    .count();
                let removed = origins()
                    .filter(|o| matches!(o, LineOrigin::Removed { .. }))
                    .count();
                format!("+{added} -{removed}")
            }
        };
        println!("  {:?} {} ({summary})", file.kind, version.path);
    }
}

fn print_paths(title: &str, paths: &[verso_core::RepoPath]) {
    if !paths.is_empty() {
        println!("\n{title}: {}", paths.len());
        for path in paths {
            println!("  {path}");
        }
    }
}
