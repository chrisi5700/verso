//! What to do if a branch has new commits both here and on the remote, and
//! asking the remotes from time to time so that this is known.

use super::doing::what;
use super::git::{Undo, entry};
use super::*;
use crate::branches::{Apart, Rewritten, now};
use verso_worktree::Join;

/// How often the remotes are asked while the map is on screen.
const FETCH: Duration = Duration::from_secs(3 * 60);
/// How long to wait after they could not be asked.
const FETCH_AGAIN: Duration = Duration::from_secs(20 * 60);

/// What is known about asking the remotes.
#[derive(Default)]
pub(super) struct Fetched {
    /// When they last answered, in seconds since 1970.
    at: Option<i64>,
    /// Why they did not the last time.
    problem: Option<SharedString>,
    /// When they may be asked again without being told to.
    next: Option<Instant>,
    asking: Option<Task<()>>,
}

impl Fetched {
    /// They have just answered.
    pub fn note(&mut self) {
        self.at = Some(now());
        self.problem = None;
        self.next = Some(Instant::now() + FETCH);
    }
}

/// One of the ways to go on.
struct Way {
    id: &'static str,
    title: String,
    note: String,
    suggested: bool,
    act: fn(&mut MapView, &str, &mut Window, &mut Context<MapView>),
}

impl MapView {
    /// Asks the remotes for new commits if that was some time ago. No file and
    /// no branch changes, and nobody is asked for a password.
    pub(super) fn fetch_quietly(&mut self, cx: &mut Context<Self>) {
        let early = self.fetched.next.is_some_and(|next| Instant::now() < next);
        let remotes = self.branches.as_ref().map_or(0, |b| b.remotes.len());
        // Tests ask when they want to.
        if early || remotes == 0 || self.is_busy() || self.fetched.asking.is_some() || cfg!(test) {
            return;
        }
        self.ask_remotes(cx);
    }

    pub(super) fn ask_remotes(&mut self, cx: &mut Context<Self>) {
        let root = self.repository.root().to_owned();
        let fetch = cx
            .background_executor()
            .spawn(async move { verso_worktree::fetch_quietly(&root) });
        self.fetched.asking = Some(cx.spawn(async move |this, cx| {
            let result = fetch.await;
            // Fails only if the window has closed.
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(()) => this.fetched.note(),
                    Err(why) => {
                        this.fetched.problem = Some(why.into());
                        this.fetched.next = Some(Instant::now() + FETCH_AGAIN);
                    }
                }
                this.fetched.asking = None;
                if !this.asleep {
                    this.follow(cx);
                }
                cx.notify();
            });
        }));
    }

    /// When the remotes were last asked, beside the button that does it.
    pub(super) fn fetched_note(&self) -> Option<AnyElement> {
        let state = &self.fetched;
        if let Some(why) = state.problem.clone() {
            let note = div()
                .id("fetch-problem")
                .child(muted("Could not fetch"))
                .tooltip(move |window, cx| Tooltip::new(why.clone()).build(window, cx));
            return Some(note.into_any_element());
        }
        let text = match state.at {
            Some(at) => format!("Fetched {}", ago(at)),
            None if state.asking.is_some() => "Fetching\u{2026}".into(),
            None => return None,
        };
        Some(muted(text).into_any_element())
    }

    /// Whether there are commits to push and to pull.
    pub(super) fn is_split(node: &Node) -> bool {
        node.apart.is_some() && node.unpushed > 0 && node.unpulled > 0
    }

    pub(crate) fn start_combine(&mut self, name: &str, cx: &mut Context<Self>) {
        self.select(name, Part::Commits, cx);
        self.sheet = Sheet::Combine;
    }

    fn ways(apart: &Apart, remote: &str) -> Vec<Way> {
        let mut ways = Vec::new();
        let rewritten = apart.rewritten;
        if rewritten == Rewritten::There {
            ways.push(Way {
                id: "take",
                title: "Take the remote version".into(),
                note: "It has everything that is here".into(),
                suggested: true,
                act: |this, name, _, cx| this.take_remote(name, cx),
            });
        }
        if rewritten == Rewritten::Here {
            ways.push(Way {
                id: "replace",
                title: format!("Replace it on {remote}\u{2026}"),
                note: "It was here before".into(),
                suggested: true,
                act: Self::replace,
            });
        }
        if matches!(apart.merge, Merge::Conflicts(_)) {
            ways.push(Way {
                id: "ask-agent",
                title: "Ask an agent".into(),
                note: "It gets a message you can edit".into(),
                suggested: rewritten == Rewritten::No,
                act: |this, name, _, cx| this.ask_agent(name, cx),
            });
            return ways;
        }
        let fresh = rewritten == Rewritten::No;
        let mine = Way {
            id: "rebase",
            title: "Put mine on top".into(),
            note: match apart.has_merge {
                true => "Takes your merges apart".into(),
                false => "Keeps one line of commits".into(),
            },
            suggested: fresh && !apart.has_merge,
            act: |this, name, window, cx| this.join_remote(name, Join::Rebase, window, cx),
        };
        let merge = Way {
            id: "merge-remote",
            title: "Merge".into(),
            note: "Adds a commit that joins both".into(),
            suggested: fresh && apart.has_merge,
            act: |this, name, window, cx| this.join_remote(name, Join::Merge, window, cx),
        };
        // Nothing would be left of those that are there in another form.
        if rewritten != Rewritten::There {
            ways.push(mine);
        }
        ways.push(merge);
        ways
    }

    /// The choice between the ways to combine both sides.
    pub(super) fn combine_sheet(&self, node: &Node, cx: &mut Context<Self>) -> Div {
        let column = div().flex().flex_col().gap_1();
        let (Some(apart), Some(remote)) = (&node.apart, &node.remote) else {
            // It was solved in another way meanwhile.
            return column
                .child(muted("Both sides have the same commits now."))
                .child(div().flex().pt_2().child(self.cancel(cx)));
        };
        let title = format!(
            "{} here, {} on {remote}",
            count(node.unpushed, "new commit"),
            node.unpulled
        );
        let (state, files) = match (&apart.merge, apart.rewritten) {
            (_, Rewritten::There) => ("They are the same changes in another form.".into(), &[][..]),
            (Merge::Clean, _) => ("There are no conflicts.".into(), &[][..]),
            (Merge::Conflicts(files), _) => (
                format!("Conflicts in {}:", count(files.len(), "file")),
                &files[..],
            ),
            (Merge::Unknown(_), _) => (
                "Git could not tell whether there are conflicts.".into(),
                &[][..],
            ),
        };
        const MOST: usize = 5;
        let more = files.len().saturating_sub(MOST);
        let files = files.iter().take(MOST).map(|path| {
            div()
                .font_family(theme::code_font())
                .text_size(ui(12.))
                .truncate()
                .child(path.to_string())
        });
        let busy = self.is_busy();
        let ways = Self::ways(apart, remote).into_iter().map(|way| {
            let why = match way.id {
                "replace" => None,
                "take" => self.cannot_take(node),
                _ => self.cannot_join(node),
            };
            let (name, act) = (node.name.clone(), way.act);
            let id = way.id;
            div()
                .id(id)
                .debug_selector(move || format!("way-{id}"))
                .h(ui(28.))
                .px_2()
                .flex()
                .items_center()
                .gap_3()
                .rounded(px(4.))
                .bg(rgb(theme::HOVERED))
                .child(div().flex_none().child(way.title))
                .children((way.suggested && why.is_none()).then(|| tag("Suggested")))
                .child(
                    ellipsis(why.clone().unwrap_or(way.note))
                        .text_right()
                        .text_color(rgb(theme::MUTED)),
                )
                .map(|row| match why.is_some() || busy {
                    true => row.opacity(0.6),
                    false => row
                        .cursor_pointer()
                        .hover(|style| style.bg(rgb(theme::PRESSED)))
                        .on_click(
                            cx.listener(move |this, _, window, cx| act(this, &name, window, cx)),
                        ),
                })
        });
        let ways: Vec<_> = ways.collect();
        column
            .child(title)
            .child(muted(state))
            .children(files)
            .children((more > 0).then(|| muted(format!("and {more} more"))))
            .children(ways)
            .child(div().flex().pt_2().child(self.cancel(cx)))
    }

    fn join_remote(&mut self, name: &str, how: Join, window: &mut Window, cx: &mut Context<Self>) {
        let node = self.named(name);
        let Some((there, remote)) = node.and_then(|node| node.there.zip(node.remote)) else {
            return;
        };
        let onto = format!("what is on {remote}");
        self.join(name, &there.to_string(), &onto, how, window, cx);
    }

    /// Why a branch cannot be replaced by the one on the remote, if so.
    fn cannot_take(&self, node: &Node) -> Option<String> {
        self.in_use(self.tree_of(&node.name)?)
    }

    fn take_remote(&mut self, name: &str, cx: &mut Context<Self>) {
        let node = self.named(name);
        let Some((node, there)) = node.and_then(|n| Some((n.clone(), n.there?))) else {
            return;
        };
        let tree = self.tree_of(name).map(|tree| tree.path.clone());
        let (root, name, at) = (self.repository.root().to_owned(), node.name, tree.clone());
        let doing = what("Taking the remote version").to(&name);
        let (before, now) = (node.tip.to_string(), there.to_string());
        let work = move || {
            verso_worktree::replace(&root, at.as_deref(), &name, &before, &now)?;
            let text = format!("{name} is as on the remote now.");
            let undo = Undo::Replace {
                tree: at,
                branch: name,
                now,
                before,
            };
            Ok((text, Some(undo)))
        };
        self.act(doing, tree, work, cx);
    }

    /// Writes a message to the agent of the worktree that has the branch.
    fn ask_agent(&mut self, name: &str, cx: &mut Context<Self>) {
        let node = self.named(name);
        let Some((node, apart)) = node.and_then(|n| Some((n.clone(), n.apart?))) else {
            return;
        };
        let (Some(tree), Some(remote), Some(there)) =
            (self.tree_of(name), &node.remote, &node.there)
        else {
            return;
        };
        let files = match &apart.merge {
            Merge::Conflicts(files) => &files[..],
            _ => &[],
        };
        let files: String = files.iter().map(|file| format!("- `{file}`\n")).collect();
        let how = match apart.has_merge {
            true => "Merge the remote one into mine",
            false => "Rebase my commits onto the remote ones",
        };
        let text = format!(
            "The branch `{name}` has new commits here and on `{remote}` (at `{}`), and they \
             conflict in:\n\n{files}\n{how}. Resolve the conflicts so that what both sides wanted \
             is kept, check that it builds and passes its tests, and tell me what you decided. Do \
             not push.",
            short_name(there)
        );
        let path = tree.path.clone();
        self.sheet = Sheet::Closed;
        cx.emit(MapEvent::Ask(path, text));
        cx.notify();
    }

    /// Says that the remote has the same commits in another form.
    pub(super) fn rewritten_note(&self, node: &Node, cx: &mut Context<Self>) -> Option<Div> {
        let apart = node.apart.as_ref()?;
        let remote = node.remote.as_ref()?;
        if apart.rewritten != Rewritten::There {
            return None;
        }
        let label = "Take the remote version";
        let fix = match self.cannot_take(node) {
            Some(why) => muted(format!("{label} ({})", lower(&why))).into_any_element(),
            None => {
                let name = node.name.clone();
                let take = button("take-remote", label, true)
                    .debug_selector(|| "take-remote".into())
                    .on_click(cx.listener(move |this, _, _, cx| this.take_remote(&name, cx)));
                div().flex().child(take).into_any_element()
            }
        };
        let text = format!("The commits on {remote} were rewritten. All your changes are in them.");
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
                .bg(rgb(theme::CURRENT_CHANGE))
                .child(text)
                .child(fix),
        )
    }

    /// The entry of the menu that opens the choice.
    pub(super) fn combine_entry(&self, node: &Node, remote: &str) -> super::git::Entry {
        let name = node.name.clone();
        let label = format!("Combine with what is on {remote}\u{2026}");
        entry(label, None, move |this, _, cx| {
            this.start_combine(&name, cx)
        })
    }
}
