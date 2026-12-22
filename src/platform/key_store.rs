//! The key store of macOS and Windows. GiCo talks to it itself: every other
//! program could read a key that is given to a program as an argument.

use keyring::v1::{Entry, Error};

pub struct Names {
    /// What the user knows the store as.
    pub store: &'static str,
}

fn entry(names: &Names) -> Result<Entry, String> {
    Entry::new("gico", "openai")
        .map_err(|_| format!("{} unavailable. Set OPENAI_API_KEY.", names.store))
}

pub fn read(names: &Names) -> Result<Option<String>, String> {
    match entry(names)?.get_password() {
        Ok(key) => Ok(Some(key)),
        Err(Error::NoEntry) => Ok(None),
        // The error could contain what was read, so it is not shown.
        Err(_) => Err(format!(
            "The {} did not give GiCo its key. Allow the access or set OPENAI_API_KEY.",
            names.store
        )),
    }
}

pub fn save(names: &Names, key: &str) -> Result<(), String> {
    entry(names)?.set_password(key).map_err(|_| {
        format!(
            "The {} could not save the key. Unlock it or use OPENAI_API_KEY.",
            names.store
        )
    })
}

pub fn delete(names: &Names) -> Result<(), String> {
    match entry(names)?.delete_credential() {
        Ok(()) | Err(Error::NoEntry) => Ok(()),
        Err(_) => Err(format!(
            "GiCo could not delete its key from the {}",
            names.store
        )),
    }
}
