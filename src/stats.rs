//! Aggregation: turns raw events into everything the renderer draws.

use crate::model::{Collected, RateSnapshot, SourceInfo, Tool, Usage};
use chrono::{Duration, Local, NaiveDate, TimeZone, Timelike};
use std::collections::{HashMap, HashSet};

pub const BLOCK_SECS: i64 = 5 * 3600;

/// A 5-hour usage window, Claude-style: starts at the hour of the first event
/// after the previous window ended.
#[derive(Clone, Copy, Default)]
pub struct Block {
    pub tokens: u64,
    pub start: i64,
    pub active: bool,
    /// Largest window ever seen (including the current one).
    pub peak: u64,
}

#[derive(Default)]
pub struct ToolStats {
    pub today: Usage,
    pub week: Usage,
    pub month: Usage,
    pub all: Usage,
    pub sessions_month: usize,
    pub block: Block,
}

pub struct Report {
    pub now: i64,
    pub today: NaiveDate,
    pub tools: [ToolStats; 3],
    pub daily: Vec<(NaiveDate, [u64; 3])>,
    pub heat: Vec<(NaiveDate, [u64; 24])>,
    pub models: Vec<(Tool, String, u64)>,
    pub first_ts: Option<i64>,
    pub codex_limits: Option<RateSnapshot>,
    pub sources: [SourceInfo; 3],
}

pub fn build(c: &Collected, days: usize) -> Report {
    let now = Local::now();
    let today = now.date_naive();
    let mut tools: [ToolStats; 3] = Default::default();
    let mut daily: Vec<(NaiveDate, [u64; 3])> = (0..days)
        .map(|i| (today - Duration::days((days - 1 - i) as i64), [0; 3]))
        .collect();
    let mut heat: Vec<(NaiveDate, [u64; 24])> = (0..7)
        .map(|i| (today - Duration::days(6 - i), [0; 24]))
        .collect();
    let mut models: HashMap<(Tool, &str), u64> = HashMap::new();
    let mut sessions: [HashSet<&str>; 3] = Default::default();
    let mut per_tool: [Vec<(i64, u64)>; 3] = Default::default();
    let mut first_ts: Option<i64> = None;

    for e in &c.events {
        let Some(dt) = Local.timestamp_opt(e.ts, 0).single() else { continue };
        let t = e.tool.idx();
        let total = e.usage.total();
        let age = (today - dt.date_naive()).num_days();
        let s = &mut tools[t];
        s.all.add(&e.usage);
        first_ts = Some(first_ts.map_or(e.ts, |f| f.min(e.ts)));
        per_tool[t].push((e.ts, total));
        if age < 0 {
            continue;
        }
        if age == 0 {
            s.today.add(&e.usage);
        }
        if age < 7 {
            s.week.add(&e.usage);
            let hour = &mut heat[6 - age as usize].1[dt.hour() as usize];
            *hour = hour.saturating_add(total);
        }
        if age < 30 {
            s.month.add(&e.usage);
            let model = models.entry((e.tool, e.model.as_str())).or_default();
            *model = model.saturating_add(total);
            sessions[t].insert(e.session.as_str());
        }
        if (age as usize) < days {
            let day = &mut daily[days - 1 - age as usize].1[t];
            *day = day.saturating_add(total);
        }
    }

    for t in 0..3 {
        tools[t].sessions_month = sessions[t].len();
        tools[t].block = block(&mut per_tool[t], now.timestamp());
    }

    let mut models: Vec<(Tool, String, u64)> = models
        .into_iter()
        .map(|((t, m), v)| (t, m.to_string(), v))
        .collect();
    models.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.1.cmp(&b.1)));

    Report {
        now: now.timestamp(),
        today,
        tools,
        daily,
        heat,
        models,
        first_ts,
        codex_limits: c.codex_limits,
        sources: c.sources,
    }
}

fn block(events: &mut [(i64, u64)], now: i64) -> Block {
    events.sort_unstable_by_key(|e| e.0);
    let mut cur: Option<(i64, u64)> = None;
    let mut peak = 0;
    for &(ts, tok) in events.iter() {
        if ts > now {
            break;
        }
        match &mut cur {
            Some((start, sum)) if ts < *start + BLOCK_SECS => *sum = sum.saturating_add(tok),
            _ => {
                if let Some((_, sum)) = cur {
                    peak = peak.max(sum);
                }
                cur = Some((ts - ts.rem_euclid(3600), tok));
            }
        }
    }
    let Some((start, sum)) = cur else { return Block::default() };
    peak = peak.max(sum);
    let active = now < start + BLOCK_SECS;
    Block { tokens: if active { sum } else { 0 }, start, active, peak }
}

pub fn to_json(r: &Report) -> serde_json::Value {
    use serde_json::json;
    let u = |u: &Usage| {
        json!({ "total": u.total(), "input": u.input, "output": u.output,
                "cache_read": u.cache_read, "cache_write": u.cache_write })
    };
    let mut tools = serde_json::Map::new();
    for t in Tool::ALL {
        let s = &r.tools[t.idx()];
        tools.insert(
            t.key().into(),
            json!({
                "found": r.sources[t.idx()].found,
                "files": r.sources[t.idx()].files,
                "today": u(&s.today), "last_7_days": u(&s.week),
                "last_30_days": u(&s.month), "all_time": u(&s.all),
                "sessions_30_days": s.sessions_month,
                "block_5h": { "active": s.block.active, "tokens": s.block.tokens,
                              "start": s.block.start, "peak": s.block.peak },
            }),
        );
    }
    let lim = r.codex_limits.map(|l| {
        let w = |w: Option<crate::model::RateWindow>| {
            w.map(|w| json!({ "used_percent": w.used_percent, "window_minutes": w.window_minutes, "resets_at": w.resets_at }))
        };
        json!({ "observed_at": l.ts, "primary": w(l.primary), "secondary": w(l.secondary) })
    });
    json!({
        "generated_at": r.now,
        "tools": tools,
        "codex_rate_limits": lim,
        "daily": r.daily.iter().map(|(d, v)| json!({
            "date": d.to_string(), "claude": v[0], "codex": v[1], "agy": v[2] })).collect::<Vec<_>>(),
        "models_30_days": r.models.iter().map(|(t, m, v)| json!({
            "tool": t.key(), "model": m, "tokens": v })).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn future_events_do_not_replace_the_current_block() {
        let now = 10 * BLOCK_SECS;
        let mut events = [(now + BLOCK_SECS, 999), (now - 1, 42)];
        let b = block(&mut events, now);
        assert!(b.active);
        assert_eq!(b.tokens, 42);
        assert_eq!(b.peak, 42);
        assert!(!block(&mut [(now + 3600, 999)], now).active);
    }

    #[test]
    fn block_end_is_exclusive_and_sums_saturate() {
        let start = 10 * BLOCK_SECS;
        assert!(!block(&mut [(start, 42)], start + BLOCK_SECS).active);
        let b = block(&mut [(start, u64::MAX), (start + 1, 1)], start + 2);
        assert_eq!(b.tokens, u64::MAX);
    }
}
