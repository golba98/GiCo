//! The API key in the Keychain. GiCo talks to it itself: a key in the arguments
//! of `/usr/bin/security` could be read by every other program.

use keyring::v1::{Entry, Error};

fn entry() -> Result<Entry, String> {
    Entry::new("gico", "openai").map_err(|_| "Keychain unavailable. Set OPENAI_API_KEY.".into())
}

/// None if no key is saved.
pub fn read_key() -> Result<Option<String>, String> {
    match entry()?.get_password() {
        Ok(key) => Ok(Some(key)),
        Err(Error::NoEntry) => Ok(None),
        // The error could contain what was read, so it is not shown.
        Err(_) => Err(
            "The Keychain did not give GiCo its key. Allow the access or set OPENAI_API_KEY."
                .into(),
        ),
    }
}

pub fn save_key(key: &str) -> Result<(), String> {
    entry()?
        .set_password(key)
        .map_err(|_| "The Keychain could not save the key. Unlock it or use OPENAI_API_KEY.".into())
}

pub fn delete_key() -> Result<(), String> {
    match entry()?.delete_credential() {
        Ok(()) | Err(Error::NoEntry) => Ok(()),
        Err(_) => Err("GiCo could not delete its key from the Keychain".into()),
    }
}
