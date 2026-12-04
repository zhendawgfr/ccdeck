//! Spaces and sessions kept between runs, in `~/.local/state/ccdeck/state.json`
//! (`$XDG_STATE_HOME/ccdeck`, or `$CCDECK_STATE_FILE`).
//!
//! Only references are stored (directories and Claude session ids). Claude Code keeps the
//! conversations itself, so a restored session is resumed with `claude --resume <id>`.

use std::{env, fs, path::PathBuf};

use serde_json::Value;

use crate::bridge::home;

pub fn path() -> PathBuf {
    if let Some(p) = env::var_os("CCDECK_STATE_FILE") {
        return PathBuf::from(p);
    }
    let base = env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home().join(".local/state"));
    base.join("ccdeck/state.json")
}

pub fn load() -> Option<Value> {
    let text = fs::read_to_string(path()).ok()?;
    serde_json::from_str(&text).ok()
}

/// Write atomically, so a crash mid-write never leaves a broken file.
pub fn save(text: &str) {
    let path = path();
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let tmp = path.with_extension("tmp");
    if fs::write(&tmp, text).is_ok() {
        let _ = fs::rename(&tmp, &path);
    }
}
