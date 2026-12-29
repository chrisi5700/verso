//! The devices that may connect. Each has a key of its own, of which only a
//! fingerprint is kept here.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io;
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
}

#[derive(Default)]
struct State {
    all: Vec<Device>,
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
        let text = file.as_ref().and_then(|file| std::fs::read(file).ok());
        let all = text.and_then(|text| serde_json::from_slice(&text).ok());
        let state = State {
            all: all.unwrap_or_default(),
            code: None,
        };
        Self {
            file,
            state: Mutex::new(state),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn all(&self) -> Vec<Device> {
        self.state().all.clone()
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
        let mut state = self.state();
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
        let mut state = self.state();
        let device = state.all.iter_mut().find(|device| device.key == key);
        device.is_some_and(|device| {
            device.seen = Some(Instant::now());
            true
        })
    }

    pub fn remove(&self, device: &Device) -> io::Result<()> {
        let mut state = self.state();
        // It must not come in again, even if this cannot be saved.
        state.all.retain(|known| known.key != device.key);
        self.write(&state.all)
    }

    fn write(&self, all: &[Device]) -> io::Result<()> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        if let Some(directory) = file.parent() {
            std::fs::create_dir_all(directory)?;
        }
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
}
