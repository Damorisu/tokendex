use crate::model::{Event, Tool};
use chrono::{TimeZone, Utc};

pub const DEFAULT_USD_KRW: f64 = 1335.4;

struct Price {
    model: &'static str,
    from: &'static str,
    rates: [f64; 5],
    threshold: u64,
    over: [f64; 5],
}

const PRICES: &[Price] = &[
    Price {
        model: "claude-fable-5-2",
        from: "-",
        rates: [8.0, 0.2, 10.0, 16.0, 40.0],
        threshold: 0,
        over: [0.0, 0.0, 0.0, 0.0, 0.0],
    },
    Price {
        model: "claude-mythos-5-2",
        from: "-",
        rates: [8.0, 0.2, 10.0, 16.0, 40.0],
        threshold: 0,
        over: [0.0, 0.0, 0.0, 0.0, 0.0],
    },
    Price {
        model: "claude-fable-5-1",
        from: "-",
        rates: [10.0, 0.25, 12.5, 20.0, 50.0],
        threshold: 0,
        over: [0.0, 0.0, 0.0, 0.0, 0.0],
    },
    Price {
        model: "claude-mythos-5-1",
        from: "-",
        rates: [10.0, 0.25, 12.5, 20.0, 50.0],
        threshold: 0,
        over: [0.0, 0.0, 0.0, 0.0, 0.0],
    },
    Price {
        model: "claude-fable-5",
        from: "-",
        rates: [10.0, 1.0, 12.5, 20.0, 50.0],
        threshold: 0,
        over: [0.0, 0.0, 0.0, 0.0, 0.0],
    },
    Price {
        model: "claude-opus-5-6",
        from: "-",
        rates: [4.0, 0.2, 5.0, 8.0, 20.0],
        threshold: 0,
        over: [0.0, 0.0, 0.0, 0.0, 0.0],
    },
    Price {
        model: "claude-opus-5-5",
        from: "-",
        rates: [4.0, 0.2, 5.0, 8.0, 20.0],
        threshold: 0,
        over: [0.0, 0.0, 0.0, 0.0, 0.0],
    },
    Price {
        model: "claude-opus-5",
        from: "-",
        rates: [5.0, 0.5, 6.25, 10.0, 25.0],
        threshold: 0,
        over: [0.0, 0.0, 0.0, 0.0, 0.0],
    },
    Price {
        model: "claude-opus-4-8",
        from: "-",
        rates: [5.0, 0.5, 6.25, 10.0, 25.0],
        threshold: 0,
        over: [0.0, 0.0, 0.0, 0.0, 0.0],
    },
    Price {
        model: "claude-opus-4-7",
        from: "-",
        rates: [5.0, 0.5, 6.25, 10.0, 25.0],
        threshold: 0,
        over: [0.0, 0.0, 0.0, 0.0, 0.0],
    },
    Price {
        model: "claude-opus-4-6",
        from: "-",
        rates: [5.0, 0.5, 6.25, 10.0, 25.0],
        threshold: 0,
        over: [0.0, 0.0, 0.0, 0.0, 0.0],
    },
    Price {
        model: "claude-sonnet-5-6",
        from: "-",
        rates: [2.0, 0.1, 2.5, 4.0, 10.0],
        threshold: 0,
        over: [0.0, 0.0, 0.0, 0.0, 0.0],
    },
    Price {
        model: "claude-sonnet-5-5",
        from: "-",
        rates: [2.0, 0.1, 2.5, 4.0, 10.0],
        threshold: 0,
        over: [0.0, 0.0, 0.0, 0.0, 0.0],
    },
    Price {
        model: "claude-sonnet-5",
        from: "-",
        rates: [2.0, 0.2, 2.5, 4.0, 10.0],
        threshold: 0,
        over: [0.0, 0.0, 0.0, 0.0, 0.0],
    },
    Price {
        model: "claude-sonnet-4-6",
        from: "-",
        rates: [3.0, 0.3, 3.75, 6.0, 15.0],
        threshold: 0,
        over: [0.0, 0.0, 0.0, 0.0, 0.0],
    },
    Price {
        model: "claude-haiku-5-5",
        from: "-",
        rates: [0.1, 0.01, 0.125, 0.2, 0.5],
        threshold: 100000,
        over: [0.5, 0.05, 0.625, 1.0, 2.5],
    },
    Price {
        model: "claude-haiku-4-5",
        from: "-",
        rates: [1.0, 0.1, 1.25, 2.0, 5.0],
        threshold: 0,
        over: [0.0, 0.0, 0.0, 0.0, 0.0],
    },
    Price {
        model: "gpt-6.3-astra",
        from: "-",
        rates: [8.0, 0.4, 10.0, 10.0, 40.0],
        threshold: 272000,
        over: [16.0, 0.8, 20.0, 20.0, 60.0],
    },
    Price {
        model: "gpt-6.2-astra",
        from: "-",
        rates: [8.0, 0.4, 10.0, 10.0, 40.0],
        threshold: 272000,
        over: [16.0, 0.8, 20.0, 20.0, 60.0],
    },
    Price {
        model: "gpt-6.2-sol",
        from: "-",
        rates: [2.0, 0.1, 2.5, 2.5, 10.0],
        threshold: 272000,
        over: [4.0, 0.2, 5.0, 5.0, 15.0],
    },
    Price {
        model: "gpt-6.1-sol",
        from: "-",
        rates: [2.0, 0.1, 2.5, 2.5, 10.0],
        threshold: 272000,
        over: [4.0, 0.2, 5.0, 5.0, 15.0],
    },
    Price {
        model: "gpt-6.1-terra",
        from: "-",
        rates: [1.0, 0.05, 1.25, 1.25, 5.0],
        threshold: 272000,
        over: [2.0, 0.1, 2.5, 2.5, 7.5],
    },
    Price {
        model: "gpt-6-astra",
        from: "-",
        rates: [10.0, 1.0, 12.5, 12.5, 50.0],
        threshold: 272000,
        over: [20.0, 2.0, 25.0, 25.0, 75.0],
    },
    Price {
        model: "gpt-6-sol",
        from: "-",
        rates: [2.0, 0.2, 2.5, 2.5, 10.0],
        threshold: 272000,
        over: [4.0, 0.4, 5.0, 5.0, 15.0],
    },
    Price {
        model: "gpt-6-luna",
        from: "-",
        rates: [0.1, 0.01, 0.125, 0.125, 0.5],
        threshold: 272000,
        over: [0.2, 0.02, 0.25, 0.25, 0.75],
    },
    Price {
        model: "gpt-5.6-sol",
        from: "-",
        rates: [4.0, 0.4, 5.0, 5.0, 20.0],
        threshold: 272000,
        over: [8.0, 0.8, 10.0, 10.0, 30.0],
    },
    Price {
        model: "gpt-5.6-sol",
        from: "2026-12-25",
        rates: [5.0, 0.5, 6.25, 6.25, 30.0],
        threshold: 272000,
        over: [10.0, 1.0, 12.5, 12.5, 45.0],
    },
    Price {
        model: "gpt-5.6-terra",
        from: "-",
        rates: [2.0, 0.2, 2.5, 2.5, 12.0],
        threshold: 272000,
        over: [4.0, 0.4, 5.0, 5.0, 18.0],
    },
    Price {
        model: "gpt-5.6-luna",
        from: "-",
        rates: [0.2, 0.02, 0.25, 0.25, 1.2],
        threshold: 272000,
        over: [0.4, 0.04, 0.5, 0.5, 1.8],
    },
    Price {
        model: "gpt-5.4",
        from: "-",
        rates: [2.5, 0.25, 2.5, 2.5, 15.0],
        threshold: 272000,
        over: [5.0, 0.5, 5.0, 5.0, 22.5],
    },
    Price {
        model: "gpt-5.4-mini",
        from: "-",
        rates: [0.75, 0.075, 0.75, 0.75, 4.5],
        threshold: 0,
        over: [0.0, 0.0, 0.0, 0.0, 0.0],
    },
    Price {
        model: "gpt-5.3-codex",
        from: "-",
        rates: [1.75, 0.175, 1.75, 1.75, 14.0],
        threshold: 0,
        over: [0.0, 0.0, 0.0, 0.0, 0.0],
    },
    Price {
        model: "gemini-4-argon",
        from: "-",
        rates: [2.0, 0.1, 2.0, 2.0, 10.0],
        threshold: 0,
        over: [0.0, 0.0, 0.0, 0.0, 0.0],
    },
    Price {
        model: "gemini-4-argon",
        from: "2026-12-01",
        rates: [4.0, 0.2, 4.0, 4.0, 20.0],
        threshold: 0,
        over: [0.0, 0.0, 0.0, 0.0, 0.0],
    },
    Price {
        model: "gemini-4-carbon",
        from: "-",
        rates: [2.0, 0.1, 2.0, 2.0, 10.0],
        threshold: 0,
        over: [0.0, 0.0, 0.0, 0.0, 0.0],
    },
    Price {
        model: "gemini-4-carbon",
        from: "2026-12-01",
        rates: [4.0, 0.2, 4.0, 4.0, 20.0],
        threshold: 0,
        over: [0.0, 0.0, 0.0, 0.0, 0.0],
    },
    Price {
        model: "gemini-4-argon-c",
        from: "-",
        rates: [2.0, 0.1, 2.0, 2.0, 10.0],
        threshold: 0,
        over: [0.0, 0.0, 0.0, 0.0, 0.0],
    },
    Price {
        model: "gemini-4-argon-c",
        from: "2026-12-01",
        rates: [4.0, 0.2, 4.0, 4.0, 20.0],
        threshold: 0,
        over: [0.0, 0.0, 0.0, 0.0, 0.0],
    },
    Price {
        model: "gemini-4-neon",
        from: "-",
        rates: [3.0, 0.15, 3.0, 3.0, 15.0],
        threshold: 0,
        over: [0.0, 0.0, 0.0, 0.0, 0.0],
    },
    Price {
        model: "gemini-4-hydrogen",
        from: "-",
        rates: [1.5, 0.075, 1.5, 1.5, 7.5],
        threshold: 0,
        over: [0.0, 0.0, 0.0, 0.0, 0.0],
    },
    Price {
        model: "gemini-3.8-flash",
        from: "-",
        rates: [0.75, 0.075, 0.75, 0.75, 3.75],
        threshold: 0,
        over: [0.0, 0.0, 0.0, 0.0, 0.0],
    },
    Price {
        model: "gemini-3.8-flash",
        from: "2027-01-01",
        rates: [1.5, 0.15, 1.5, 1.5, 7.5],
        threshold: 0,
        over: [0.0, 0.0, 0.0, 0.0, 0.0],
    },
    Price {
        model: "gemini-3.8-flash-n",
        from: "-",
        rates: [0.75, 0.075, 0.75, 0.75, 3.75],
        threshold: 0,
        over: [0.0, 0.0, 0.0, 0.0, 0.0],
    },
    Price {
        model: "gemini-3.8-flash-n",
        from: "2027-01-01",
        rates: [1.5, 0.15, 1.5, 1.5, 7.5],
        threshold: 0,
        over: [0.0, 0.0, 0.0, 0.0, 0.0],
    },
    Price {
        model: "gemini-3.7-flash-control",
        from: "-",
        rates: [0.75, 0.075, 0.75, 0.75, 3.75],
        threshold: 0,
        over: [0.0, 0.0, 0.0, 0.0, 0.0],
    },
    Price {
        model: "gemini-3.7-flash-control",
        from: "2027-01-01",
        rates: [1.5, 0.15, 1.5, 1.5, 7.5],
        threshold: 0,
        over: [0.0, 0.0, 0.0, 0.0, 0.0],
    },
];

fn matches(model: &str, key: &str) -> bool {
    if model == key {
        return true;
    }
    let Some(suffix) = model.strip_prefix(key).and_then(|s| s.strip_prefix('-')) else {
        return false;
    };
    let compact = suffix.len() == 8 && suffix.bytes().all(|b| b.is_ascii_digit());
    let dashed = suffix.len() == 10
        && suffix.bytes().enumerate().all(|(i, b)| {
            if i == 4 || i == 7 {
                b == b'-'
            } else {
                b.is_ascii_digit()
            }
        });
    compact || dashed
}

fn lookup(model: &str, ts: i64) -> Option<&'static Price> {
    let model = model.to_ascii_lowercase();
    let date = Utc
        .timestamp_opt(ts, 0)
        .single()?
        .format("%Y-%m-%d")
        .to_string();
    let find = |name: &str| {
        PRICES
            .iter()
            .filter(|p| matches(name, p.model) && (p.from == "-" || p.from <= date.as_str()))
            .max_by_key(|p| (p.model.len(), p.from))
    };
    find(&model).or_else(|| {
        let (base, effort) = model.rsplit_once('-')?;
        ["low", "medium", "high", "xhigh", "max"]
            .contains(&effort)
            .then(|| find(base))
            .flatten()
    })
}

pub fn cost(event: &Event) -> Option<f64> {
    let p = lookup(&event.model, event.ts)?;
    let u = event.usage;
    let prompt = u
        .input
        .saturating_add(u.cache_read)
        .saturating_add(u.cache_write);
    let rates = if p.threshold > 0 && prompt > p.threshold {
        p.over
    } else {
        p.rates
    };
    let hour = if event.tool == Tool::Claude {
        u.cache_write_1h.min(u.cache_write)
    } else {
        0
    };
    let counts = [u.input, u.cache_read, u.cache_write - hour, hour, u.output];
    let value: f64 = counts
        .into_iter()
        .zip(rates)
        .map(|(n, rate)| n as f64 * rate / 1_000_000.0)
        .sum();
    Some(
        value
            * if event.tool == Tool::Claude && event.fast {
                2.0
            } else {
                1.0
            },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Usage;
    use std::sync::Arc;

    fn event(model: &str) -> Event {
        Event {
            tool: Tool::Claude,
            ts: 1795996800,
            model: Arc::from(model),
            session: Arc::from("s"),
            project: None,
            usage: Usage::default(),
            fast: false,
        }
    }

    #[test]
    fn matching_is_exact_with_dates_and_effort_only() {
        for (name, key) in [
            ("GPT-5.4-mini", "gpt-5.4-mini"),
            ("gpt-5.4-20261130", "gpt-5.4"),
            ("gpt-5.4-2026-11-30", "gpt-5.4"),
            ("claude-opus-5-5-high", "claude-opus-5-5"),
        ] {
            assert_eq!(lookup(name, event(name).ts).unwrap().model, key);
        }
        for name in [
            "gpt-5.4-mini-extra",
            "claude-opus-5-7",
            "codex-auto-review",
            "unknown",
        ] {
            assert!(lookup(name, event(name).ts).is_none());
        }
    }

    #[test]
    fn tiers_apply_to_the_whole_event_only_above_the_boundary() {
        let mut e = event("claude-haiku-5-5");
        e.usage.input = 100000;
        assert_eq!(cost(&e), Some(0.01));
        e.usage.cache_read = 1;
        assert!((cost(&e).unwrap() - 0.05000005).abs() < 1e-12);
    }

    #[test]
    fn ttl_and_fast_apply_to_all_event_prices() {
        let mut e = event("claude-opus-5-5");
        e.usage = Usage {
            input: 1_000_000,
            output: 1_000_000,
            cache_read: 1_000_000,
            cache_write: 2_000_000,
            cache_write_1h: 1_000_000,
        };
        assert_eq!(cost(&e), Some(37.2));
        e.fast = true;
        assert_eq!(cost(&e), Some(74.4));
        e.tool = Tool::Agy;
        assert_eq!(cost(&e), Some(34.2));
    }

    #[test]
    fn prices_change_on_the_utc_effective_date() {
        for (model, month, day, old, new) in [
            ("gemini-4-argon", 11, 30, 2.0, 4.0),
            ("gpt-5.6-sol", 12, 24, 4.0, 5.0),
        ] {
            let last = Utc.with_ymd_and_hms(2026, month, day, 23, 59, 59);
            let last = last.unwrap().timestamp();
            assert_eq!(lookup(model, last).unwrap().rates[0], old);
            assert_eq!(lookup(model, last + 1).unwrap().rates[0], new);
        }
    }
}
