//! The API key.

pub fn read_key() -> Result<Option<String>, String> {
    Ok(None)
}

pub fn save_key(_: &str) -> Result<(), String> {
    Err("GiCo cannot save keys on macOS yet. Set OPENAI_API_KEY.".into())
}

pub fn delete_key() -> Result<(), String> {
    Ok(())
}
