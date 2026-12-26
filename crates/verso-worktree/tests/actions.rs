//! Branches, commits and remotes, with real repositories.

use std::path::{Path, PathBuf};
use std::process::Command;
use verso_core::RepoPath;
use verso_worktree::*;

fn git(directory: &Path, args: &[&str]) -> String {
    let mut git = Command::new("git");
    let output = git.arg("-C").arg(directory).args(args).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn save(root: &Path, file: &str, text: &str) {
    std::fs::write(root.join(file), text).unwrap();
}

/// Commits everything.
fn step(root: &Path, file: &str, text: &str) -> String {
    save(root, file, text);
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", file]);
    git(root, &["rev-parse", "HEAD"])
}

fn sample(directory: &Path, name: &str) -> PathBuf {
    let root = directory.join(name);
    std::fs::create_dir(&root).unwrap();
    git(&root, &["init", "-q", "-b", "main"]);
    git(&root, &["config", "user.name", "T"]);
    git(&root, &["config", "user.email", "t@example.invalid"]);
    git(&root, &["config", "commit.gpgsign", "false"]);
    step(&root, "a.txt", "a\n");
    root
}

#[test]
fn branches_are_made_renamed_and_deleted() {
    let directory = tempfile::tempdir().unwrap();
    let root = sample(directory.path(), "project");
    let first = git(&root, &["rev-parse", "HEAD"]);
    create(&root, "feat/one", &first).unwrap();
    assert!(create(&root, "feat/one", &first).is_err());
    for name in ["-D", "a b", "", "--list"] {
        assert!(create(&root, name, &first).is_err(), "{name}");
        assert!(start(&root, name).is_err(), "{name}");
        assert!(rename(&root, "feat/one", name).is_err(), "{name}");
    }
    // Uncommitted files come along to a new branch.
    save(&root, "a.txt", "edited\n");
    start(&root, "feat/two").unwrap();
    assert_eq!(git(&root, &["status", "--short"]), "M a.txt");
    let second = step(&root, "a.txt", "two\n");
    rename(&root, "feat/two", "feat/three").unwrap();
    assert_eq!(git(&root, &["branch", "--show-current"]), "feat/three");
    assert!(rename(&root, "feat/three", "feat/one").is_err());

    // Neither one that is checked out nor one that has moved.
    assert!(delete(&root, "feat/three", &second).is_err());
    git(&root, &["switch", "-q", "main"]);
    assert!(delete(&root, "feat/three", &first).is_err());
    delete(&root, "feat/three", &second).unwrap();
    create(&root, "feat/three", &second).unwrap();
    assert_eq!(git(&root, &["rev-parse", "feat/three"]), second);
}

#[test]
fn joining_leaves_no_trace_when_there_is_a_conflict() {
    let directory = tempfile::tempdir().unwrap();
    let root = sample(directory.path(), "project");
    start(&root, "feat").unwrap();
    let before = step(&root, "b.txt", "b\n");
    git(&root, &["switch", "-q", "main"]);
    step(&root, "c.txt", "c\n");
    git(&root, &["switch", "-q", "feat"]);
    let (was, now) = join(&root, "main", &Join::Merge).unwrap();
    assert_eq!(was, before);
    assert_eq!(git(&root, &["rev-parse", "HEAD^1"]), before);
    // Merging again changes nothing.
    let again = join(&root, "main", &Join::Merge).unwrap();
    assert_eq!(again, (now.clone(), now.clone()));
    go_back(&root, &now, &before).unwrap();
    assert!(!root.join("c.txt").exists() && root.join("b.txt").exists());
    assert!(go_back(&root, &now, &before).is_err());
    join(&root, "main", &Join::Merge).unwrap();

    git(&root, &["switch", "-q", "main"]);
    let main = step(&root, "b.txt", "other\n");
    git(&root, &["switch", "-q", "feat"]);
    let before = git(&root, &["rev-parse", "HEAD"]);
    for how in [Join::Merge, Join::Rebase] {
        let why = join(&root, "main", &how).unwrap_err();
        assert!(why.starts_with("Nothing was changed"), "{why}");
        assert_eq!(git(&root, &["rev-parse", "HEAD"]), before);
        assert_eq!(git(&root, &["branch", "--show-current"]), "feat");
        assert_eq!(git(&root, &["status", "--short"]), "");
    }
    save(&root, "a.txt", "edited\n");
    assert!(join(&root, "main", &Join::Rebase).is_err());
    git(&root, &["checkout", "-q", "a.txt"]);

    git(&root, &["switch", "-qc", "clean", "main~1"]);
    step(&root, "d.txt", "d\n");
    join(&root, "main", &Join::Rebase).unwrap();
    assert_eq!(git(&root, &["rev-parse", "HEAD~1"]), main);
}

#[test]
fn a_commit_has_only_what_was_chosen() {
    let directory = tempfile::tempdir().unwrap();
    let root = sample(directory.path(), "project");
    let in_last = |root: &Path| git(root, &["show", "--format=", "--name-only", "HEAD"]);
    step(&root, "gone.txt", "gone\n");
    save(&root, "a.txt", "staged\n");
    git(&root, &["add", "a.txt"]);
    save(&root, "a.txt", "staged\nnot staged\n");
    save(&root, "new [1].txt", "new\n");
    save(&root, "new 1.txt", "another\n");
    std::fs::remove_file(root.join("gone.txt")).unwrap();

    // A hook that refuses leaves everything as it was.
    let status = git(&root, &["status", "--short"]);
    let hook = root.join(".git/hooks/commit-msg");
    let files = Files::Listed(vec![
        RepoPath::new("new [1].txt"),
        RepoPath::new("gone.txt"),
    ]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        std::fs::write(&hook, "#!/bin/sh\necho no >&2\nexit 1\n").unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(commit(&root, "Two", &files).unwrap_err(), "no");
        assert_eq!(git(&root, &["status", "--short"]), status);
        std::fs::remove_file(&hook).unwrap();
    }
    let made = commit(&root, "# Two\n\nText\n", &files).unwrap();
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), made);
    assert_eq!(git(&root, &["log", "-1", "--format=%s"]), "# Two");
    assert_eq!(in_last(&root), "gone.txt\nnew [1].txt");

    // What is staged is still exactly that.
    commit(&root, "Staged", &Files::Staged).unwrap();
    assert_eq!(git(&root, &["show", "HEAD:a.txt"]), "staged");
    let made = git(&root, &["rev-parse", "HEAD"]);
    uncommit(&root, &made).unwrap();
    assert!(uncommit(&root, &made).is_err());
    assert_eq!(git(&root, &["diff", "--cached", "--name-only"]), "a.txt");
    let text = std::fs::read_to_string(root.join("a.txt")).unwrap();
    assert_eq!(text, "staged\nnot staged\n");
    assert!(commit(&root, "", &Files::Staged).is_err());
    assert!(commit(&root, "None", &Files::Listed(Vec::new())).is_err());
}

#[test]
fn remotes_lose_nothing_unless_asked_to() {
    let directory = tempfile::tempdir().unwrap();
    let origin = directory.path().join("origin.git");
    let root = sample(directory.path(), "project");
    let path = origin.to_str().unwrap();
    git(&root, &["init", "-q", "--bare", "-b", "main", path]);
    git(&root, &["remote", "add", "origin", path]);
    push(&root, "origin", "main", &Push::Add).unwrap();
    let upstream = ["rev-parse", "--abbrev-ref", "main@{upstream}"];
    assert_eq!(git(&root, &upstream), "origin/main");

    // Someone else adds a commit.
    let other = directory.path().join("other");
    git(
        directory.path(),
        &["clone", "-q", path, other.to_str().unwrap()],
    );
    git(&other, &["config", "user.name", "O"]);
    git(&other, &["config", "user.email", "o@example.invalid"]);
    let theirs = step(&other, "theirs.txt", "1\n");
    git(&other, &["push", "-q"]);

    // Checked out, with an edit to another file.
    save(&root, "a.txt", "edited\n");
    pull(&root, Some(&root), "origin", "main").unwrap();
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), theirs);
    assert_eq!(git(&root, &["status", "--short"]), "M a.txt");
    git(&root, &["checkout", "-q", "a.txt"]);

    // Not checked out.
    start(&root, "feat").unwrap();
    let theirs = step(&other, "theirs.txt", "2\n");
    git(&other, &["push", "-q"]);
    pull(&root, None, "origin", "main").unwrap();
    assert_eq!(git(&root, &["rev-parse", "main"]), theirs);

    // Both have something new.
    git(&root, &["switch", "-q", "main"]);
    let mine = step(&root, "mine.txt", "1\n");
    let theirs = step(&other, "theirs.txt", "3\n");
    git(&other, &["push", "-q"]);
    let why = push(&root, "origin", "main", &Push::Add).unwrap_err();
    assert!(why.contains("Fetch first"), "{why}");
    let why = pull(&root, Some(&root), "origin", "main").unwrap_err();
    assert!(why.contains("both have new commits"), "{why}");
    assert_eq!(git(&root, &["rev-parse", "main"]), mine);
    git(&root, &["switch", "-q", "feat"]);
    let why = pull(&root, None, "origin", "main").unwrap_err();
    assert!(why.contains("both have new commits"), "{why}");

    // Only what the user has seen is replaced.
    let old = Push::Replace(git(&root, &["rev-parse", "main~1"]));
    assert!(push(&root, "origin", "main", &old).is_err());
    assert_eq!(git(&origin, &["rev-parse", "main"]), theirs);
    push(&root, "origin", "main", &Push::Replace(theirs)).unwrap();
    assert_eq!(git(&origin, &["rev-parse", "main"]), mine);
    fetch(&root).unwrap();
}

#[test]
fn commits_that_were_squashed_are_left_behind() {
    let directory = tempfile::tempdir().unwrap();
    let root = sample(directory.path(), "project");
    start(&root, "below").unwrap();
    step(&root, "a.txt", "one\n");
    let old = step(&root, "a.txt", "two\n");
    start(&root, "above").unwrap();
    step(&root, "above.txt", "above\n");
    git(&root, &["switch", "-q", "main"]);
    // What GitHub does with "squash and merge".
    git(&root, &["merge", "-q", "--squash", "below"]);
    git(&root, &["commit", "-qm", "Below (#1)"]);
    git(&root, &["update-ref", "refs/pull/2/head", "above"]);
    git(&root, &["switch", "-q", "above"]);
    join(&root, "main", &Join::RebaseWithout(old)).unwrap();
    let titles = git(&root, &["log", "--format=%s"]);
    assert_eq!(titles, "above.txt\nBelow (#1)\na.txt");

    let path = root.to_str().unwrap();
    git(&root, &["remote", "add", "origin", path]);
    fetch_request(&root, "origin", 2, "pr/2").unwrap();
    assert_eq!(
        git(&root, &["log", "-1", "--format=%s", "pr/2"]),
        "above.txt"
    );
}
