//! Aggregate Responses usage. Contains only counters; never stores prompts or credentials.
use crate::{config, platform, responses::Usage};
use serde::{Deserialize, Serialize};
use std::{fs, io, path::PathBuf};

#[derive(Default, Deserialize, Serialize)]
pub struct Totals {
    pub responses_requests: u64,
    pub input_tokens: u64,
    pub cached_input_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    pub elapsed_ms: u128,
    pub estimated_usd: f64,
    pub unpriced_responses: u64,
}

fn path() -> io::Result<PathBuf> {
    Ok(platform::data_dir()?.join("openai-usage.json"))
}
pub fn read() -> io::Result<Totals> {
    match fs::read(path()?) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Totals::default()),
        Err(e) => Err(e),
    }
}
pub fn record(current: &Usage) -> io::Result<()> {
    if current.attempts == 0 {
        return Ok(());
    }
    let p = path()?;
    platform::create_private_dir(p.parent().expect("usage directory"))?;
    let lock = platform::open_private(&p.with_extension("lock"))?;
    lock.lock()?;
    let mut total = read()?;
    total.responses_requests += u64::from(current.attempts);
    total.input_tokens += current.input;
    total.cached_input_tokens += current.cached;
    total.output_tokens += current.output;
    total.reasoning_tokens += current.reasoning;
    total.elapsed_ms += current.latency_ms;
    if let Some(cost) = current.estimated_usd {
        total.estimated_usd += cost;
    } else {
        total.unpriced_responses += 1;
    }
    config::private_write(&p, &serde_json::to_vec(&total)?)
}
