//! The queue for heavy commands of all agents, and what a model says about
//! those that are not known.

use crate::model_settings;
use crate::settings::{self, SendCode};
use crate::usage;
use futures::StreamExt;
use futures::channel::mpsc;
use gpui::{App, Context, Global, SharedString, Task, Window};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use verso_agent::{Entry, Queue, Step};
use verso_model::Questions;

/// How sure the model has to be that a command is light.
const SURE: f64 = 0.7;
/// Longer commands are sent without their middle.
const MOST_LETTERS: usize = 6000;

struct Builds {
    queue: Queue,
    /// Says when something changed, to one listener.
    changes: Option<mpsc::UnboundedReceiver<()>>,
    asks: Arc<Mutex<Asks>>,
}

impl Global for Builds {}

/// What is needed to ask a model, and what it said before.
struct Asks {
    model: String,
    send: SendCode,
    known: HashMap<String, bool>,
}

pub fn init(cx: &mut App) {
    let asks = Arc::new(Mutex::new(Asks {
        model: String::new(),
        send: SendCode::From(Vec::new()),
        known: HashMap::new(),
    }));
    let (sender, changes) = mpsc::unbounded();
    // Several windows of Verso share the computer. Tests share nothing.
    let folder = settings::path(cx).and(dirs::data_local_dir());
    let file = folder.map(|folder| folder.join("verso").join("queue.lock"));
    let judge = asks.clone();
    let history = usage::history(cx);
    let queue = Queue::new(
        file,
        Arc::new(move |step| is_heavy(step, &judge, history.as_ref())),
        // Fails once nobody listens any more.
        move || drop(sender.unbounded_send(())),
    );
    cx.set_global(Builds {
        queue,
        changes: Some(changes),
        asks,
    });
    use_settings(cx);
}

/// Follows the settings.
pub fn use_settings(cx: &App) {
    let settings = settings::get(cx);
    let builds = cx.global::<Builds>();
    let mut asks = builds.asks.lock().unwrap_or_else(PoisonError::into_inner);
    if asks.model != settings.decide_model {
        asks.model.clone_from(&settings.decide_model);
        asks.known.clear();
    }
    asks.send = settings.send_code.clone();
    drop(asks);
    builds.queue.set_on(settings.queue);
}

pub fn queue(cx: &App) -> &Queue {
    &cx.global::<Builds>().queue
}

/// Calls `changed` whenever something in the queue did.
pub fn follow<T: 'static>(
    window: &Window,
    cx: &mut Context<T>,
    changed: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
) -> Task<()> {
    let changes = cx.global_mut::<Builds>().changes.take();
    cx.spawn_in(window, async move |this, cx| {
        let Some(changes) = changes else {
            return;
        };
        let mut changes = changes.ready_chunks(100);
        while changes.next().await.is_some() {
            if this.update_in(cx, &changed).is_err() {
                return;
            }
        }
    })
}

/// A command and where it runs, such as "cargo test in verso".
pub fn named(entry: &Entry) -> String {
    let words: Vec<_> = entry.part.split_whitespace().collect();
    // Variables and what only starts the program say little.
    let skip = words.iter().take_while(|word| word.contains('=')).count();
    let part = words[skip..].join(" ");
    let mut short: String = part.chars().take(40).collect();
    if short.len() < part.len() {
        short.push('\u{2026}');
    }
    let folder = entry.step.root.file_name().unwrap_or_default();
    format!("{short} in {}", folder.to_string_lossy())
}

/// What the status bar says, and which command it is about.
pub fn status(cx: &App) -> Option<(Step, SharedString)> {
    let entries = queue(cx).entries();
    let first = entries.first()?;
    let waiting = entries.iter().filter(|entry| !entry.runs).count();
    let text = match (first.runs, waiting) {
        (true, 0) => format!("Running {}", named(first)),
        (true, waiting) => format!("Running {}, {waiting} waiting", named(first)),
        (false, _) => format!("{waiting} waiting for another Verso"),
    };
    Some((first.step.clone(), text.into()))
}

/// Asks the model, if it may see the command. `None` if it cannot tell.
fn is_heavy(step: &Step, asks: &Mutex<Asks>, history: Option<&PathBuf>) -> Option<bool> {
    let lock = || asks.lock().unwrap_or_else(PoisonError::into_inner);
    let model = {
        let asks = lock();
        if let Some(heavy) = asks.known.get(&step.command) {
            return Some(*heavy);
        }
        // Tests must not use the network.
        if cfg!(test) || !asks.send.allows(&step.root.display().to_string()) {
            return None;
        }
        asks.model.clone()
    };
    let key = futures::executor::block_on(model_settings::find_key());
    let answer =
        usage::service(history.cloned(), &step.root).decide(&key.ok()??, &model, &question(step));
    let pick = answer.ok()?.value.into_iter().next()??;
    let heavy = pick.option != "light" || pick.likely < SURE;
    lock().known.insert(step.command.clone(), heavy);
    Some(heavy)
}

fn question(step: &Step) -> Questions {
    let letters: Vec<char> = step.command.chars().collect();
    let command = match letters.len() {
        ..=MOST_LETTERS => step.command.clone(),
        count => {
            let half = MOST_LETTERS / 2;
            let (start, end) = (&letters[..half], &letters[count - half..]);
            let text = |letters: &[char]| letters.iter().collect::<String>();
            format!("{}\n[\u{2026}]\n{}", text(start), text(end))
        }
    };
    let option = |name: &str, about: &str| (name.to_owned(), about.to_owned());
    Questions {
        state: "Coding agents run shell commands on one computer. Those that keep all processor \
                cores busy have to wait for each other, the others may run at once. A \
                command that mostly waits must never hold up the others, however long it takes."
            .into(),
        questions: vec![format!(
            "What does this command need?\n\nDescription: {}\n\n{command}",
            step.about
        )],
        options: vec![
            option(
                "heavy",
                "It compiles, builds, runs a test suite or a benchmark, or starts a script that \
                 most likely does.",
            ),
            option(
                "light",
                "It reads, searches or edits files, is over quickly or uses about one core. Or it \
                 mostly waits: it sleeps, watches or polls something and reports later, even \
                 after hours, or another computer does the work.",
            ),
        ],
    }
}
