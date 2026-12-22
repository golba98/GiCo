//! The API key in the Secret Service, through `secret-tool`.

use std::io::Write;
use std::process::{Command, Stdio};

const ATTRIBUTES: &[&str] = &["application", "gico", "provider", "openai"];

/// What the user knows the store as.
pub const KEY_STORE: &str = "keyring";

fn keyring(operation: &str) -> Command {
    let mut cmd = Command::new("/usr/bin/timeout");
    cmd.args([
        if operation == "lookup" { "5s" } else { "60s" },
        "/usr/bin/secret-tool",
        operation,
    ]);
    if operation == "store" {
        cmd.arg("--label=GiCo OpenAI API");
    }
    cmd.args(ATTRIBUTES)
        .env_remove("OPENAI_API_KEY")
        .stderr(Stdio::null());
    cmd
}

/// None if no key is saved.
pub fn read_key() -> Result<Option<String>, String> {
    let result = keyring("lookup")
        .stdin(Stdio::null())
        .output()
        .map_err(|_| "Secret Service unavailable. Set OPENAI_API_KEY or install secret-tool.")?;
    Ok(String::from_utf8(result.stdout)
        .ok()
        .filter(|_| result.status.success()))
}

pub fn save_key(key: &str) -> Result<(), String> {
    let mut child = keyring("store")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .map_err(|_| "could not start secret-tool")?;
    let written = child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(key.as_bytes());
    let status = child
        .wait()
        .map_err(|_| "could not wait for Secret Service")?;
    if written.is_err() || !status.success() {
        return Err("Secret Service could not save the key. Unlock your desktop keyring or use OPENAI_API_KEY.".into());
    }
    Ok(())
}

pub fn delete_key() -> Result<(), String> {
    let status = keyring("clear")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .status()
        .map_err(|_| "could not start secret-tool")?;
    status
        .success()
        .then_some(())
        .ok_or_else(|| "GiCo could not clear its OpenAI keyring entry".into())
}
