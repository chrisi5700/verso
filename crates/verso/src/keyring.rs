//! Secrets in the keyring of the system. GPUI can do this too, but it files
//! them under the name of another program.

/// What the user sees in the system's list of passwords.
const LABEL: &str = "Verso: OpenRouter key";

/// Tests must leave the user's keyring alone.
const OFF: bool = cfg!(test);

#[cfg(target_os = "linux")]
mod system {
    use super::LABEL;

    const ATTRIBUTES: [(&str, &str); 2] = [("application", "verso"), ("service", "openrouter")];

    async fn keyring() -> oo7::Result<oo7::Keyring> {
        let keyring = oo7::Keyring::new().await?;
        keyring.unlock().await?;
        Ok(keyring)
    }

    pub async fn read() -> oo7::Result<Option<Vec<u8>>> {
        let items = keyring().await?.search_items(&ATTRIBUTES).await?;
        let Some(item) = items.first() else {
            return Ok(None);
        };
        item.unlock().await?;
        Ok(Some(item.secret().await?.to_vec()))
    }

    pub async fn write(secret: &str) -> oo7::Result<()> {
        let keyring = keyring().await?;
        keyring.create_item(LABEL, &ATTRIBUTES, secret, true).await
    }

    pub async fn delete() -> oo7::Result<()> {
        keyring().await?.delete(&ATTRIBUTES).await
    }
}

#[cfg(not(target_os = "linux"))]
mod system {
    use super::LABEL;
    use keyring::{Entry, Error, Result};

    fn entry() -> Result<Entry> {
        Entry::new(LABEL, "verso")
    }

    pub async fn read() -> Result<Option<Vec<u8>>> {
        match entry()?.get_password() {
            Ok(secret) => Ok(Some(secret.into_bytes())),
            Err(Error::NoEntry) => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub async fn write(secret: &str) -> Result<()> {
        entry()?.set_password(secret)
    }

    pub async fn delete() -> Result<()> {
        match entry()?.delete_credential() {
            Err(Error::NoEntry) => Ok(()),
            result => result,
        }
    }
}

pub(crate) async fn read() -> Result<Option<String>, String> {
    if OFF {
        return Ok(None);
    }
    let secret = system::read().await.map_err(|error| error.to_string())?;
    Ok(secret.and_then(|secret| String::from_utf8(secret).ok()))
}

pub(crate) async fn write(secret: &str) -> Result<(), String> {
    if OFF {
        return Ok(());
    }
    system::write(secret)
        .await
        .map_err(|error| error.to_string())
}

pub(crate) async fn delete() -> Result<(), String> {
    if OFF {
        return Ok(());
    }
    system::delete().await.map_err(|error| error.to_string())
}
