//! Runs against real repositories created by the user's `git`.

use std::path::{Path, PathBuf};
use std::process::Command;
use verso_worktree::{Start, Target, add, check_out, fill, remove, submodules_at};

fn git(directory: &Path, args: &[&str]) -> String {
    let mut git = Command::new("git");
    git.arg("-C").arg(directory);
    git.args(["-c", "user.name=T", "-c", "user.email=t@example.invalid"]);
    let output = git.args(args).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn branch(tree: &Path) -> String {
    git(tree, &["branch", "--show-current"])
}

/// `main` and `other`, which both have one file.
fn sample(directory: &Path) -> PathBuf {
    let root = directory.join("project");
    std::fs::create_dir(&root).unwrap();
    git(&root, &["init", "-q", "-b", "main"]);
    std::fs::write(root.join("a.txt"), "a\n").unwrap();
    std::fs::write(root.join(".gitignore"), "build\n").unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-qm", "Start"]);
    git(&root, &["branch", "other"]);
    root
}

#[test]
fn uncommitted_files_stay_where_they_are() {
    let directory = tempfile::tempdir().unwrap();
    let root = sample(directory.path());
    let other = Target::Branch("other".into());
    for (file, text) in [("new.txt", "new\n"), ("a.txt", "edited\n")] {
        std::fs::write(root.join(file), text).unwrap();
        assert!(
            check_out(&root, &other)
                .unwrap_err()
                .contains("uncommitted")
        );
        assert_eq!(branch(&root), "main");
        assert_eq!(std::fs::read_to_string(root.join(file)).unwrap(), text);
        git(&root, &["stash", "-qu"]);
    }
    check_out(&root, &other).unwrap();
    assert_eq!(branch(&root), "other");
    let commit = git(&root, &["rev-parse", "HEAD"]);
    check_out(&root, &Target::Commit(commit)).unwrap();
    assert_eq!(branch(&root), "");
    // A name that is not a branch must not be taken for a file or an option.
    for name in ["a.txt", "--detach", "missing"] {
        assert!(check_out(&root, &Target::Branch(name.into())).is_err());
    }
}

#[test]
fn a_branch_on_a_remote_gets_one_here() {
    let directory = tempfile::tempdir().unwrap();
    let origin = sample(directory.path());
    let clone = directory.path().join("clone");
    let paths = [&origin, &clone].map(|path| path.to_str().unwrap());
    git(directory.path(), &["clone", "-q", paths[0], paths[1]]);
    let target = Target::Remote {
        remote: "origin".into(),
        name: "other".into(),
    };
    check_out(&clone, &target).unwrap();
    let upstream = ["rev-parse", "--abbrev-ref", "other@{upstream}"];
    assert_eq!(git(&clone, &upstream), "origin/other");
}

#[test]
fn worktrees_come_and_go_without_losing_work() {
    let directory = tempfile::tempdir().unwrap();
    let root = sample(directory.path());
    let commit = git(&root, &["rev-parse", "HEAD"]);
    let tree = directory.path().join("ä tree");
    let start = Start::New {
        name: "feat/new".into(),
        commit,
    };
    add(&root, &tree, &start).unwrap();
    assert_eq!(branch(&tree), "feat/new");
    assert!(add(&root, &tree, &start).unwrap_err().contains("exists"));
    // The same branch cannot be checked out twice.
    let again = Start::Existing(Target::Branch("feat/new".into()));
    assert!(add(&root, &directory.path().join("again"), &again).is_err());
    let main = Target::Branch("main".into());
    assert!(check_out(&tree, &main).is_err());

    std::fs::write(tree.join("b.txt"), "b\n").unwrap();
    assert!(remove(&root, &tree).unwrap_err().contains("uncommitted"));
    git(&tree, &["add", "."]);
    git(&tree, &["switch", "-q", "--detach"]);
    git(&tree, &["commit", "-qm", "On no branch"]);
    assert!(remove(&root, &tree).unwrap_err().contains("no branch"));
    assert!(tree.join("b.txt").exists());

    git(&tree, &["branch", "kept"]);
    std::fs::create_dir(tree.join("build")).unwrap();
    std::fs::write(tree.join("build/output"), "").unwrap();
    remove(&root, &tree).unwrap();
    assert!(!tree.exists());
    assert_eq!(
        git(&root, &["branch", "--list", "kept", "feat/new"])
            .lines()
            .count(),
        2
    );

    // One whose folder is gone can still be removed.
    add(
        &root,
        &tree,
        &Start::Existing(Target::Branch("other".into())),
    )
    .unwrap();
    std::fs::remove_dir_all(&tree).unwrap();
    remove(&root, &tree).unwrap();
    assert_eq!(git(&root, &["worktree", "list"]).lines().count(), 1);
    // The one with the repository in it cannot.
    assert!(remove(&root, &root).is_err());
}

#[test]
fn a_worktree_with_submodules_goes_only_if_nothing_in_them_is_lost() {
    let directory = tempfile::tempdir().unwrap();
    let make = |name: &str| {
        let root = directory.path().join(name);
        std::fs::create_dir(&root).unwrap();
        git(&root, &["init", "-q", "-b", "main"]);
        root
    };
    let commit = |root: &Path, text: &str| {
        std::fs::write(root.join("a.txt"), text).unwrap();
        git(root, &["add", "-A"]);
        let who = ["-c", "user.name=T", "-c", "user.email=t@example.invalid"];
        let args = ["-c", "commit.gpgsign=false", "commit", "-qm", text];
        git(root, &[&who[..], &args].concat());
    };
    let (library, root) = (make("library"), make("project"));
    commit(&library, "library");
    let url = library.to_str().unwrap();
    let local = ["-c", "protocol.file.allow=always", "submodule"];
    git(
        &root,
        &[&local[..], &["add", "-q", url, "libs/one"]].concat(),
    );
    commit(&root, "project");
    let head = git(&root, &["rev-parse", "HEAD"]).trim().to_owned();
    let tree = directory.path().join("tree");
    let fill = || {
        add(&root, &tree, &Start::Existing(Target::Commit(head.clone()))).unwrap();
        git(&tree, &[&local[..], &["update", "-q", "--init"]].concat());
        tree.join("libs/one")
    };

    let inner = fill();
    std::fs::write(inner.join("new.txt"), "").unwrap();
    git(&tree, &["config", "submodule.libs/one.ignore", "all"]);
    let refused = |why: &str| {
        let error = remove(&root, &tree).unwrap_err();
        assert!(error.contains("libs/one") && error.contains(why), "{error}");
        assert!(inner.join("a.txt").exists());
    };
    refused("uncommitted");
    std::fs::remove_file(inner.join("new.txt")).unwrap();
    git(&inner, &["switch", "-qc", "work"]);
    commit(&inner, "only here");
    git(&inner, &["switch", "-q", "--detach", "origin/main"]);
    refused("not pushed");
    // The main worktree can have them as well.
    let main = root.join("libs/one");
    let from = [inner.to_str().unwrap(), "work:work"];
    git(&main, &[&["fetch", "-q"][..], &from].concat());
    git(&tree, &["worktree", "lock", "."]);
    assert!(remove(&root, &tree).unwrap_err().contains("locked"));
    git(&tree, &["worktree", "unlock", "."]);
    remove(&root, &tree).unwrap();
    assert!(!tree.exists() && main.join("a.txt").exists());

    // Not checked out any more, but the commit is still there.
    let inner = fill();
    git(&inner, &["switch", "-q", "--detach"]);
    commit(&inner, "not checked out");
    git(&inner, &["switch", "-qc", "more"]);
    git(&inner, &["switch", "-q", "--detach", "origin/main"]);
    git(&tree, &["submodule", "--quiet", "deinit", "libs/one"]);
    let error = remove(&root, &tree).unwrap_err();
    assert!(error.contains("not pushed"), "{error}");
}

/// Git takes submodules from a folder only if it is told so from outside.
#[test]
fn a_new_worktree_gets_its_submodules() {
    if std::env::var_os("GIT_CONFIG_COUNT").is_none() {
        let test = std::env::current_exe().unwrap();
        let mut test = Command::new(test);
        test.args(["--exact", "a_new_worktree_gets_its_submodules"]);
        test.env("GIT_CONFIG_COUNT", "1");
        test.env("GIT_CONFIG_KEY_0", "protocol.file.allow");
        test.env("GIT_CONFIG_VALUE_0", "always");
        let output = test.output().unwrap();
        assert!(output.status.success(), "{output:?}");
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let make = |name: &str, submodule: Option<(&Path, &str)>| {
        let root = directory.path().join(name);
        std::fs::create_dir(&root).unwrap();
        git(&root, &["init", "-q", "-b", "main"]);
        std::fs::write(root.join("a.txt"), name).unwrap();
        if let Some((from, to)) = submodule {
            git(
                &root,
                &["submodule", "--quiet", "add", from.to_str().unwrap(), to],
            );
        }
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-qm", name]);
        root
    };
    let inner = make("inner", None);
    let library = make("library", Some((&inner, "deep")));
    let root = make("project", Some((&library, "libs/one two")));
    let head = git(&root, &["rev-parse", "HEAD"]);
    assert_eq!(submodules_at(&root, &head), ["libs/one two"]);
    assert!(submodules_at(&inner, "HEAD").is_empty());

    let tree = directory.path().join("tree");
    add(&root, &tree, &Start::Existing(Target::Commit(head))).unwrap();
    let one = tree.join("libs/one two");
    assert!(!one.join("a.txt").exists());
    let said = std::cell::RefCell::new(Vec::new());
    let say = |path: &str| said.borrow_mut().push(path.replace('\\', "/"));
    assert_eq!(fill(&tree, &say), Ok(2));
    assert_eq!(*said.borrow(), ["libs/one two", "libs/one two/deep"]);
    assert!(one.join("deep/a.txt").exists());
    // They do not depend on those of the main worktree.
    let own = git(&one, &["rev-parse", "--absolute-git-dir"]);
    assert!(!Path::new(&own).join("objects/info/alternates").exists());

    // What is there stays, and what is missing says why.
    std::fs::write(one.join("a.txt"), "mine").unwrap();
    assert_eq!(fill(&tree, &say), Ok(0));
    assert_eq!(std::fs::read_to_string(one.join("a.txt")).unwrap(), "mine");
    git(&one, &["checkout", "-q", "a.txt"]);
    remove(&root, &tree).unwrap();
    std::fs::rename(&library, directory.path().join("moved")).unwrap();
    add(
        &root,
        &tree,
        &Start::Existing(Target::Branch("other".into())),
    )
    .unwrap_err();
    git(&root, &["branch", "other"]);
    add(
        &root,
        &tree,
        &Start::Existing(Target::Branch("other".into())),
    )
    .unwrap();
    let why = fill(&tree, &say).unwrap_err();
    assert!(
        why.starts_with("libs") && why.contains("does not exist"),
        "{why}"
    );
    assert!(
        !why.contains("Failed to clone") && why.lines().count() == 1,
        "{why}"
    );
}
