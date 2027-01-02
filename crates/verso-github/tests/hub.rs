//! Runs against a script that takes the place of `gh`.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use verso_github::*;

/// A script cannot be started while another test starts a program, because that
/// one holds on to the file being written for a moment.
fn alone() -> MutexGuard<'static, ()> {
    static ALONE: Mutex<()> = Mutex::new(());
    ALONE.lock().unwrap_or_else(|lock| lock.into_inner())
}

/// Writes down what it is asked, answers with a file, and may fail.
fn hub(folder: &Path, answer: &str, end: &str) -> Hub {
    std::fs::write(folder.join("answer"), answer).unwrap();
    let program = folder.join("gh");
    let script = "#!/bin/sh\nprintf '%s\\n' \"$@\" > asked\ncat > input\ncat answer\n";
    std::fs::write(&program, format!("{script}{end}\n")).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    Hub::with_program(program, folder)
}

fn asked(folder: &Path) -> String {
    let asked = std::fs::read_to_string(folder.join("asked")).unwrap();
    asked.trim().replace('\n', " ")
}

#[test]
fn pull_requests_are_read() {
    let _alone = alone();
    let folder = tempfile::tempdir().unwrap();
    let answer = r#"[{"number":7,"title":"Ropes","state":"OPEN","isDraft":true,
        "headRefName":"feat/rope","headRefOid":"ab12","baseRefName":"main",
        "isCrossRepository":false,"author":{"login":"app/bot","is_bot":true},
        "url":"https://example.invalid/7","reviewDecision":"CHANGES_REQUESTED",
        "mergeable":"CONFLICTING"}]"#;
    let list = hub(folder.path(), answer, "").list().unwrap();
    assert_eq!(list.len(), 1);
    let pull = &list[0];
    assert_eq!(
        (pull.number, pull.state, pull.fork),
        (7, State::Draft, false)
    );
    assert_eq!(
        (&*pull.head, &*pull.base, &*pull.author),
        ("feat/rope", "main", "bot")
    );
    assert_eq!(pull.verdict, Some(Verdict::ChangesWanted));
    assert!(pull.conflicts);

    let answer = r#"{"body":"Text","mergeStateStatus":"BLOCKED",
        "statusCheckRollup":[
            {"__typename":"CheckRun","name":"test","status":"COMPLETED","conclusion":"FAILURE","detailsUrl":"u"},
            {"__typename":"CheckRun","name":"lint","status":"IN_PROGRESS","conclusion":"","detailsUrl":""},
            {"__typename":"StatusContext","context":"ci","state":"SUCCESS","targetUrl":"t"},
            {"__typename":"CheckRun","name":"docs","status":"COMPLETED","conclusion":"SKIPPED"}],
        "comments":[{"author":{"login":"b"},"body":"Second","createdAt":"2026-01-02T00:00:00Z"},
            {"author":null,"body":"Hidden","createdAt":"2026-01-01T00:00:00Z","isMinimized":true}],
        "reviews":[{"author":{"login":"a"},"body":"","state":"APPROVED","submittedAt":"2026-01-01T00:00:00Z"}],
        "reviewRequests":[{"__typename":"User","login":"c"},{"__typename":"Team","name":"Core","slug":"x"}]}"#;
    let details = hub(folder.path(), answer, "").details(7).unwrap();
    let checks: Vec<_> = details.checks.iter().map(|c| (&*c.0, c.1)).collect();
    let expected = [
        ("test", Check::Failed),
        ("lint", Check::Running),
        ("ci", Check::Passed),
        ("docs", Check::Skipped),
    ];
    assert_eq!(checks, expected);
    let talk: Vec<_> = details.talk.iter().map(|t| (&*t.author, t.says)).collect();
    assert_eq!(talk, [("a", Some("approved")), ("b", None)]);
    assert_eq!(details.asked, ["c", "Core"]);
    assert!(details.blocked.is_some());

    let answer = r#"{"mergeCommitAllowed":true,"squashMergeAllowed":true,
        "rebaseMergeAllowed":false,"deleteBranchOnMerge":true,"viewerPermission":"READ",
        "viewerDefaultMergeMethod":"SQUASH"}"#;
    let rules = hub(folder.path(), answer, "").rules().unwrap();
    assert_eq!(rules.methods, [Method::Squash, Method::Merge]);
    assert!(!rules.may_write && rules.deletes);
}

#[test]
fn changes_say_exactly_what_they_are_about() {
    let _alone = alone();
    let folder = tempfile::tempdir().unwrap();
    let hub = hub(folder.path(), "Creating\nhttps://example.invalid/8\n", "");
    let new = Draft {
        head: "feat/a".into(),
        base: "main".into(),
        title: "--draft".into(),
        body: "Line\n$(text)".into(),
        draft: false,
    };
    assert_eq!(hub.create(&new).unwrap(), "https://example.invalid/8");
    let expected = "pr create --head=feat/a --base=main --title=--draft --body-file=-";
    assert_eq!(asked(folder.path()), expected);
    let input = std::fs::read_to_string(folder.path().join("input")).unwrap();
    assert_eq!(input, new.body);

    hub.merge(8, Method::Squash, "ab12").unwrap();
    assert_eq!(
        asked(folder.path()),
        "pr merge 8 --squash --match-head-commit=ab12"
    );
    hub.set_base(9, "main").unwrap();
    assert_eq!(asked(folder.path()), "pr edit 9 --base=main");
    hub.comment(9, "Hi").unwrap();
    assert_eq!(asked(folder.path()), "pr comment 9 --body-file=-");
}

#[test]
fn trouble_is_told_apart() {
    let _alone = alone();
    let folder = tempfile::tempdir().unwrap();
    let says = |end: &str| hub(folder.path(), "", end).list().unwrap_err();
    assert_eq!(says("exit 4"), Trouble::NotSignedIn);
    let none = "echo 'no git remotes found' >&2; exit 1";
    assert_eq!(says(none), Trouble::Elsewhere);
    let none = "echo 'none of the git remotes configured for this repository point to a known \
                GitHub host. To tell gh about a new GitHub host, please use `gh auth login`' >&2; \
                exit 1";
    assert_eq!(says(none), Trouble::Elsewhere);
    let other = "echo 'error connecting to api.github.com' >&2; exit 1";
    assert!(matches!(says(other), Trouble::Other(why) if why.contains("connecting")));
    // An answer that makes no sense.
    assert!(matches!(says(""), Trouble::Other(_)));
    let missing = Hub::with_program(folder.path().join("missing"), folder.path());
    assert_eq!(missing.list().unwrap_err(), Trouble::NotInstalled);
}

#[test]
fn own_pull_requests_are_read_with_their_text() {
    let _alone = alone();
    let folder = tempfile::tempdir().unwrap();
    let answer = r#"[{"number":3,"title":"Knots","body":"Ties them","state":"MERGED",
        "isDraft":false,"author":{"login":"a"},"url":"https://example.invalid/o/r/pull/3"}]"#;
    let own = hub(folder.path(), answer, "").own().unwrap();
    assert_eq!((&*own[0].text, own[0].state), ("Ties them", State::Merged));
    assert!(asked(folder.path()).contains("--author=@me --state=all"));
}
