//! How the branches and worktrees of a repository relate. Everything here may
//! block on Git, so it runs on background threads.

use crate::project::MAIN_BRANCHES;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use verso_core::RepoPath;
use verso_git::{Branch, Commit, Oid, Repository, Result, Worktree};

/// More commits than this are not looked through to find what branches build on.
const MOST_COMMITS: usize = 5000;
/// How many commits of a main branch are listed.
const RECENT: usize = 20;
/// How many commits to pull are listed.
pub const MOST_INCOMING: usize = 50;
/// Comparing the contents of more commits than this would take too long.
const MOST_COMPARED: usize = 300;
/// How many programs are run at once.
const THREADS: usize = 4;

/// The branches worth showing, and all worktrees.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Branches {
    /// What a branch builds on comes before it.
    pub nodes: Vec<Node>,
    pub trees: Vec<Tree>,
    /// How many branches are left out because nothing happened on them lately.
    pub hidden: usize,
    pub remotes: Vec<String>,
    /// The commits here that no remote has.
    unpushed: HashSet<Oid>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub name: String,
    pub tip: Oid,
    /// When the last commit was made, in seconds since 1970.
    pub time: i64,
    /// Whether it exists here and not only on a remote.
    pub local: bool,
    /// The remote it is on, if any.
    pub remote: Option<String>,
    /// Where it was on the remote when that was last asked.
    pub there: Option<Oid>,
    /// Commits to push and to pull, if it is on a remote.
    pub unpushed: usize,
    pub unpulled: usize,
    /// Set if it is another commit on the remote than here.
    pub apart: Option<Arc<Apart>>,
    /// Whether others start from it instead of being merged into another.
    pub main: bool,
    /// Whether it is the first among those.
    pub default: bool,
    /// The place of the branch it builds on.
    pub base: Option<usize>,
    /// What it adds to that, or the latest ones of a main branch. Newest first.
    pub commits: Vec<Commit>,
    /// The commit of its base it was compared with.
    pub against: Option<Oid>,
    /// How many commits of its base it does not have.
    pub behind: usize,
    pub merge: Merge,
}

/// What a branch has that the one on the remote does not, and the reverse.
#[derive(Clone, Debug, PartialEq)]
pub struct Apart {
    /// The commits to pull, newest first, up to [`MOST_INCOMING`].
    pub incoming: Vec<Commit>,
    /// The commits to push.
    pub own: HashSet<Oid>,
    /// Whether one of those is a merge.
    pub has_merge: bool,
    /// What merging the two would do.
    pub merge: Merge,
    pub rewritten: Rewritten,
}

/// Which side has the commits of the other one in a new form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rewritten {
    No,
    /// All that is here is also there.
    There,
    /// What is there was part of the branch here before.
    Here,
}

/// What merging a branch into its base would do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Merge {
    Clean,
    Conflicts(Vec<RepoPath>),
    /// Git could not say.
    Unknown(String),
}

/// Enough for all that is drawn, even if a repository was never pushed.
const MOST_UNPUSHED: usize = 10_000;

#[derive(Clone, Debug, PartialEq)]
pub struct Tree {
    pub path: PathBuf,
    /// The name of its folder.
    pub name: String,
    pub head: Option<Oid>,
    pub branch: Option<String>,
    /// Whether it is the one the repository was made with.
    pub first: bool,
    pub locked: bool,
    pub missing: bool,
    pub files: Vec<(char, RepoPath)>,
    /// How many of them are staged, wholly or in part.
    pub staged: usize,
    /// Why its files could not be read.
    pub problem: Option<String>,
    /// Whether it lists submodules.
    pub submodules: bool,
}

/// What is known about a branch from elsewhere: that it is worth showing, and
/// what it will be merged into.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub branch: String,
    pub base: String,
}

/// How many commits there are to pull and to push, and more about them.
type Sides = (usize, usize, Arc<Apart>);

/// Answers that hold as long as the commits they are about.
#[derive(Default)]
pub struct Known {
    merges: Mutex<HashMap<(Oid, Oid), (usize, Merge)>>,
    /// By the name of a branch and where it is on the remote and here.
    apart: Mutex<HashMap<(String, Oid, Oid), Sides>>,
}

/// The part of a name that tells branches apart.
pub fn short(name: &str) -> &str {
    name.rsplit('/').next().unwrap_or(name)
}

pub fn now() -> i64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |now| now.as_secs() as i64)
}

/// Whether a branch is a line of its own: the default one, one for a version,
/// such as `main_v4` or `release/2.1`, or `develop`.
fn is_main(name: &str, default: &str) -> bool {
    let version = |rest: &str| {
        let rest = rest.strip_prefix(['-', '_', '/', '.']);
        rest.is_some_and(|rest| {
            let rest = rest.strip_prefix('v').unwrap_or(rest);
            rest.starts_with(|c: char| c.is_ascii_digit())
        })
    };
    let named = [default, "main", "master"];
    name == default
        || name == "develop"
        || named
            .iter()
            .any(|main| name.strip_prefix(main).is_some_and(version))
        || ["release", "releases"].iter().any(|prefix| {
            name.strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with('/') || version(rest))
        })
}

/// Does something with each item, on several threads.
fn on_threads<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = Mutex::new(0..items.len());
    let done = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..THREADS.min(items.len()) {
            scope.spawn(|| {
                loop {
                    let index = next.lock().ok().and_then(|mut next| next.next());
                    let Some(index) = index else {
                        return;
                    };
                    let result = work(&items[index]);
                    if let Ok(mut done) = done.lock() {
                        done.push((index, result));
                    }
                }
            });
        }
    });
    let mut done = done.into_inner().unwrap_or_default();
    done.sort_by_key(|(index, _)| *index);
    done.into_iter().map(|(_, result)| result).collect()
}

/// A branch and its counterpart on a remote.
struct Pair {
    node: Node,
    /// What others may have started from: the tip here and on the remote.
    tips: Vec<Oid>,
    reference: Vec<String>,
}

fn pair(branches: Vec<Branch>) -> (Vec<Pair>, Option<String>) {
    let mut pairs: Vec<Pair> = Vec::new();
    let mut default = None;
    // Those of this repository come first.
    for branch in branches {
        if branch.default && default.is_none() {
            default = Some(branch.name.clone());
        }
        let reference = match &branch.remote {
            None => format!("refs/heads/{}", branch.name),
            Some(remote) => format!("refs/remotes/{remote}/{}", branch.name),
        };
        if let Some(remote) = &branch.remote {
            let known = pairs.iter_mut().find(|pair| pair.node.name == branch.name);
            if let Some(known) = known {
                if known.node.remote.is_none() {
                    known.node.remote = Some(remote.clone());
                    known.node.there = Some(branch.tip.clone());
                    // What was pulled last is what others see.
                    known.tips.insert(0, branch.tip);
                    known.reference.push(reference);
                }
                continue;
            }
        }
        let there = branch.remote.is_some().then(|| branch.tip.clone());
        pairs.push(Pair {
            tips: vec![branch.tip.clone()],
            reference: vec![reference],
            node: Node {
                name: branch.name,
                tip: branch.tip,
                time: branch.time,
                there,
                local: branch.remote.is_none(),
                remote: branch.remote,
                unpushed: 0,
                unpulled: 0,
                apart: None,
                main: false,
                default: false,
                base: None,
                commits: Vec::new(),
                against: None,
                behind: 0,
                merge: Merge::Clean,
            },
        });
    }
    (pairs, default)
}

impl Branches {
    /// Branches without a commit in the last `days` are left out, unless they
    /// are checked out or linked, or something shown builds on them.
    pub fn read(repository: &Repository, days: u32, known: &Known, links: &[Link]) -> Result<Self> {
        let worktrees = repository.worktrees()?;
        let (mut pairs, default) = pair(repository.branches()?);
        let trees = on_threads(&worktrees, |tree| Tree::read(tree, &worktrees[0]));

        let exists = |name: &str| pairs.iter().any(|pair| pair.node.name == name);
        let first = worktrees.first().and_then(|tree| tree.branch.clone());
        let mut candidates = default
            .into_iter()
            .chain(MAIN_BRANCHES.map(String::from))
            .chain(first)
            .filter(|name| exists(name));
        let Some(default) = candidates.next() else {
            // There is no commit yet, or none that belongs to a branch.
            return Ok(Self {
                trees,
                ..Self::default()
            });
        };
        for pair in &mut pairs {
            pair.node.main = is_main(&pair.node.name, &default);
            pair.node.default = pair.node.name == default;
        }

        let oldest = now() - i64::from(days) * 24 * 60 * 60;
        let checked_out: HashSet<_> = trees.iter().filter_map(|t| t.branch.as_deref()).collect();
        let shown = pairs.iter().enumerate().filter(|(_, Pair { node, .. })| {
            node.default
                || node.time >= oldest
                || checked_out.contains(&*node.name)
                || links.iter().any(|link| link.branch == node.name)
        });
        let shown: Vec<_> = shown.map(|(index, _)| index).collect();
        let bases = find_bases(repository, &mut pairs, &shown, links)?;

        // What a branch builds on goes first.
        let mut order: Vec<usize> = Vec::new();
        let mut visible: Vec<_> = bases.keys().copied().collect();
        visible.sort_by(|a, b| {
            let key = |index: usize| {
                let node = &pairs[index].node;
                (!node.default, !node.main, node.name.clone())
            };
            key(*a).cmp(&key(*b))
        });
        while order.len() < visible.len() {
            let before = order.len();
            for &index in &visible {
                let ready = bases[&index].is_none_or(|base| order.contains(&base));
                if ready && !order.contains(&index) {
                    order.push(index);
                }
            }
            if order.len() == before {
                break;
            }
        }
        let hidden = pairs.len() - order.len();
        let place: HashMap<_, _> = order.iter().enumerate().map(|(at, &i)| (i, at)).collect();
        let pairs_of = |index: usize| {
            let base = bases[&index]?;
            // Its base as it is on the remote, where it will be merged.
            let target = match pairs[base].node.main {
                true => pairs[base].tips[0].clone(),
                false => pairs[base].node.tip.clone(),
            };
            Some((target, pairs[index].node.tip.clone()))
        };
        let questions: Vec<_> = order.iter().map(|&index| pairs_of(index)).collect();
        let answers = on_threads(&questions, |question| {
            let (base, tip) = question.as_ref()?;
            Some(known.compare(repository, base, tip))
        });
        let apart = on_threads(&order, |&index| {
            let node = &pairs[index].node;
            let there = node.there.as_ref().filter(|there| **there != node.tip)?;
            let apart = node.local.then(|| known.apart(repository, node, there));
            apart?.ok()
        });
        let answers = answers.into_iter().zip(apart);
        let nodes = order.iter().zip(answers).map(|(&index, (answer, apart))| {
            let mut node = pairs[index].node.clone();
            node.base = bases[&index].map(|base| place[&base]);
            if let Some((unpulled, unpushed, apart)) = apart {
                (node.unpulled, node.unpushed) = (unpulled, unpushed);
                node.apart = Some(apart);
            }
            node.against = pairs_of(index).map(|(base, _)| base);
            if let Some((behind, merge)) = answer {
                node.behind = behind;
                node.merge = merge;
            }
            node
        });
        Ok(Self {
            nodes: nodes.collect(),
            trees,
            hidden,
            remotes: repository.remotes()?,
            unpushed: repository.unpushed("--branches", MOST_UNPUSHED)?,
        })
    }

    pub fn is_unpushed(&self, commit: &Oid) -> bool {
        self.unpushed.contains(commit)
    }

    /// How many commits of a branch are only here.
    pub fn to_push(&self, node: &Node) -> usize {
        match (node.local, node.main) {
            (false, _) => 0,
            // Only its latest commits are listed.
            (_, true) => node.unpushed,
            _ => node
                .commits
                .iter()
                .filter(|c| self.is_unpushed(&c.oid))
                .count(),
        }
    }

    /// How many commits of a branch are to be pushed and pulled, as arrows.
    pub fn arrows(&self, node: &Node) -> Option<String> {
        let part = |arrow: char, count: usize| (count > 0).then(|| format!("{arrow}{count}"));
        let parts = [
            part('\u{2191}', self.to_push(node)),
            part('\u{2193}', node.unpulled),
        ];
        let parts: Vec<_> = parts.into_iter().flatten().collect();
        (!parts.is_empty()).then(|| parts.join(" "))
    }

    pub fn named(&self, name: &str) -> Option<usize> {
        self.nodes.iter().position(|node| node.name == name)
    }

    /// The worktree that has a branch checked out.
    pub fn tree_with(&self, branch: &str) -> Option<&Tree> {
        let has = |tree: &&Tree| tree.branch.as_deref() == Some(branch);
        self.trees.iter().find(has)
    }

    /// The branches that build directly on one.
    pub fn on(&self, index: usize) -> impl Iterator<Item = usize> {
        let nodes = self.nodes.iter().enumerate();
        nodes.filter_map(move |(at, node)| (node.base == Some(index)).then_some(at))
    }
}

/// What each shown branch builds on. Also fills in what each one adds. A
/// branch builds on another if it contains all of it, and on the older one if
/// they are the same. Otherwise it builds on a main one.
fn find_bases(
    repository: &Repository,
    pairs: &mut [Pair],
    shown: &[usize],
    links: &[Link],
) -> Result<HashMap<usize, Option<usize>>> {
    let mains: Vec<_> = (0..pairs.len()).filter(|&i| pairs[i].node.main).collect();
    let of_mains: Vec<_> = mains.iter().flat_map(|&i| &pairs[i].tips).collect();
    let tips = shown.iter().filter(|&&index| !pairs[index].node.main);
    let tips: Vec<_> = tips.map(|&index| &pairs[index].node.tip).collect();
    let commits = repository.commits(&tips, &of_mains, MOST_COMMITS)?;
    let commits: HashMap<_, _> = commits.into_iter().map(|c| (c.oid.clone(), c)).collect();
    let mut ends: HashMap<Oid, Vec<usize>> = HashMap::new();
    for (index, pair) in pairs.iter().enumerate().filter(|(_, p)| !p.node.main) {
        let ends = ends.entry(pair.node.tip.clone()).or_default();
        ends.push(index);
    }

    let references = mains.iter().flat_map(|&i| pairs[i].reference.clone());
    let references: Vec<_> = references.collect();
    // Of branches at the same place, new ones were made from the oldest.
    let mut ages: HashMap<usize, (i64, String)> = HashMap::new();
    for others in ends.values().filter(|others| others.len() > 1) {
        for &index in others.iter().filter(|&&index| pairs[index].node.local) {
            let name = pairs[index].node.name.clone();
            if let Some(made) = repository.made(&name)? {
                ages.insert(index, (made, name));
            }
        }
    }
    let mut bases = HashMap::new();
    let mut open: VecDeque<_> = shown.iter().copied().collect();
    while let Some(index) = open.pop_front() {
        if bases.contains_key(&index) {
            continue;
        }
        let tip = pairs[index].node.tip.clone();
        if pairs[index].node.main {
            bases.insert(index, None);
            pairs[index].node.commits = repository.commits(&[&tip], &[], RECENT)?;
            continue;
        }
        let mut own = Vec::new();
        let mut at = Some(tip.clone());
        let mut base = None;
        while let Some(commit) = at.as_ref().and_then(|at| commits.get(at)) {
            let others = ends.get(&commit.oid).into_iter().flatten().copied();
            let others = others.filter(|other| {
                let older = || match (ages.get(other), ages.get(&index)) {
                    (Some(other), Some(own)) => other < own,
                    _ => false,
                };
                commit.oid != tip || older()
            });
            base = others.min_by_key(|other| {
                let node = &pairs[*other].node;
                let age = ages.get(other);
                // Git has forgotten when the oldest ones were made.
                let age = age.map_or((0, node.name.clone()), Clone::clone);
                (!shown.contains(other), !node.local, age)
            });
            if base.is_some() {
                break;
            }
            own.push(commit.clone());
            at = commit.parents.first().cloned();
        }
        if base.is_none()
            && let Some(from) = &at
        {
            let containing = repository.containing(from, &references)?;
            let holds = |&&main: &&usize| {
                let names = &pairs[main].reference;
                names.iter().any(|name| containing.contains(name))
            };
            let holding: Vec<_> = mains.iter().filter(holds).copied().collect();
            // What the default one contains was most likely made for it.
            let default = holding.iter().find(|&&main| pairs[main].node.default);
            let mut nearest: Option<(usize, usize)> = None;
            if default.is_none() {
                for &main in holding.iter().take(8) {
                    let (behind, _) = repository.distance(&pairs[main].tips[0], &tip)?;
                    if nearest.is_none_or(|(least, _)| behind < least) {
                        nearest = Some((behind, main));
                    }
                }
            }
            base = default.copied().or(nearest.map(|(_, main)| main));
        }
        let link = links
            .iter()
            .find(|link| link.branch == pairs[index].node.name);
        let linked = link.and_then(|link| {
            let named = |pair: &Pair| pair.node.name == link.base;
            pairs.iter().position(named).filter(|&at| at != index)
        });
        // What it will be merged into is no guess.
        if let Some(linked) = linked.filter(|_| linked != base) {
            let tips: Vec<_> = pairs[linked].tips.iter().collect();
            own = repository.commits(&[&tip], &tips, MOST_COMMITS)?;
            base = Some(linked);
        }
        open.extend(base);
        pairs[index].node.commits = own;
        bases.insert(index, base);
    }
    Ok(bases)
}

/// Whether the commits that a branch has here and on the remote are the same in
/// another form. `own` are those only the one here has, newest first.
fn rewritten(
    repository: &Repository,
    branch: &str,
    there: &Oid,
    own: &[Commit],
) -> Result<Rewritten> {
    let Some(tip) = own.first().map(|commit| &commit.oid) else {
        return Ok(Rewritten::No);
    };
    let places = repository.places(branch)?;
    // If it was here before, someone has gone back instead.
    if let Some(at) = places.iter().position(|place| place == there)
        && !places[at..].contains(tip)
    {
        return Ok(Rewritten::Here);
    }
    if repository.has_files_of(there, tip)? {
        return Ok(Rewritten::There);
    }
    // Nothing says what a merge has decided.
    if own.len() > MOST_COMPARED || own.iter().any(|commit| commit.parents.len() > 1) {
        return Ok(Rewritten::No);
    }
    let same = repository.counterparts(there, tip)?;
    Ok(match own.iter().all(|commit| same.contains(&commit.oid)) {
        true => Rewritten::There,
        false => Rewritten::No,
    })
}

impl Known {
    /// How many commits only the remote has, how many only the branch here has,
    /// and more about them.
    fn apart(&self, repository: &Repository, node: &Node, there: &Oid) -> Result<Sides> {
        let tip = &node.tip;
        let key = (node.name.clone(), there.clone(), tip.clone());
        if let Some(known) = self.apart.lock().ok().and_then(|k| k.get(&key).cloned()) {
            return Ok(known);
        }
        let (unpulled, unpushed) = repository.distance(there, tip)?;
        let commits = |a: &Oid, b: &Oid, count: usize, most: usize| match count {
            0 => Ok(Vec::new()),
            _ => repository.commits(&[a], &[b], most),
        };
        let own = commits(tip, there, unpushed, MOST_COMMITS)?;
        let both = unpulled > 0 && unpushed > 0;
        let apart = Apart {
            incoming: commits(there, tip, unpulled, MOST_INCOMING)?,
            has_merge: own.iter().any(|commit| commit.parents.len() > 1),
            merge: match both {
                true => self.compare(repository, there, tip).1,
                false => Merge::Clean,
            },
            rewritten: match both {
                true => rewritten(repository, &node.name, there, &own)?,
                false => Rewritten::No,
            },
            own: own.into_iter().map(|commit| commit.oid).collect(),
        };
        let answer = (unpulled, unpushed, Arc::new(apart));
        if let Ok(mut known) = self.apart.lock() {
            known.insert(key, answer.clone());
        }
        Ok(answer)
    }

    fn compare(&self, repository: &Repository, base: &Oid, tip: &Oid) -> (usize, Merge) {
        let key = (base.clone(), tip.clone());
        if let Some(known) = self.merges.lock().ok().and_then(|k| k.get(&key).cloned()) {
            return known;
        }
        let answer = repository.distance(base, tip).and_then(|(behind, ahead)| {
            // If only one side has changed there is nothing to clash with.
            let merge = match behind > 0 && ahead > 0 {
                true => repository.conflicts(base, tip)?,
                false => Vec::new(),
            };
            Ok((behind, merge))
        });
        let answer = match answer {
            Ok((behind, files)) if files.is_empty() => (behind, Merge::Clean),
            Ok((behind, files)) => (behind, Merge::Conflicts(files)),
            Err(error) => return (0, Merge::Unknown(error.to_string())),
        };
        if let Ok(mut known) = self.merges.lock() {
            known.insert(key, answer.clone());
        }
        answer
    }
}

impl Tree {
    fn read(tree: &Worktree, first: &Worktree) -> Self {
        let name = tree.path.file_name().unwrap_or(tree.path.as_os_str());
        let mut read = Self {
            name: name.to_string_lossy().into_owned(),
            path: tree.path.clone(),
            head: tree.head.clone(),
            branch: tree.branch.clone(),
            first: tree.path == first.path,
            locked: tree.locked,
            missing: tree.missing,
            files: Vec::new(),
            staged: 0,
            problem: None,
            submodules: tree.path.join(".gitmodules").is_file(),
        };
        if tree.missing {
            return read;
        }
        match Repository::discover(&tree.path).and_then(|tree| tree.status()) {
            Ok(status) => {
                read.staged = status.tracked.iter().filter(|entry| entry.staged).count();
                let tracked = status.tracked.into_iter().map(|entry| {
                    let gone = !tree.path.join(entry.path.to_string()).exists();
                    let renamed = entry.original.is_some();
                    let mark = if gone {
                        'D'
                    } else if renamed {
                        'R'
                    } else {
                        'M'
                    };
                    (mark, entry.path)
                });
                let conflicted = status.conflicted.into_iter().map(|path| ('!', path));
                let new = status.untracked.into_iter().map(|path| ('+', path));
                read.files = conflicted.chain(tracked).chain(new).collect();
            }
            Err(error) => read.problem = Some(error.to_string()),
        }
        read
    }
}

/// How long ago something was, such as "3 hours ago".
pub fn ago(time: i64) -> String {
    let seconds = now().saturating_sub(time).max(0) as u64;
    let days = Duration::from_secs(seconds).as_secs() / (24 * 60 * 60);
    let part = |count: u64, noun: &str| {
        let plural = if count == 1 { "" } else { "s" };
        format!("{count} {noun}{plural} ago")
    };
    match (seconds, days) {
        (..60, _) => "just now".into(),
        (..3600, _) => part(seconds / 60, "minute"),
        (_, 0) => part(seconds / 3600, "hour"),
        (_, 1) => "yesterday".into(),
        (_, ..14) => part(days, "day"),
        (_, ..60) => part(days / 7, "week"),
        (_, ..730) => part(days / 30, "month"),
        _ => part(days / 365, "year"),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::code::tests::git;
    use std::path::Path;

    /// A repository with a stack, a conflict, a line for a version and an old
    /// branch. `feat/one` is checked out in a second worktree.
    pub fn sample(directory: &Path) -> PathBuf {
        let root = directory.join("project");
        std::fs::create_dir(&root).unwrap();
        let run = |args: &[&str]| git(&root, args);
        let commit = |file: &str, text: &str, title: &str| {
            std::fs::write(root.join(file), text).unwrap();
            run(&["add", "-A"]);
            run(&["commit", "-qm", title]);
        };
        run(&["init", "-q", "-b", "main"]);
        commit("a.txt", "a\n", "Start");
        run(&["branch", "main_v4"]);
        run(&["switch", "-qc", "old/idea"]);
        std::fs::write(root.join("old.txt"), "old\n").unwrap();
        run(&["add", "-A"]);
        let date = "--date=2001-01-01T00:00:00";
        // Only the committer date counts.
        let old = std::process::Command::new("git")
            .arg("-C")
            .arg(&root)
            .args(["-c", "user.name=T", "-c", "user.email=t@example.invalid"])
            .args(["commit", "-qm", "Old", date])
            .env("GIT_COMMITTER_DATE", "2001-01-01T00:00:00")
            .status();
        assert!(old.unwrap().success());
        run(&["switch", "-qc", "feat/one", "main"]);
        commit("a.txt", "one\n", "One");
        run(&["switch", "-qc", "feat/two"]);
        commit("two.txt", "two\n", "Two");
        commit("two.txt", "two\nmore\n", "More of two");
        run(&["switch", "-qc", "fix/four", "main_v4"]);
        run(&["switch", "-q", "main_v4"]);
        commit("four.txt", "4\n", "For version 4");
        run(&["switch", "-q", "fix/four"]);
        run(&["reset", "-q", "--hard", "main_v4"]);
        commit("fix.txt", "fix\n", "Fix");
        run(&["switch", "-q", "main"]);
        commit("a.txt", "main\n", "Main goes on");
        run(&["worktree", "add", "-q", "../second", "feat/one"]);
        root
    }

    #[test]
    fn finds_what_branches_build_on() {
        let directory = tempfile::tempdir().unwrap();
        let root = sample(directory.path());
        std::fs::write(directory.path().join("second/new.txt"), "").unwrap();
        let repository = Repository::discover(&root).unwrap();
        let known = Known::default();
        let map = Branches::read(&repository, 14, &known, &[]).unwrap();
        let base = |node: &Node| node.base.map(|base| map.nodes[base].name.clone());
        let nodes: Vec<_> = map
            .nodes
            .iter()
            .map(|node| (&*node.name, base(node), node.commits.len(), node.behind))
            .collect();
        let expected = [
            ("main", None, 2, 0),
            ("main_v4", None, 2, 0),
            ("feat/one", Some("main".into()), 1, 1),
            ("feat/two", Some("feat/one".into()), 2, 0),
            ("fix/four", Some("main_v4".into()), 1, 0),
        ];
        assert_eq!(nodes, expected);
        assert_eq!(map.hidden, 1);
        let clash = Merge::Conflicts(vec!["a.txt".into()]);
        assert_eq!(map.nodes[2].merge, clash);
        assert_eq!(map.nodes[3].merge, Merge::Clean);

        let second = map.tree_with("feat/one").unwrap();
        assert_eq!((&*second.name, second.first), ("second", false));
        assert_eq!(second.files, [('+', "new.txt".into())]);
        assert!(map.trees[0].first && map.trees[0].files.is_empty());

        // Old ones come back when asked for.
        let all = Branches::read(&repository, 100_000, &known, &[]).unwrap();
        assert_eq!((all.nodes.len(), all.hidden), (6, 0));

        // A pull request says what a branch goes into.
        let link = |branch: &str, base: &str| Link {
            branch: branch.into(),
            base: base.into(),
        };
        let links = [link("feat/two", "main"), link("old/idea", "missing")];
        let map = Branches::read(&repository, 14, &known, &links).unwrap();
        let two = &map.nodes[map.named("feat/two").unwrap()];
        assert_eq!(map.nodes[two.base.unwrap()].name, "main");
        assert_eq!((two.commits.len(), two.behind), (3, 1));
        assert!(map.named("old/idea").is_some());

        // A branch that was just made builds on what it was made from, and
        // takes nothing away from it.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        git(&root, &["branch", "a-new-one", "feat/one"]);
        let map = Branches::read(&repository, 14, &known, &[]).unwrap();
        let base = |name: &str| map.nodes[map.named(name).unwrap()].base.unwrap();
        assert_eq!(map.nodes[base("a-new-one")].name, "feat/one");
        assert_eq!(map.nodes[base("feat/two")].name, "feat/one");
        assert!(
            map.nodes[map.named("a-new-one").unwrap()]
                .commits
                .is_empty()
        );
    }

    /// `feat/two` is one commit behind a branch on the remote that conflicts
    /// with it, `main` one behind.
    pub fn with_remote(directory: &Path) -> PathBuf {
        let root = sample(directory);
        git(directory, &["clone", "-q", "--bare", "project", "origin"]);
        git(&root, &["remote", "add", "origin", "../origin"]);
        git(directory, &["clone", "-q", "origin", "other"]);
        let other = directory.join("other");
        for (branch, file) in [("feat/two", "two.txt"), ("main", "b.txt")] {
            git(&other, &["switch", "-q", branch]);
            std::fs::write(other.join(file), "theirs\n").unwrap();
            git(&other, &["add", "-A"]);
            git(&other, &["commit", "-qm", "Theirs"]);
            git(&other, &["push", "-q", "origin", branch]);
        }
        git(&root, &["switch", "-q", "feat/two"]);
        std::fs::write(root.join("two.txt"), "mine\n").unwrap();
        git(&root, &["commit", "-qam", "Mine"]);
        git(&root, &["switch", "-q", "main"]);
        git(&root, &["fetch", "-q"]);
        root
    }

    #[test]
    fn both_sides_of_a_branch_are_told_apart() {
        let directory = tempfile::tempdir().unwrap();
        let root = with_remote(directory.path());
        let repository = Repository::discover(&root).unwrap();
        let known = Known::default();
        let read = |name: &str| {
            let map = Branches::read(&repository, 14, &known, &[]).unwrap();
            let node = map.nodes[map.named(name).unwrap()].clone();
            (map.arrows(&node), node)
        };
        let titles = |commits: &[Commit]| commits.iter().map(|c| c.title.clone()).collect();
        let titles: &dyn Fn(&[Commit]) -> Vec<String> = &titles;
        let (arrows, main) = read("main");
        assert_eq!(arrows.as_deref(), Some("\u{2193}1"));
        let apart = main.apart.unwrap();
        assert_eq!(titles(&apart.incoming), ["Theirs"]);
        assert!(apart.own.is_empty());

        let (arrows, two) = read("feat/two");
        assert_eq!(arrows.as_deref(), Some("\u{2191}1 \u{2193}1"));
        let apart = two.apart.unwrap();
        assert_eq!(apart.merge, Merge::Conflicts(vec!["two.txt".into()]));
        assert_eq!(apart.rewritten, Rewritten::No);
        assert!(apart.own.contains(&two.tip) && apart.own.len() == 1);
        assert_eq!(read("feat/one").1.apart, None);

        // Someone changes the message of a commit that is here.
        let other = directory.path().join("other");
        let state = |name: &str| read(name).1.apart.unwrap().rewritten;
        git(&root, &["pull", "-q", "--ff-only", "origin", "main"]);
        git(&other, &["commit", "-q", "--amend", "-m", "Reworded"]);
        git(&other, &["push", "-qf", "origin", "main"]);
        git(&root, &["fetch", "-q"]);
        assert_eq!(state("main"), Rewritten::There);
        // Going there and back is not the same as changing it here.
        let before = read("main").1.tip.to_string();
        git(&root, &["reset", "-q", "--hard", "origin/main"]);
        git(&root, &["reset", "-q", "--hard", &before]);
        let known = Known::default();
        let map = Branches::read(&repository, 14, &known, &[]).unwrap();
        let main = map.nodes[0].apart.clone().unwrap();
        assert_eq!(main.rewritten, Rewritten::There);

        // More came after it there, so only the changes are the same.
        std::fs::write(other.join("c.txt"), "c\n").unwrap();
        std::fs::write(other.join("a.txt"), "changed\n").unwrap();
        git(&other, &["add", "-A"]);
        git(&other, &["commit", "-q", "--amend", "-m", "More"]);
        git(&other, &["push", "-qf", "origin", "main"]);
        git(&root, &["fetch", "-q"]);
        assert_eq!(state("main"), Rewritten::No);

        // The commits of a branch are made again here.
        git(&root, &["switch", "-q", "feat/two"]);
        git(&root, &["reset", "-q", "--hard", "origin/feat/two"]);
        git(&root, &["commit", "-q", "--amend", "-m", "Mine now"]);
        assert_eq!(state("feat/two"), Rewritten::Here);
    }

    #[test]
    fn main_branches_are_told_by_their_names() {
        for name in ["main", "main_v4", "main-3.2", "release/next", "develop"] {
            assert!(is_main(name, "main"), "{name}");
        }
        for name in ["main-menu", "feat/main", "releases-page", "maintenance"] {
            assert!(!is_main(name, "main"), "{name}");
        }
        assert!(is_main("trunk", "trunk"));
    }
}
