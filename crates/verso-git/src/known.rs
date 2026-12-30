//! Answers of Git that stay true, so that it need not be asked again.

use crate::Oid;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;
use verso_core::RepoPath;

/// How much text is kept.
const MOST_BYTES: usize = 64 * 1024 * 1024;

/// Tells whether a file on disk is still the same.
pub(crate) type Stamp = (SystemTime, u64);

/// Shared by all copies of a repository.
#[derive(Debug, Default)]
pub(crate) struct Known {
    /// The branch that others start from, once a remote has named one.
    pub default: OnceLock<String>,
    pub merge_bases: Mutex<HashMap<(Oid, Oid), Oid>>,
    blobs: Mutex<Blobs>,
    /// The hashes of files on disk.
    hashes: Mutex<HashMap<RepoPath, (Stamp, Oid)>>,
}

#[derive(Debug, Default)]
struct Blobs {
    texts: HashMap<Oid, (Arc<[u8]>, u64)>,
    bytes: usize,
    /// Goes up with every use.
    clock: u64,
}

impl Known {
    pub fn blob(&self, oid: &Oid) -> Option<Arc<[u8]>> {
        let mut blobs = self.blobs.lock().ok()?;
        blobs.clock += 1;
        let clock = blobs.clock;
        let (text, used) = blobs.texts.get_mut(oid)?;
        *used = clock;
        Some(text.clone())
    }

    pub fn has_blob(&self, oid: &Oid) -> bool {
        let blobs = self.blobs.lock();
        blobs.is_ok_and(|blobs| blobs.texts.contains_key(oid))
    }

    pub fn keep_blob(&self, oid: &Oid, text: &[u8]) {
        // One of them must not push out everything else.
        if text.len() > MOST_BYTES / 8 {
            return;
        }
        let Ok(mut blobs) = self.blobs.lock() else {
            return;
        };
        blobs.clock += 1;
        let clock = blobs.clock;
        if blobs
            .texts
            .insert(oid.clone(), (text.into(), clock))
            .is_none()
        {
            blobs.bytes += text.len();
        }
        if blobs.bytes > MOST_BYTES {
            // Those not used for longest go, down to half.
            let mut used: Vec<_> = blobs.texts.values().map(|(_, used)| *used).collect();
            used.sort_unstable();
            let middle = used[used.len() / 2];
            blobs.texts.retain(|_, (_, used)| *used > middle);
            blobs.bytes = blobs.texts.values().map(|(text, _)| text.len()).sum();
        }
    }

    pub fn hash(&self, path: &RepoPath, stamp: Stamp) -> Option<Oid> {
        let hashes = self.hashes.lock().ok()?;
        let (known, oid) = hashes.get(path)?;
        (*known == stamp).then(|| oid.clone())
    }

    pub fn keep_hash(&self, path: &RepoPath, stamp: Stamp, oid: Oid) {
        if let Ok(mut hashes) = self.hashes.lock() {
            hashes.insert(path.clone(), (stamp, oid));
        }
    }
}
