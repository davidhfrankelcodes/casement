//! Machine-written state (not settings): remembered profiles and the persisted window layout.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct State {
    pub generated_profiles: Vec<String>,
    pub layout: Option<Value>,
    pub recent_commands: Vec<String>,
}

fn path() -> PathBuf {
    crate::settings::state_dir().join("state.json")
}

pub fn load() -> State {
    std::fs::read_to_string(path()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

pub fn store(s: &State) {
    if let Ok(t) = serde_json::to_string_pretty(s)
        && let Err(e) = crate::settings::write_atomic(&path(), &t)
    {
        eprintln!("casement: could not write {}: {e}", path().display());
    }
}
