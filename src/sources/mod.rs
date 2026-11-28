pub mod agy;
pub mod claude;
pub mod codex;
pub mod pb;

use crate::model::Collected;
use std::path::{Path, PathBuf};

pub fn collect_all() -> Collected {
    let ((claude, codex), agy) = rayon::join(
        || rayon::join(claude::collect, codex::collect),
        agy::collect,
    );
    let mut events = claude.0;
    events.extend(codex.0);
    events.extend(agy.0);
    Collected {
        events,
        codex_limits: codex.2,
        sources: [claude.1, codex.1, agy.1],
    }
}

pub fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

/// Read a file as text, tolerating invalid UTF-8.
pub fn read_text(p: &Path) -> Option<String> {
    let bytes = std::fs::read(p).ok()?;
    Some(match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
    })
}
