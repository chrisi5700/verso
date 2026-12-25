//! Plays back a recorded session, so that everything around an agent can be
//! tried without an account or a network.
//!
//! The recording has one message per line. `< ` marks what the agent wrote and
//! `> ` what it was sent. The latter is waited for, and only its type counts.

use serde_json::Value;
use std::io::{BufRead, Write};
use std::time::Duration;

/// About how fast an agent writes.
const PAUSE: Duration = Duration::from_millis(15);

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args()
        .next_back()
        .ok_or("a recording is needed")?;
    let recording = std::fs::read_to_string(&path).map_err(|error| format!("{path}: {error}"))?;
    let mut input = std::io::stdin().lock().lines();
    let mut output = std::io::stdout().lock();
    for line in recording.lines() {
        if let Some(message) = line.strip_prefix("< ") {
            std::thread::sleep(PAUSE);
            writeln!(output, "{message}")?;
            output.flush()?;
        } else if let Some(message) = line.strip_prefix("> ") {
            let expected: Value = serde_json::from_str(message)?;
            loop {
                let Some(sent) = input.next() else {
                    return Ok(());
                };
                let sent: Value = serde_json::from_str(&sent?)?;
                if sent["type"] == expected["type"] {
                    break;
                }
            }
        }
    }
    input.for_each(drop);
    Ok(())
}
