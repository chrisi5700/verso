//! What can be done with a branch: making, renaming and deleting it,
//! committing, exchanging commits with a remote and joining it with others.

use super::doing::{Steps, What, what};
use super::*;
use crate::command::Command;
use gpui_component::input::{Textarea, TextareaState};
use verso_worktree::{Files, Join, Push};

/// How to take the last action back.
pub(super) enum Undo {
    /// A worktree and what it showed before.
    CheckOut(PathBuf, Target),
    /// A deleted branch and the commit it was at.
    Delete(String, String),
    /// A worktree, where its branch is now and where it was.
    Join(PathBuf, String, String),
    /// A branch that shows another commit than before, and the worktree that
    /// has it, if one does.
    Replace {
        tree: Option<PathBuf>,
        branch: String,
        now: String,
        before: String,
    },
    /// A worktree and the commit made there.
    Commit(PathBuf, String),
}

/// What to say when an action has worked.
type Outcome = Result<(String, Option<Undo>), String>;

pub(super) struct NewBranch {
    name: Entity<InputState>,
    /// Whether to check it out in the worktree of this window, if the reader
    /// has chosen.
    go: Option<bool>,
    _events: Subscription,
}

pub(super) struct Rename {
    name: Entity<InputState>,
    _events: Subscription,
}

pub(super) struct NewCommit {
    pub tree: PathBuf,
    /// What was checked out there when the reader began.
    branch: String,
    message: Entity<TextareaState>,
    /// Whether to take what is staged instead of whole files.
    staged: bool,
    /// Files to leave out.
    pub without: HashSet<RepoPath>,
    _events: Subscription,
}

impl NewCommit {
    pub fn picks_files(&self) -> bool {
        !self.staged
    }
}

type Act = Rc<dyn Fn(&mut MapView, &mut Window, &mut Context<MapView>)>;

/// An entry of the menu of a branch.
#[derive(Clone)]
pub(super) struct Entry {
    label: String,
    /// Why it cannot be used, if so.
    why: Option<String>,
    act: Act,
}

pub(super) fn entry(
    label: impl Into<String>,
    why: Option<String>,
    act: impl Fn(&mut MapView, &mut Window, &mut Context<MapView>) + 'static,
) -> Entry {
    Entry {
        label: label.into(),
        why,
        act: Rc::new(act),
    }
}

/// The first letters of a commit.
fn brief(commit: &str) -> &str {
    commit.get(..8).unwrap_or(commit)
}

impl MapView {
    /// Runs a command once the repository has been read again.
    pub(crate) fn run(&mut self, command: Command, cx: &mut Context<Self>) {
        self.pending = Some(command);
        self.follow(cx);
    }

    pub(super) fn run_now(
        &mut self,
        command: Command,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if command == Command::Fetch {
            self.fetch(cx);
            return;
        }
        let trees = self.branches.iter().flat_map(|b| &b.trees);
        let here = trees.into_iter().find(|tree| tree.path == self.here);
        let Some(name) = here.and_then(|tree| tree.branch.clone()) else {
            self.say("This worktree has no branch checked out.", true);
            cx.notify();
            return;
        };
        if command != Command::Commit && self.unborn().is_some() {
            self.say("There has to be a commit first.", true);
            cx.notify();
            return;
        }
        self.select(&name, Part::Uncommitted, cx);
        let refusal = |this: &Self, why: fn(&Self, &Node) -> Option<String>| {
            this.node().and_then(|(_, node)| why(this, node))
        };
        let both = matches!(command, Command::Pull | Command::Push);
        if both && self.node().is_some_and(|(_, node)| Self::is_split(node)) {
            self.start_combine(&name, cx);
            return;
        }
        let why = match command {
            Command::Pull => refusal(self, Self::cannot_pull),
            Command::Push => refusal(self, Self::cannot_push),
            _ => None,
        };
        if let Some(why) = why {
            self.say(format!("{name}: {}.", lower(&why)), true);
            cx.notify();
            return;
        }
        match command {
            Command::NewBranch => self.start_branch(&name, window, cx),
            Command::Commit => self.start_commit(&name, window, cx),
            Command::Pull => self.pull(&name, cx),
            Command::Push => self.push(&name, window, cx),
            _ => {}
        }
    }

    /// Lets Git change something, and then says how it went. `tree` is the
    /// worktree whose files may be others afterwards.
    pub(super) fn act(
        &mut self,
        what: What,
        tree: Option<PathBuf>,
        work: impl FnOnce() -> Outcome + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        self.act_in_steps(what.in_tree(tree.clone()), tree, |_| work(), |_| (), cx);
    }

    /// Does the same with work that has several steps. `after` is called if it
    /// went well, to show what is certain before everything was read again.
    pub(super) fn act_in_steps(
        &mut self,
        what: What,
        tree: Option<PathBuf>,
        work: impl FnOnce(&Steps) -> Outcome + Send + 'static,
        after: impl FnOnce(&mut Self) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.change(
            what,
            work,
            move |this, result, cx| {
                match result {
                    Ok((text, undo)) => {
                        after(this);
                        this.sheet = Sheet::Closed;
                        this.message = Some(Message {
                            text: text.into(),
                            failed: false,
                            undo,
                            leaving: None,
                        });
                    }
                    Err(why) => {
                        this.wanted = None;
                        this.say(why, true);
                    }
                }
                if let Some(tree) = tree {
                    cx.emit(MapEvent::Changed(tree));
                }
            },
            cx,
        );
    }

    fn ask(
        &mut self,
        (title, detail, yes): (String, String, &'static str),
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) {
        let answers = [yes, "Cancel"];
        let answer = window.prompt(PromptLevel::Warning, &title, Some(&detail), &answers, cx);
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                // Fails only if the window has closed.
                let _ = this.update(cx, then);
            }
        })
        .detach();
    }

    pub(crate) fn undo(&mut self, cx: &mut Context<Self>) {
        let Some(undo) = self.message.take().and_then(|message| message.undo) else {
            return;
        };
        let tree = match &undo {
            Undo::CheckOut(tree, _) | Undo::Join(tree, ..) => Some(tree.clone()),
            Undo::Replace { tree, .. } => tree.clone(),
            // No file changes.
            Undo::Commit(..) | Undo::Delete(..) => None,
        };
        let why = tree.as_ref().and_then(|tree| self.occupied.get(tree));
        if let Some(why) = why {
            self.say(format!("This cannot be undone now. {why}."), true);
            cx.notify();
            return;
        }
        let root = self.repository.root().to_owned();
        let changed = match &undo {
            Undo::Commit(tree, _) => Some(tree.clone()),
            _ => tree,
        };
        let work = move || {
            let text = match undo {
                Undo::CheckOut(tree, target) => {
                    verso_worktree::check_out(&tree, &target)?;
                    let name = tree.file_name().unwrap_or_default().to_string_lossy();
                    format!("{name} is back where it was.")
                }
                Undo::Delete(name, commit) => {
                    verso_worktree::create(&root, &name, &commit)?;
                    format!("{name} is back.")
                }
                Undo::Join(tree, now, before) => {
                    verso_worktree::go_back(&tree, &now, &before)?;
                    format!("The branch is back at {}.", brief(&before))
                }
                Undo::Replace {
                    tree,
                    branch,
                    now,
                    before,
                } => {
                    verso_worktree::replace(&root, tree.as_deref(), &branch, &now, &before)?;
                    format!("{branch} is back at {}.", brief(&before))
                }
                Undo::Commit(tree, commit) => {
                    verso_worktree::uncommit(&tree, &commit)?;
                    "The commit is taken back. What was in it is staged.".into()
                }
            };
            Ok((text, None))
        };
        self.act(what("Taking it back"), changed, work, cx);
    }

    pub(super) fn tree_of(&self, branch: &str) -> Option<&Tree> {
        self.branches.as_ref()?.tree_with(branch)
    }

    pub(super) fn base_of(&self, node: &Node) -> Option<&Node> {
        Some(&self.branches.as_ref()?.nodes[node.base?])
    }

    /// The remote a branch goes to.
    pub(super) fn remote_for(&self, node: &Node) -> Option<String> {
        let remotes = &self.branches.as_ref()?.remotes;
        let origin = remotes.iter().find(|name| *name == "origin");
        node.remote.as_ref().or(origin).or(remotes.first()).cloned()
    }

    pub(super) fn cannot_push(&self, node: &Node) -> Option<String> {
        match node {
            _ if !node.local => Some("Not in this repository".into()),
            _ if self.remote_for(node).is_none() => Some("There is no remote".into()),
            Node { unpulled: 1.., .. } => Some("The remote has other commits".into()),
            Node {
                there: Some(_),
                unpushed: 0,
                ..
            } => Some("Nothing to push".into()),
            _ => None,
        }
    }

    pub(super) fn cannot_pull(&self, node: &Node) -> Option<String> {
        match node {
            _ if !node.local => Some("Not in this repository".into()),
            Node { unpulled: 0, .. } => Some("Nothing new when last fetched".into()),
            Node { unpushed: 1.., .. } => Some("Both have new commits".into()),
            _ => {
                let tree = self.tree_of(&node.name)?;
                self.occupied.get(&tree.path).map(|why| (*why).into())
            }
        }
    }

    /// Why other commits cannot be brought into a branch, if so.
    pub(super) fn cannot_join(&self, node: &Node) -> Option<String> {
        match self.tree_of(&node.name) {
            None => Some("Not checked out".into()),
            Some(tree) => self.in_use(tree),
        }
    }

    /// Everything that can be done with a branch, in groups.
    fn entries(&self, node: &Node) -> Vec<Vec<Entry>> {
        let own = short(&node.name).to_owned();
        let name = node.name.clone();
        // Each entry needs its own copy.
        macro_rules! with_name {
            (|$this:ident, $name:ident, $window:ident, $cx:ident| $body:expr) => {{
                let name = name.clone();
                move |$this: &mut MapView, $window: &mut Window, $cx: &mut Context<MapView>| {
                    let $name = name.as_str();
                    $body
                }
            }};
        }
        let here = (!node.local).then(|| String::from("Not in this repository"));
        let mut first = vec![entry(
            "New branch from here\u{2026}",
            None,
            with_name!(|this, name, window, cx| this.start_branch(name, window, cx)),
        )];
        first.push(entry(
            "New worktree\u{2026}",
            None,
            with_name!(|this, name, window, cx| this.start_tree(name, window, cx)),
        ));
        if self
            .tree_of(&name)
            .is_some_and(|tree| !tree.files.is_empty())
        {
            first.push(entry(
                "Commit\u{2026}",
                None,
                with_name!(|this, name, window, cx| this.start_commit(name, window, cx)),
            ));
        }

        let mut remote = Vec::new();
        if let Some(on) = self.remote_for(node) {
            let push = match (&node.there, node.unpushed) {
                (None, _) => format!("Publish on {on}"),
                (Some(_), 0) => format!("Push to {on}"),
                (Some(_), commits) => format!("Push {} to {on}", count(commits, "commit")),
            };
            remote.push(entry(
                push,
                self.cannot_push(node),
                with_name!(|this, name, window, cx| this.push(name, window, cx)),
            ));
            if node.local && node.there.is_some() {
                let pull = match node.unpulled {
                    0 => format!("Pull from {on}"),
                    commits => format!("Pull {} from {on}", count(commits, "commit")),
                };
                remote.push(entry(
                    pull,
                    self.cannot_pull(node),
                    with_name!(|this, name, _window, cx| this.pull(name, cx)),
                ));
            }
            if node.local && Self::is_split(node) {
                remote.push(self.combine_entry(node, &on));
                remote.push(entry(
                    format!("Replace what is on {on}\u{2026}"),
                    None,
                    with_name!(|this, name, window, cx| this.replace(name, window, cx)),
                ));
            }
        }

        let mut joins = Vec::new();
        if let Some((base, against)) = self.base_of(node).zip(node.against.clone())
            && node.local
        {
            let on = short(&base.name).to_owned();
            let current = (node.behind == 0).then(|| String::from("Up to date"));
            let clash = match &node.merge {
                Merge::Conflicts(files) => {
                    Some(format!("Conflicts in {}", count(files.len(), "file")))
                }
                _ => None,
            };
            for how in [Join::Merge, Join::Rebase] {
                let (label, why) = match how {
                    Join::Merge => (format!("Merge {on} into {own}"), clash.clone()),
                    _ => (format!("Rebase {own} onto {on}\u{2026}"), None),
                };
                let why = current.clone().or(why).or_else(|| self.cannot_join(node));
                let (against, on) = (against.to_string(), on.clone());
                joins.push(entry(
                    label,
                    why,
                    with_name!(|this, name, window, cx| {
                        this.join(name, &against, &on, how.clone(), window, cx);
                    }),
                ));
            }
            let nothing = node.commits.is_empty().then(|| "Nothing to merge".into());
            joins.push(entry(
                format!("Merge {own} into {on}\u{2026}"),
                nothing.or(clash).or_else(|| {
                    let why = self.cannot_join(base)?;
                    Some(format!("{on}: {}", lower(&why)))
                }),
                with_name!(|this, name, window, cx| this.merge_into_base(name, window, cx)),
            ));
        }

        let holder = self.tree_of(&name).map(|tree| format!("In {}", tree.name));
        let main = node.main.then(|| String::from("Others start from it"));
        let last = vec![
            entry(
                "Copy name",
                None,
                with_name!(|_this, name, _window, cx| {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(name.into()));
                }),
            ),
            entry(
                "Rename\u{2026}",
                here.clone(),
                with_name!(|this, name, window, cx| this.start_rename(name, window, cx)),
            ),
            entry(
                "Delete\u{2026}",
                here.or(main).or(holder),
                with_name!(|this, name, window, cx| this.delete(name, window, cx)),
            ),
        ];
        [first, remote, joins, self.hub_entries(node), last]
            .into_iter()
            .filter(|group| !group.is_empty())
            .collect()
    }

    /// The menu of a branch. `check_out` lists the worktrees as well.
    pub(super) fn branch_menu(
        &self,
        node: &Node,
        check_out: bool,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + Clone + 'static
    {
        let mut groups = self.entries(node);
        let trees = self.branches.iter().flat_map(|branches| &branches.trees);
        // One that is checked out has to stay there.
        if check_out && self.tree_of(&node.name).is_none() {
            let trees = trees.map(|tree| {
                let why = self.refusal(&node.name, tree);
                let (name, path) = (node.name.clone(), tree.path.clone());
                entry(format!("Check out in {}", tree.name), why, {
                    move |this, _, cx| this.check_out(&name, &path, cx)
                })
            });
            groups.insert(0, trees.collect());
        }
        let view = cx.weak_entity();
        move |mut menu, _, _| {
            for (index, group) in groups.iter().enumerate() {
                if index > 0 {
                    menu = menu.separator();
                }
                for Entry { label, why, act } in group {
                    let label = match why {
                        None => label.clone(),
                        Some(why) => {
                            let label = label.trim_end_matches('\u{2026}');
                            format!("{label} ({})", lower(why))
                        }
                    };
                    let act = act.clone();
                    let item = on_view(&view, label, move |this, window, cx| {
                        act(this, window, cx);
                    });
                    menu = menu.item(item.disabled(why.is_some()));
                }
            }
            menu
        }
    }

    pub(crate) fn named(&self, name: &str) -> Option<Node> {
        let branches = self.branches.as_ref()?;
        Some(branches.nodes[branches.named(name)?].clone())
    }

    fn name_field(
        &self,
        value: &str,
        enter: fn(&mut Self, &mut Context<Self>),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<InputState>, Subscription) {
        let value = value.to_owned();
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("feat/name")
                .default_value(value)
        });
        let events = cx.subscribe(&name, move |this, _, event, cx| match event {
            InputEvent::Change => cx.notify(),
            InputEvent::PressEnter { .. } => enter(this, cx),
            _ => {}
        });
        name.update(cx, |input, cx| input.focus(window, cx));
        (name, events)
    }

    /// Whether a new branch from the selected one can be checked out here, or
    /// why not. The first is true if no file has to change for it.
    fn can_go(&self, node: &Node) -> Result<bool, String> {
        let trees = self.branches.iter().flat_map(|b| &b.trees);
        let here = trees.into_iter().find(|tree| tree.path == self.here);
        let Some(here) = here else {
            return Err("It is not known what is checked out here".into());
        };
        if here.head.as_ref() == Some(&node.tip) {
            return Ok(true);
        }
        self.in_use(here).map_or(Ok(false), Err)
    }

    /// What goes on in the worktree of this window, which checking out another
    /// branch would affect.
    fn busy_here(&self) -> Option<String> {
        let trees = self.branches.iter().flat_map(|b| &b.trees);
        let here = trees.into_iter().find(|tree| tree.path == self.here)?;
        self.in_use(here)
    }

    /// Whether a new branch will be checked out here. By default it is only
    /// where nothing goes on, as many press enter without looking.
    fn goes(&self, new: &NewBranch) -> bool {
        new.go.unwrap_or_else(|| self.busy_here().is_none())
    }

    pub(crate) fn choose_go(&mut self, go: bool, cx: &mut Context<Self>) {
        if let Sheet::Branch(new) = &mut self.sheet {
            new.go = Some(go);
        }
        cx.notify();
    }

    pub(crate) fn start_branch(&mut self, from: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.select(from, self.part, cx);
        let (name, events) = self.name_field("", Self::make_branch, window, cx);
        self.sheet = Sheet::Branch(NewBranch {
            name,
            go: None,
            _events: events,
        });
    }

    pub(crate) fn make_branch(&mut self, cx: &mut Context<Self>) {
        let (Sheet::Branch(new), Some((_, node))) = (&self.sheet, self.node()) else {
            return;
        };
        let name = new.name.read(cx).value().trim().to_owned();
        if name.is_empty() {
            return;
        }
        let (from, commit) = (node.name.clone(), node.tip.to_string());
        let go = self.goes(new).then(|| self.can_go(node).ok()).flatten();
        let (root, here) = (self.repository.root().to_owned(), self.here.clone());
        let trees = self.branches.iter().flat_map(|b| &b.trees);
        let tree = trees.into_iter().find(|tree| tree.path == here);
        let before = tree.and_then(|tree| tree.branch.clone());
        let shown = name.clone();
        let work = move || {
            match go {
                Some(true) => verso_worktree::start(&here, &name)?,
                _ => verso_worktree::create(&root, &name, &commit)?,
            }
            if go == Some(false) {
                let target = Target::Branch(name.clone());
                verso_worktree::check_out(&here, &target)
                    .map_err(|why| format!("{name} was made but not checked out. {why}"))?;
            }
            let undo = before.filter(|_| go.is_some());
            let undo = undo.map(|before| Undo::CheckOut(here, Target::Branch(before)));
            let text = match go {
                Some(_) => format!("You are on {name} now."),
                None => format!("{name} is there now."),
            };
            Ok((text, undo))
        };
        let doing = what(format!("Making {shown}")).to(&from);
        self.act(doing, go.map(|_| self.here.clone()), work, cx);
        self.wanted = Some(shown);
    }

    pub(crate) fn start_rename(
        &mut self,
        branch: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select(branch, self.part, cx);
        let (name, events) = self.name_field(branch, Self::rename, window, cx);
        self.sheet = Sheet::Rename(Rename {
            name,
            _events: events,
        });
    }

    pub(crate) fn rename(&mut self, cx: &mut Context<Self>) {
        let (Sheet::Rename(sheet), Some((_, node))) = (&self.sheet, self.node()) else {
            return;
        };
        let to = sheet.name.read(cx).value().trim().to_owned();
        let from = node.name.clone();
        if to.is_empty() || to == from {
            return;
        }
        let tree = self.tree_of(&from).map(|tree| tree.path.clone());
        let root = self.repository.root().to_owned();
        let there = node.remote.clone();
        let shown = to.clone();
        let doing = what(format!("Renaming it to {to}")).to(&from);
        let work = move || {
            verso_worktree::rename(&root, &from, &to)?;
            let still = there.map(|remote| format!(" On {remote} it is still {from}."));
            Ok((
                format!("The branch is {to} now.{}", still.unwrap_or_default()),
                None,
            ))
        };
        self.act(doing, tree, work, cx);
        self.wanted = Some(shown);
    }

    pub(crate) fn delete(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(node) = self.named(name) else {
            return;
        };
        let (name, tip) = (name.to_owned(), node.tip.to_string());
        let (repository, branch) = (self.repository.clone(), name.clone());
        let lost = cx
            .background_executor()
            .spawn(async move { repository.only_on(&branch) });
        cx.spawn_in(window, async move |this, cx| {
            let lost = lost.await;
            // Fails only if the window has closed.
            let _ = this.update_in(cx, |this, window, cx| {
                let detail = match lost {
                    Ok(0) => None,
                    Ok(commits) => Some(format!(
                        "{} on no other branch.",
                        match commits {
                            1 => "1 commit is".into(),
                            commits => format!("{commits} commits are"),
                        }
                    )),
                    Err(error) => Some(error.to_string()),
                };
                let title = format!("Delete {name}?");
                let root = this.repository.root().to_owned();
                let delete = move |this: &mut Self, cx: &mut Context<Self>| {
                    let doing = what(format!("Deleting {}", short(&name))).to(&name);
                    let work = move || {
                        verso_worktree::delete(&root, &name, &tip)?;
                        let text = format!("{name} is gone. It was at {}.", brief(&tip));
                        Ok((text, Some(Undo::Delete(name, tip))))
                    };
                    this.act(doing, None, work, cx);
                };
                match detail {
                    // Nothing is lost, and it can be undone.
                    None => delete(this, cx),
                    Some(detail) => this.ask((title, detail, "Delete"), window, cx, delete),
                }
            });
        })
        .detach();
    }

    pub(super) fn fetch(&mut self, cx: &mut Context<Self>) {
        if self.branches.as_ref().is_some_and(|b| b.remotes.is_empty()) {
            self.say("This repository has no remote.", true);
            cx.notify();
            return;
        }
        let root = self.repository.root().to_owned();
        let work = move || {
            verso_worktree::fetch(&root)?;
            Ok(("Everything new on the remotes is here.".into(), None))
        };
        let steps = move |_: &Steps| work();
        let after = |this: &mut Self| this.fetched.note();
        self.act_in_steps(what("Fetching from the remotes"), None, steps, after, cx);
    }

    pub(super) fn pull(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some((node, remote)) = self.named(name).and_then(|n| Some((n.clone(), n.remote?)))
        else {
            return;
        };
        let tree = self.tree_of(name).map(|tree| tree.path.clone());
        let (root, name, at) = (self.repository.root().to_owned(), node.name, tree.clone());
        let doing = what(format!("Pulling from {remote}")).to(&name);
        let work = move || {
            verso_worktree::pull(&root, at.as_deref(), &remote, &name)?;
            Ok((format!("{name} has everything from {remote}."), None))
        };
        self.act(doing, tree, work, cx);
    }

    pub(super) fn push(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(node) = self.named(name) else {
            return;
        };
        let Some(remote) = self.remote_for(&node) else {
            return;
        };
        let title = format!("Push to {name} on {remote}?");
        let detail = format!("Others start from {name}.");
        let (root, name) = (self.repository.root().to_owned(), node.name);
        let push = move |this: &mut Self, cx: &mut Context<Self>| {
            let doing = what(format!("Pushing to {remote}")).to(&name);
            let work = move || {
                verso_worktree::push(&root, &remote, &name, &Push::Add)?;
                Ok((format!("{name} is on {remote}."), None))
            };
            this.act(doing, None, work, cx);
        };
        match node.main {
            true => self.ask((title, detail, "Push"), window, cx, push),
            false => push(self, cx),
        }
    }

    pub(super) fn replace(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let node = self.named(name);
        let Some((node, there)) = node.and_then(|n| Some((n.clone(), n.there?))) else {
            return;
        };
        let Some(remote) = self.remote_for(&node) else {
            return;
        };
        let commits = match node.unpulled {
            1 => "1 commit there is".into(),
            commits => format!("{commits} commits there are"),
        };
        let title = format!("Replace {name} on {remote}?");
        let detail = format!(
            "{commits} not in this branch. After a rebase these are the old versions of your \
             own commits. Anything someone else has added would be lost for them."
        );
        let (root, name) = (self.repository.root().to_owned(), node.name);
        self.ask((title, detail, "Replace"), window, cx, move |this, cx| {
            let doing = what(format!("Replacing it on {remote}")).to(&name);
            let work = move || {
                let how = Push::Replace(there.to_string());
                verso_worktree::push(&root, &remote, &name, &how)?;
                let text = format!(
                    "{name} on {remote} is replaced. It was at {}.",
                    brief(&there.to_string())
                );
                Ok((text, None))
            };
            this.act(doing, None, work, cx);
        });
    }

    /// Brings other commits into a branch. `onto` names them.
    pub(crate) fn join(
        &mut self,
        name: &str,
        other: &str,
        onto: &str,
        how: Join,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(tree), Some(node)) = (self.tree_of(name), self.named(name)) else {
            return;
        };
        let tree = tree.path.clone();
        let rebase = how != Join::Merge;
        let mut notes = Vec::new();
        // On top of what is there, they can simply be pushed.
        let onto_there = node.there.as_ref().is_some_and(|t| t.as_str() == other);
        if node.there.is_some() && !onto_there {
            notes.push(
                "Its commits are made again, so what is on the remote has to be replaced \
                 afterwards."
                    .to_owned(),
            );
        }
        let branches = self.branches.as_ref();
        let own = node.apart.as_ref().filter(|_| onto_there);
        let above = branches.map_or(0, |branches| {
            let above = branches.named(name).into_iter();
            let above = above.flat_map(|index| branches.on(index));
            let above = above.filter(|&index| {
                let above = &branches.nodes[index];
                let first = above.commits.last();
                let start = first.map_or(Some(&above.tip), |first| first.parents.first());
                // The other commits stay as they are.
                own.is_none_or(|own| start.is_some_and(|start| own.own.contains(start)))
            });
            above.count()
        });
        if above > 0 {
            notes.push(match above {
                1 => "1 branch builds on it and stays on the old commits.".into(),
                above => format!("{above} branches build on it and stay on the old commits."),
            });
        }
        let question = (
            format!("Rebase {name} onto {onto}?"),
            notes.join(" "),
            "Rebase",
        );
        let (name, other, what_name) = (name.to_owned(), other.to_owned(), onto.to_owned());
        let join = move |this: &mut Self, cx: &mut Context<Self>| {
            let at = tree.clone();
            let doing = match rebase {
                true => what(format!("Rebasing onto {}", short(&what_name))),
                false => what(format!("Merging {} into it", short(&what_name))),
            };
            let doing = doing.to(&name);
            let work = move || {
                let (before, now) = verso_worktree::join(&at, &name, &other, &how)?;
                let text = match rebase {
                    true => format!("{name} is on top of {what_name} now."),
                    false => format!("{name} has everything from {what_name}."),
                };
                let moved = before != now;
                Ok((text, moved.then_some(Undo::Join(at, now, before))))
            };
            this.act(doing, Some(tree), work, cx);
        };
        match rebase && !notes.is_empty() {
            true => self.ask(question, window, cx, join),
            false => join(self, cx),
        }
    }

    pub(crate) fn merge_into_base(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(node) = self.named(name) else {
            return;
        };
        let Some(base) = self.base_of(&node).cloned() else {
            return;
        };
        let Some(tree) = self.tree_of(&base.name).map(|tree| tree.path.clone()) else {
            return;
        };
        let question = (
            format!("Merge {name} into {}?", base.name),
            format!(
                "{} is added to {} in this repository. Nothing is pushed.",
                count(node.commits.len(), "commit"),
                base.name
            ),
            "Merge",
        );
        let (name, tip) = (node.name, node.tip.to_string());
        self.ask(question, window, cx, move |this, cx| {
            let at = tree.clone();
            let doing = what(format!("Merging into {}", short(&base.name))).to(&name);
            let work = move || {
                let (before, now) = verso_worktree::join(&at, &base.name, &tip, &Join::Merge)?;
                let text = format!("{name} is merged into {}.", base.name);
                Ok((text, Some(Undo::Join(at, now, before))))
            };
            this.act(doing, Some(tree), work, cx);
        });
    }

    pub(crate) fn start_commit(
        &mut self,
        branch: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select(branch, Part::Uncommitted, cx);
        let Some(tree) = self.tree_of(branch) else {
            return;
        };
        if tree.files.is_empty() {
            let text = format!("{} has nothing to commit.", tree.name);
            self.say(text, true);
            return;
        }
        let (path, staged) = (tree.path.clone(), tree.staged > 0);
        let message = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 10)
                .placeholder("What changes, and why")
        });
        let events = cx.subscribe(&message, |this, _, event, cx| match event {
            InputEvent::Change => cx.notify(),
            InputEvent::PressEnter {
                secondary: true, ..
            } => this.commit_files(cx),
            _ => {}
        });
        message.update(cx, |message, cx| message.focus(window, cx));
        self.sheet = Sheet::Commit(NewCommit {
            tree: path,
            branch: branch.to_owned(),
            message,
            staged,
            without: HashSet::new(),
            _events: events,
        });
    }

    pub(crate) fn commit_files(&mut self, cx: &mut Context<Self>) {
        let Sheet::Commit(new) = &self.sheet else {
            return;
        };
        let trees = self.branches.iter().flat_map(|b| &b.trees);
        let tree = trees.into_iter().find(|tree| tree.path == new.tree);
        let message = new.message.read(cx).value().trim().to_owned();
        let Some(tree) = tree.filter(|_| !message.is_empty()) else {
            return;
        };
        let files = match new.staged {
            true => Files::Staged,
            false => {
                let files = tree.files.iter().map(|(_, path)| path.clone());
                Files::Listed(files.filter(|path| !new.without.contains(path)).collect())
            }
        };
        let (path, branch) = (tree.path.clone(), new.branch.clone());
        // There is nothing to go back to from the first one.
        let first = tree.head.is_none();
        let at = path.clone();
        let doing = what("Committing").to(&branch);
        let work = move || {
            let commit = verso_worktree::commit(&at, &branch, &message, &files)?;
            let text = format!("Committed as {}.", brief(&commit));
            Ok((text, (!first).then_some(Undo::Commit(at, commit))))
        };
        self.act(doing, Some(path), work, cx);
    }

    /// The branch of the worktree on screen, if nothing was ever committed.
    fn unborn(&self) -> Option<(&str, &Tree)> {
        let branches = self.branches.as_ref().filter(|b| b.nodes.is_empty())?;
        let mut trees = branches.trees.iter();
        let tree = trees.find(|tree| tree.path == self.here && tree.head.is_none())?;
        Some((tree.branch.as_deref()?, tree))
    }

    /// What stands beside the map before the first commit.
    pub(super) fn first_commit(&self, cx: &mut Context<Self>) -> Option<Div> {
        let (branch, tree) = self.unborn()?;
        let name = branch.to_owned();
        let files = tree.files.iter().enumerate();
        let files = files.map(|(index, (mark, path))| self.file_row(index, *mark, path, tree, cx));
        let files: Vec<_> = files.collect();
        let bottom = match &self.sheet {
            Sheet::Commit(new) => self.commit_sheet(branch, tree, new, cx),
            _ => div().flex().children((!files.is_empty()).then(|| {
                button("commit", "Commit\u{2026}", true).on_click(cx.listener(
                    move |this, _, window, cx| {
                        this.start_commit(&name, window, cx);
                        cx.notify();
                    },
                ))
            })),
        };
        let head = div()
            .px_5()
            .py_5()
            .child(
                div()
                    .font_family(theme::code_font())
                    .font_weight(FontWeight::BOLD)
                    .text_size(ui(16.))
                    .line_height(ui(22.))
                    .child(branch.to_owned()),
            )
            .child(muted("Nothing is committed yet").mt_2());
        let list = div()
            .id("details")
            .flex_1()
            .min_h_0()
            .pb_3()
            .overflow_y_scroll()
            .children(files);
        let bottom = div()
            .flex_none()
            .px_5()
            .py_3()
            .bg(rgb(theme::CHROME))
            .border_t_1()
            .border_color(rgb(theme::BORDER))
            .child(bottom);
        let page = div().size_full().flex().flex_col();
        Some(page.child(head).child(list).child(bottom))
    }

    /// The box that says whether a file goes into the commit being written.
    pub(super) fn tick(&self, path: &RepoPath, tree: &Tree) -> Option<bool> {
        match &self.sheet {
            Sheet::Commit(new) if new.tree == tree.path && new.picks_files() => {
                Some(!new.without.contains(path))
            }
            _ => None,
        }
    }

    pub(crate) fn toggle_file(&mut self, path: &RepoPath, cx: &mut Context<Self>) {
        if let Sheet::Commit(new) = &mut self.sheet
            && !new.without.remove(path)
        {
            new.without.insert(path.clone());
        }
        cx.notify();
    }

    pub(super) fn act_button(
        &self,
        label: &'static str,
        ready: bool,
        act: fn(&mut Self, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) -> Div {
        let progress = self.progress();
        let busy = progress.is_some();
        let shown = progress.unwrap_or(label.into());
        let button = button(label, shown, true)
            .debug_selector(|| "act".into())
            .when(!ready || busy, |button| button.opacity(0.5))
            .on_click(cx.listener(move |this, _, _, cx| act(this, cx)));
        let failed = self.message.as_ref().filter(|message| message.failed);
        let failed = failed.map(|message| {
            div()
                .px_3()
                .py_2()
                .rounded(px(4.))
                .bg(rgb(theme::CONFLICT_BACK))
                .child(message.text.clone())
        });
        let buttons = div().flex().gap_2().child(button).child(self.cancel(cx));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .children(failed)
            .child(buttons)
    }

    /// Whether [`Self::act_button`] is on screen.
    pub(super) fn has_button(&self) -> bool {
        !matches!(
            self.sheet,
            Sheet::Closed | Sheet::Where | Sheet::New(_) | Sheet::Combine
        ) && (self.node().is_some() || self.unborn().is_some())
    }

    pub(super) fn branch_sheet(&self, node: &Node, new: &NewBranch, cx: &mut Context<Self>) -> Div {
        let goes = self.goes(new);
        let choice = |label: String, go: bool, cx: &mut Context<Self>| {
            segment(label, goes == go)
                .on_click(cx.listener(move |this, _, _, cx| this.choose_go(go, cx)))
        };
        let can_go = self.can_go(node);
        let here = self.here.file_name().unwrap_or_default().to_string_lossy();
        let choices = can_go.is_ok().then(|| {
            div().flex().child(
                segments()
                    .child(choice(format!("Check out in {here}"), true, cx))
                    .child(choice("Only make it".into(), false, cx)),
            )
        });
        let trees = self.branches.iter().flat_map(|b| &b.trees);
        let mut trees = trees.into_iter();
        let files = trees
            .find(|tree| tree.path == self.here)
            .map_or(0, |tree| tree.files.len());
        let note = match &can_go {
            Err(why) => format!("It cannot be checked out in {here}: {}.", lower(why)),
            Ok(_) if !goes => match self.busy_here() {
                Some(why) => format!("{here} stays as it is: {}.", lower(&why)),
                None => String::new(),
            },
            Ok(_) => match self.occupied.get(&self.here) {
                Some(&AGENT_WORKING) => {
                    "An agent is working here. What it commits from now on goes to the new branch."
                        .to_owned()
                }
                Some(_) => "Unsaved edits come along.".to_owned(),
                None if files > 0 => format!("{} come along.", capital(&uncommitted(files))),
                None => String::new(),
            },
        };
        let ready = !new.name.read(cx).value().trim().is_empty();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(muted(format!("A new branch from {}", short(&node.name))))
            .child(Input::new(&new.name).h(ui(26.)))
            .children(choices)
            .children((!note.is_empty()).then(|| muted(note)))
            .child(self.act_button("Create", ready, Self::make_branch, cx))
    }

    pub(super) fn rename_sheet(&self, node: &Node, sheet: &Rename, cx: &mut Context<Self>) -> Div {
        let name = sheet.name.read(cx).value();
        let ready = !name.trim().is_empty() && *name.trim() != node.name;
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(muted(format!("A new name for {}", node.name)))
            .child(Input::new(&sheet.name).h(ui(26.)))
            .child(self.act_button("Rename", ready, Self::rename, cx))
    }

    pub(super) fn commit_sheet(
        &self,
        branch: &str,
        tree: &Tree,
        new: &NewCommit,
        cx: &mut Context<Self>,
    ) -> Div {
        let choice = |label: String, staged: bool, cx: &mut Context<Self>| {
            segment(label, new.staged == staged).on_click(cx.listener(move |this, _, _, cx| {
                if let Sheet::Commit(new) = &mut this.sheet {
                    new.staged = staged;
                }
                cx.notify();
            }))
        };
        let ticked = tree.files.iter();
        let ticked = ticked
            .filter(|(_, path)| !new.without.contains(path))
            .count();
        let choices = (tree.staged > 0).then(|| {
            div().flex().child(
                segments()
                    .child(choice(format!("Staged {}", tree.staged), true, cx))
                    .child(choice(format!("Ticked files {ticked}"), false, cx)),
            )
        });
        let what = match new.staged {
            true => "What is staged goes".to_owned(),
            false => format!(
                "{} {}",
                count(ticked, "file"),
                if ticked == 1 { "goes" } else { "go" }
            ),
        };
        let warning = self.occupied.get(&tree.path).map(|why| match *why {
            "Unsaved edits" => "Unsaved edits are not part of it.",
            _ => "An agent is still working here.",
        });
        let some = if new.staged { tree.staged } else { ticked };
        let ready = some > 0 && !new.message.read(cx).value().trim().is_empty();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .children(choices)
            .child(Textarea::new(&new.message))
            .child(muted(format!("{what} into a commit on {branch}.")))
            .children(warning.map(|text| div().text_color(rgb(theme::REMOVED)).child(text)))
            .child(self.act_button("Commit", ready, Self::commit_files, cx))
    }
}

fn capital(text: &str) -> String {
    let mut letters = text.chars();
    let first = letters.next().map(|c| c.to_uppercase().to_string());
    first.unwrap_or_default() + letters.as_str()
}
