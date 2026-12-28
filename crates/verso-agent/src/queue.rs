//! Lets heavy commands of all agents run one after the other. A build uses the
//! whole computer anyway, so two at once are not faster but need more memory.

use crate::workload::{Load, workload};
use std::collections::VecDeque;
use std::fs::{File, TryLockError};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

/// How often to look whether another Verso is done.
const LOOK: Duration = Duration::from_millis(300);

/// Stands for the reader instead of an agent, whose numbers start at one.
pub const READER: u64 = 0;

/// A command an agent wants to run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    /// Which of the running agents wants it, or [`READER`].
    pub session: u64,
    pub id: String,
    pub command: String,
    /// What the agent says about it.
    pub about: String,
    /// The folder the agent works in.
    pub root: PathBuf,
}

/// A command in the queue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub step: Step,
    /// The part that made it wait.
    pub part: String,
    pub runs: bool,
    pub since: Instant,
}

/// Says whether a command that is not known is heavy, or `None` if it cannot
/// tell. It may take a while.
pub type Judge = Arc<dyn Fn(&Step) -> Option<bool> + Send + Sync>;
type Go = Box<dyn FnOnce() + Send>;

/// All handles share one queue.
#[derive(Clone, Default)]
pub struct Queue(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    off: bool,
    /// In the order in which they run, after those that run already.
    jobs: VecDeque<Job>,
    judge: Option<Judge>,
    changed: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Locked while a job runs, for others on this computer to see.
    file: Option<PathBuf>,
    lock: Option<File>,
    /// Another Verso runs something, and somebody looks when that is over.
    looking: bool,
}

struct Job {
    entry: Entry,
    /// Neither the rules nor the judge know what it needs.
    unsure: bool,
    asked: bool,
    /// Goes on after the agent was told that it ended.
    background: bool,
    /// Lets it run.
    go: Option<Go>,
}

impl State {
    /// An agent does not wait for what it runs in the background. That can be
    /// a server, which only ends once the agent is done with it.
    fn beside_own(&mut self) -> Vec<Go> {
        let running = self.jobs.iter().filter(|job| job.entry.runs);
        let own: Vec<_> = running
            .filter(|job| job.background)
            .map(|job| job.entry.step.session)
            .collect();
        let mut go = Vec::new();
        for job in &mut self.jobs {
            if !job.entry.runs && own.contains(&job.entry.step.session) {
                job.entry.runs = true;
                job.entry.since = Instant::now();
                go.extend(job.go.take());
            }
        }
        // Those that run stay in front.
        self.jobs
            .make_contiguous()
            .sort_by_key(|job| !job.entry.runs);
        go
    }
}

impl Job {
    fn is(&self, session: u64, id: &str) -> bool {
        self.entry.step.session == session && self.entry.step.id == id
    }
}

impl Queue {
    /// `judge` is asked about unknown commands, but only if another one waits.
    /// `changed` is called on any thread. The file is only locked.
    pub fn new(
        file: Option<PathBuf>,
        judge: Judge,
        changed: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(Mutex::new(State {
            judge: Some(judge),
            changed: Some(Arc::new(changed)),
            file,
            ..State::default()
        })))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// If it is off, everything runs at once.
    pub fn set_on(&self, on: bool) {
        self.change(|state| {
            state.off = !on;
            let jobs = match on {
                true => VecDeque::new(),
                false => std::mem::take(&mut state.jobs),
            };
            jobs.into_iter().filter_map(|job| job.go).collect()
        });
    }

    /// Calls `go` when the command may run, which can be at once. One that has
    /// waited before goes `first`.
    pub(crate) fn enter(&self, step: Step, first: bool, go: impl FnOnce() + Send + 'static) {
        let found = workload(&step.command);
        if found.load == Load::Light || self.state().off {
            go();
            return;
        }
        let job = Job {
            entry: Entry {
                step,
                part: found.part,
                runs: false,
                since: Instant::now(),
            },
            unsure: found.load == Load::Unknown,
            asked: false,
            background: false,
            go: Some(Box::new(go)),
        };
        self.insert(job, first);
    }

    /// Calls `go` when something heavy that the reader started may run. It goes
    /// before everything that agents wait for, who only notice that their own
    /// command takes longer. What runs already is not disturbed.
    pub fn enter_first(&self, step: Step, go: impl FnOnce() + Send + 'static) {
        if self.state().off {
            go();
            return;
        }
        let job = Job {
            entry: Entry {
                part: step.command.clone(),
                step,
                runs: false,
                since: Instant::now(),
            },
            unsure: false,
            asked: false,
            background: false,
            go: Some(Box::new(go)),
        };
        self.insert(job, true);
    }

    fn insert(&self, job: Job, first: bool) {
        self.change(|state| {
            // The reader's own stay in order.
            let ahead = |job: &&Job| job.entry.runs || job.entry.step.session == READER;
            let place = match first {
                true => state.jobs.iter().take_while(ahead).count(),
                false => state.jobs.len(),
            };
            state.jobs.insert(place, job);
            Vec::new()
        });
    }

    /// Notes that a command goes on in the background.
    pub(crate) fn goes_on(&self, session: u64, id: &str) {
        self.change(|state| {
            if let Some(job) = state.jobs.iter_mut().find(|job| job.is(session, id)) {
                job.background = true;
            }
            Vec::new()
        });
    }

    /// Takes out a command that ended or will not run. One in the background
    /// has only ended if that was `reported`.
    pub fn leave(&self, session: u64, id: &str, reported: bool) {
        self.remove(|job| job.is(session, id) && (reported || !job.background));
    }

    /// Takes out everything of an agent, or only what is not in the background.
    pub(crate) fn leave_all(&self, session: u64, background: bool) {
        self.remove(|job| job.entry.step.session == session && (background || !job.background));
    }

    fn remove(&self, gone: impl Fn(&Job) -> bool) {
        if self.state().jobs.iter().any(&gone) {
            self.change(|state| {
                state.jobs.retain(|job| !gone(job));
                Vec::new()
            });
        }
    }

    /// Lets everything of an agent run that waits, beside what runs already.
    pub fn run_now(&self, session: u64) {
        self.let_go(|step| step.session == session);
    }

    /// Lets one command run beside what runs already.
    pub fn run_one_now(&self, session: u64, id: &str) {
        self.let_go(|step| step.session == session && step.id == id);
    }

    fn let_go(&self, chosen: impl Fn(&Step) -> bool) {
        self.change(|state| {
            let waits = |job: &Job| chosen(&job.entry.step) && !job.entry.runs;
            let (now, later) = std::mem::take(&mut state.jobs).into_iter().partition(waits);
            state.jobs = later;
            let now: VecDeque<Job> = now;
            now.into_iter().filter_map(|job| job.go).collect()
        });
    }

    /// What runs and what waits, in this order.
    pub fn entries(&self) -> Vec<Entry> {
        let state = self.state();
        state.jobs.iter().map(|job| job.entry.clone()).collect()
    }

    /// Changes something, and lets the next one run if it can.
    fn change(&self, change: impl FnOnce(&mut State) -> Vec<Go>) {
        let (go, ask, changed) = {
            let mut state = self.state();
            let mut go = change(&mut state);
            go.extend(self.next(&mut state));
            go.extend(state.beside_own());
            // Alone it runs in any case, so nobody needs to be asked.
            let several = state.jobs.len() > 1 || state.looking;
            let unsure = state.jobs.iter_mut();
            let unsure = unsure.filter(|job| several && job.unsure && !job.asked);
            let ask: Vec<_> = unsure
                .map(|job| {
                    job.asked = true;
                    job.entry.step.clone()
                })
                .collect();
            let ask = state.judge.clone().map(|judge| (judge, ask));
            (go, ask, state.changed.clone())
        };
        for go in go {
            go();
        }
        for (judge, step) in ask
            .into_iter()
            .flat_map(|(judge, steps)| steps.into_iter().map(move |step| (judge.clone(), step)))
        {
            let queue = self.clone();
            thread::spawn(move || {
                if judge(&step) == Some(false) {
                    queue.release(&step);
                }
            });
        }
        if let Some(changed) = changed {
            changed();
        }
    }

    /// Lets a light command run beside the others.
    fn release(&self, step: &Step) {
        self.change(|state| {
            let known = |job: &Job| job.is(step.session, &step.id);
            let index = state.jobs.iter().position(known);
            let job = index.and_then(|index| state.jobs.remove(index));
            job.and_then(|job| job.go).into_iter().collect()
        });
    }

    fn next(&self, state: &mut State) -> Option<Go> {
        let Some(first) = state.jobs.front() else {
            state.lock = None;
            return None;
        };
        if first.entry.runs {
            return None;
        }
        if state.lock.is_none()
            && let Some(path) = &state.file
        {
            // Without such a file, only this Verso is looked after.
            // Windows does not lock files that are only open for appending.
            let mut options = File::options();
            options.create(true).write(true).truncate(false);
            if let Ok(file) = options.open(path) {
                if matches!(file.try_lock(), Err(TryLockError::WouldBlock)) {
                    self.look_later(state);
                    return None;
                }
                state.lock = Some(file);
            }
        }
        let first = state.jobs.front_mut()?;
        first.entry.runs = true;
        first.entry.since = Instant::now();
        first.go.take()
    }

    fn look_later(&self, state: &mut State) {
        if !std::mem::replace(&mut state.looking, true) {
            let queue = self.clone();
            thread::spawn(move || {
                thread::sleep(LOOK);
                queue.change(|state| {
                    state.looking = false;
                    Vec::new()
                });
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Receiver, Sender, channel};

    fn step(session: u64, id: &str, command: &str) -> Step {
        Step {
            session,
            id: id.into(),
            command: command.into(),
            about: String::new(),
            root: PathBuf::from("/a"),
        }
    }

    fn enter(queue: &Queue, step: Step, first: bool, ran: &Sender<String>) {
        let (ran, id) = (ran.clone(), step.id.clone());
        queue.enter(step, first, move || drop(ran.send(id)));
    }

    fn ran(started: &Receiver<String>) -> Vec<String> {
        started.try_iter().collect()
    }

    #[test]
    fn heavy_commands_run_one_after_the_other() {
        let queue = Queue::default();
        let (sender, started) = channel();
        let add = |session, id, command| enter(&queue, step(session, id, command), false, &sender);
        add(1, "a", "cargo test");
        add(2, "b", "cargo build");
        add(2, "light", "ls");
        add(3, "c", "make");
        assert_eq!(ran(&started), ["a", "light"]);
        // The agent is told at once that this one goes on.
        queue.goes_on(1, "a");
        queue.leave(1, "a", false);
        queue.leave_all(1, false);
        assert_eq!(ran(&started), [""; 0]);
        queue.leave(1, "a", true);
        assert_eq!(ran(&started), ["b"]);

        // Its own server is nothing to wait for.
        queue.goes_on(2, "b");
        add(2, "own", "cargo test");
        assert_eq!(ran(&started), ["own"]);
        queue.leave(2, "own", false);

        // One that waited for the reader goes before the others.
        enter(&queue, step(4, "d", "ninja"), true, &sender);
        let order: Vec<_> = queue.entries().iter().map(|e| e.step.id.clone()).collect();
        assert_eq!(order, ["b", "d", "c"]);
        // Cancelled ones never run.
        queue.leave(4, "d", false);
        queue.run_now(3);
        assert_eq!(ran(&started), ["c"]);
        queue.leave_all(2, true);
        assert!(queue.entries().is_empty());

        add(1, "e", "make");
        add(2, "f", "make");
        queue.set_on(false);
        assert_eq!(ran(&started), ["e", "f"]);
        add(2, "g", "make");
        assert_eq!(ran(&started), ["g"]);
    }

    #[test]
    fn the_reader_goes_first() {
        let queue = Queue::default();
        let (sender, started) = channel();
        enter(&queue, step(1, "a", "make"), false, &sender);
        enter(&queue, step(2, "b", "make"), false, &sender);
        // Allowed just now, so it went before the others.
        enter(&queue, step(3, "c", "make"), true, &sender);
        for id in ["mine", "mine too", "third"] {
            let ran = sender.clone();
            queue.enter_first(step(READER, id, "./x"), move || drop(ran.send(id.into())));
        }
        assert_eq!(ran(&started), ["a"]);
        queue.run_one_now(READER, "third");
        assert_eq!(ran(&started), ["third"]);
        for (session, id, next) in [
            (1, "a", "mine"),
            (READER, "mine", "mine too"),
            (READER, "mine too", "c"),
            (3, "c", "b"),
        ] {
            queue.leave(session, id, false);
            assert_eq!(ran(&started), [next]);
        }
    }

    #[test]
    fn unknown_commands_are_judged_only_if_it_matters() {
        let (asked, questions) = channel();
        let judge: Judge = Arc::new(move |step: &Step| {
            let _ = asked.send(step.id.clone());
            match step.command.as_str() {
                "./light" => Some(false),
                "./heavy" => Some(true),
                _ => None,
            }
        });
        let queue = Queue::new(None, judge, || {});
        let (sender, started) = channel();
        let add = |id, command| enter(&queue, step(1, id, command), false, &sender);
        let next = || started.recv_timeout(Duration::from_secs(5)).unwrap();
        add("a", "./light");
        assert_eq!(next(), "a");
        queue.leave(1, "a", false);
        assert_eq!(ran(&questions), [""; 0]);

        add("b", "./light");
        add("c", "make");
        // The one that runs turns out to be no reason to wait.
        assert_eq!([next(), next()], ["b", "c"]);
        assert_eq!(ran(&questions), ["b"]);
        for (id, command) in [("d", "./heavy"), ("e", "./other"), ("f", "./light")] {
            add(id, command);
        }
        assert_eq!(next(), "f");
        queue.leave(1, "c", false);
        assert_eq!(next(), "d");
        assert_eq!(queue.entries().len(), 2);
    }

    #[test]
    fn two_programs_share_the_computer() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("queue.lock");
        let queue = || Queue::new(Some(file.clone()), Arc::new(|_| None), || {});
        let (one, two) = (queue(), queue());
        let (sender, started) = channel();
        enter(&one, step(1, "a", "make"), false, &sender);
        enter(&two, step(1, "b", "make"), false, &sender);
        assert_eq!(started.recv().unwrap(), "a");
        assert!(started.recv_timeout(LOOK * 2).is_err());
        one.leave(1, "a", false);
        let next = started.recv_timeout(Duration::from_secs(5));
        assert_eq!(next.unwrap(), "b");
    }
}
