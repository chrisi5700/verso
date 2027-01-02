//! Runs the reader against real repositories created by the user's `git`.

use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;
use verso_core::{LineIndex, RepoPath};
use verso_git::{
    Body, ChangeKind, ChangeSet, Comparison, Endpoint, Error, FileChange, Hunk, LineOrigin, NoGit,
    Repository,
};

struct TestRepo {
    dir: TempDir,
}

impl TestRepo {
    fn new() -> Self {
        let repo = Self {
            dir: tempfile::tempdir().unwrap(),
        };
        repo.git(&["init", "-q", "-b", "main"]);
        // The reader honours system configuration, which on Windows usually
        // turns on line ending conversion.
        repo.git(&["config", "core.autocrlf", "false"]);
        repo
    }

    fn with_files(files: &[(&str, &str)]) -> Self {
        let repo = Self::new();
        for (path, text) in files {
            repo.write(path, text);
        }
        repo.commit("base");
        repo
    }

    fn path(&self, path: &str) -> PathBuf {
        self.dir.path().join(path)
    }

    fn write(&self, path: &str, text: impl AsRef<[u8]>) {
        let path = self.path(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn try_git(&self, args: &[&str]) -> bool {
        Command::new("git")
            .arg("-C")
            .arg(self.dir.path())
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .output()
            .unwrap()
            .status
            .success()
    }

    fn git(&self, args: &[&str]) {
        assert!(self.try_git(args), "git {args:?} failed");
    }

    fn commit(&self, message: &str) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
    }

    fn open(&self) -> Repository {
        Repository::discover(self.dir.path()).unwrap()
    }

    fn staged(&self) -> ChangeSet {
        let repo = self.open();
        let head = Endpoint::Revision(repo.head().unwrap());
        repo.diff(&Comparison::new(head, Endpoint::Index).unwrap())
            .unwrap()
    }

    fn unstaged(&self) -> ChangeSet {
        self.open().diff(&Comparison::unstaged()).unwrap()
    }
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn path_of(file: &FileChange) -> String {
    let version = file.after.as_ref().or(file.before.as_ref()).unwrap();
    version.path.to_string()
}

fn hunks(file: &FileChange) -> &[Hunk] {
    match &file.body {
        Body::Text(hunks) => hunks,
        Body::Binary => panic!("{} is binary", path_of(file)),
    }
}

fn changed_lines(changes: &ChangeSet, file: &FileChange) -> Vec<String> {
    hunks(file)
        .iter()
        .flat_map(|hunk| &hunk.lines)
        .filter_map(|line| {
            let marker = match line.origin {
                LineOrigin::Context { .. } => return None,
                LineOrigin::Removed { .. } => '-',
                LineOrigin::Added { .. } => '+',
            };
            let text = String::from_utf8_lossy(changes.text(line)).into_owned();
            Some(format!("{marker}{text}"))
        })
        .collect()
}

/// Checks every diff line against the full text of the side it came from.
fn assert_locations_match(repo: &Repository, changes: &ChangeSet) {
    for file in &changes.files {
        let load = |version: Option<&_>| {
            let text = version.map_or_else(Vec::new, |v| repo.read(v).unwrap());
            (LineIndex::new(&text), text)
        };
        let before = load(file.before.as_ref());
        let after = load(file.after.as_ref());
        let check = |(index, text): &(LineIndex, Vec<u8>), number: usize, expected: &[u8]| {
            let range = index.bytes(verso_core::LineRange {
                start: number,
                len: 1,
            });
            let line = &text[range.expect("line exists")];
            assert_eq!(line.strip_suffix(b"\n").unwrap_or(line), expected);
        };
        for line in hunks(file).iter().flat_map(|hunk| &hunk.lines) {
            let text = changes.text(line);
            match line.origin {
                LineOrigin::Context {
                    before: old,
                    after: new,
                } => {
                    check(&before, old, text);
                    check(&after, new, text);
                }
                LineOrigin::Removed { before: old } => check(&before, old, text),
                LineOrigin::Added { after: new } => check(&after, new, text),
            }
        }
    }
}

/// The exit test for step 1 of the specification.
#[test]
fn staged_and_unstaged_edits_to_one_file_stay_separate() {
    let repo = TestRepo::with_files(&[("a.cpp", "one\ntwo\nthree\n"), ("gone.cpp", "bye\n")]);
    repo.write("a.cpp", "ONE\ntwo\nthree\n");
    repo.git(&["add", "a.cpp"]);
    repo.write("a.cpp", "ONE\ntwo\nTHREE\n");
    std::fs::remove_file(repo.path("gone.cpp")).unwrap();
    let index = std::fs::read(repo.path(".git/index")).unwrap();

    let staged = repo.staged();
    assert_eq!(staged.files.len(), 1);
    assert_eq!(changed_lines(&staged, &staged.files[0]), ["-one", "+ONE"]);

    let unstaged = repo.unstaged();
    assert_eq!(unstaged.files.len(), 2);
    assert_eq!(
        changed_lines(&unstaged, &unstaged.files[0]),
        ["-three", "+THREE"]
    );
    assert_eq!(unstaged.files[1].kind, ChangeKind::Deleted);
    assert!(unstaged.files[1].after.is_none());
    assert_eq!(changed_lines(&unstaged, &unstaged.files[1]), ["-bye"]);

    assert_locations_match(&repo.open(), &staged);
    assert_locations_match(&repo.open(), &unstaged);
    assert_eq!(index, std::fs::read(repo.path(".git/index")).unwrap());
}

#[test]
fn a_touched_file_is_not_a_change_and_a_locked_index_is_left_alone() {
    let repo = TestRepo::with_files(&[("a", "a\n"), ("b", "b\n")]);
    let file = std::fs::File::options()
        .write(true)
        .open(repo.path("a"))
        .unwrap();
    file.set_modified(std::time::UNIX_EPOCH).unwrap();
    repo.write("b", "B\n");
    let index = std::fs::read(repo.path(".git/index")).unwrap();

    let index_now = || std::fs::read(repo.path(".git/index")).unwrap();

    let changes = repo.unstaged();
    assert_eq!(changes.files.len(), 1);
    assert_eq!(path_of(&changes.files[0]), "b");
    assert_eq!(index, index_now());

    // While someone else uses the index, it is left alone.
    let lock = repo.path(".git/index.lock");
    std::fs::write(&lock, "").unwrap();
    assert_eq!(repo.open().status().unwrap().tracked.len(), 1);
    assert_eq!(index, index_now());
    std::fs::remove_file(lock).unwrap();
}

#[test]
fn the_first_look_notes_times_and_later_ones_do_not() {
    let repo = TestRepo::with_files(&[("a", "a\n")]);
    let touch = |seconds| {
        let file = std::fs::File::options().write(true).open(repo.path("a"));
        let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds);
        file.unwrap().set_modified(time).unwrap();
    };
    let index = || std::fs::read(repo.path(".git/index")).unwrap();
    let staged = || {
        let mut git = verso_core::git_command(&repo.path(""));
        git.args(["ls-files", "--stage"]).output().unwrap().stdout
    };
    touch(1000);
    let (before, files) = (index(), staged());
    assert!(repo.open().status().unwrap().tracked.is_empty());
    let noted = index();
    assert_ne!(before, noted);
    touch(2000);
    assert!(repo.open().status().unwrap().tracked.is_empty());
    assert_eq!(noted, index());
    // What is staged is never touched.
    assert_eq!(files, staged());
}

#[test]
fn files_are_listed_once_without_ignored_ones() {
    let repo = TestRepo::with_files(&[("src/a", "a\n"), ("b", "b\n"), (".gitignore", "out/\n")]);
    repo.write("out/skipped", "");
    repo.write("ñ new", "");
    repo.write("b", "changed\n");
    let mut files: Vec<_> = repo.open().files().unwrap();
    files.sort();
    let files: Vec<_> = files.iter().map(ToString::to_string).collect();
    assert_eq!(files, [".gitignore", "b", "src/a", "ñ new"]);
}

#[test]
fn ignored_folders_are_not_looked_into() {
    let ignore = "out/\nown.json\n";
    let repo = TestRepo::with_files(&[("src/a", "a\n"), (".gitignore", ignore)]);
    for file in ["out/deep/x", "src/out/y", "own.json", "new"] {
        repo.write(file, "");
    }
    let mut files = repo.open().ignored_files().unwrap();
    files.sort();
    let files: Vec<_> = files.iter().map(ToString::to_string).collect();
    assert_eq!(files, ["out/", "own.json", "src/out/"]);
}

/// Uses modes, links and names that Windows file systems cannot hold.
#[cfg(unix)]
#[test]
fn unusual_changes_are_all_reported() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let odd = "we\"ird\t\\ ñ\u{1} name";
    let repo = TestRepo::with_files(&[
        ("link", "x\n"),
        ("mode", "m\n"),
        ("old name", "1\n2\n3\n4\n5\n"),
        (odd, "q\n"),
    ]);
    std::fs::remove_file(repo.path("link")).unwrap();
    symlink("mode", repo.path("link")).unwrap();
    std::fs::set_permissions(repo.path("mode"), PermissionsExt::from_mode(0o755)).unwrap();
    std::fs::rename(repo.path("old name"), repo.path("new name")).unwrap();
    repo.write("binary", b"a\0b");
    repo.write(odd, "no newline");
    repo.git(&["add", "-A"]);

    let changes = repo.staged();
    let find = |path: &str| {
        changes
            .files
            .iter()
            .find(|file| path_of(file) == path)
            .unwrap()
    };
    assert_eq!(changes.files.len(), 5);
    assert_eq!(find("binary").body, Body::Binary);
    assert_eq!(find("link").kind, ChangeKind::TypeChanged);
    assert_eq!(changed_lines(&changes, find("link")), ["-x", "+mode"]);
    assert_eq!(find("mode").body, Body::Text(vec![]));
    assert_eq!(find("mode").after.as_ref().unwrap().mode, 0o100755);
    let renamed = find("new name");
    assert_eq!(renamed.kind, ChangeKind::Renamed);
    assert_eq!(
        renamed.before.as_ref().unwrap().path,
        RepoPath::from("old name")
    );
    assert_eq!(changed_lines(&changes, find(odd)), ["-q", "+no newline"]);
    assert!(!hunks(find(odd))[0].lines[1].newline);

    let status = repo.open().status().unwrap();
    assert_eq!(status.tracked.len(), 5);
    assert!(
        status
            .tracked
            .iter()
            .any(|entry| entry.original == Some(RepoPath::from("old name")))
    );
}

#[test]
fn text_that_looks_like_a_patch_stays_text() {
    let repo = TestRepo::with_files(&[("a", "x\n"), ("b", "y\n")]);
    repo.write("a", "diff --git a/b b/b\n@@ -1 +1 @@\n\\ odd\n-- x\n\n");
    repo.write("b", "z\n");
    let changes = repo.unstaged();
    assert_eq!(changes.files.len(), 2);
    assert_eq!(
        changed_lines(&changes, &changes.files[0]),
        [
            "-x",
            "+diff --git a/b b/b",
            "+@@ -1 +1 @@",
            "+\\ odd",
            "+-- x",
            "+"
        ]
    );
    let hunk = &hunks(&changes.files[1])[0];
    assert_eq!(changes.raw(hunk), b"@@ -1 +1 @@\n-y\n+z\n");
}

#[test]
fn conflicts_are_listed_and_remain_readable() {
    let repo = TestRepo::with_files(&[("f", "base\n"), ("z", "z\n")]);
    repo.git(&["checkout", "-q", "-b", "other"]);
    repo.write("f", "other\n");
    repo.commit("other");
    repo.git(&["checkout", "-q", "main"]);
    repo.write("f", "main\n");
    repo.commit("main");
    assert!(!repo.try_git(&["merge", "other"]));
    repo.write("z", "Z\n");

    let unstaged = repo.unstaged();
    assert_eq!(unstaged.conflicted, [RepoPath::from("f")]);
    assert_eq!(unstaged.files.len(), 2);
    assert!(changed_lines(&unstaged, &unstaged.files[0]).contains(&"+other".to_owned()));
    assert_eq!(repo.staged().conflicted, [RepoPath::from("f")]);
    let status = repo.open().status().unwrap();
    assert_eq!(status.conflicted, [RepoPath::from("f")]);
}

#[test]
fn works_before_the_first_commit() {
    let repo = TestRepo::new();
    repo.write("staged", "s\n");
    repo.git(&["add", "staged"]);
    repo.write("dir/untracked", "u\n");

    let staged = repo.staged();
    assert_eq!(staged.files.len(), 1);
    assert_eq!(staged.files[0].kind, ChangeKind::Added);
    let status = repo.open().status().unwrap();
    assert_eq!(status.head, None);
    assert_eq!(status.branch.as_deref(), Some("main"));
    assert_eq!(status.untracked, [RepoPath::from("dir/untracked")]);
}

#[test]
fn reading_a_file_edited_since_the_diff_reports_stale() {
    let repo = TestRepo::with_files(&[("a", "one\n")]);
    repo.write("a", "two\n");
    let changes = repo.unstaged();
    let after = changes.files[0].after.as_ref().unwrap();
    assert_eq!(repo.open().read(after).unwrap(), b"two\n");
    repo.write("a", "three\n");
    assert!(matches!(repo.open().read(after), Err(Error::Stale(_))));
    std::fs::remove_file(repo.path("a")).unwrap();
    assert!(matches!(repo.open().read(after), Err(Error::Stale(_))));
}

#[test]
fn line_ending_conversion_does_not_look_stale() {
    let repo = TestRepo::with_files(&[(".gitattributes", "*.txt eol=crlf\n"), ("a.txt", "one\n")]);
    repo.write("a.txt", "two\r\n");
    let changes = repo.unstaged();
    let after = changes.files[0].after.as_ref().unwrap();
    assert_eq!(repo.open().read(after).unwrap(), b"two\r\n");
}

#[test]
fn user_configuration_does_not_change_the_result() {
    let repo = TestRepo::with_files(&[("dir/a", "1\n2\n3\n4\n5\n6\n7\n8\n9\n")]);
    for (key, value) in [
        ("color.ui", "always"),
        ("diff.context", "0"),
        ("diff.external", "false"),
        ("diff.mnemonicPrefix", "true"),
        ("diff.noprefix", "true"),
        ("diff.relative", "true"),
        ("diff.suppressBlankEmpty", "true"),
        ("status.showUntrackedFiles", "no"),
    ] {
        repo.git(&["config", key, value]);
    }
    repo.write("dir/a", "1\n2\n3\n4\nFIVE\n6\n7\n8\n9\n");
    repo.write("new", "n\n");
    let changes = repo.unstaged();
    let hunk = &hunks(&changes.files[0])[0];
    assert_eq!((hunk.before.start, hunk.before.len), (1, 7));
    assert_eq!(repo.open().status().unwrap().untracked.len(), 1);
}

#[test]
fn revisions_and_merge_base() {
    let repo = TestRepo::with_files(&[("a", "1\n")]);
    repo.git(&["checkout", "-q", "-b", "feature"]);
    repo.write("a", "2\n");
    repo.commit("feature");
    repo.git(&["checkout", "-q", "main"]);
    repo.write("b", "b\n");
    repo.commit("main moves on");

    let open = repo.open();
    let main = open.resolve("main").unwrap();
    let feature = open.resolve("feature").unwrap();
    let base = open.merge_base(&main, &feature).unwrap();
    assert_eq!(base, open.resolve("main~1").unwrap());
    let comparison =
        Comparison::new(Endpoint::Revision(base), Endpoint::Revision(feature)).unwrap();
    let changes = open.diff(&comparison).unwrap();
    assert_eq!(changes.files.len(), 1);
    assert_locations_match(&open, &changes);

    assert!(open.resolve("--all").is_err());
    assert!(matches!(
        Comparison::new(Endpoint::WorkTree, Endpoint::Index),
        Err(Error::UnsupportedComparison { .. })
    ));
}

#[test]
fn mesh_import_fixture_applies_and_reads_back() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/mesh-import");
    let repo = TestRepo::new();
    copy_dir(&fixture.join("base"), repo.dir.path());
    repo.commit("base");

    for (patch, files) in [
        ("0001-count-failures.patch", 5),
        ("0002-skip-failed-meshes.patch", 2),
    ] {
        let patch = fixture.join("patches").join(patch);
        repo.git(&["apply", patch.to_str().unwrap()]);
        let changes = repo.unstaged();
        assert_eq!(changes.files.len(), files);
        assert_locations_match(&repo.open(), &changes);
        repo.commit("patch");
    }
}

#[test]
fn reads_branches_and_worktrees() {
    let repo = TestRepo::with_files(&[("a.txt", "a\n")]);
    repo.git(&["branch", "feat/one"]);
    let tree = repo.dir.path().join("trees/ä b");
    let path = tree.to_str().unwrap();
    repo.git(&["worktree", "add", "-q", path, "feat/one"]);
    // A clone in the same place stands in for a remote.
    repo.git(&["update-ref", "refs/remotes/origin/main", "main"]);
    let head = "refs/remotes/origin/HEAD";
    repo.git(&["symbolic-ref", head, "refs/remotes/origin/main"]);
    repo.git(&["config", "remote.origin.url", "."]);
    let fetch = "+refs/heads/*:refs/remotes/origin/*";
    repo.git(&["config", "remote.origin.fetch", fetch]);
    repo.git(&["branch", "-q", "--set-upstream-to=origin/main", "main"]);
    repo.write("a.txt", "b\n");
    repo.git(&["commit", "-qam", "Second, with a line\nof more"]);

    let branches = repo.open().branches().unwrap();
    let names: Vec<_> = branches
        .iter()
        .map(|b| (b.remote.as_deref(), &*b.name, b.ahead, b.behind, b.default))
        .collect();
    let expected = [
        (None, "feat/one", 0, 0, false),
        (None, "main", 1, 0, false),
        (Some("origin"), "main", 0, 0, true),
    ];
    assert_eq!(names, expected);

    let trees = repo.open().worktrees().unwrap();
    let branches: Vec<_> = trees.iter().map(|t| t.branch.as_deref()).collect();
    assert_eq!(branches, [Some("main"), Some("feat/one")]);
    assert!(trees[1].path.ends_with("ä b") && !trees[1].missing);
    std::fs::remove_dir_all(&tree).unwrap();
    assert!(repo.open().worktrees().unwrap()[1].missing);
}

#[test]
fn compares_branches_without_leaving_a_trace() {
    let repo = TestRepo::with_files(&[("a.txt", "a\n"), ("b.txt", "b\n")]);
    repo.git(&["switch", "-qc", "one"]);
    repo.write("a.txt", "one\n");
    repo.commit("One");
    repo.write("c.txt", "one\n");
    repo.commit("More of one");
    repo.git(&["switch", "-q", "main"]);
    repo.write("a.txt", "main\n");
    repo.commit("Main");
    repo.git(&["switch", "-qc", "two"]);
    repo.write("b.txt", "two\n");
    repo.commit("Two");

    let reader = repo.open();
    let [main, one, two] = ["main", "one", "two"].map(|name| reader.resolve(name).unwrap());
    let objects = || {
        let mut count = Command::new("git");
        count.arg("-C").arg(repo.dir.path());
        count.args(["count-objects", "-v"]).output().unwrap().stdout
    };
    let before = objects();
    let conflicts = reader.conflicts(&main, &one).unwrap();
    assert_eq!(conflicts, [RepoPath::from("a.txt")]);
    assert!(reader.conflicts(&main, &two).unwrap().is_empty());
    assert_eq!(objects(), before);
    assert_eq!(reader.distance(&main, &one).unwrap(), (1, 2));

    let commits = reader.commits(&[&one, &two], &[&main], 10).unwrap();
    let mut titles: Vec<_> = commits.iter().map(|c| &*c.title).collect();
    titles.sort_unstable();
    assert_eq!(titles, ["More of one", "One", "Two"]);
    assert_eq!(reader.commits(&[&main], &[&main], 10).unwrap(), []);
}

#[test]
fn reads_what_one_commit_changed() {
    let repo = TestRepo::with_files(&[("a.txt", "a\n")]);
    repo.write("a.txt", "b\n");
    repo.commit("Title\n\nWhy it was done.\n\nMore.");
    // Later edits have nothing to do with it.
    repo.write("a.txt", "c\n");

    let reader = repo.open();
    let head = reader.head().unwrap();
    let commits = reader.commits(&[&head], &[], 10).unwrap();
    let [last, first] = &commits[..] else {
        panic!("{commits:?}")
    };
    assert_eq!(last.title, "Title");
    let message = reader.message(&last.oid).unwrap();
    assert_eq!(message, "Why it was done.\n\nMore.");
    assert_eq!(reader.message(&first.oid).unwrap(), "");
    let text = |commit| {
        let changes = reader.changes_in(commit).unwrap();
        let after = changes.files[0].after.clone().unwrap();
        (changes.files[0].kind, reader.read(&after).unwrap())
    };
    assert_eq!(text(last), (ChangeKind::Modified, b"b\n".to_vec()));
    assert_eq!(text(first), (ChangeKind::Added, b"a\n".to_vec()));
}

#[test]
fn a_folder_without_a_repository_can_be_read() {
    let directory = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(directory.path()).unwrap();
    std::fs::create_dir_all(root.join("src/deep/er")).unwrap();
    std::fs::create_dir(root.join("build")).unwrap();
    for (file, text) in [
        (".gitignore", "build\n"),
        ("a.txt", "a"),
        ("build/out", ""),
        ("src/deep/er/b.txt", "b"),
    ] {
        std::fs::write(root.join(file), text).unwrap();
    }
    assert!(Repository::discover(&root).is_err());
    let folder = Repository::open(&root).unwrap();
    assert_eq!(folder.root(), root);
    assert_eq!(folder.no_git(), Some(NoGit::Missing));
    assert_eq!(folder.status_if_any().unwrap(), Err(NoGit::Missing));
    let paths = |paths: &[&str]| paths.iter().map(|&path| path.into()).collect::<Vec<_>>();
    let all = paths(&[".gitignore", "a.txt", "src/deep/er/b.txt"]);
    assert_eq!(folder.files_on_disk(3), (all, false));
    // Those near the top are there even if there are too many.
    let (some, more) = folder.files_on_disk(1);
    assert!(more && some.contains(&"a.txt".into()), "{some:?}");
    assert!(Repository::open(&root.join("a.txt")).is_err());
    assert!(Repository::open(&root.join("none")).is_err());

    // One that is made later is noticed.
    let git = |folder: &Path| {
        let output = Command::new("git").arg("init").arg(folder).output();
        assert!(output.unwrap().status.success());
    };
    let inner = Repository::open(&root.join("src")).unwrap();
    git(&root);
    assert_eq!(folder.no_git(), None);
    assert_eq!(folder.status_if_any().unwrap().unwrap().untracked.len(), 3);
    // One around the folder has other paths.
    assert!(matches!(
        inner.status_if_any().unwrap(),
        Err(NoGit::Refused(_))
    ));

    // What is broken must not be offered to be made again.
    let broken = root.join("build");
    std::fs::write(broken.join(".git"), "gitdir: nowhere").unwrap();
    let broken = Repository::open(&broken).unwrap();
    assert!(matches!(broken.no_git(), Some(NoGit::Refused(_))));
}

#[test]
fn commits_count_as_unpushed_until_a_remote_has_them() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("here");
    let there = directory.path().join("there");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&there).unwrap();
    let git = |directory: &Path, args: &[&str]| {
        let who = ["-c", "user.name=T", "-c", "user.email=t@example.invalid"];
        let mut git = std::process::Command::new("git");
        let output = git.arg("-C").arg(directory).args(who).args(args).output();
        let output = output.unwrap();
        assert!(output.status.success(), "{output:?}");
    };
    git(&there, &["init", "-q", "--bare"]);
    git(&root, &["init", "-q", "-b", "main"]);
    let commit = |name: &str| git(&root, &["commit", "-q", "--allow-empty", "-m", name]);
    commit("one");
    let repository = Repository::discover(&root).unwrap();
    let count = |from| repository.unpushed(from, 100).unwrap().len();
    // Without a remote there is nowhere to push to.
    assert_eq!(count("HEAD"), 0);
    git(&root, &["remote", "add", "origin", there.to_str().unwrap()]);
    assert_eq!(count("HEAD"), 1);
    git(&root, &["push", "-q", "origin", "main"]);
    assert_eq!(count("HEAD"), 0);
    // One that was never published counts too, but not what it builds on.
    git(&root, &["switch", "-qc", "topic"]);
    commit("two");
    commit("three");
    assert_eq!(count("HEAD"), 2);
    git(&root, &["switch", "-q", "main"]);
    assert_eq!((count("HEAD"), count("--branches")), (0, 2));
}

#[test]
fn commits_since_a_time_come_with_their_authors() {
    let repo = TestRepo::with_files(&[("a", "a\n")]);
    repo.git(&["switch", "-q", "-c", "side"]);
    repo.write("a", "b\n");
    repo.git(&["commit", "-qam", "b", "--author=Sam <sam@example.com>"]);
    repo.git(&["config", "user.email", "me@example.com"]);
    let reader = repo.open();
    assert_eq!(reader.user_email().unwrap(), "me@example.com");
    let all = reader.written_since(0).unwrap();
    let mut authors: Vec<_> = all.iter().map(|(_, author)| &**author).collect();
    // Both were written in the same second.
    authors.sort_unstable();
    assert_eq!(authors, ["sam@example.com", "test@example.invalid"]);
}
