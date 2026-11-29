use super::{LineCursor, home, read_new_lines};
use crate::model::{
    Event, RateSnapshot, RateWindow, Tool, Usage, contains, parse_ts, project_name,
};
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
    cache_creation: Option<CacheCreation>,
    speed: Option<String>,
}

#[derive(Deserialize)]
struct CacheCreation {
    ephemeral_1h_input_tokens: Option<u64>,
}

pub fn roots() -> Vec<PathBuf> {
    let roots: Vec<PathBuf> = if let Ok(v) = std::env::var("CLAUDE_CONFIG_DIR") {
        v.split(',')
            .filter(|s| !s.trim().is_empty())
            .map(|s| PathBuf::from(s.trim()).join("projects"))
            .collect()
    } else {
        let h = home();
        vec![
            h.join(".claude/projects"),
            h.join(".config/claude/projects"),
        ]
    };
    roots.into_iter().filter(|r| r.is_dir()).collect()
}

pub fn usage_files() -> Vec<PathBuf> {
    usage_paths(std::env::var("CLAUDE_CONFIG_DIR").ok().as_deref(), &home())
}

fn usage_paths(config: Option<&str>, home: &Path) -> Vec<PathBuf> {
    match config {
        Some(config) => config
            .split(',')
            .filter(|s| !s.trim().is_empty())
            .map(|s| PathBuf::from(s.trim()).join("usage.json"))
            .collect(),
        None => vec![home.join(".claude/usage.json")],
    }
}

pub fn parse_limits(text: &str) -> Option<RateSnapshot> {
    #[derive(Deserialize)]
    struct Window {
        used_percentage: f64,
        resets_at: i64,
    }
    #[derive(Deserialize)]
    struct Snapshot {
        five_hour: Option<Window>,
        seven_day: Option<Window>,
        at: i64,
    }
    let snapshot: Snapshot = serde_json::from_str(text).ok()?;
    let window = |w: Window, minutes| -> Option<RateWindow> {
        (w.used_percentage.is_finite() && (0.0..=100.0).contains(&w.used_percentage)).then_some(
            RateWindow {
                used_percent: w.used_percentage,
                window_minutes: minutes,
                resets_at: Some(w.resets_at),
            },
        )
    };
    let primary = match snapshot.five_hour {
        Some(w) => Some(window(w, 300)?),
        None => None,
    };
    let secondary = match snapshot.seven_day {
        Some(w) => Some(window(w, 10080)?),
        None => None,
    };
    (primary.is_some() || secondary.is_some()).then_some(RateSnapshot {
        ts: snapshot.at,
        primary,
        secondary,
    })
}

pub fn files(roots: &[PathBuf]) -> Vec<PathBuf> {
    roots
        .iter()
        .flat_map(|r| WalkDir::new(r).into_iter().filter_map(Result::ok))
        .filter(|e| e.file_type().is_file() && e.path().extension().is_some_and(|x| x == "jsonl"))
        .map(|e| e.into_path())
        .collect()
}

pub struct ClaudeFile {
    cursor: LineCursor,
    fallback_session: Arc<str>,
    pub events: Vec<(String, Event)>,
}

impl ClaudeFile {
    pub fn new(p: &Path) -> Self {
        let stem = p
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        ClaudeFile {
            cursor: LineCursor::default(),
            fallback_session: Arc::from(stem),
            events: Vec::new(),
        }
    }

    pub fn update(&mut self, p: &Path, len: u64, append: bool) -> bool {
        let Some(read) = read_new_lines(p, &self.cursor, len, append) else {
            return false;
        };
        if read.reset {
            *self = Self::new(p);
        }
        parse_lines(&read.text, &self.fallback_session, &mut self.events);
        self.cursor = read.cursor;
        true
    }
}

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
        let Ok(l) = serde_json::from_str::<Line>(line) else {
            continue;
        };
        if l.kind.as_deref() != Some("assistant") {
            continue;
        }
        let Some(m) = l.message else { continue };
        let Some(u) = m.usage else { continue };
        let model = m.model.unwrap_or_else(|| "unknown".into());
        if model == "<synthetic>" {
            continue;
        }
        let Some(ts) = l.timestamp.as_deref().and_then(parse_ts) else {
            continue;
        };
        let usage = Usage {
            input: u.input_tokens.unwrap_or(0),
            output: u.output_tokens.unwrap_or(0),
            cache_read: u.cache_read_input_tokens.unwrap_or(0),
            cache_write: u.cache_creation_input_tokens.unwrap_or(0),
            cache_write_1h: u
                .cache_creation
                .and_then(|c| c.ephemeral_1h_input_tokens)
                .unwrap_or(0)
                .min(u.cache_creation_input_tokens.unwrap_or(0)),
        };
        if usage.total() == 0 {
            continue;
        }
        let key = match (&m.id, &l.request_id) {
            (Some(id), Some(req)) => format!("{id}:{req}"),
            (Some(id), None) => id.clone(),
            _ => String::new(),
        };
        let session = l
            .session_id
            .map(Arc::from)
            .unwrap_or_else(|| fallback_session.clone());
        out.push((
            key,
            Event {
                tool: Tool::Claude,
                fast: u.speed.as_deref() == Some("fast"),
                ts,
                model: Arc::from(model),
                session,
                project: l.cwd.as_deref().and_then(project_name),
                usage,
            },
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_ttl_and_fast_are_read_without_double_counting() {
        let mut out = Vec::new();
        parse_lines(
            r#"{"type":"assistant","timestamp":"2026-11-30T00:00:00Z","message":{"model":"claude-opus-5-5","usage":{"input_tokens":10,"output_tokens":20,"cache_creation_input_tokens":100,"cache_read_input_tokens":30,"cache_creation":{"ephemeral_1h_input_tokens":40},"speed":"fast"}}}"#,
            &Arc::from("session"),
            &mut out,
        );
        let e = &out[0].1;
        assert!(e.fast);
        assert_eq!(e.usage.cache_write_1h, 40);
        assert_eq!(e.usage.total(), 160);
        out.clear();
        parse_lines(
            r#"{"type":"assistant","timestamp":"2026-11-30T00:00:00Z","message":{"usage":{"cache_creation_input_tokens":100}}}"#,
            &Arc::from("session"),
            &mut out,
        );
        assert_eq!(out[0].1.usage.cache_write_1h, 0);
        assert!(!out[0].1.fast);
    }

    #[test]
    fn official_limits_use_fixed_windows_and_the_observation_time() {
        let snapshot = parse_limits(r#"{"five_hour":{"used_percentage":64,"resets_at":20000},"seven_day":{"used_percentage":12.5,"resets_at":700000},"at":19000}"#).unwrap();
        assert_eq!(snapshot.ts, 19000);
        let primary = snapshot.primary.unwrap();
        assert_eq!(
            (
                primary.used_percent,
                primary.window_minutes,
                primary.resets_at
            ),
            (64.0, 300, Some(20000))
        );
        let secondary = snapshot.secondary.unwrap();
        assert_eq!(
            (
                secondary.used_percent,
                secondary.window_minutes,
                secondary.resets_at
            ),
            (12.5, 10080, Some(700000))
        );
        assert!(parse_limits(r#"{"five_hour":null,"seven_day":{"used_percentage":0,"resets_at":700000},"at":19000}"#).unwrap().primary.is_none());
        for broken in [
            "",
            "{",
            "{}",
            r#"{"at":1}"#,
            r#"{"five_hour":{"used_percentage":64},"at":1}"#,
            r#"{"five_hour":{"used_percentage":101,"resets_at":2},"at":1}"#,
            r#"{"five_hour":{"used_percentage":-1,"resets_at":2},"at":1}"#,
        ] {
            assert!(parse_limits(broken).is_none(), "{broken}");
        }
    }

    #[test]
    fn usage_path_honors_config_without_requiring_projects_to_exist() {
        let home = Path::new("/home/test");
        assert_eq!(
            usage_paths(None, home),
            vec![home.join(".claude/usage.json")]
        );
        assert_eq!(
            usage_paths(Some("/tmp/config"), home),
            vec![PathBuf::from("/tmp/config/usage.json")]
        );
        assert_eq!(
            usage_paths(Some(" /tmp/a, /tmp/b, "), home),
            vec![
                PathBuf::from("/tmp/a/usage.json"),
                PathBuf::from("/tmp/b/usage.json")
            ]
        );
    }
}
