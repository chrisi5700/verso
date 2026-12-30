//! What Git or GitHub is doing now. Some of it takes many seconds, and nobody
//! should wonder meanwhile whether a click had any effect.

use super::*;
use futures::StreamExt;
use futures::channel::mpsc::{UnboundedSender, unbounded};

/// After so many seconds it is said how long it has taken.
const PATIENCE: u64 = 2;

pub(super) struct Doing {
    /// Such as "Merging #12".
    text: SharedString,
    /// What it is about, if that is on the map.
    branch: Option<String>,
    tree: Option<PathBuf>,
    since: Instant,
    /// It is over, but what is on screen is still from before.
    over: bool,
    /// Whether the reader wanted something else meanwhile.
    asked: bool,
    _clock: Task<()>,
    _steps: Task<()>,
}

/// What is about to be done, and to what.
pub(super) struct What {
    text: String,
    branch: Option<String>,
    tree: Option<PathBuf>,
}

pub(super) fn what(text: impl Into<String>) -> What {
    What {
        text: text.into(),
        branch: None,
        tree: None,
    }
}

impl What {
    pub fn to(mut self, branch: &str) -> Self {
        self.branch = Some(branch.to_owned());
        self
    }

    pub fn in_tree(mut self, tree: Option<PathBuf>) -> Self {
        self.tree = tree;
        self
    }
}

/// Says which step has begun.
pub(super) struct Steps(UnboundedSender<String>);

impl Steps {
    pub fn say(&self, text: impl Into<String>) {
        // Nobody listens any more if the window has closed.
        let _ = self.0.unbounded_send(text.into());
    }
}

impl MapView {
    pub(super) fn is_busy(&self) -> bool {
        self.doing.as_ref().is_some_and(|doing| !doing.over)
    }

    /// What is being done, such as "Merging #12, 4 s".
    pub(crate) fn progress(&self) -> Option<SharedString> {
        let doing = self.doing.as_ref().filter(|doing| !doing.over)?;
        let seconds = doing.since.elapsed().as_secs();
        Some(match seconds {
            0..PATIENCE => format!("{}\u{2026}", doing.text).into(),
            _ => format!("{}\u{2026} {seconds} s", doing.text).into(),
        })
    }

    /// What to say on the map in place of something that changes just now.
    fn about(&self, on: impl Fn(&Doing) -> bool) -> Option<SharedString> {
        let doing = self.doing.as_ref().filter(|doing| on(doing))?;
        match doing.over {
            true => Some("Updating\u{2026}".into()),
            false => Some(format!("{}\u{2026}", doing.text).into()),
        }
    }

    pub(super) fn on_branch(&self, branch: &str) -> Option<SharedString> {
        self.about(|doing| doing.branch.as_deref() == Some(branch))
    }

    pub(super) fn on_tree(&self, tree: &Path) -> Option<SharedString> {
        if self.opening.as_deref() == Some(tree) {
            return Some("Opening\u{2026}".into());
        }
        self.about(|doing| doing.tree.as_deref() == Some(tree))
    }

    /// Tells it which worktree is being opened.
    pub(crate) fn set_opening(&mut self, tree: Option<PathBuf>, cx: &mut Context<Self>) {
        self.opening = tree;
        cx.notify();
    }

    /// What the message at the bottom says while something is being done.
    pub(crate) fn busy_message(&self) -> Option<SharedString> {
        let progress = self.progress()?;
        let asked = self.doing.as_ref().is_some_and(|doing| doing.asked);
        Some(match asked {
            true => format!("{progress} Please wait until this is done and try again.").into(),
            false => progress,
        })
    }

    /// Has Git change something, says how it went and reads everything again.
    pub(super) fn change<T: Send + 'static>(
        &mut self,
        what: What,
        work: impl FnOnce(&Steps) -> Result<T, String> + Send + 'static,
        done: impl FnOnce(&mut Self, Result<T, String>, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        if let Some(doing) = self.doing.as_mut().filter(|doing| !doing.over) {
            doing.asked = true;
            return;
        }
        self.message = None;
        let (steps, mut said) = unbounded();
        let steps = Steps(steps);
        let follow = cx.spawn(async move |this, cx| {
            while let Some(text) = said.next().await {
                let shown = this.update(cx, |this, cx| {
                    if let Some(doing) = &mut this.doing {
                        doing.text = text.into();
                        cx.notify();
                    }
                });
                if shown.is_err() {
                    return;
                }
            }
        });
        let clock = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        });
        self.doing = Some(Doing {
            text: what.text.into(),
            branch: what.branch,
            tree: what.tree,
            since: Instant::now(),
            over: false,
            asked: false,
            _clock: clock,
            _steps: follow,
        });
        let work = cx.background_executor().spawn(async move { work(&steps) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            // Fails only if the window has closed.
            let _ = this.update(cx, |this, cx| {
                if let Some(doing) = &mut this.doing {
                    doing.over = true;
                    doing._clock = Task::ready(());
                }
                done(this, result, cx);
                this.follow(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// What is on screen is up to date again.
    pub(super) fn settle(&mut self) {
        self.doing.take_if(|doing| doing.over);
    }

    #[cfg(test)]
    pub(crate) fn is_settled(&self) -> bool {
        self.doing.is_none()
    }

    /// Shows at once what a worktree has checked out now.
    pub(super) fn note_checkout(&mut self, tree: &Path, target: &Target) {
        let Some(branches) = &mut self.branches else {
            return;
        };
        let name = match target {
            Target::Branch(name) | Target::Remote { name, .. } => Some(name.clone()),
            Target::Commit(_) => None,
        };
        let tip = name.as_ref().and_then(|name| branches.named(name));
        let tip = tip.map(|index| branches.nodes[index].tip.clone());
        if let Some(tree) = branches.trees.iter_mut().find(|other| other.path == tree) {
            tree.branch = name;
            tree.head = tip.or(tree.head.take());
        }
    }
}
