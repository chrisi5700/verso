//! Pull requests on GitHub: what they say, making, merging and reviewing them.

use super::doing::{Steps, What, what};
use super::git::{Entry, entry};
use super::*;
use crate::branches::Link;
use crate::markdown;
use crate::project::{Goal, Goals};
use crate::reviewed::Fingerprint;
use crate::settings;
use gpui_component::input::{Textarea, TextareaState};
use serde::{Deserialize, Serialize};
use verso_github::{
    Check, Details, Draft, Hub, Method, PullRequest, Rules, State, Trouble, Verdict,
};

/// How often GitHub is asked while the map is on screen.
const ASK_AGAIN: Duration = Duration::from_secs(60);

/// The answers that are kept for the next start.
#[derive(Serialize, Deserialize)]
struct Kept {
    open: Vec<PullRequest>,
    merged: Vec<PullRequest>,
    rules: Rules,
}

/// The file for the answers about a repository, whichever worktree asks.
fn kept_file(directory: &Path, repository: &Repository) -> PathBuf {
    let trees = repository.worktrees().unwrap_or_default();
    let first = trees.first().map(|tree| tree.path.as_path());
    let root = first.unwrap_or(repository.root());
    let name = Fingerprint::new([root.as_os_str().as_encoded_bytes()]);
    directory.join(format!("{name}.json"))
}

/// What GitHub has said.
#[derive(Default)]
pub(crate) struct Pulls {
    /// `None` if it is never to be asked.
    pub hub: Option<Hub>,
    pub open: Vec<PullRequest>,
    /// Those that were merged lately.
    pub merged: Vec<PullRequest>,
    pub rules: Option<Rules>,
    /// By number, with the commit they are about.
    details: HashMap<u64, (String, Details)>,
    pub trouble: Option<Trouble>,
    asked: Option<Instant>,
    /// The folder for the last answers, until they were read. They are shown
    /// until there are new ones.
    kept: Option<PathBuf>,
    /// The file they are in.
    file: Option<PathBuf>,
    asking: Option<Task<()>>,
}

impl Pulls {
    pub fn new(repository: &Repository, cx: &App) -> Self {
        // Tests keep nothing.
        let directory = settings::path(cx).and(dirs::data_local_dir());
        Self {
            // Tests must not reach the network.
            hub: (!cfg!(test)).then(|| Hub::new(repository.root())),
            kept: directory.map(|directory| directory.join("verso").join("pulls")),
            ..Self::default()
        }
    }

    pub fn is_asking(&self) -> bool {
        self.asking.is_some()
    }

    /// The one that a branch belongs to.
    pub fn of(&self, branch: &str) -> Option<&PullRequest> {
        self.open.iter().find(|pull| match pull.fork {
            // Another repository may well use the same name.
            true => branch == copy_name(pull),
            false => branch == pull.head,
        })
    }

    /// The number of the one that each branch belongs to.
    pub fn numbers(&self) -> HashMap<String, u64> {
        let links = self.links().into_iter().zip(&self.open);
        links
            .map(|(link, pull)| (link.branch, pull.number))
            .collect()
    }

    pub fn links(&self) -> Vec<Link> {
        let links = self.open.iter().map(|pull| Link {
            branch: match pull.fork {
                true => copy_name(pull),
                false => pull.head.clone(),
            },
            base: pull.base.clone(),
        });
        links.collect()
    }
}

fn keep(file: &Path, kept: &Kept) -> std::io::Result<()> {
    if let Some(directory) = file.parent() {
        std::fs::create_dir_all(directory)?;
    }
    let temporary = file.with_extension("new");
    std::fs::write(&temporary, serde_json::to_vec(kept)?)?;
    std::fs::rename(temporary, file)
}

/// The name here for a branch of another repository.
fn copy_name(pull: &PullRequest) -> String {
    format!("pr/{}", pull.number)
}

/// A pull request or a comment being written.
pub(super) struct Writing {
    /// `None` for a comment.
    title: Option<Entity<InputState>>,
    text: Entity<TextareaState>,
    draft: bool,
    _events: Subscription,
}

fn method_name(method: Method) -> &'static str {
    match method {
        Method::Merge => "Merge",
        Method::Squash => "Squash",
        Method::Rebase => "Rebase",
    }
}

impl MapView {
    /// Asks GitHub if the last answer is old, or in any case.
    pub(crate) fn ask_hub(&mut self, now: bool, cx: &mut Context<Self>) {
        let remotes = self
            .branches
            .as_ref()
            .is_some_and(|b| !b.remotes.is_empty());
        let recent = self.pulls.asked.is_some_and(|at| at.elapsed() < ASK_AGAIN);
        let Some(hub) = self
            .pulls
            .hub
            .clone()
            .filter(|_| remotes && (now || !recent))
        else {
            return;
        };
        self.pulls.asked = Some(Instant::now());
        let known = self.pulls.rules.clone();
        let file = self.pulls.file.clone();
        // Each of them takes about a second.
        self.read_details(true, cx);
        let answer = cx.background_executor().spawn(async move {
            let (open, merged, rules) = std::thread::scope(|scope| {
                let merged = scope.spawn(|| hub.merged());
                let rules = scope.spawn(|| known.map_or_else(|| hub.rules(), Ok));
                let open = hub.list();
                let merged = merged.join().expect("asking does not panic");
                (open, merged, rules.join().expect("asking does not panic"))
            });
            let kept = Kept {
                open: open?,
                merged: merged?,
                rules: rules?,
            };
            if let Some(file) = file {
                // They are only there to save time.
                let _ = keep(&file, &kept);
            }
            Ok(kept)
        });
        self.pulls.asking = Some(cx.spawn(async move |this, cx| {
            let answer = answer.await;
            // Fails only if the window has closed.
            let _ = this.update(cx, |this, cx| {
                this.pulls.asking = None;
                match answer {
                    Ok(kept) => {
                        this.pulls.trouble = None;
                        this.pulls.rules = Some(kept.rules);
                        this.set_pulls(kept.open, kept.merged, cx);
                    }
                    // What was known stays on screen.
                    Err(trouble) => this.pulls.trouble = Some(trouble),
                }
                this.read_details(false, cx);
                cx.notify();
            });
        }));
    }

    /// Shows what GitHub said last time, before it is asked again.
    pub(super) fn recall_pulls(&mut self, cx: &mut Context<Self>) {
        let Some(directory) = self.pulls.kept.take() else {
            return;
        };
        let repository = self.repository.clone();
        let read = cx.background_executor().spawn(async move {
            let file = kept_file(&directory, &repository);
            let kept = std::fs::read(&file).ok();
            let kept = kept.and_then(|text| serde_json::from_slice::<Kept>(&text).ok());
            (file, kept)
        });
        cx.spawn(async move |this, cx| {
            let (file, kept) = read.await;
            // Fails only if the window has closed.
            let _ = this.update(cx, |this, cx| {
                this.pulls.file = Some(file);
                if let Some(kept) = kept.filter(|_| this.pulls.rules.is_none()) {
                    this.set_pulls(kept.open, kept.merged, cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn set_pulls(
        &mut self,
        open: Vec<PullRequest>,
        merged: Vec<PullRequest>,
        cx: &mut Context<Self>,
    ) {
        if self.pulls.open != open || self.pulls.merged != merged {
            self.pulls.open = open;
            self.pulls.merged = merged;
            self.follow(cx);
        }
    }

    /// Reads the text, checks and comments of the selected one.
    pub(super) fn read_details(&mut self, again: bool, cx: &mut Context<Self>) {
        let pull = self.selected.as_ref().and_then(|name| self.pulls.of(name));
        let Some((pull, hub)) = pull.cloned().zip(self.pulls.hub.clone()) else {
            return;
        };
        let known = self.pulls.details.get(&pull.number);
        if !again && known.is_some_and(|(commit, _)| *commit == pull.commit) {
            return;
        }
        let answer = cx
            .background_executor()
            .spawn(async move { (hub.details(pull.number), pull) });
        cx.spawn(async move |this, cx| {
            let (answer, pull) = answer.await;
            // Fails only if the window has closed.
            let _ = this.update(cx, |this, cx| {
                match answer {
                    Ok(details) => {
                        let details = (pull.commit, details);
                        this.pulls.details.insert(pull.number, details);
                    }
                    Err(trouble) => this.pulls.trouble = Some(trouble),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// What each branch goes into.
    pub(crate) fn goals(&self) -> Goals {
        let nodes = self.branches.iter().flat_map(|branches| &branches.nodes);
        let built = nodes.filter_map(|node| {
            let base = self.base_of(node)?.name.clone();
            Some((node.name.clone(), Goal { base, pull: None }))
        });
        let mut goals: Goals = built.collect();
        // This is no guess.
        goals.extend(
            self.pulls
                .links()
                .into_iter()
                .zip(&self.pulls.open)
                .map(|(link, pull)| {
                    let goal = Goal {
                        base: link.base,
                        pull: Some(pull.number),
                    };
                    (link.branch, goal)
                }),
        );
        goals
    }

    /// Shows the changes of a branch, in the worktree it is checked out in if
    /// there is one.
    pub(crate) fn review(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(node) = self.named(name) else {
            return;
        };
        let Some(base) = self.base_of(&node).map(|base| base.name.clone()) else {
            return;
        };
        match self.tree_of(name).map(|tree| tree.path.clone()) {
            Some(tree) => cx.emit(MapEvent::Review(tree)),
            None => {
                let revision = match &node.remote {
                    Some(remote) if !node.local => format!("{remote}/{name}"),
                    _ => format!("refs/heads/{name}"),
                };
                cx.emit(MapEvent::Look(Whole {
                    name: name.to_owned(),
                    revision,
                    base,
                }));
            }
        }
        cx.notify();
    }

    /// Why nothing can be changed on GitHub, if so.
    fn no_hub(&self) -> Option<String> {
        match (&self.pulls.trouble, &self.pulls.rules) {
            (Some(Trouble::NotInstalled), _) => Some("gh is not installed".into()),
            (Some(Trouble::NotSignedIn), _) => Some("gh is not signed in".into()),
            (Some(_), _) => Some("GitHub did not answer".into()),
            (None, None) => Some("GitHub has not answered yet".into()),
            _ => None,
        }
    }

    /// The commits of a merged branch that this one still has. They went into
    /// the base as new ones, so they are in the way there.
    pub(crate) fn left_over(&self, node: &Node) -> Option<&PullRequest> {
        self.pulls.merged.iter().find(|merged| {
            let own = node.commits.iter().skip(1);
            own.into_iter().any(|c| c.oid.to_string() == merged.commit)
        })
    }

    pub(super) fn hub_entries(&self, node: &Node) -> Vec<Entry> {
        let name = node.name.clone();
        let mut entries = Vec::new();
        if let Some(base) = self.base_of(node).filter(|_| self.can_review(node)) {
            let label = format!("Review against {}", short(&base.name));
            let name = name.clone();
            entries.push(entry(label, None, move |this, _, cx| {
                this.review(&name, cx)
            }));
        }
        if self.pulls.trouble == Some(Trouble::Elsewhere)
            || self.branches.as_ref().is_none_or(|b| b.remotes.is_empty())
        {
            return entries;
        }
        let Some(pull) = self.pulls.of(&name) else {
            if self.base_of(node).is_some() {
                let why = self.cannot_create(node);
                entries.push(entry("Create a pull request\u{2026}", why, {
                    move |this, window, cx| this.start_pull(&name, window, cx)
                }));
            }
            return entries;
        };
        let (number, url) = (pull.number, pull.url.clone());
        entries.push(entry(format!("Open #{number} on GitHub"), None, {
            move |_, _, cx| cx.open_url(&url)
        }));
        entries.push(entry(
            format!("Comment on #{number}\u{2026}"),
            self.no_hub(),
            {
                let name = name.clone();
                move |this, window, cx| this.start_comment(&name, window, cx)
            },
        ));
        if pull.fork && pull.commit != node.tip.to_string() {
            let pull = pull.clone();
            entries.push(entry(format!("Get new commits of #{number}"), None, {
                move |this, _, cx| this.get_pull(&pull, cx)
            }));
        }
        if pull.state == State::Draft {
            let why = self.no_hub();
            entries.push(entry(format!("Say that #{number} is ready"), why, {
                move |this, _, cx| this.ready(number, cx)
            }));
        }
        entries.push(entry(
            format!("Merge #{number} on GitHub\u{2026}"),
            self.cannot_merge(node, pull),
            move |this, _, cx| this.start_merge(&name, cx),
        ));
        entries
    }

    /// Whether there are changes to compare with something.
    pub(super) fn can_review(&self, node: &Node) -> bool {
        self.base_of(node).is_some() && !node.commits.is_empty()
    }

    /// Why there cannot be a pull request for a branch, if so.
    pub(super) fn cannot_create(&self, node: &Node) -> Option<String> {
        let elsewhere = self.pulls.trouble == Some(Trouble::Elsewhere);
        match (node, self.base_of(node)) {
            (_, None) => Some("It is not based on another branch".into()),
            _ if elsewhere || self.remote_for(node).is_none() => Some("Not on GitHub".into()),
            _ if node.commits.is_empty() => Some("Nothing to merge".into()),
            (Node { unpulled: 1.., .. }, _) => Some("The remote has other commits".into()),
            (_, Some(base)) if base.there.is_none() => {
                Some(format!("{} is not on GitHub", short(&base.name)))
            }
            _ => self.no_hub(),
        }
    }

    pub(super) fn cannot_merge(&self, node: &Node, pull: &PullRequest) -> Option<String> {
        if let Some(why) = self.no_hub() {
            return Some(why);
        }
        match pull {
            _ if self.pulls.rules.as_ref().is_some_and(|r| !r.may_write) => {
                Some("You may not write there".into())
            }
            PullRequest {
                state: State::Draft,
                ..
            } => Some("It is a draft".into()),
            PullRequest {
                conflicts: true, ..
            } => Some("It has conflicts".into()),
            _ if node.local && node.unpushed > 0 && !pull.fork => {
                Some(format!("{} not pushed", count(node.unpushed, "commit")))
            }
            _ => None,
        }
    }

    fn writing(&self, title: Option<&str>, window: &mut Window, cx: &mut Context<Self>) -> Writing {
        let title = title.map(|title| {
            let title = title.to_owned();
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("Title")
                    .default_value(title)
            })
        });
        let text = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(4, 12)
                .placeholder("Text, in Markdown")
        });
        text.update(cx, |text, cx| text.focus(window, cx));
        let events = cx.subscribe(&text, |_, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        Writing {
            title,
            text,
            draft: false,
            _events: events,
        }
    }

    pub(crate) fn start_pull(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.select(name, Part::Commits, cx);
        // The first commit usually says what the branch is for.
        let title = self.node().and_then(|(_, node)| node.commits.last());
        let title = title.map(|commit| commit.title.clone()).unwrap_or_default();
        self.sheet = Sheet::Write(self.writing(Some(&title), window, cx));
    }

    fn start_comment(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.select(name, Part::Pull, cx);
        self.sheet = Sheet::Write(self.writing(None, window, cx));
    }

    /// Does something on GitHub and then asks it for the outcome.
    fn on_hub(
        &mut self,
        what: What,
        work: impl FnOnce(&Hub, &Steps) -> Result<String, String> + Send + 'static,
        after: impl FnOnce(&mut Self) + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(hub) = self.pulls.hub.clone() else {
            return;
        };
        self.pulls.asked = None;
        let work = move |steps: &Steps| Ok((work(&hub, steps)?, None));
        self.act_in_steps(what, None, work, after, cx);
    }

    pub(crate) fn send(&mut self, cx: &mut Context<Self>) {
        let (Sheet::Write(sheet), Some((_, node))) = (&self.sheet, self.node()) else {
            return;
        };
        let text = sheet.text.read(cx).value().trim().to_owned();
        let Some(title) = &sheet.title else {
            let Some(number) = self.pulls.of(&node.name).map(|pull| pull.number) else {
                return;
            };
            if !text.is_empty() {
                let work = move |hub: &Hub, _: &Steps| {
                    hub.comment(number, &text).map_err(|why| why.to_string())?;
                    Ok(format!("Your comment is on #{number}."))
                };
                let doing = what(format!("Commenting on #{number}")).to(&node.name);
                self.on_hub(doing, work, |_| (), cx);
            }
            return;
        };
        let title = title.read(cx).value().trim().to_owned();
        let Some((base, remote)) = self.base_of(node).zip(self.remote_for(node)) else {
            return;
        };
        if title.is_empty() {
            return;
        }
        let new = Draft {
            head: node.name.clone(),
            base: base.name.clone(),
            title,
            body: text,
            draft: sheet.draft,
        };
        let push = node.local && node.there.as_ref() != Some(&node.tip);
        let root = self.repository.root().to_owned();
        let doing = what("Creating a pull request").to(&node.name);
        let work = move |hub: &Hub, steps: &Steps| {
            if push {
                steps.say(format!("Pushing to {remote}"));
                let how = verso_worktree::Push::Add;
                verso_worktree::push(&root, &remote, &new.head, &how)?;
            }
            steps.say("Creating a pull request");
            let url = hub.create(&new).map_err(|why| why.to_string())?;
            let number = url.rsplit('/').next().unwrap_or_default();
            Ok(format!("Pull request #{number} is open."))
        };
        self.on_hub(doing, work, |_| (), cx);
    }

    fn ready(&mut self, number: u64, cx: &mut Context<Self>) {
        let work = move |hub: &Hub, _: &Steps| {
            hub.ready(number).map_err(|why| why.to_string())?;
            Ok(format!("#{number} is ready for review."))
        };
        let after = move |this: &mut Self| {
            let mut open = this.pulls.open.iter_mut();
            if let Some(pull) = open.find(|pull| pull.number == number) {
                pull.state = State::Open;
            }
        };
        let doing = what(format!("Marking #{number} as ready"));
        self.on_hub(doing, work, after, cx);
    }

    pub(crate) fn start_merge(&mut self, name: &str, cx: &mut Context<Self>) {
        self.select(name, Part::Pull, cx);
        let methods = self.pulls.rules.iter().flat_map(|rules| &rules.methods);
        if let Some(method) = methods.into_iter().next() {
            self.sheet = Sheet::Merge(*method);
        }
    }

    pub(crate) fn merge(&mut self, cx: &mut Context<Self>) {
        let (Sheet::Merge(method), Some((_, node))) = (&self.sheet, self.node()) else {
            return;
        };
        let method = *method;
        let Some(pull) = self.pulls.of(&node.name).cloned() else {
            return;
        };
        let above = self.above(&pull);
        let root = self.repository.root().to_owned();
        let doing = what(format!("Merging #{} on GitHub", pull.number)).to(&node.name);
        let number = pull.number;
        // GitHub is asked again, but takes a moment to answer.
        let after = move |this: &mut Self| {
            let pulls = &mut this.pulls;
            if let Some(at) = pulls.open.iter().position(|pull| pull.number == number) {
                let mut pull = pulls.open.remove(at);
                for above in &mut pulls.open {
                    if above.base == pull.head && !pull.fork {
                        above.base.clone_from(&pull.base);
                    }
                }
                pull.state = State::Merged;
                pulls.merged.insert(0, pull);
            }
        };
        let work = move |hub: &Hub, steps: &Steps| {
            // Refused if the branch has changed since it was shown.
            let number = pull.number;
            hub.merge(number, method, &pull.commit)
                .map_err(|why| why.to_string())?;
            let mut text = format!("#{number} is merged into {}.", pull.base);
            for (above, _) in above {
                steps.say(format!("Pointing #{above} to {}", pull.base));
                // GitHub does this itself when it deletes the branch.
                match hub.set_base(above, &pull.base) {
                    Ok(()) => text += &format!(" #{above} goes into {} now.", pull.base),
                    Err(why) => text += &format!(" #{above} could not be changed: {why}"),
                }
            }
            steps.say(format!("Fetching {}", pull.base));
            if let Err(why) = verso_worktree::fetch(&root) {
                text += &format!(" Fetching it failed: {why}");
            }
            Ok(text)
        };
        self.on_hub(doing, work, after, cx);
    }

    /// The pull requests that go into the branch of this one.
    fn above(&self, pull: &PullRequest) -> Vec<(u64, String)> {
        let above = self.pulls.open.iter();
        let above = above.filter(|other| !pull.fork && other.base == pull.head);
        above
            .map(|other| (other.number, other.title.clone()))
            .collect()
    }

    /// Gets the branch of a pull request that is not on the map.
    pub(super) fn get_pull(&mut self, pull: &PullRequest, cx: &mut Context<Self>) {
        let Some(branches) = &self.branches else {
            return;
        };
        let remotes = &branches.remotes;
        // In a copy of a repository, the original is usually called this.
        let upstream = remotes.iter().find(|name| *name == "upstream");
        let origin = remotes.iter().find(|name| *name == "origin");
        let Some(remote) = upstream.or(origin).or(remotes.first()).cloned() else {
            return;
        };
        let (root, pull) = (self.repository.root().to_owned(), pull.clone());
        let name = match pull.fork {
            true => copy_name(&pull),
            false => pull.head.clone(),
        };
        let shown = name.clone();
        let doing = what(format!("Getting the branch of #{}", pull.number));
        let work = move || {
            match pull.fork {
                true => verso_worktree::fetch_request(&root, &remote, pull.number, &name)?,
                false => verso_worktree::fetch(&root)?,
            }
            Ok((format!("#{} is on the map as {name}.", pull.number), None))
        };
        self.act(doing, None, work, cx);
        self.wanted = Some(shown);
    }

    /// Lists the pull requests whose branches are not here.
    pub(super) fn other_pulls(
        &self,
        branches: &Branches,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let links = self.pulls.links();
        let others = self.pulls.open.iter().zip(links);
        let others = others.filter(|(_, link)| branches.named(&link.branch).is_none());
        let others: Vec<_> = others.map(|(pull, _)| pull.clone()).collect();
        if others.is_empty() {
            return None;
        }
        let view = cx.weak_entity();
        let button = Button::new("other-pulls")
            .outline()
            .h(ui(24.))
            .dropdown_caret(true)
            .label(count(others.len(), "other pull request"));
        let button = button.dropdown_menu(move |menu, _, _| {
            let menu = menu.scrollable(true).label("Get the branch of");
            others.iter().fold(menu, |menu, pull| {
                let label = format!("#{} {} ({})", pull.number, pull.title, pull.author);
                let pull = pull.clone();
                menu.item(on_view(&view, label, move |this, _, cx| {
                    this.get_pull(&pull, cx);
                }))
            })
        });
        Some(button.into_any_element())
    }

    pub(super) fn writing_sheet(
        &self,
        node: &Node,
        sheet: &Writing,
        cx: &mut Context<Self>,
    ) -> Div {
        let column = div().flex().flex_col().gap_2();
        let written = !sheet.text.read(cx).value().trim().is_empty();
        let Some(title) = &sheet.title else {
            return column
                .child(Textarea::new(&sheet.text))
                .child(self.act_button("Send comment", written, Self::send, cx));
        };
        let base = self.base_of(node).map_or("its base", |base| &base.name);
        let push = match (&node.there, node.unpushed) {
            _ if !node.local => String::new(),
            (None, _) => format!(" {} is published first.", node.name),
            (Some(_), 0) => String::new(),
            (Some(_), commits) => format!(
                " {} pushed first.",
                match commits {
                    1 => "1 commit is".into(),
                    commits => format!("{commits} commits are"),
                }
            ),
        };
        let draft = Checkbox::new("draft")
            .label("It is a draft")
            .checked(sheet.draft)
            .on_click(cx.listener(|this, on: &bool, _, cx| {
                if let Sheet::Write(sheet) = &mut this.sheet {
                    sheet.draft = *on;
                }
                cx.notify();
            }));
        let ready = !title.read(cx).value().trim().is_empty();
        column
            .child(Input::new(title).h(ui(26.)))
            .child(Textarea::new(&sheet.text))
            .child(draft)
            .child(muted(format!("It goes into {base}.{push}")))
            .child(self.act_button("Create pull request", ready, Self::send, cx))
    }

    pub(super) fn merge_sheet(&self, node: &Node, method: Method, cx: &mut Context<Self>) -> Div {
        let column = div().flex().flex_col().gap_2();
        let Some(pull) = self.pulls.of(&node.name) else {
            return column.child(self.cancel(cx));
        };
        let methods = self.pulls.rules.iter().flat_map(|rules| &rules.methods);
        let methods = methods.into_iter().map(|&other| {
            segment(method_name(other), other == method).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.sheet = Sheet::Merge(other);
                    cx.notify();
                },
            ))
        });
        let commits = count(node.commits.len(), "commit");
        let (go, new) = match node.commits.len() {
            1 => ("goes", "a new one"),
            _ => ("go", "new ones"),
        };
        let mut notes = vec![match method {
            Method::Merge => format!("{commits} and a merge commit go into {}.", pull.base),
            Method::Squash => format!("{commits} {go} into {} as a single new one.", pull.base),
            Method::Rebase => format!("{commits} {go} into {} as {new}.", pull.base),
        }];
        for (number, _) in self.above(pull) {
            let mut note = format!("#{number} builds on it and will go into {}.", pull.base);
            if method != Method::Merge {
                note += " Its branch has to be rebased afterwards.";
            }
            notes.push(note);
        }
        let details = self.pulls.details.get(&pull.number);
        let blocked = details.and_then(|(_, details)| details.blocked);
        column
            .child(div().child(format!("Merge #{} on GitHub", pull.number)))
            .child(div().flex().child(segments().children(methods)))
            .children(notes.into_iter().map(muted))
            .children(blocked.map(|why| {
                div()
                    .text_color(rgb(theme::REMOVED))
                    .child(format!("{why}, so GitHub may refuse."))
            }))
            .child(self.act_button("Merge", true, Self::merge, cx))
    }

    /// Offers to leave behind commits that were merged as new ones.
    pub(super) fn left_over_note(&self, node: &Node, cx: &mut Context<Self>) -> Option<Div> {
        let merged = self.left_over(node)?;
        let base = self.base_of(node)?;
        let onto = node.against.as_ref()?.to_string();
        let why = self.cannot_join(node);
        let text = format!(
            "It still has the old commits of #{}, which is merged.",
            merged.number
        );
        let (name, base, old) = (node.name.clone(), base.name.clone(), merged.commit.clone());
        let label = format!("Rebase onto {} without them", short(&base));
        let fix = match why {
            Some(why) => muted(format!("{label} ({})", lower(&why))).into_any_element(),
            None => div()
                .flex()
                .child(button("without", label, true).on_click(cx.listener(
                    move |this, _, window, cx| {
                        let how = verso_worktree::Join::RebaseWithout(old.clone());
                        this.join(&name, &onto, &base, how, window, cx);
                    },
                )))
                .into_any_element(),
        };
        Some(
            div()
                .mx_5()
                .mt_4()
                .px_3()
                .py_2()
                .flex()
                .flex_col()
                .gap_2()
                .rounded(px(4.))
                .bg(rgb(theme::CONFLICT_BACK))
                .child(text)
                .child(fix),
        )
    }

    /// What a pull request says, for the side panel.
    pub(super) fn pull_page(&self, pull: &PullRequest) -> Vec<AnyElement> {
        let block = || div().px_5().pb_3();
        let state = match (pull.state, pull.verdict) {
            (State::Draft, _) => "Draft",
            (_, Some(Verdict::Approved)) => "Approved",
            (_, Some(Verdict::ChangesWanted)) => "Changes requested",
            (_, Some(Verdict::ReviewNeeded)) => "Waiting for a review",
            _ => "Open",
        };
        let mut rows = vec![
            block()
                .child(
                    div()
                        .text_size(ui(14.))
                        .line_height(ui(20.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(pull.title.clone()),
                )
                .child(muted(format!(
                    "#{} by {} into {}. {state}",
                    pull.number, pull.author, pull.base
                )))
                .into_any_element(),
        ];
        let Some((_, details)) = self.pulls.details.get(&pull.number) else {
            rows.push(block().child(muted("Asking GitHub")).into_any_element());
            return rows;
        };
        rows.push(checks(details));
        if !details.asked.is_empty() {
            let asked = format!("Asked for a review: {}", details.asked.join(", "));
            rows.push(block().child(muted(asked)).into_any_element());
        }
        let text = |id: usize, text: &str| {
            let text = markdown::prepare(text).into_owned();
            let text = markdown::view(("pull", id), text);
            text.on_link_click(|url, _, _, cx| {
                // The text is by someone else, so nothing here is opened.
                if url.starts_with("https://") || url.starts_with("http://") {
                    cx.open_url(url);
                }
            })
        };
        if !details.text.trim().is_empty() {
            rows.push(block().child(text(0, &details.text)).into_any_element());
        }
        for (index, talk) in details.talk.iter().enumerate() {
            // A comment on the code arrives as a review that says nothing.
            if talk.text.trim().is_empty() && talk.says == Some("reviewed") {
                continue;
            }
            let says = talk.says.map_or(String::new(), |says| format!(" {says}"));
            let day = talk.time.get(..10).unwrap_or_default();
            let row = div()
                .mx_5()
                .py_2()
                .border_t_1()
                .border_color(rgb(theme::BORDER))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(format!("{}{says}", talk.author)),
                        )
                        .child(muted(day.to_owned())),
                )
                .children((!talk.text.trim().is_empty()).then(|| text(index + 1, &talk.text)));
            rows.push(row.into_any_element());
        }
        rows
    }
}

/// How the checks went, with those that failed.
fn checks(details: &Details) -> AnyElement {
    let number = |wanted: Check| {
        details
            .checks
            .iter()
            .filter(|(_, c, _)| *c == wanted)
            .count()
    };
    let (passed, failed) = (number(Check::Passed), number(Check::Failed));
    let running = number(Check::Running);
    if passed + failed + running == 0 {
        return div().into_any_element();
    }
    let mut parts = Vec::new();
    parts.extend((passed > 0).then(|| format!("{} passed", count(passed, "check"))));
    parts.extend((running > 0).then(|| format!("{running} running")));
    parts.extend((failed > 0).then(|| format!("{failed} failed")));
    let colour = match (failed, running) {
        (1.., _) => theme::CONFLICT,
        (_, 1..) => theme::MUTED,
        _ => theme::ADDED,
    };
    let mut seen = HashSet::new();
    let failed = details
        .checks
        .iter()
        .filter(|(_, check, _)| *check == Check::Failed);
    let failed = failed
        .enumerate()
        .filter(|(_, (name, _, _))| seen.insert(name.clone()));
    let failed = failed.map(|(index, (name, _, url))| {
        let url = url.clone();
        div()
            .id(("check", index))
            .cursor_pointer()
            .text_color(rgb(theme::LINK))
            .child(name.clone())
            .on_click(move |_, _, cx| {
                if url.starts_with("https://") {
                    cx.open_url(&url);
                }
            })
    });
    div()
        .px_5()
        .pb_3()
        .child(div().text_color(rgb(colour)).child(parts.join(", ")))
        .children(failed)
        .into_any_element()
}
