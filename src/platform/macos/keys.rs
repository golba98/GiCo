//! The API key in the Keychain.

use crate::platform::key_store::{self, Names};

const NAMES: Names = Names { store: "Keychain" };

/// None if no key is saved.
pub fn read_key() -> Result<Option<String>, String> {
    key_store::read(&NAMES)
}

pub fn save_key(key: &str) -> Result<(), String> {
    key_store::save(&NAMES, key)
}

pub fn delete_key() -> Result<(), String> {
    key_store::delete(&NAMES)
}
