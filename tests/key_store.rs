//! The key store of the system, for real.
//!
//! These tests save and delete GiCo's own entry, so they only run where nobody
//! has one: with `GICO_TEST_KEY_STORE=1`, which GitHub's machines set.
#![cfg(any(target_os = "macos", windows))] // Linux needs a desktop session.

use gico::platform::{delete_key, read_key, save_key};

#[test]
fn a_key_can_be_saved_replaced_and_deleted() {
    if std::env::var_os("GICO_TEST_KEY_STORE").is_none() {
        eprintln!("skipped: GICO_TEST_KEY_STORE is not set");
        return;
    }
    // Nothing saved is not an error, and neither is deleting nothing.
    delete_key().unwrap();
    assert_eq!(read_key(), Ok(None));
    for key in ["sk-first", "sk-second"] {
        save_key(key).unwrap();
        assert_eq!(read_key(), Ok(Some(key.to_owned())));
    }
    delete_key().unwrap();
    assert_eq!(read_key(), Ok(None));
}
