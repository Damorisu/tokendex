//! Synthetic public examples. This module never reads logs or runs commands.

use crate::model::{
    AgyQuotaStatus, Collected, Event, RateSnapshot, RateWindow, SourceInfo, Tool, Usage,
};
use chrono::{Datelike, Duration, Local, TimeZone};
use std::sync::Arc;

const SEED: u64 = 0x746f_6b65_6e64_6578;
const PROJECTS: [&str; 5] = [
    "webapp",
    "api-server",
    "docs-site",
    "ml-pipeline",
    "infra-scripts",
];
const MODELS: [[&str; 2]; 3] = [
    ["claude-opus-5-5", "claude-sonnet-5-5"],
    ["gpt-6.1-sol", "gpt-6.1-terra"],
    ["gemini-4-neon", "gemini-4-argon"],
];
const LIVE_RATE: [u64; 2] = [320, 250];

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        // SplitMix64, with an explicit seed rather than process randomness.
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut n = self.0;
        n = (n ^ (n >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        n = (n ^ (n >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        n ^ (n >> 31)
    }
}

fn usage(tool: Tool, tokens: u64) -> Usage {
    let (input, output, write) = match tool {
        Tool::Claude => (20, 8, 12),
        Tool::Codex => (25, 10, 0),
        Tool::Agy => (35, 15, 0),
    };
    let input = tokens * input / 100;
    let output = tokens * output / 100;
    let cache_write = tokens * write / 100;
    Usage {
        input,
        output,
        cache_write,
        cache_read: tokens - input - output - cache_write,
    }
}

fn recent_event(tool: Tool, ts: i64, tokens: u64) -> Event {
    Event {
        tool,
        ts,
        model: Arc::from(MODELS[tool.idx()][0]),
        session: Arc::from(["demo-claude-live", "demo-codex-live", "demo-agy-recent"][tool.idx()]),
        project: Some(Arc::from(PROJECTS[[0, 1, 3][tool.idx()]])),
        usage: usage(tool, tokens),
    }
}

fn limits(now: i64, primary: f64, secondary: f64, reset_5h: i64, reset_week: i64) -> RateSnapshot {
    RateSnapshot {
        ts: now,
        primary: Some(RateWindow {
            used_percent: primary,
            window_minutes: 300,
            resets_at: Some(now + reset_5h),
        }),
        secondary: Some(RateWindow {
            used_percent: secondary,
            window_minutes: 7 * 24 * 60,
            resets_at: Some(now + reset_week),
        }),
    }
}

/// The same clock value produces the same complete dataset, including identities.
pub fn collect(now: i64) -> Collected {
    let today = Local
        .timestamp_opt(now, 0)
        .single()
        .expect("valid demo clock")
        .date_naive();
    let minute = now.div_euclid(60) * 60;
    let recent_start = minute - 59 * 60;
    let mut random = Random(SEED);
    let mut events = Vec::new();
    for age in (0..21).rev() {
        let date = today - Duration::days(age);
        let day_scale = 70 + random.next() % 71;
        let weekend = if date.weekday().number_from_monday() >= 6 {
            70
        } else {
            100
        };
        for slot in 0..96 {
            let hour = slot / 4;
            let activity = match hour {
                0..=6 => 1,
                7..=9 => 3,
                10..=12 => 8,
                13..=17 => 10,
                18..=22 => 7,
                _ => 2,
            };
            let ts = date
                .and_hms_opt(hour, slot % 4 * 15, 0)
                .unwrap()
                .and_local_timezone(Local)
                .earliest()
                .map(|dt| dt.timestamp());
            for tool in Tool::ALL {
                let jitter = 65 + random.next() % 71;
                let Some(ts) = ts.filter(|ts| *ts < recent_start) else {
                    continue;
                };
                let block = hour as usize / 6;
                let identity = age as usize * 3 + tool.idx() + block;
                let tokens =
                    6_000 * activity * day_scale * jitter * weekend * [12, 10, 7][tool.idx()]
                        / 10_000_000;
                events.push(Event {
                    tool,
                    ts,
                    model: Arc::from(MODELS[tool.idx()][identity % 2]),
                    session: Arc::from(format!("demo-{}-{date}-{block}", tool.key())),
                    project: Some(Arc::from(PROJECTS[identity % PROJECTS.len()])),
                    usage: usage(tool, tokens),
                });
            }
        }
    }
    for age in (0..60).rev() {
        let ts = minute - age * 60;
        let mut random = Random(SEED ^ ts as u64);
        for tool in Tool::ALL {
            // agy's latest event is three minutes old: exactly two live sessions.
            if tool == Tool::Agy && age < 3 {
                continue;
            }
            let tokens = (12_000 + random.next() % 20_000) * [12, 10, 7][tool.idx()] / 10;
            let (ts, tokens) = if age == 0 {
                (now, tokens * (now - minute + 1) as u64 / 60)
            } else {
                (ts, tokens)
            };
            events.push(recent_event(tool, ts, tokens));
        }
    }
    Collected {
        events,
        limits: [
            Some(limits(
                now,
                62.0,
                41.0,
                2 * 3600 + 17 * 60,
                2 * 86400 + 14 * 3600,
            )),
            Some(limits(
                now,
                35.0,
                58.0,
                3 * 3600 + 24 * 60,
                4 * 86400 + 6 * 3600,
            )),
            Some(limits(
                now,
                18.0,
                6.0,
                4 * 3600 + 8 * 60,
                6 * 86400 + 2 * 3600,
            )),
        ],
        agy_quota_status: AgyQuotaStatus::Ready,
        agy_third_party_limits: Some(limits(now, 0.0, 0.0, 4 * 3600, 6 * 86400)),
        sources: [SourceInfo {
            found: true,
            files: 0,
        }; 3],
    }
}

/// A live demo keeps its initial history and adds usage on every refresh.
pub struct Demo {
    now: i64,
    data: Collected,
}

impl Demo {
    pub fn new(now: i64) -> Self {
        Self {
            now,
            data: collect(now),
        }
    }

    pub fn refresh(&mut self, now: i64) -> bool {
        if now <= self.now {
            return false;
        }
        let elapsed = (now - self.now) as u64;
        for tool in [Tool::Claude, Tool::Codex] {
            self.data
                .events
                .push(recent_event(tool, now, LIVE_RATE[tool.idx()] * elapsed));
        }
        self.now = now;
        true
    }

    pub fn collect(&self) -> Collected {
        self.data.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stats;
    use std::collections::HashSet;

    fn clock(hour: u32) -> i64 {
        Local
            .with_ymd_and_hms(2026, 11, 28, hour, 0, 31)
            .earliest()
            .unwrap()
            .timestamp()
    }

    #[test]
    fn same_now_produces_identical_data() {
        for hour in [0, 13, 23] {
            assert_eq!(collect(clock(hour)), collect(clock(hour)));
        }
    }

    #[test]
    fn history_has_21_varied_days_public_names_and_daytime_peaks() {
        let now = clock(23);
        let data = collect(now);
        let report = stats::build(&data, 30, now);
        let days: Vec<_> = report
            .daily
            .iter()
            .filter(|(_, tokens)| tokens.iter().sum::<u64>() > 0)
            .collect();
        assert_eq!(days.len(), 21);
        assert!(
            days.iter()
                .all(|(_, tokens)| tokens.iter().all(|tokens| *tokens > 0))
        );
        assert!(
            days.iter()
                .map(|(_, tokens)| *tokens)
                .collect::<HashSet<_>>()
                .len()
                > 15
        );
        let mut hourly = [0; 24];
        for event in &data.events {
            use chrono::Timelike;
            hourly[Local.timestamp_opt(event.ts, 0).unwrap().hour() as usize] +=
                event.usage.total();
            assert!(event.ts <= now);
            assert!(PROJECTS.contains(&event.project.as_deref().unwrap()));
            assert!(MODELS[event.tool.idx()].contains(&event.model.as_ref()));
        }
        assert!(hourly[10..23].iter().sum::<u64>() > hourly[..7].iter().sum::<u64>() * 4);
        assert_eq!(report.models.len(), 6);
        assert_eq!(
            data.events
                .iter()
                .filter_map(|e| e.project.clone())
                .collect::<HashSet<_>>()
                .len(),
            5
        );
    }

    #[test]
    fn recent_activity_has_two_live_sessions_and_requested_limits_even_at_midnight() {
        for hour in [0, 13, 23] {
            let now = clock(hour);
            let data = collect(now);
            let report = stats::build(&data, 30, now);
            assert_eq!(report.tools.iter().map(|s| s.live).sum::<usize>(), 2);
            for (tool, used) in Tool::ALL
                .into_iter()
                .zip([[62.0, 41.0], [35.0, 58.0], [18.0, 6.0]])
            {
                let stats = &report.tools[tool.idx()];
                assert!(stats.minutes.iter().filter(|n| **n > 0).count() >= 57);
                assert!(stats.rate[1] > 0.0);
                for (window, used) in stats.windows.into_iter().zip(used) {
                    let window = window.unwrap();
                    assert_eq!(window.used_percent, used);
                    assert!(window.resets_at.unwrap() > now);
                }
            }
            let third = data.agy_third_party_limits.unwrap();
            assert_eq!(third.primary.unwrap().used_percent, 0.0);
            assert_eq!(third.secondary.unwrap().used_percent, 0.0);
            assert_eq!(data.agy_quota_status, AgyQuotaStatus::Ready);
        }
    }

    #[test]
    fn live_refresh_adds_usage_without_changing_history_or_inventing_sessions() {
        let now = clock(13);
        let mut demo = Demo::new(now);
        let before = demo.collect();
        assert!(!demo.refresh(now));
        assert_eq!(demo.collect(), before);
        assert!(demo.refresh(now + 2));
        let after = demo.collect();
        assert!(after.events.starts_with(&before.events));
        let tokens = |data: &Collected| data.events.iter().map(|e| e.usage.total()).sum::<u64>();
        assert_eq!(
            tokens(&after) - tokens(&before),
            LIVE_RATE.iter().sum::<u64>() * 2
        );
        let report = stats::build(&after, 14, now + 2);
        assert_eq!(report.tools.iter().map(|s| s.live).sum::<usize>(), 2);
    }
}
