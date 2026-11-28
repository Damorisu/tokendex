//! Codex CLI: `~/.codex/sessions/YYYY/MM/DD/rollout-*.jsonl` (+ archived `.jsonl.zst`).
//!
//! `token_count` events carry a cumulative `total_token_usage` per session; usage per
//! turn is the delta between consecutive totals, which is immune to repeated events.
//! The same events carry the real plan limits (5h + weekly) in `rate_limits`.

use super::{home, read_text};
use crate::model::{Event, RateSnapshot, RateWindow, SourceInfo, Tool, Usage, contains, parse_ts};
use rayon::prelude::*;
use serde::Deserialize;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

#[derive(Deserialize)]
struct Line {
    timestamp: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    payload: Option<Payload>,
}

#[derive(Deserialize)]
struct Payload {
    #[serde(rename = "type")]
    kind: Option<String>,
    id: Option<String>,
    model: Option<String>,
    info: Option<Info>,
    rate_limits: Option<Limits>,
}

#[derive(Deserialize)]
struct Info {
    total_token_usage: Option<Tok>,
    last_token_usage: Option<Tok>,
}

#[derive(Deserialize, Clone, Copy, Default)]
struct Tok {
    input_tokens: Option<u64>,
    cached_input_tokens: Option<u64>,
    cache_write_input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    total_tokens: Option<u64>,
}

impl Tok {
    fn total(&self) -> u64 {
        self.total_tokens
            .unwrap_or_else(|| self.input_tokens.unwrap_or(0).saturating_add(self.output_tokens.unwrap_or(0)))
    }

    fn minus(&self, p: &Tok) -> Tok {
        let d = |a: Option<u64>, b: Option<u64>| Some(a.unwrap_or(0).saturating_sub(b.unwrap_or(0)));
        Tok {
            input_tokens: d(self.input_tokens, p.input_tokens),
            cached_input_tokens: d(self.cached_input_tokens, p.cached_input_tokens),
            cache_write_input_tokens: d(self.cache_write_input_tokens, p.cache_write_input_tokens),
            output_tokens: d(self.output_tokens, p.output_tokens),
            total_tokens: Some(self.total().saturating_sub(p.total())),
        }
    }

    /// OpenAI counts cached tokens inside `input_tokens`; split them out.
    fn usage(&self) -> Usage {
        let cr = self.cached_input_tokens.unwrap_or(0);
        let cw = self.cache_write_input_tokens.unwrap_or(0);
        Usage {
            input: self.input_tokens.unwrap_or(0).saturating_sub(cr).saturating_sub(cw),
            output: self.output_tokens.unwrap_or(0),
            cache_read: cr,
            cache_write: cw,
        }
    }
}

#[derive(Deserialize)]
struct Limits {
    limit_id: Option<String>,
    primary: Option<Win>,
    secondary: Option<Win>,
}

#[derive(Deserialize)]
struct Win {
    used_percent: Option<f64>,
    window_minutes: Option<u64>,
    resets_at: Option<i64>,
    resets_in_seconds: Option<i64>,
}

impl Win {
    fn to_window(&self, ts: i64) -> Option<RateWindow> {
        Some(RateWindow {
            used_percent: self.used_percent?,
            window_minutes: self.window_minutes.unwrap_or(0),
            resets_at: self.resets_at.or_else(|| self.resets_in_seconds.and_then(|s| ts.checked_add(s))),
        })
    }
}

struct FileOut {
    events: Vec<(String, Event)>,
    limits: Option<RateSnapshot>,
}

fn roots() -> Vec<PathBuf> {
    let base = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".codex"));
    vec![base.join("sessions"), base.join("archived_sessions")]
}

pub fn collect() -> (Vec<Event>, SourceInfo, Option<RateSnapshot>) {
    let roots: Vec<PathBuf> = roots().into_iter().filter(|r| r.is_dir()).collect();
    let mut files: Vec<PathBuf> = roots
        .iter()
        .flat_map(|r| WalkDir::new(r).into_iter().filter_map(Result::ok))
        .filter(|e| {
            let n = e.file_name().to_string_lossy();
            e.file_type().is_file() && (n.ends_with(".jsonl") || n.ends_with(".jsonl.zst"))
        })
        .map(|e| e.into_path())
        .collect();
    files.sort();

    let outs: Vec<FileOut> = files.par_iter().map(|p| parse_file(p)).collect();

    // Forked sessions copy earlier events into a new file: keep the first copy only.
    let mut seen = HashSet::new();
    let mut events = Vec::new();
    let mut limits: Option<RateSnapshot> = None;
    for out in outs {
        if let Some(l) = out.limits
            && limits.is_none_or(|cur| l.ts > cur.ts)
        {
            limits = Some(l);
        }
        for (key, ev) in out.events {
            if seen.insert(key) {
                events.push(ev);
            }
        }
    }
    let info = SourceInfo { found: !roots.is_empty(), files: files.len() };
    (events, info, limits)
}

fn load(p: &Path) -> Option<String> {
    if p.extension().is_some_and(|x| x == "zst") {
        let f = std::fs::File::open(p).ok()?;
        let bytes = zstd::stream::decode_all(f).ok()?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    } else {
        read_text(p)
    }
}

fn parse_file(p: &Path) -> FileOut {
    let mut out = FileOut { events: Vec::new(), limits: None };
    let Some(text) = load(p) else { return out };
    let mut session = p
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut model = String::from("unknown");
    let mut prev: Option<Tok> = None;

    for line in text.lines() {
        let b = line.as_bytes();
        let head = &b[..b.len().min(200)];
        let is_tok = contains(head, b"\"token_count\"");
        if !is_tok && !contains(head, b"\"turn_context\"") && !contains(head, b"\"session_meta\"") {
            continue;
        }
        let Ok(l) = serde_json::from_str::<Line>(line) else { continue };
        let Some(pl) = l.payload else { continue };
        match l.kind.as_deref() {
            Some("session_meta") => {
                if let Some(id) = pl.id {
                    session = id;
                }
            }
            Some("turn_context") => {
                if let Some(m) = pl.model {
                    model = m;
                }
            }
            Some("event_msg") if pl.kind.as_deref() == Some("token_count") => {
                let Some(ts_str) = l.timestamp else { continue };
                let Some(ts) = parse_ts(&ts_str) else { continue };

                if let Some(rl) = &pl.rate_limits
                    && rl.limit_id.as_deref().is_none_or(|id| id == "codex")
                {
                    let snap = RateSnapshot {
                        ts,
                        primary: rl.primary.as_ref().and_then(|w| w.to_window(ts)),
                        secondary: rl.secondary.as_ref().and_then(|w| w.to_window(ts)),
                    };
                    if snap.primary.is_some() && out.limits.is_none_or(|c| ts >= c.ts) {
                        out.limits = Some(snap);
                    }
                }

                let Some(info) = pl.info else { continue };
                let delta = match (info.total_token_usage, prev) {
                    (Some(cur), Some(p)) if cur.total() >= p.total() => cur.minus(&p),
                    (Some(cur), None) => cur,
                    _ => info.last_token_usage.unwrap_or_default(),
                };
                let key_total = info.total_token_usage.map(|t| t.total()).unwrap_or(0);
                if info.total_token_usage.is_some() {
                    prev = info.total_token_usage;
                }
                let usage = delta.usage();
                if usage.total() == 0 {
                    continue;
                }
                out.events.push((
                    format!("{ts_str}:{key_total}:{}", delta.total()),
                    Event { tool: Tool::Codex, ts, model: model.clone(), session: session.clone(), usage },
                ));
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cumulative_deltas_keep_cached_tokens_separate() {
        let prev = Tok { input_tokens: Some(100), cached_input_tokens: Some(20), output_tokens: Some(10), total_tokens: Some(110), ..Tok::default() };
        let cur = Tok { input_tokens: Some(160), cached_input_tokens: Some(50), output_tokens: Some(25), total_tokens: Some(185), ..Tok::default() };
        let delta = cur.minus(&prev);
        let usage = delta.usage();
        assert_eq!([usage.input, usage.output, usage.cache_read], [30, 15, 30]);
        assert_eq!(usage.total(), 75);
        assert_eq!(cur.minus(&cur).usage().total(), 0);
    }

    #[test]
    fn large_counts_and_reset_intervals_do_not_overflow() {
        let tok = Tok { input_tokens: Some(u64::MAX), output_tokens: Some(1), cached_input_tokens: Some(u64::MAX), cache_write_input_tokens: Some(u64::MAX), ..Tok::default() };
        assert_eq!(tok.total(), u64::MAX);
        assert_eq!(tok.usage().input, 0);
        let mut window = Win { used_percent: Some(5.0), window_minutes: None, resets_at: Some(42), resets_in_seconds: Some(i64::MAX) };
        assert_eq!(window.to_window(1).unwrap().resets_at, Some(42));
        window.resets_at = None;
        assert_eq!(window.to_window(1).unwrap().resets_at, None);
    }
}
