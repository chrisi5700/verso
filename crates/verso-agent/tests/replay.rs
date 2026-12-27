//! Runs a recorded session through a real program, pipes included.

use std::sync::mpsc::{self, Receiver};
use std::time::Duration;
use verso_agent::{Conversation, Event, Item, Launch, Reply, Session, ToolState, Turn};

fn start(command: &str) -> (Session, Receiver<Event>) {
    let (sender, events) = mpsc::channel();
    let launch = Launch {
        agent: Default::default(),
        command: command.into(),
        arguments: vec![concat!(env!("CARGO_MANIFEST_DIR"), "/tests/session.jsonl").into()],
        root: env!("CARGO_MANIFEST_DIR").into(),
        resume: None,
        fork: false,
        read_only: false,
        picks: Default::default(),
        relay: None,
    };
    // Fails once the test has seen enough.
    let session = Session::start(launch, verso_agent::Queue::default(), move |event| {
        drop(sender.send(event))
    });
    (session, events)
}

fn wait(talk: &mut Conversation, events: &Receiver<Event>, until: impl Fn(&Conversation) -> bool) {
    while !until(talk) {
        talk.apply(events.recv_timeout(Duration::from_secs(20)).unwrap());
    }
}

#[test]
fn a_recorded_session_is_followed_to_its_end() {
    let (session, events) = start(env!("CARGO_BIN_EXE_replay-agent"));
    let mut talk = Conversation::default();
    session.send(
        &talk.submit("Write a file".into()).unwrap(),
        Vec::new(),
        None,
    );
    assert_eq!(talk.turn(), Turn::Sent);
    talk.submit("Count".into());
    talk.submit("Say ok".into());
    wait(&mut talk, &events, |talk| talk.ask().is_some());
    let id = talk.ask().unwrap().id.clone();
    let ask = talk.answered(&id).unwrap();
    assert_eq!(ask.tool, "Write");
    assert!(ask.detail.contains("content: hi"), "{}", ask.detail);
    assert_eq!(
        ask.always.as_ref().unwrap().0,
        "Allow all edits this session"
    );
    session.reply(&ask, &Reply::Allow);
    wait(&mut talk, &events, |talk| !talk.is_working());
    assert!(matches!(&talk.items()[1], Item::Tool(tool) if tool.state == ToolState::Done));
    assert_eq!(talk.items()[2], Item::Agent("Done".into()));
    assert!(talk.cost.unwrap() > 0. && talk.context.unwrap() > 10_000);

    session.send(&talk.next(None).unwrap(), Vec::new(), None);
    wait(&mut talk, &events, |talk| {
        matches!(talk.items().last(), Some(Item::Agent(_)))
    });
    session.interrupt();
    talk.stopping();
    wait(&mut talk, &events, |talk| !talk.is_working());
    assert!(talk.is_paused());
    assert_eq!(talk.items().last(), Some(&Item::Note("Stopped".into())));

    talk.resume();
    session.send(&talk.next(None).unwrap(), Vec::new(), None);
    wait(&mut talk, &events, |talk| !talk.is_working());
    assert_eq!(talk.items().last(), Some(&Item::Agent("ok".into())));

    drop(session);
    assert_eq!(events.iter().last(), Some(Event::Exited(None)));
}

#[test]
fn killing_and_failing_to_start_are_reported() {
    let (session, events) = start(env!("CARGO_BIN_EXE_replay-agent"));
    session.send("a", Vec::new(), None);
    events.recv_timeout(Duration::from_secs(20)).unwrap();
    session.kill();
    assert!(matches!(events.iter().last(), Some(Event::Exited(Some(_)))));

    let (_session, events) = start("no-such-agent");
    let Some(Event::Exited(Some(error))) = events.iter().next() else {
        panic!()
    };
    assert!(error.contains("no-such-agent"), "{error}");
}
