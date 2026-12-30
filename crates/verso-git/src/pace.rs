//! When Git may update what it knows about the times of files.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

/// A look that takes longer than this most likely reads files again.
const SLOW: Duration = Duration::from_millis(300);
/// It does not help if they are being written all the time.
const PAUSE: Duration = Duration::from_secs(30);

#[derive(Clone, Copy)]
struct Pace {
    refreshed: Instant,
    slow: bool,
}

/// By working tree.
static PACES: LazyLock<Mutex<HashMap<PathBuf, Pace>>> = LazyLock::new(Mutex::default);

/// Whether the times should be noted this time: at the first look, and after
/// one that was slow.
pub(crate) fn should_refresh(root: &Path) -> bool {
    let Ok(mut paces) = PACES.lock() else {
        return false;
    };
    let now = Instant::now();
    let due = paces
        .get(root)
        .is_none_or(|pace| pace.slow && now.duration_since(pace.refreshed) > PAUSE);
    if due {
        let pace = Pace {
            refreshed: now,
            slow: false,
        };
        paces.insert(root.to_owned(), pace);
    }
    due
}

pub(crate) fn note(root: &Path, took: Duration) {
    if let Ok(mut paces) = PACES.lock()
        && let Some(pace) = paces.get_mut(root)
    {
        pace.slow = took > SLOW;
    }
}
