mod demo;
mod fmt;
mod model;
mod pricing;
mod scan;
mod sources;
mod stats;
mod tui;

use std::io::{IsTerminal, Write};
use std::time::Duration;

const HELP: &str = "\
tokendex — live token usage dashboard for claude, codex and agy

USAGE
  tokendex [options]

OPTIONS
  -r, --refresh <S>   rescan interval in seconds (1–60, default 2)
  -d, --days <N>      initial range: 7, 14, 30, 60 or 90 (default 14)
      --krw-rate <RATE>  KRW per USD (100–10000; TOKENDEX_USD_KRW, default 1335.4)
      --json          print one snapshot as JSON and exit
      --demo          use synthetic data only (no logs, agy or codex commands)
      --once          print one frame as plain text and exit (like top -b)
      --screenshot <FILE.svg>  save one frame as SVG and exit
      --size <WxH>    frame size for --once/--screenshot (default 120x40)
      --view <VIEW>   dashboard or sessions (default dashboard)
      --no-agy-quota  disable agy /usage (also TOKENDEX_NO_AGY_QUOTA=1)
      --no-codex-quota  disable codex app-server (also TOKENDEX_NO_CODEX_QUOTA=1)
  -h, --help          show this help
  -V, --version       show version

KEYS
  q/Esc/Ctrl-C quit · r rescan · ←/→ or [/] range · Tab sessions/dashboard · ? help
  Sessions: t tool filter · s sort · ↑/↓ select · PgUp/PgDn scroll

SOURCES
  claude  ~/.claude/projects/**/*.jsonl          (CLAUDE_CONFIG_DIR)
          ~/.claude/usage.json                 (official 5h / 7d limits)
  codex   ~/.codex/sessions, archived_sessions   (CODEX_HOME)
          codex app-server                     (official limits, every 60s, shared)
  agy     ~/.gemini/antigravity{-cli,-ide,}/conversations/*.db  (read without touching agy's files)
          agy -p /usage --output-format json   (official limits, every 60s, shared)
";

fn die(msg: &str) -> ! {
    eprintln!("tokendex: {msg}");
    std::process::exit(2);
}

fn parse_size(size: &str) -> Option<(u16, u16)> {
    let (width, height) = size.split_once('x')?;
    let (width, height) = (width.parse().ok()?, height.parse().ok()?);
    ((1..=400).contains(&width) && (1..=200).contains(&height)).then_some((width, height))
}

fn frame_size(size: Option<(u16, u16)>) -> (u16, u16) {
    size.unwrap_or_else(|| {
        let (w, h) = terminal_size::terminal_size()
            .map(|(w, h)| (w.0, h.0))
            .unwrap_or((120, 40));
        let env = |k: &str| std::env::var(k).ok()?.parse::<u16>().ok();
        (
            env("COLUMNS").unwrap_or(w).min(400),
            env("LINES").unwrap_or(h).min(200),
        )
    })
}

fn main() {
    let mut krw_rate_arg = None;
    let mut refresh = 2u64;
    let mut days = 14usize;
    let mut json = false;
    let mut demo = false;
    let mut once = false;
    let mut view = tui::View::Dashboard;
    let mut screenshot = None;
    let mut size = None;
    let allowed = |name| std::env::var_os(name).is_none_or(|v| v != "1");
    let mut agy_quota = allowed("TOKENDEX_NO_AGY_QUOTA");
    let mut codex_quota = allowed("TOKENDEX_NO_CODEX_QUOTA");

    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "-h" | "--help" => {
                print!("{HELP}");
                return;
            }
            "-V" | "--version" => {
                println!("tokendex {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            "--krw-rate" => {
                krw_rate_arg = Some(
                    args.next()
                        .unwrap_or_else(|| die("--krw-rate needs a number")),
                );
            }
            "--json" => json = true,
            "--demo" => demo = true,
            "--once" => once = true,
            "--view" => {
                view = match args.next().as_deref() {
                    Some("dashboard") => tui::View::Dashboard,
                    Some("sessions") => tui::View::Sessions,
                    _ => die("--view must be dashboard or sessions"),
                };
            }
            "--screenshot" => {
                screenshot = Some(
                    args.next()
                        .filter(|s| !s.is_empty() && !s.starts_with('-'))
                        .unwrap_or_else(|| die("--screenshot needs an SVG file path")),
                );
            }
            "--size" => {
                size = Some(
                    args.next()
                        .and_then(|s| parse_size(&s))
                        .unwrap_or_else(|| die("--size needs WxH between 1x1 and 400x200")),
                );
            }
            "--no-agy-quota" => agy_quota = false,
            "--no-codex-quota" => codex_quota = false,
            "-r" | "--refresh" => {
                refresh = args
                    .next()
                    .and_then(|v| v.parse().ok())
                    .filter(|s| (1..=60).contains(s))
                    .unwrap_or_else(|| die("--refresh needs seconds between 1 and 60"));
            }
            "-d" | "--days" => {
                days = args
                    .next()
                    .and_then(|v| v.parse().ok())
                    .filter(|d| tui::RANGES.contains(d))
                    .unwrap_or_else(|| die("--days must be 7, 14, 30, 60 or 90"));
            }
            other => die(&format!("unknown option '{other}' (see --help)")),
        }
    }

    let rate_text = krw_rate_arg.or_else(|| {
        (!demo)
            .then(|| std::env::var("TOKENDEX_USD_KRW").ok())
            .flatten()
    });
    let usd_krw = rate_text
        .map(|s| parse_rate(&s).unwrap_or_else(|| die("KRW rate must be between 100 and 10000")))
        .unwrap_or(pricing::DEFAULT_USD_KRW);
    if json && screenshot.is_some() {
        die("--json and --screenshot cannot be combined");
    }
    if size.is_some() && !once && screenshot.is_none() {
        die("--size needs --once or --screenshot");
    }
    if json {
        let now = chrono::Local::now().timestamp();
        let data = scan::Source::once(demo, agy_quota, codex_quota, now);
        let now = if demo {
            now
        } else {
            chrono::Local::now().timestamp()
        };
        let mut report = stats::build(&data, days, now);
        report.usd_krw = usd_krw;
        let text = serde_json::to_string_pretty(&stats::to_json(&report)).unwrap_or_default();
        let _ = writeln!(std::io::stdout(), "{text}");
        return;
    }
    if once || screenshot.is_some() {
        let (w, h) = frame_size(size);
        let opts = tui::Opts {
            usd_krw,
            refresh: Duration::from_secs(refresh),
            days,
            agy_quota,
            codex_quota,
            demo,
            view,
        };
        if let Some(path) = screenshot {
            let svg = tui::screenshot(&opts, w, h);
            std::fs::write(&path, svg)
                .unwrap_or_else(|e| die(&format!("cannot write '{path}': {e}")));
            return;
        }
        let frame = tui::once(&opts, w, h);
        let _ = std::io::stdout().lock().write_all(frame.as_bytes());
        return;
    }
    if !std::io::stdout().is_terminal() {
        die("the dashboard needs a terminal; use --json for scripts");
    }
    if let Err(e) = tui::run(tui::Opts {
        usd_krw,
        refresh: Duration::from_secs(refresh),
        days,
        agy_quota,
        codex_quota,
        demo,
        view,
    }) {
        die(&e.to_string());
    }
}

fn parse_rate(text: &str) -> Option<f64> {
    text.parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && (100.0..=10000.0).contains(v))
}

#[cfg(test)]
mod tests {
    #[test]
    fn exchange_rate_bounds() {
        for value in ["100", "1335.4", "10000"] {
            assert!(super::parse_rate(value).is_some());
        }
        for value in ["99", "10001", "NaN", "inf", ""] {
            assert!(super::parse_rate(value).is_none());
        }
    }
}
