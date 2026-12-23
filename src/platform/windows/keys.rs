//! The API key in the Credential Manager.

use crate::platform::key_store::{self, Names};

/// What the user knows the store as.
pub const KEY_STORE: &str = "Credential Manager";

const NAMES: Names = Names { store: KEY_STORE };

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
