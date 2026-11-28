mod fmt;
mod model;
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
      --json          print one snapshot as JSON and exit
      --once          print one frame as plain text and exit (like top -b)
      --no-agy-quota  disable agy /usage (also TOKENDEX_NO_AGY_QUOTA=1)
  -h, --help          show this help
  -V, --version       show version

KEYS
  q/Esc/Ctrl-C quit · r rescan · ←/→ or [/] range · Tab sessions/dashboard · ? help
  Sessions: t tool filter · s sort · ↑/↓ select · PgUp/PgDn scroll

SOURCES
  claude  ~/.claude/projects/**/*.jsonl          (CLAUDE_CONFIG_DIR)
          ~/.claude/usage.json                 (official 5h / 7d limits)
  codex   ~/.codex/sessions, archived_sessions   (CODEX_HOME)
  agy     ~/.gemini/antigravity{-cli,}/conversations/*.db  (read without touching agy's files)
          agy -p /usage --output-format json   (official limits, every 60s)
";

fn die(msg: &str) -> ! {
    eprintln!("tokendex: {msg}");
    std::process::exit(2);
}

fn main() {
    let mut refresh = 2u64;
    let mut days = 14usize;
    let mut json = false;
    let mut once = false;
    let mut agy_quota = std::env::var_os("TOKENDEX_NO_AGY_QUOTA").is_none_or(|v| v != "1");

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
            "--json" => json = true,
            "--once" => once = true,
            "--no-agy-quota" => agy_quota = false,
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

    if json {
        let mut scanner = scan::Scanner::default();
        scanner.refresh();
        let mut data = scanner.collect();
        sources::agy::QuotaState::once(agy_quota).apply(&mut data);
        let report = stats::build(&data, days, chrono::Local::now().timestamp());
        let text = serde_json::to_string_pretty(&stats::to_json(&report)).unwrap_or_default();
        let _ = writeln!(std::io::stdout(), "{text}");
        return;
    }
    if once {
        let (w, h) = terminal_size::terminal_size()
            .map(|(w, h)| (w.0, h.0))
            .unwrap_or((120, 40));
        let env = |k: &str| std::env::var(k).ok()?.parse::<u16>().ok();
        let w = env("COLUMNS").unwrap_or(w).min(400);
        let h = env("LINES").unwrap_or(h).min(200);
        let opts = tui::Opts {
            refresh: Duration::from_secs(refresh),
            days,
            agy_quota,
        };
        let frame = tui::once(&opts, w, h);
        let _ = std::io::stdout().lock().write_all(frame.as_bytes());
        return;
    }
    if !std::io::stdout().is_terminal() {
        die("the dashboard needs a terminal; use --json for scripts");
    }
    if let Err(e) = tui::run(tui::Opts {
        refresh: Duration::from_secs(refresh),
        days,
        agy_quota,
    }) {
        die(&e.to_string());
    }
}
