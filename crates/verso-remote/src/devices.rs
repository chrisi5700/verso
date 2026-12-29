//! The devices that may connect. Each has a key of its own, of which only a
//! fingerprint is kept here.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, ErrorKind};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How long a code for pairing can be used.
const CODE_LASTS: Duration = Duration::from_secs(10 * 60);
/// A device that is connected asks at least this often.
const CONNECTED: Duration = Duration::from_secs(40);

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Device {
    pub name: String,
    /// When it was paired, in seconds since 1970.
    pub since: u64,
    key: String,
    #[serde(skip)]
    seen: Option<Instant>,
}

impl Device {
    pub fn is_connected(&self) -> bool {
        self.seen.is_some_and(|seen| seen.elapsed() < CONNECTED)
    }
}

#[derive(Default)]
pub struct Devices {
    /// `None` in tests.
    file: Option<PathBuf>,
    state: Mutex<State>,
    /// What they did, by the names that they gave it. If the answer is lost on
    /// the way, they ask again, and that must not do it twice. It is kept here
    /// as remote control can be turned off and on in between.
    pub(crate) done: Mutex<VecDeque<(String, Value)>>,
}

#[derive(Default)]
struct State {
    /// As far as known. Another Verso can change the file.
    all: Vec<Device>,
    /// The keys of those removed here. They must not come in again, even if
    /// that could not be saved.
    removed: Vec<String>,
    /// For the next device, and until when.
    code: Option<(String, Instant)>,
}

/// What nobody can guess.
fn secret() -> io::Result<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|error| io::Error::other(error.to_string()))?;
    Ok(hex(&bytes))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn fingerprint(key: &str) -> String {
    hex(&Sha256::digest(key.as_bytes()))
}

impl Devices {
    pub fn open(file: Option<PathBuf>) -> Self {
        Self {
            file,
            ..Self::default()
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The devices as they are now, also if another Verso has changed them.
    fn latest(&self) -> MutexGuard<'_, State> {
        let mut state = self.state();
        let State { all, removed, .. } = &mut *state;
        all.retain(|device| !removed.contains(&device.key));
        let Some(file) = &self.file else {
            return state;
        };
        let mut all: Vec<Device> = match std::fs::read(file) {
            Ok(text) => match serde_json::from_slice(&text) {
                Ok(all) => all,
                Err(_) => return state,
            },
            Err(error) if error.kind() == ErrorKind::NotFound => Vec::new(),
            Err(_) => return state,
        };
        all.retain(|device| !state.removed.contains(&device.key));
        for device in &mut all {
            let known = state.all.iter().find(|known| known.key == device.key);
            device.seen = known.and_then(|known| known.seen);
        }
        state.all = all;
        state
    }

    /// Keeps others from changing the file until this is dropped.
    fn lock(&self) -> io::Result<Option<File>> {
        let Some(file) = &self.file else {
            return Ok(None);
        };
        if let Some(directory) = file.parent() {
            std::fs::create_dir_all(directory)?;
        }
        let lock = File::create(file.with_extension("lock"))?;
        lock.lock()?;
        Ok(Some(lock))
    }

    pub fn all(&self) -> Vec<Device> {
        self.latest().all.clone()
    }

    /// Makes the code that the next device needs. The one before it is void.
    pub fn new_code(&self) -> io::Result<String> {
        let code = secret()?;
        self.state().code = Some((code.clone(), Instant::now() + CODE_LASTS));
        Ok(code)
    }

    pub fn forget_code(&self) {
        self.state().code = None;
    }

    /// Lets a device in that knows the code, which nobody can use again.
    /// Returns its key.
    pub(crate) fn pair(&self, code: &str, name: &str) -> io::Result<Option<String>> {
        let _lock = self.lock()?;
        let mut state = self.latest();
        let fits = |(known, until): &(String, Instant)| known == code && Instant::now() < *until;
        if !state.code.as_ref().is_some_and(fits) {
            return Ok(None);
        }
        let key = secret()?;
        let since = SystemTime::now().duration_since(UNIX_EPOCH);
        let mut all = state.all.clone();
        all.push(Device {
            name: name.into(),
            since: since.unwrap_or_default().as_secs(),
            key: fingerprint(&key),
            seen: None,
        });
        self.write(&all)?;
        state.all = all;
        state.code = None;
        Ok(Some(key))
    }

    /// Whether this is the key of a device, which is then noted as connected.
    pub(crate) fn admit(&self, key: &str) -> bool {
        let key = fingerprint(key);
        let mut state = self.latest();
        let device = state.all.iter_mut().find(|device| device.key == key);
        device.is_some_and(|device| {
            device.seen = Some(Instant::now());
            true
        })
    }

    pub fn remove(&self, device: &Device) -> io::Result<()> {
        self.state().removed.push(device.key.clone());
        let _lock = self.lock()?;
        let state = self.latest();
        self.write(&state.all)
    }

    fn write(&self, all: &[Device]) -> io::Result<()> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        let temporary = file.with_extension("new");
        std::fs::write(&temporary, serde_json::to_vec(all)?)?;
        std::fs::rename(temporary, file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_comes_in_with_a_code_until_it_is_removed() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("verso/devices.json");
        let devices = Devices::open(Some(file.clone()));
        assert!(devices.pair("", "Phone").unwrap().is_none());
        let old = devices.new_code().unwrap();
        let code = devices.new_code().unwrap();
        assert!(devices.pair(&old, "Phone").unwrap().is_none());
        let key = devices.pair(&code, "Phone").unwrap().unwrap();
        assert!(devices.pair(&code, "Phone").unwrap().is_none());
        assert!(!std::fs::read_to_string(&file).unwrap().contains(&key));

        let devices = Devices::open(Some(file.clone()));
        assert!(!devices.all()[0].is_connected());
        assert!(devices.admit(&key) && !devices.admit(&code) && !devices.admit(""));
        assert!(devices.all()[0].is_connected());
        devices.remove(&devices.all()[0]).unwrap();
        assert!(!devices.admit(&key));
        assert!(!Devices::open(Some(file)).admit(&key));
    }

    #[test]
    fn two_versos_know_the_same_devices() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("devices.json");
        let [one, two] = [(); 2].map(|()| Devices::open(Some(file.clone())));
        let pair = |devices: &Devices| {
            let code = devices.new_code().unwrap();
            devices.pair(&code, "Phone").unwrap().unwrap()
        };
        let lost = pair(&one);
        assert!(two.admit(&lost));
        one.remove(&one.all()[0]).unwrap();
        assert!(!two.admit(&lost));
        let (first, second) = (pair(&one), pair(&two));
        for devices in [&one, &two] {
            assert!(devices.admit(&first) && devices.admit(&second));
            assert!(!devices.admit(&lost));
            assert_eq!(devices.all().len(), 2);
        }
    }
}
