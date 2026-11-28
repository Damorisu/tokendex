//! Claude Code: `~/.claude/projects/**/*.jsonl`, one `usage` per assistant message.
//!
//! A message is streamed as several lines that repeat the same usage, and resumed
//! sessions copy old lines into a new file, so events are de-duplicated globally by
//! `message.id + requestId`.

use super::{home, read_text};
use crate::model::{Event, SourceInfo, Tool, Usage, contains, parse_ts};
use rayon::prelude::*;
use serde::Deserialize;
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

#[derive(Deserialize)]
struct Line {
    #[serde(rename = "type")]
    kind: Option<String>,
    timestamp: Option<String>,
    #[serde(rename = "requestId")]
    request_id: Option<String>,
    #[serde(rename = "sessionId")]
    session_id: Option<String>,
    message: Option<Msg>,
}

#[derive(Deserialize)]
struct Msg {
    id: Option<String>,
    model: Option<String>,
    usage: Option<U>,
}

#[derive(Deserialize)]
struct U {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cache_creation_input_tokens: Option<u64>,
    cache_read_input_tokens: Option<u64>,
}

fn roots() -> Vec<PathBuf> {
    if let Ok(v) = std::env::var("CLAUDE_CONFIG_DIR") {
        return v
            .split(',')
            .filter(|s| !s.trim().is_empty())
            .map(|s| PathBuf::from(s.trim()).join("projects"))
            .collect();
    }
    let h = home();
    vec![h.join(".claude/projects"), h.join(".config/claude/projects")]
}

pub fn collect() -> (Vec<Event>, SourceInfo) {
    let roots: Vec<PathBuf> = roots().into_iter().filter(|r| r.is_dir()).collect();
    let files: Vec<PathBuf> = roots
        .iter()
        .flat_map(|r| WalkDir::new(r).into_iter().filter_map(Result::ok))
        .filter(|e| e.file_type().is_file() && e.path().extension().is_some_and(|x| x == "jsonl"))
        .map(|e| e.into_path())
        .collect();

    let per_file: Vec<Vec<(String, Event)>> = files.par_iter().map(|p| parse_file(p)).collect();

    let mut unique: HashMap<String, Event> = HashMap::new();
    let mut events = Vec::new();
    for (key, ev) in per_file.into_iter().flatten() {
        if key.is_empty() {
            events.push(ev);
            continue;
        }
        match unique.entry(key) {
            Entry::Occupied(mut o) => {
                if ev.usage.output > o.get().usage.output {
                    o.insert(ev);
                }
            }
            Entry::Vacant(v) => {
                v.insert(ev);
            }
        }
    }
    events.extend(unique.into_values());
    let info = SourceInfo { found: !roots.is_empty(), files: files.len() };
    (events, info)
}

fn parse_file(p: &Path) -> Vec<(String, Event)> {
    let Some(text) = read_text(p) else { return Vec::new() };
    let fallback_session = p
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut out = Vec::new();
    for line in text.lines() {
        let b = line.as_bytes();
        if !contains(b, b"\"usage\"") || !contains(b, b"\"assistant\"") {
            continue;
        }
        let Ok(l) = serde_json::from_str::<Line>(line) else { continue };
        if l.kind.as_deref() != Some("assistant") {
            continue;
        }
        let Some(m) = l.message else { continue };
        let Some(u) = m.usage else { continue };
        let model = m.model.unwrap_or_else(|| "unknown".into());
        if model == "<synthetic>" {
            continue;
        }
        let Some(ts) = l.timestamp.as_deref().and_then(parse_ts) else { continue };
        let usage = Usage {
            input: u.input_tokens.unwrap_or(0),
            output: u.output_tokens.unwrap_or(0),
            cache_read: u.cache_read_input_tokens.unwrap_or(0),
            cache_write: u.cache_creation_input_tokens.unwrap_or(0),
        };
        if usage.total() == 0 {
            continue;
        }
        let key = match (&m.id, &l.request_id) {
            (Some(id), Some(req)) => format!("{id}:{req}"),
            (Some(id), None) => id.clone(),
            _ => String::new(),
        };
        let session = l.session_id.unwrap_or_else(|| fallback_session.clone());
        out.push((key, Event { tool: Tool::Claude, ts, model, session, usage }));
    }
    out
}
