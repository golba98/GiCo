//! The API key for OpenAI: from the environment, or from the key store of the system.
use crate::platform;
use std::io::IsTerminal;

fn valid(key: &str) -> bool {
    !key.is_empty() && key.len() <= 1024 && key.bytes().all(|b| b.is_ascii_graphic())
}

pub fn credential() -> Result<String, String> {
    if let Ok(key) = std::env::var("OPENAI_API_KEY") {
        return valid(&key)
            .then_some(key)
            .ok_or_else(|| "OPENAI_API_KEY is empty or malformed".into());
    }
    platform::read_key()?
        .map(|raw| raw.trim_end_matches(['\r', '\n']).to_owned())
        .filter(|key| valid(key))
        .ok_or_else(|| {
            "OpenAI authentication unavailable. Run gico auth login or set OPENAI_API_KEY.".into()
        })
}

pub fn login() -> Result<(), String> {
    let key = match std::env::var("OPENAI_API_KEY") {
        Ok(key) => key,
        Err(_) if std::io::stdin().is_terminal() => rpassword::prompt_password("OpenAI API key: ")
            .map_err(|_| "could not read the hidden terminal prompt")?,
        Err(_) => {
            return Err(
                "Open an interactive terminal for gico auth login, or set OPENAI_API_KEY.".into(),
            )
        }
    };
    if !valid(&key) {
        return Err("Empty or malformed API key.".into());
    }
    platform::save_key(&key)
}

pub fn logout() -> Result<(), String> {
    platform::delete_key()
}
