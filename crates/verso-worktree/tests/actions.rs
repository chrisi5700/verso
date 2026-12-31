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
    let (was, now) = join(&root, "feat", "main", &Join::Merge).unwrap();
    assert_eq!(was, before);
    assert_eq!(git(&root, &["rev-parse", "HEAD^1"]), before);
    // Merging again changes nothing.
    let again = join(&root, "feat", "main", &Join::Merge).unwrap();
    assert_eq!(again, (now.clone(), now.clone()));
    go_back(&root, &now, &before).unwrap();
    assert!(!root.join("c.txt").exists() && root.join("b.txt").exists());
    assert!(go_back(&root, &now, &before).is_err());
    join(&root, "feat", "main", &Join::Merge).unwrap();

    git(&root, &["switch", "-q", "main"]);
    let main = step(&root, "b.txt", "other\n");
    git(&root, &["switch", "-q", "feat"]);
    let before = git(&root, &["rev-parse", "HEAD"]);
    for how in [Join::Merge, Join::Rebase] {
        let why = join(&root, "feat", "main", &how).unwrap_err();
        assert!(why.starts_with("Nothing was changed"), "{why}");
        assert_eq!(git(&root, &["rev-parse", "HEAD"]), before);
        assert_eq!(git(&root, &["branch", "--show-current"]), "feat");
        assert_eq!(git(&root, &["status", "--short"]), "");
    }
    save(&root, "a.txt", "edited\n");
    assert!(join(&root, "feat", "main", &Join::Rebase).is_err());
    git(&root, &["checkout", "-q", "a.txt"]);

    git(&root, &["switch", "-qc", "clean", "main~1"]);
    step(&root, "d.txt", "d\n");
    join(&root, "clean", "main", &Join::Rebase).unwrap();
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
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, "#!/bin/sh\necho no >&2\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    assert_eq!(commit(&root, "main", "Two", &files).unwrap_err(), "no");
    assert_eq!(git(&root, &["status", "--short"]), status);
    std::fs::remove_file(&hook).unwrap();
    let made = commit(&root, "main", "# Two\n\nText\n", &files).unwrap();
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), made);
    assert_eq!(git(&root, &["log", "-1", "--format=%s"]), "# Two");
    assert_eq!(in_last(&root), "gone.txt\nnew [1].txt");

    // What is staged is still exactly that.
    commit(&root, "main", "Staged", &Files::Staged).unwrap();
    assert_eq!(git(&root, &["show", "HEAD:a.txt"]), "staged");
    let made = git(&root, &["rev-parse", "HEAD"]);
    uncommit(&root, &made).unwrap();
    assert!(uncommit(&root, &made).is_err());
    assert_eq!(git(&root, &["diff", "--cached", "--name-only"]), "a.txt");
    let text = std::fs::read_to_string(root.join("a.txt")).unwrap();
    assert_eq!(text, "staged\nnot staged\n");
    assert!(commit(&root, "main", "", &Files::Staged).is_err());
    assert!(commit(&root, "main", "None", &Files::Listed(Vec::new())).is_err());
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
fn a_branch_can_become_the_one_on_the_remote_and_back() {
    let directory = tempfile::tempdir().unwrap();
    let root = sample(directory.path(), "project");
    let old = step(&root, "a.txt", "old\n");
    git(&root, &["switch", "-qc", "new", "main~1"]);
    let new = step(&root, "a.txt", "new\n");
    let main = || git(&root, &["rev-parse", "main"]);

    // Not checked out, and only if it is where it is expected.
    assert!(replace(&root, None, "main", &new, &new).is_err());
    replace(&root, None, "main", &old, &new).unwrap();
    assert_eq!(main(), new);
    replace(&root, None, "main", &new, &old).unwrap();

    git(&root, &["switch", "-q", "main"]);
    assert!(replace(&root, None, "main", &old, &new).is_err());
    assert!(replace(&root, Some(&root), "new", &old, &new).is_err());
    save(&root, "a.txt", "edited\n");
    assert!(replace(&root, Some(&root), "main", &old, &new).is_err());
    assert_eq!(main(), old);
    git(&root, &["checkout", "-q", "a.txt"]);
    replace(&root, Some(&root), "main", &old, &new).unwrap();
    assert_eq!(main(), new);
    let text = std::fs::read_to_string(root.join("a.txt")).unwrap();
    assert_eq!(text.trim(), "new");
}

#[test]
fn a_quiet_fetch_leaves_everything_else_alone() {
    let directory = tempfile::tempdir().unwrap();
    let origin = sample(directory.path(), "origin");
    let root = directory.path().join("here");
    let (from, to) = (origin.to_str().unwrap(), root.to_str().unwrap());
    git(directory.path(), &["clone", "-q", from, to]);
    let before = git(&root, &["rev-parse", "HEAD"]);
    let new = step(&origin, "b.txt", "b\n");
    save(&root, "a.txt", "edited\n");
    fetch_quietly(&root).unwrap();
    assert_eq!(git(&root, &["rev-parse", "origin/main"]), new);
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), before);
    assert_eq!(git(&root, &["status", "--short"]), "M a.txt");
    assert!(!root.join(".git/FETCH_HEAD").exists());
    git(&root, &["remote", "set-url", "origin", "missing"]);
    assert!(fetch_quietly(&root).is_err());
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
    join(&root, "above", "main", &Join::RebaseWithout(old)).unwrap();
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

/// `main` ignores a file that `feat` has, and there is one.
fn with_ignored(directory: &Path, name: &str) -> PathBuf {
    let root = sample(directory, name);
    step(&root, ".gitignore", ".env\nkeys\n");
    git(&root, &["switch", "-qc", "feat"]);
    std::fs::create_dir(root.join("keys")).unwrap();
    save(&root, ".env", "theirs\n");
    save(&root, "keys/a", "theirs\n");
    git(&root, &["add", "-f", ".env", "keys/a"]);
    git(&root, &["commit", "-qm", "Settings"]);
    git(&root, &["switch", "-q", "main"]);
    save(&root, ".env", "mine\n");
    root
}

#[test]
fn files_that_git_ignores_are_not_replaced() {
    let directory = tempfile::tempdir().unwrap();
    let root = with_ignored(directory.path(), "one");
    let kept = |root: &Path| {
        assert_eq!(git(root, &["status", "--short"]), "");
        std::fs::read_to_string(root.join(".env")).unwrap() == "mine\n"
    };
    let feat = Target::Branch("feat".into());
    let refused = |done: Result<(), String>| {
        let why = done.unwrap_err();
        assert!(why.contains(".env, which is not in Git"), "{why}");
    };
    refused(check_out(&root, &feat));
    let joined = |how: &Join| join(&root, "main", "feat", how).map(|_| ());
    refused(joined(&Join::Merge));
    refused(joined(&Join::Rebase));
    // Also if both have something new.
    let before = step(&root, "b.txt", "b\n");
    refused(joined(&Join::Merge));
    refused(joined(&Join::Rebase));
    assert!(kept(&root));
    // A file in the place of a folder.
    std::fs::remove_file(root.join(".env")).unwrap();
    save(&root, "keys", "mine\n");
    let why = check_out(&root, &feat).unwrap_err();
    assert!(why.contains("keys, which"), "{why}");
    std::fs::remove_file(root.join("keys")).unwrap();

    // Others are not in the way.
    let (_, now) = join(&root, "main", "feat", &Join::Merge).unwrap();
    go_back(&root, &now, &before).unwrap();
    assert!(!root.join(".env").exists());

    // Going back would bring back a file that is ignored since.
    git(&root, &["switch", "-q", "feat"]);
    let with = git(&root, &["rev-parse", "HEAD"]);
    git(&root, &["rm", "-q", ".env"]);
    git(&root, &["commit", "-qm", "Without"]);
    let without = git(&root, &["rev-parse", "HEAD"]);
    save(&root, ".env", "mine\n");
    refused(go_back(&root, &without, &with));
    assert!(kept(&root));
}

#[test]
fn pulling_spares_ignored_files() {
    let directory = tempfile::tempdir().unwrap();
    let root = with_ignored(directory.path(), "one");
    let origin = directory.path().join("origin.git");
    let path = origin.to_str().unwrap();
    git(&root, &["init", "-q", "--bare", "-b", "main", path]);
    git(&root, &["remote", "add", "origin", path]);
    git(&root, &["push", "-q", "origin", "feat:main"]);
    let why = pull(&root, Some(&root), "origin", "main").unwrap_err();
    assert!(why.contains("not in Git"), "{why}");
    let text = std::fs::read_to_string(root.join(".env")).unwrap();
    assert_eq!(text, "mine\n");
}

#[test]
fn nothing_happens_to_another_branch_or_an_unfinished_merge() {
    let directory = tempfile::tempdir().unwrap();
    let root = sample(directory.path(), "project");
    git(&root, &["switch", "-qc", "feat"]);
    step(&root, "b.txt", "b\n");
    git(&root, &["switch", "-qc", "third", "main"]);
    let third = step(&root, "c.txt", "c\n");

    // An agent has switched while the user was asked.
    let why = join(&root, "main", "feat", &Join::Merge).unwrap_err();
    assert!(why.contains("main is not checked out"), "{why}");
    save(&root, "c.txt", "edited\n");
    let files = Files::Listed(vec![RepoPath::from("c.txt")]);
    assert!(commit(&root, "main", "No", &files).is_err());
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), third);
    git(&root, &["checkout", "-q", "c.txt"]);

    // A merge whose result is the same as before has a clean status.
    let ours = [
        "merge",
        "-q",
        "--no-commit",
        "--no-ff",
        "-s",
        "ours",
        "feat",
    ];
    git(&root, &ours);
    assert_eq!(git(&root, &["status", "--short"]), "");
    for how in [Join::Merge, Join::Rebase] {
        let why = join(&root, "third", "main", &how).unwrap_err();
        assert!(why.contains("merge is not finished"), "{why}");
    }
    git(&root, &["rev-parse", "MERGE_HEAD"]);
}

#[test]
fn a_repository_is_made_only_where_there_is_none() {
    let directory = tempfile::tempdir().unwrap();
    let folder = directory.path().join("new");
    std::fs::create_dir_all(folder.join("inner")).unwrap();
    save(&folder, "a.txt", "a\n");
    init(&folder).unwrap();
    assert_eq!(git(&folder, &["status", "--short"]), "?? a.txt");
    // Harmless the second time.
    init(&folder).unwrap();
    init(&folder.join("inner")).unwrap();
    assert!(!folder.join("inner/.git").exists());
    assert!(init(&folder.join("none")).is_err());
}
