//! Aggregation: turns raw events into everything the dashboard draws.

use crate::model::{Collected, RateSnapshot, RateWindow, SourceInfo, Tool, Usage};
use chrono::{Duration, Local, NaiveDate, TimeZone, Timelike};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub const BLOCK_SECS: i64 = 5 * 3600;
/// A session counts as live when it logged usage this recently.
pub const LIVE_SECS: i64 = 120;
/// Minutes of per-minute history kept for the header sparklines.
pub const SPARK_MIN: usize = 30;
/// Load-average style windows, in minutes.
pub const RATE_WINDOWS: [i64; 3] = [1, 5, 15];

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
    pub range: Usage,
    pub all: Usage,
    pub sessions_range: usize,
    pub live: usize,
    pub block: Block,
    /// Tokens per minute over RATE_WINDOWS.
    pub rate: [f64; 3],
    /// Tokens per minute for the last SPARK_MIN minutes, oldest first.
    pub minutes: [u64; SPARK_MIN],
}

pub struct ModelRow {
    pub tool: Tool,
    pub model: Arc<str>,
    pub tokens: u64,
    pub sessions: usize,
}

pub struct SessionRow {
    pub tool: Tool,
    pub session: Arc<str>,
    pub project: Option<Arc<str>>,
    pub model: Arc<str>,
    pub first: i64,
    pub last: i64,
    pub usage: Usage,
    /// Tokens in 5-minute buckets over the last hour, oldest first.
    pub hour: [u64; 12],
}

impl SessionRow {
    pub fn live(&self, now: i64) -> bool {
        now - self.last <= LIVE_SECS
    }
    pub fn last_hour(&self) -> u64 {
        self.hour.iter().fold(0, |a, b| a.saturating_add(*b))
    }
}

pub struct Report {
    pub now: i64,
    pub today: NaiveDate,
    pub days: usize,
    pub tools: [ToolStats; 3],
    pub daily: Vec<(NaiveDate, [u64; 3])>,
    pub heat: Vec<(NaiveDate, [u64; 24])>,
    pub models: Vec<ModelRow>,
    pub sessions: Vec<SessionRow>,
    pub first_ts: Option<i64>,
    pub codex_limits: Option<RateSnapshot>,
    pub sources: [SourceInfo; 3],
}

impl Report {
    /// Codex's own plan usage, ignoring windows that have already reset.
    pub fn codex_window(&self, w: Option<RateWindow>) -> Option<(f64, Option<i64>)> {
        let w = w?;
        let live = w.resets_at.is_none_or(|at| at > self.now);
        Some(if live { (w.used_percent, w.resets_at) } else { (0.0, None) })
    }
}

pub fn build(c: &Collected, days: usize, now: i64) -> Report {
    let local_now = Local.timestamp_opt(now, 0).single().unwrap_or_else(Local::now);
    let today = local_now.date_naive();
    let mut tools: [ToolStats; 3] = Default::default();
    let mut daily: Vec<(NaiveDate, [u64; 3])> = (0..days)
        .map(|i| (today - Duration::days((days - 1 - i) as i64), [0; 3]))
        .collect();
    let mut heat: Vec<(NaiveDate, [u64; 24])> = (0..7)
        .map(|i| (today - Duration::days(6 - i), [0; 24]))
        .collect();
    let mut models: HashMap<(Tool, &str), (u64, HashSet<&str>)> = HashMap::new();
    let mut range_sessions: [HashSet<&str>; 3] = Default::default();
    let mut sessions: HashMap<(Tool, &str), SessionRow> = HashMap::new();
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
        if age < 0 || e.ts > now {
            continue;
        }

        let secs_ago = now - e.ts;
        for (k, w) in RATE_WINDOWS.iter().enumerate() {
            if secs_ago < w * 60 {
                s.rate[k] += total as f64 / *w as f64;
            }
        }
        let min_ago = (secs_ago / 60) as usize;
        if min_ago < SPARK_MIN {
            let m = &mut s.minutes[SPARK_MIN - 1 - min_ago];
            *m = m.saturating_add(total);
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
        }
        if (age as usize) < days {
            s.range.add(&e.usage);
            range_sessions[t].insert(&*e.session);
            let day = &mut daily[days - 1 - age as usize].1[t];
            *day = day.saturating_add(total);
            let m = models.entry((e.tool, &*e.model)).or_default();
            m.0 = m.0.saturating_add(total);
            m.1.insert(&*e.session);

            let row = sessions.entry((e.tool, &*e.session)).or_insert_with(|| SessionRow {
                tool: e.tool,
                session: e.session.clone(),
                project: None,
                model: e.model.clone(),
                first: e.ts,
                last: e.ts,
                usage: Usage::default(),
                hour: [0; 12],
            });
            row.usage.add(&e.usage);
            row.first = row.first.min(e.ts);
            if e.ts >= row.last {
                row.last = e.ts;
                row.model = e.model.clone();
            }
            if e.project.is_some() {
                row.project = e.project.clone();
            }
            let bucket = (secs_ago / 300) as usize;
            if bucket < 12 {
                let b = &mut row.hour[11 - bucket];
                *b = b.saturating_add(total);
            }
        }
    }

    let sessions: Vec<SessionRow> = sessions.into_values().collect();
    for t in 0..3 {
        tools[t].sessions_range = range_sessions[t].len();
        tools[t].live = sessions.iter().filter(|s| s.tool.idx() == t && s.live(now)).count();
        tools[t].block = block(&mut per_tool[t], now);
    }

    let mut models: Vec<ModelRow> = models
        .into_iter()
        .map(|((tool, m), (tokens, s))| ModelRow { tool, model: Arc::from(m), tokens, sessions: s.len() })
        .collect();
    models.sort_by(|a, b| {
        b.tokens.cmp(&a.tokens).then_with(|| a.model.cmp(&b.model)).then_with(|| a.tool.idx().cmp(&b.tool.idx()))
    });

    Report {
        now,
        today,
        days,
        tools,
        daily,
        heat,
        models,
        sessions,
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
                "live_sessions": s.live,
                "tokens_per_minute": { "1m": s.rate[0], "5m": s.rate[1], "15m": s.rate[2] },
                "block_5h": { "active": s.block.active, "tokens": s.block.tokens,
                              "start": s.block.start, "peak": s.block.peak },
            }),
        );
    }
    let lim = r.codex_limits.map(|l| {
        let w = |w: Option<RateWindow>| {
            w.map(|w| json!({ "used_percent": w.used_percent, "window_minutes": w.window_minutes, "resets_at": w.resets_at }))
        };
        json!({ "observed_at": l.ts, "primary": w(l.primary), "secondary": w(l.secondary) })
    });
    json!({
        "generated_at": r.now,
        "range_days": r.days,
        "first_event_at": r.first_ts,
        "tools": tools,
        "codex_rate_limits": lim,
        "daily": r.daily.iter().map(|(d, v)| json!({
            "date": d.to_string(), "claude": v[0], "codex": v[1], "agy": v[2] })).collect::<Vec<_>>(),
        "models": r.models.iter().map(|m| json!({
            "tool": m.tool.key(), "model": &*m.model, "tokens": m.tokens, "sessions": m.sessions })).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Event;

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

    #[test]
    fn rates_and_live_sessions_follow_the_clock() {
        let now = Local::now().timestamp();
        let ev = |ago: i64, tokens: u64, session: &str| Event {
            tool: Tool::Codex,
            ts: now - ago,
            model: Arc::from("m"),
            session: Arc::from(session),
            project: Some(Arc::from("p")),
            usage: Usage { input: tokens, ..Usage::default() },
        };
        let c = Collected {
            events: vec![ev(10, 600, "a"), ev(200, 1500, "a"), ev(3000, 50, "b")],
            ..Collected::default()
        };
        let r = build(&c, 7, now);
        let s = &r.tools[Tool::Codex.idx()];
        assert_eq!(s.rate[0], 600.0);
        assert_eq!(s.rate[1], (600.0 + 1500.0) / 5.0);
        assert_eq!(s.live, 1);
        assert_eq!(r.sessions.len(), 2);
        let a = r.sessions.iter().find(|s| &*s.session == "a").unwrap();
        assert_eq!(a.hour[11], 2100);
        assert_eq!(a.last_hour(), 2100);
    }
}
