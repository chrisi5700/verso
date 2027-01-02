use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum State {
    Open,
    Draft,
    Merged,
    Closed,
}

impl State {
    fn of(state: &str, is_draft: bool) -> Self {
        match state {
            "MERGED" => Self::Merged,
            "CLOSED" => Self::Closed,
            _ if is_draft => Self::Draft,
            _ => Self::Open,
        }
    }
}

/// What the reviewers have decided together.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Verdict {
    Approved,
    ChangesWanted,
    ReviewNeeded,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequest {
    pub number: u64,
    pub title: String,
    pub state: State,
    /// The branch with the changes, and the commit it is at.
    pub head: String,
    pub commit: String,
    /// The branch they go into.
    pub base: String,
    /// Whether the branch is in another repository.
    pub fork: bool,
    pub author: String,
    pub url: String,
    pub verdict: Option<Verdict>,
    /// Whether GitHub has found conflicts. It may not know yet.
    pub conflicts: bool,
}

/// What a check says about the latest commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Check {
    Passed,
    Failed,
    Running,
    /// It did not have to run.
    Skipped,
}

/// Something a person has written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Review {
    pub author: String,
    pub text: String,
    /// Such as "approved". `None` for a comment.
    pub says: Option<&'static str>,
    /// Such as 2026-12-24T14:20:40Z.
    pub time: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Details {
    pub text: String,
    /// The name of each check, what it says and where it can be read.
    pub checks: Vec<(String, Check, String)>,
    /// Oldest first.
    pub talk: Vec<Review>,
    /// Who was asked for a review and has not given one.
    pub asked: Vec<String>,
    /// Why GitHub would not merge it now, if so.
    pub blocked: Option<&'static str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Method {
    Merge,
    Squash,
    Rebase,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rules {
    /// The ways to merge that are allowed, the usual one first.
    pub methods: Vec<Method>,
    pub may_write: bool,
    /// Whether GitHub deletes a branch once it is merged.
    pub deletes: bool,
}

#[derive(Deserialize)]
struct Person {
    #[serde(default)]
    login: String,
    /// Teams have one instead.
    #[serde(default)]
    name: Option<String>,
}

impl Person {
    fn name(self) -> String {
        match (self.login, self.name) {
            (login, Some(name)) if login.is_empty() => name,
            // An account that was deleted.
            (login, None) if login.is_empty() => "someone".into(),
            (login, _) => login.trim_start_matches("app/").to_owned(),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawPull {
    number: u64,
    title: String,
    state: String,
    is_draft: bool,
    head_ref_name: String,
    head_ref_oid: String,
    base_ref_name: String,
    is_cross_repository: bool,
    author: Person,
    url: String,
    review_decision: String,
    mergeable: String,
}

impl RawPull {
    pub const FIELDS: &str = "number,title,state,isDraft,headRefName,headRefOid,baseRefName,\
                              isCrossRepository,author,url,reviewDecision,mergeable";
}

impl From<RawPull> for PullRequest {
    fn from(raw: RawPull) -> Self {
        Self {
            number: raw.number,
            title: raw.title,
            state: State::of(&raw.state, raw.is_draft),
            head: raw.head_ref_name,
            commit: raw.head_ref_oid,
            base: raw.base_ref_name,
            fork: raw.is_cross_repository,
            author: raw.author.name(),
            url: raw.url,
            verdict: match &*raw.review_decision {
                "APPROVED" => Some(Verdict::Approved),
                "CHANGES_REQUESTED" => Some(Verdict::ChangesWanted),
                "REVIEW_REQUIRED" => Some(Verdict::ReviewNeeded),
                _ => None,
            },
            conflicts: raw.mergeable == "CONFLICTING",
        }
    }
}

/// Newer checks have a status and a conclusion, older ones a state.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[derive(Default)]
struct RawCheck {
    name: String,
    context: String,
    status: String,
    conclusion: String,
    state: String,
    details_url: String,
    target_url: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawComment {
    author: Option<Person>,
    body: String,
    #[serde(default)]
    created_at: Option<String>,
    #[serde(default)]
    is_minimized: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawReview {
    author: Option<Person>,
    body: String,
    state: String,
    #[serde(default)]
    submitted_at: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawDetails {
    body: String,
    #[serde(default)]
    status_check_rollup: Option<Vec<RawCheck>>,
    comments: Vec<RawComment>,
    reviews: Vec<RawReview>,
    review_requests: Vec<Person>,
    merge_state_status: String,
}

impl RawDetails {
    pub const FIELDS: &str =
        "body,statusCheckRollup,comments,reviews,reviewRequests,mergeStateStatus";
}

impl From<RawCheck> for (String, Check, String) {
    fn from(raw: RawCheck) -> Self {
        let first = |a: String, b: String| if a.is_empty() { b } else { a };
        let says = match (&*raw.conclusion, &*raw.state) {
            ("SUCCESS", _) | (_, "SUCCESS") => Check::Passed,
            ("SKIPPED" | "NEUTRAL", _) => Check::Skipped,
            ("", "" | "PENDING" | "EXPECTED") => Check::Running,
            _ => Check::Failed,
        };
        (
            first(raw.name, raw.context),
            says,
            first(raw.details_url, raw.target_url),
        )
    }
}

impl From<RawDetails> for Details {
    fn from(raw: RawDetails) -> Self {
        let name = |author: Option<Person>| author.map_or("someone".into(), Person::name);
        let comments = raw.comments.into_iter().filter(|c| !c.is_minimized);
        let comments = comments.map(|comment| Review {
            author: name(comment.author),
            text: comment.body,
            says: None,
            time: comment.created_at.unwrap_or_default(),
        });
        let reviews = raw.reviews.into_iter().map(|review| Review {
            author: name(review.author),
            says: Some(match &*review.state {
                "APPROVED" => "approved",
                "CHANGES_REQUESTED" => "wants changes",
                "DISMISSED" => "was overruled",
                "PENDING" => "has not sent this yet",
                _ => "reviewed",
            }),
            text: review.body,
            time: review.submitted_at.unwrap_or_default(),
        });
        let mut talk: Vec<_> = comments.chain(reviews).collect();
        talk.sort_by(|a, b| a.time.cmp(&b.time));
        Self {
            text: raw.body,
            checks: raw
                .status_check_rollup
                .into_iter()
                .flatten()
                .map(Into::into)
                .collect(),
            talk,
            asked: raw.review_requests.into_iter().map(Person::name).collect(),
            blocked: match &*raw.merge_state_status {
                "BLOCKED" => Some("A review or check that GitHub requires is missing"),
                "BEHIND" => Some("It has to be brought up to date first"),
                "DIRTY" => Some("It has conflicts"),
                "DRAFT" => Some("It is a draft"),
                _ => None,
            },
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools, reason = "this is how GitHub answers")]
pub(crate) struct RawRules {
    merge_commit_allowed: bool,
    squash_merge_allowed: bool,
    rebase_merge_allowed: bool,
    delete_branch_on_merge: bool,
    viewer_permission: String,
    viewer_default_merge_method: String,
}

impl RawRules {
    pub const FIELDS: &str = "mergeCommitAllowed,squashMergeAllowed,rebaseMergeAllowed,\
                              deleteBranchOnMerge,viewerPermission,viewerDefaultMergeMethod";
}

impl From<RawRules> for Rules {
    fn from(raw: RawRules) -> Self {
        let usual = match &*raw.viewer_default_merge_method {
            "SQUASH" => Method::Squash,
            "REBASE" => Method::Rebase,
            _ => Method::Merge,
        };
        let allowed = [
            (Method::Merge, raw.merge_commit_allowed),
            (Method::Squash, raw.squash_merge_allowed),
            (Method::Rebase, raw.rebase_merge_allowed),
        ];
        let allowed = allowed.into_iter().filter(|(_, allowed)| *allowed);
        let mut methods: Vec<_> = allowed.map(|(method, _)| method).collect();
        methods.sort_by_key(|method| *method != usual);
        Self {
            methods,
            may_write: matches!(&*raw.viewer_permission, "ADMIN" | "MAINTAIN" | "WRITE"),
            deletes: raw.delete_branch_on_merge,
        }
    }
}

/// A pull request that the user has opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Own {
    pub number: u64,
    pub title: String,
    pub text: String,
    pub state: State,
    pub author: String,
    pub url: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawOwn {
    number: u64,
    title: String,
    body: String,
    state: String,
    is_draft: bool,
    author: Person,
    url: String,
}

impl RawOwn {
    pub const FIELDS: &str = "number,title,body,state,isDraft,author,url";
}

impl From<RawOwn> for Own {
    fn from(raw: RawOwn) -> Self {
        Self {
            number: raw.number,
            title: raw.title,
            text: raw.body,
            state: State::of(&raw.state, raw.is_draft),
            author: raw.author.name(),
            url: raw.url,
        }
    }
}
