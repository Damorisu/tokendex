//! Claude Code: `~/.claude/projects/**/*.jsonl`, one `usage` per assistant message.
//!
//! A message is streamed as several lines that repeat the same usage, and resumed
//! sessions copy old lines into a new file, so events are de-duplicated globally by
//! `message.id + requestId` when the files are merged.

use super::{LineCursor, home, read_new_lines};
use crate::model::{Event, Tool, Usage, contains, parse_ts, project_name};
use serde::Deserialize;
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::path::{Path, PathBuf};
use std::sync::Arc;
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
    cwd: Option<String>,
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

pub fn roots() -> Vec<PathBuf> {
    let roots: Vec<PathBuf> = if let Ok(v) = std::env::var("CLAUDE_CONFIG_DIR") {
        v.split(',')
            .filter(|s| !s.trim().is_empty())
            .map(|s| PathBuf::from(s.trim()).join("projects"))
            .collect()
    } else {
        let h = home();
        vec![h.join(".claude/projects"), h.join(".config/claude/projects")]
    };
    roots.into_iter().filter(|r| r.is_dir()).collect()
}

pub fn files(roots: &[PathBuf]) -> Vec<PathBuf> {
    roots
        .iter()
        .flat_map(|r| WalkDir::new(r).into_iter().filter_map(Result::ok))
        .filter(|e| e.file_type().is_file() && e.path().extension().is_some_and(|x| x == "jsonl"))
        .map(|e| e.into_path())
        .collect()
}

/// One transcript file, read incrementally as it grows.
pub struct ClaudeFile {
    cursor: LineCursor,
    fallback_session: Arc<str>,
    /// (dedupe key, event); an empty key means "never de-duplicate".
    pub events: Vec<(String, Event)>,
}

impl ClaudeFile {
    pub fn new(p: &Path) -> Self {
        let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        ClaudeFile { cursor: LineCursor::default(), fallback_session: Arc::from(stem), events: Vec::new() }
    }

    pub fn update(&mut self, p: &Path, len: u64, append: bool) -> bool {
        let Some(read) = read_new_lines(p, &self.cursor, len, append) else { return false };
        if read.reset {
            *self = Self::new(p);
        }
        parse_lines(&read.text, &self.fallback_session, &mut self.events);
        self.cursor = read.cursor;
        true
    }
}

/// Merge every file's events, keeping one copy of each streamed message.
pub fn merge<'a>(files: impl Iterator<Item = &'a ClaudeFile>) -> Vec<Event> {
    let mut unique: HashMap<&str, &Event> = HashMap::new();
    let mut events = Vec::new();
    for (key, ev) in files.flat_map(|f| f.events.iter()) {
        if key.is_empty() {
            events.push(ev.clone());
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
    events.extend(unique.into_values().cloned());
    events
}

fn parse_lines(text: &str, fallback_session: &Arc<str>, out: &mut Vec<(String, Event)>) {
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
        let session = l.session_id.map(Arc::from).unwrap_or_else(|| fallback_session.clone());
        out.push((
            key,
            Event {
                tool: Tool::Claude,
                ts,
                model: Arc::from(model),
                session,
                project: l.cwd.as_deref().and_then(project_name),
                usage,
            },
        ));
    }
}
