use crate::model::{AgyQuotaStatus, Collected, RateSnapshot, RateWindow, SourceInfo, Tool, Usage};
use chrono::{Duration, Local, NaiveDate, TimeZone, Timelike};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub const BLOCK_SECS: i64 = 5 * 3600;
pub const LIVE_SECS: i64 = 120;
pub const SPARK_MIN: usize = 60;
pub const RATE_WINDOWS: [i64; 3] = [1, 5, 15];

#[derive(Clone, Copy, Default)]
pub struct Block {
    pub tokens: u64,
    pub start: i64,
    pub active: bool,
    pub peak: u64,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Cost {
    pub cost_usd: f64,
    pub unpriced_tokens: u64,
}

impl Cost {
    fn add(&mut self, cost: Option<f64>, tokens: u64) {
        if let Some(value) = cost {
            self.cost_usd += value;
        } else {
            self.unpriced_tokens = self.unpriced_tokens.saturating_add(tokens);
        }
    }
}

pub struct ToolStats {
    pub today: Usage,
    pub today_cost: Cost,
    pub yesterday: Usage,
    pub yesterday_cost: Cost,
    pub week: Usage,
    pub week_cost: Cost,
    pub month: Usage,
    pub month_cost: Cost,
    pub range: Usage,
    pub range_cost: Cost,
    pub all: Usage,
    pub all_cost: Cost,
    pub sessions_range: usize,
    pub live: usize,
    pub block: Block,
    pub rate: [f64; 3],
    pub minutes: [u64; SPARK_MIN],
    pub windows: [Option<WindowStats>; 2],
}

impl Default for ToolStats {
    fn default() -> Self {
        Self {
            today: Usage::default(),
            today_cost: Cost::default(),
            yesterday: Usage::default(),
            yesterday_cost: Cost::default(),
            week: Usage::default(),
            week_cost: Cost::default(),
            month: Usage::default(),
            month_cost: Cost::default(),
            range: Usage::default(),
            range_cost: Cost::default(),
            all: Usage::default(),
            all_cost: Cost::default(),
            sessions_range: 0,
            live: 0,
            block: Block::default(),
            rate: [0.0; 3],
            minutes: [0; SPARK_MIN],
            windows: [None; 2],
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct WindowStats {
    pub used_percent: f64,
    pub window_minutes: u64,
    pub resets_at: Option<i64>,
    pub tokens: Option<u64>,
    pub remaining_tokens: Option<f64>,
    pub eta_minutes: Option<f64>,
}

impl WindowStats {
    fn new(w: RateWindow, now: i64) -> Option<Self> {
        if !w.used_percent.is_finite() {
            return None;
        }
        let expired = w.resets_at.is_some_and(|at| at <= now);
        Some(Self {
            used_percent: if expired {
                0.0
            } else {
                w.used_percent.clamp(0.0, 100.0)
            },
            window_minutes: w.window_minutes,
            resets_at: w.resets_at,
            tokens: (w.resets_at.is_some() && w.window_minutes > 0).then_some(0),
            remaining_tokens: None,
            eta_minutes: None,
        })
    }

    fn add(&mut self, ts: i64, tokens: u64) {
        let Some(end) = self.resets_at else { return };
        let seconds = i64::try_from(self.window_minutes)
            .unwrap_or(i64::MAX)
            .saturating_mul(60);
        if ts >= end.saturating_sub(seconds)
            && ts < end
            && let Some(sum) = &mut self.tokens
        {
            *sum = sum.saturating_add(tokens);
        }
    }

    fn estimate(&mut self, rate: f64, now: i64) {
        if self.resets_at.is_some_and(|at| at <= now) {
            self.tokens = self.tokens.map(|_| 0);
            return;
        }
        if self.used_percent >= 1.0 {
            self.remaining_tokens = self
                .tokens
                .filter(|&tokens| tokens > 0)
                .map(|tokens| tokens as f64 / self.used_percent * (100.0 - self.used_percent));
            self.eta_minutes = self
                .remaining_tokens
                .filter(|_| rate > 0.0)
                .map(|remaining| remaining / rate);
        }
    }
}

pub struct ModelRow {
    pub tool: Tool,
    pub model: Arc<str>,
    pub tokens: u64,
    pub cost_usd: Option<f64>,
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
    pub cost_usd: Option<f64>,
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
    pub usd_krw: f64,
    pub today: NaiveDate,
    pub days: usize,
    pub tools: [ToolStats; 3],
    pub daily: Vec<(NaiveDate, [u64; 3])>,
    pub heat: Vec<(NaiveDate, [u64; 24])>,
    pub models: Vec<ModelRow>,
    pub sessions: Vec<SessionRow>,
    pub first_ts: Option<i64>,
    pub limits: [Option<RateSnapshot>; 3],
    pub agy_quota_status: AgyQuotaStatus,
    pub agy_third_party_limits: Option<RateSnapshot>,
    pub sources: [SourceInfo; 3],
}

pub fn build(c: &Collected, days: usize, now: i64) -> Report {
    let local_now = Local
        .timestamp_opt(now, 0)
        .single()
        .unwrap_or_else(Local::now);
    let today = local_now.date_naive();
    let mut tools: [ToolStats; 3] = Default::default();
    for (s, snapshot) in tools.iter_mut().zip(c.limits) {
        if let Some(l) = snapshot {
            s.windows = [l.primary, l.secondary].map(|w| w.and_then(|w| WindowStats::new(w, now)));
        }
    }
    let mut daily: Vec<(NaiveDate, [u64; 3])> = (0..days)
        .map(|i| (today - Duration::days((days - 1 - i) as i64), [0; 3]))
        .collect();
    let mut heat: Vec<(NaiveDate, [u64; 24])> = (0..7)
        .map(|i| (today - Duration::days(6 - i), [0; 24]))
        .collect();
    let mut models: HashMap<(Tool, &str), (u64, HashSet<&str>, Option<f64>)> = HashMap::new();
    let mut range_sessions: [HashSet<&str>; 3] = Default::default();
    let mut sessions: HashMap<(Tool, &str), SessionRow> = HashMap::new();
    let mut per_tool: [Vec<(i64, u64)>; 3] = Default::default();
    let mut first_ts: Option<i64> = None;

    for e in &c.events {
        let Some(dt) = Local.timestamp_opt(e.ts, 0).single() else {
            continue;
        };
        let t = e.tool.idx();
        let total = e.usage.total();
        let cost = crate::pricing::cost(e);
        let age = (today - dt.date_naive()).num_days();
        let s = &mut tools[t];
        s.all.add(&e.usage);
        s.all_cost.add(cost, total);
        first_ts = Some(first_ts.map_or(e.ts, |f| f.min(e.ts)));
        per_tool[t].push((e.ts, total));
        if age < 0 || e.ts > now {
            continue;
        }

        let secs_ago = now - e.ts;
        for window in s.windows.iter_mut().flatten() {
            window.add(e.ts, total);
        }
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
            s.today_cost.add(cost, total);
        }
        if age == 1 {
            s.yesterday.add(&e.usage);
            s.yesterday_cost.add(cost, total);
        }
        if age < 7 {
            s.week.add(&e.usage);
            s.week_cost.add(cost, total);
            let hour = &mut heat[6 - age as usize].1[dt.hour() as usize];
            *hour = hour.saturating_add(total);
        }
        if age < 30 {
            s.month.add(&e.usage);
            s.month_cost.add(cost, total);
        }
        if (age as usize) < days {
            s.range.add(&e.usage);
            s.range_cost.add(cost, total);
            range_sessions[t].insert(&*e.session);
            let day = &mut daily[days - 1 - age as usize].1[t];
            *day = day.saturating_add(total);
            let m = models.entry((e.tool, &*e.model)).or_default();
            m.0 = m.0.saturating_add(total);
            m.1.insert(&*e.session);
            if let Some(value) = cost {
                m.2 = Some(m.2.unwrap_or(0.0) + value);
            }

            let row = sessions
                .entry((e.tool, &*e.session))
                .or_insert_with(|| SessionRow {
                    tool: e.tool,
                    session: e.session.clone(),
                    project: None,
                    model: e.model.clone(),
                    first: e.ts,
                    last: e.ts,
                    usage: Usage::default(),
                    cost_usd: None,
                    hour: [0; 12],
                });
            row.usage.add(&e.usage);
            if let Some(value) = cost {
                row.cost_usd = Some(row.cost_usd.unwrap_or(0.0) + value);
            }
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
        tools[t].live = sessions
            .iter()
            .filter(|s| s.tool.idx() == t && s.live(now))
            .count();
        tools[t].block = block(&mut per_tool[t], now);
        let rate = tools[t].rate[1];
        for window in tools[t].windows.iter_mut().flatten() {
            window.estimate(rate, now);
        }
    }

    let mut models: Vec<ModelRow> = models
        .into_iter()
        .map(|((tool, m), (tokens, s, cost_usd))| ModelRow {
            tool,
            model: Arc::from(m),
            tokens,
            sessions: s.len(),
            cost_usd,
        })
        .collect();
    models.sort_by(|a, b| {
        b.tokens
            .cmp(&a.tokens)
            .then_with(|| a.model.cmp(&b.model))
            .then_with(|| a.tool.idx().cmp(&b.tool.idx()))
    });

    Report {
        now,
        usd_krw: crate::pricing::DEFAULT_USD_KRW,
        today,
        days,
        tools,
        daily,
        heat,
        models,
        sessions,
        first_ts,
        limits: c.limits,
        agy_quota_status: c.agy_quota_status,
        agy_third_party_limits: c.agy_third_party_limits,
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
    let Some((start, sum)) = cur else {
        return Block::default();
    };
    peak = peak.max(sum);
    let active = now < start + BLOCK_SECS;
    Block {
        tokens: if active { sum } else { 0 },
        start,
        active,
        peak,
    }
}

pub fn to_json(r: &Report) -> serde_json::Value {
    use serde_json::json;
    let u = |u: &Usage, c: Cost| {
        json!({ "total": u.total(), "input": u.input, "output": u.output,
                "cache_read": u.cache_read, "cache_write": u.cache_write,
                "cost_usd": c.cost_usd, "unpriced_tokens": c.unpriced_tokens })
    };
    let window = |w: Option<WindowStats>| {
        w.map(|w| json!({
        "used_percent": w.used_percent, "window_minutes": w.window_minutes, "resets_at": w.resets_at,
        "tokens": w.tokens, "remaining_tokens_estimate": w.remaining_tokens, "eta_minutes": w.eta_minutes,
    }))
    };
    let limits: [Option<serde_json::Value>; 3] = std::array::from_fn(|i| {
        r.limits[i].map(|snapshot| json!({
        "observed_at": snapshot.ts, "primary": window(r.tools[i].windows[0]), "secondary": window(r.tools[i].windows[1]),
    }))
    });
    let mut tools = serde_json::Map::new();
    for t in Tool::ALL {
        let s = &r.tools[t.idx()];
        tools.insert(
            t.key().into(),
            json!({
                "found": r.sources[t.idx()].found,
                "files": r.sources[t.idx()].files,
                "today": u(&s.today, s.today_cost), "yesterday": u(&s.yesterday, s.yesterday_cost), "last_7_days": u(&s.week, s.week_cost),
                "last_30_days": u(&s.month, s.month_cost), "all_time": u(&s.all, s.all_cost),
                "range": u(&s.range, s.range_cost), "sessions_in_range": s.sessions_range,
                "live_sessions": s.live,
                "tokens_per_minute": { "1m": s.rate[0], "5m": s.rate[1], "15m": s.rate[2] },
                "last_60_minutes": s.minutes.as_slice(), "rate_limits": limits[t.idx()],
                "block_5h": { "active": s.block.active, "tokens": s.block.tokens,
                              "start": s.block.start, "peak": s.block.peak },
            }),
        );
    }
    tools["agy"].as_object_mut().unwrap().extend([
        ("quota_status".into(), json!(r.agy_quota_status)),
        (
            "third_party_rate_limits".into(),
            json!(r.agy_third_party_limits.map(|s| json!({
                "observed_at": s.ts,
                "primary": window(s.primary.and_then(|w| WindowStats::new(w, r.now))),
                "secondary": window(s.secondary.and_then(|w| WindowStats::new(w, r.now))),
            }))),
        ),
    ]);
    let mut totals = serde_json::Map::new();
    for (key, select) in [
        (
            "today",
            (|s: &ToolStats| (s.today, s.today_cost)) as fn(&ToolStats) -> (Usage, Cost),
        ),
        ("yesterday", |s: &ToolStats| (s.yesterday, s.yesterday_cost)),
        ("last_7_days", |s: &ToolStats| (s.week, s.week_cost)),
        ("last_30_days", |s: &ToolStats| (s.month, s.month_cost)),
        ("all_time", |s: &ToolStats| (s.all, s.all_cost)),
    ] {
        let (tokens, usd) = r
            .tools
            .iter()
            .map(select)
            .fold((0u64, 0.0), |(tokens, usd), (u, c)| {
                (tokens.saturating_add(u.total()), usd + c.cost_usd)
            });
        totals.insert(
            key.into(),
            json!({"tokens": tokens, "cost_usd": usd, "cost_krw": usd * r.usd_krw}),
        );
    }
    json!({
        "pricing": {"usd_krw": r.usd_krw, "basis": "api_list_price"},
        "totals": totals,
        "sessions": r.sessions.iter().map(|s| json!({"tool": s.tool.key(), "session": &*s.session, "project": s.project.as_deref(), "model": &*s.model, "first": s.first, "last": s.last, "usage": {"total": s.usage.total(), "input": s.usage.input, "output": s.usage.output, "cache_read": s.usage.cache_read, "cache_write": s.usage.cache_write}, "cost_usd": s.cost_usd})).collect::<Vec<_>>(),
        "generated_at": r.now,
        "range_days": r.days,
        "first_event_at": r.first_ts,
        "tools": tools,
        "codex_rate_limits": limits[Tool::Codex.idx()],
        "daily": r.daily.iter().map(|(d, v)| json!({
            "date": d.to_string(), "claude": v[0], "codex": v[1], "agy": v[2] })).collect::<Vec<_>>(),
        "models": r.models.iter().map(|m| json!({
            "tool": m.tool.key(), "model": &*m.model, "tokens": m.tokens, "sessions": m.sessions, "cost_usd": m.cost_usd })).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Event;

    fn event(tool: Tool, ts: i64, tokens: u64) -> Event {
        Event {
            tool,
            ts,
            fast: false,
            model: Arc::from("model"),
            session: Arc::from("session"),
            project: None,
            usage: Usage {
                input: tokens,
                ..Usage::default()
            },
        }
    }

    #[test]
    fn costs_follow_periods_and_unpriced_tokens_remain_visible() {
        let now = Local
            .with_ymd_and_hms(2026, 11, 30, 12, 0, 0)
            .single()
            .unwrap()
            .timestamp();
        let mut c = Collected::default();
        for tool in Tool::ALL {
            for (age, model) in [
                (0, "claude-opus-5-5"),
                (1, "claude-opus-5-5"),
                (6, "unknown"),
                (29, "claude-opus-5-5"),
                (31, "claude-opus-5-5"),
            ] {
                let mut e = event(tool, now - age * 86400, 1_000_000);
                e.model = Arc::from(model);
                c.events.push(e);
            }
        }
        let r = build(&c, 7, now);
        for s in &r.tools {
            assert_eq!(s.today_cost.cost_usd, 4.0);
            assert_eq!(s.yesterday_cost.cost_usd, 4.0);
            assert_eq!(s.week_cost.cost_usd, 8.0);
            assert_eq!(s.week_cost.unpriced_tokens, 1_000_000);
            assert_eq!(s.month_cost.cost_usd, 12.0);
            assert_eq!(s.all_cost.cost_usd, 16.0);
            assert_eq!(s.range_cost.cost_usd, 8.0);
        }
        assert!(
            r.models
                .iter()
                .find(|m| &*m.model == "unknown")
                .unwrap()
                .cost_usd
                .is_none()
        );
        let json = to_json(&r);
        assert_eq!(json["totals"]["today"]["cost_usd"], 12.0);
        assert_eq!(json["totals"]["last_7_days"]["cost_usd"], 24.0);
        assert_eq!(
            json["tools"]["agy"]["last_7_days"]["unpriced_tokens"],
            1_000_000
        );
    }

    #[test]
    fn official_windows_sum_only_their_tool_and_include_the_start() {
        let now = Local
            .with_ymd_and_hms(2026, 11, 28, 12, 0, 0)
            .single()
            .unwrap()
            .timestamp();
        let primary_end = now + 1800;
        let secondary_end = now + 86400;
        let primary_start = primary_end - 300 * 60;
        let secondary_start = secondary_end - 10080 * 60;
        let snapshot = Some(RateSnapshot {
            ts: now - 10,
            primary: Some(RateWindow {
                used_percent: 50.0,
                window_minutes: 300,
                resets_at: Some(primary_end),
            }),
            secondary: Some(RateWindow {
                used_percent: 25.0,
                window_minutes: 10080,
                resets_at: Some(secondary_end),
            }),
        });
        let mut c = Collected {
            limits: [snapshot, snapshot, None],
            ..Collected::default()
        };
        for tool in [Tool::Claude, Tool::Codex] {
            for (ts, tokens) in [
                (primary_start - 1, 10),
                (primary_start, 100),
                (now - 10, 900),
                (now - 300, 50),
                (secondary_start, 2000),
                (secondary_start - 1, 4000),
                (now + 1, 999),
            ] {
                c.events.push(event(tool, ts, tokens));
            }
        }
        c.events.push(event(Tool::Agy, now - 1, 9999));
        let r = build(&c, 1, now);
        for tool in [Tool::Claude, Tool::Codex] {
            let s = &r.tools[tool.idx()];
            let primary = s.windows[0].unwrap();
            let secondary = s.windows[1].unwrap();
            assert_eq!(primary.tokens, Some(1050));
            assert_eq!(secondary.tokens, Some(3060));
            assert_eq!(primary.remaining_tokens, Some(1050.0));
            assert_eq!(secondary.remaining_tokens, Some(9180.0));
            assert_eq!(s.rate[1], 180.0);
            assert_eq!(primary.eta_minutes, Some(1050.0 / 180.0));
            assert_eq!(secondary.eta_minutes, Some(51.0));
        }
        assert!(r.tools[Tool::Agy.idx()].windows.iter().all(Option::is_none));
        let json = to_json(&r);
        assert_eq!(
            json["tools"]["claude"]["rate_limits"]["primary"]["tokens"],
            1050
        );
        assert!(json["tools"]["agy"]["rate_limits"].is_null());
    }

    #[test]
    fn estimates_require_one_percent_and_a_rate_and_expired_windows_reset() {
        let now = Local::now().timestamp();
        let window = |used_percent, resets_at| RateWindow {
            used_percent,
            window_minutes: 300,
            resets_at,
        };
        let mut c = Collected {
            events: vec![event(Tool::Claude, now - 10, 100)],
            limits: [
                Some(RateSnapshot {
                    ts: now,
                    primary: Some(window(0.99, Some(now + 60))),
                    secondary: Some(window(1.0, Some(now + 60))),
                }),
                None,
                None,
            ],
            ..Collected::default()
        };
        let s = &build(&c, 7, now).tools[0];
        assert_eq!(s.windows[0].unwrap().remaining_tokens, None);
        assert_eq!(s.windows[1].unwrap().remaining_tokens, Some(9900.0));
        assert_eq!(s.windows[1].unwrap().eta_minutes, Some(495.0));

        c.limits[0].as_mut().unwrap().primary = Some(window(100.0, Some(now)));
        c.limits[0].as_mut().unwrap().secondary = Some(window(99.0, Some(now - 1)));
        let r = build(&c, 7, now);
        for w in r.tools[0].windows.iter().flatten() {
            assert_eq!(w.used_percent, 0.0);
            assert_eq!(w.tokens, Some(0));
            assert_eq!(w.remaining_tokens, None);
            assert_eq!(w.eta_minutes, None);
        }
        assert_eq!(
            to_json(&r)["tools"]["claude"]["rate_limits"]["primary"]["used_percent"],
            0.0
        );

        c.limits[0].as_mut().unwrap().primary = Some(window(50.0, Some(now + 3600)));
        c.limits[0].as_mut().unwrap().secondary = Some(window(99.0, None));
        c.events[0].ts = now - 301;
        let r = build(&c, 7, now);
        assert_eq!(r.tools[0].windows[0].unwrap().remaining_tokens, Some(100.0));
        assert_eq!(r.tools[0].windows[0].unwrap().eta_minutes, None);
        assert_eq!(r.tools[0].windows[1].unwrap().tokens, None);
        assert_eq!(r.tools[0].windows[1].unwrap().remaining_tokens, None);
    }

    #[test]
    fn use_that_happened_only_elsewhere_gives_no_estimate_instead_of_zero() {
        let now = Local::now().timestamp();
        let window = |window_minutes| {
            Some(RateWindow {
                used_percent: 10.0,
                window_minutes,
                resets_at: Some(now + 60),
            })
        };
        let c = Collected {
            events: vec![event(Tool::Codex, now - 3600, 100)],
            limits: [
                None,
                Some(RateSnapshot {
                    ts: now,
                    primary: window(30),
                    secondary: window(300),
                }),
                None,
            ],
            ..Collected::default()
        };
        let [primary, secondary] = build(&c, 7, now).tools[1].windows.map(Option::unwrap);
        assert_eq!(primary.tokens, Some(0));
        assert_eq!(primary.remaining_tokens, None);
        assert_eq!(secondary.remaining_tokens, Some(900.0));
    }

    #[test]
    fn minute_series_covers_the_entire_hour_and_yesterday_is_a_local_day() {
        let now = Local
            .with_ymd_and_hms(2026, 11, 28, 12, 0, 0)
            .single()
            .unwrap()
            .timestamp();
        let mut c = Collected::default();
        for tool in Tool::ALL {
            for (ago, tokens) in [
                (0, 1),
                (59, 2),
                (60, 4),
                (3599, 8),
                (3600, 16),
                (86400, 32),
                (-1, 64),
            ] {
                c.events.push(event(tool, now - ago, tokens));
            }
        }
        let r = build(&c, 7, now);
        for s in &r.tools {
            assert_eq!(s.minutes.len(), 60);
            assert_eq!(s.minutes[59], 3);
            assert_eq!(s.minutes[58], 4);
            assert_eq!(s.minutes[0], 8);
            assert_eq!(s.minutes.iter().sum::<u64>(), 15);
            assert_eq!(s.today.total(), 31);
            assert_eq!(s.yesterday.total(), 32);
        }
        assert_eq!(
            to_json(&r)["tools"]["codex"]["last_60_minutes"]
                .as_array()
                .unwrap()
                .len(),
            60
        );
    }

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
            fast: false,
            ts: now - ago,
            model: Arc::from("m"),
            session: Arc::from(session),
            project: Some(Arc::from("p")),
            usage: Usage {
                input: tokens,
                ..Usage::default()
            },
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
