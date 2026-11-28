mod model;
mod render;
mod sources;
mod stats;

use std::io::{IsTerminal, Write};

const HELP: &str = "\
tokendex — token usage for claude, codex and agy

USAGE
  tokendex [options]

OPTIONS
  -s, --short       header only (fastfetch-style summary)
  -d, --days <N>    days in the daily chart (3–90, default 14)
      --json        print the aggregated numbers as JSON
      --no-color    disable colours (also: NO_COLOR=1)
      --color       force colours even when piped
  -h, --help        show this help
  -V, --version     show version

SOURCES
  claude  ~/.claude/projects/**/*.jsonl          (CLAUDE_CONFIG_DIR)
  codex   ~/.codex/sessions, archived_sessions   (CODEX_HOME)
  agy     ~/.gemini/antigravity{-cli,}/conversations/*.db
";

fn die(msg: &str) -> ! {
    eprintln!("tokendex: {msg}");
    std::process::exit(2);
}

fn main() {
    let stdout = std::io::stdout();
    let mut color = stdout.is_terminal() && std::env::var_os("NO_COLOR").is_none();
    let mut days = 14usize;
    let mut short = false;
    let mut json = false;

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
            "-s" | "--short" => short = true,
            "--json" => json = true,
            "--no-color" => color = false,
            "--color" => color = true,
            "-d" | "--days" => {
                days = args
                    .next()
                    .and_then(|v| v.parse().ok())
                    .filter(|d| (3..=90).contains(d))
                    .unwrap_or_else(|| die("--days needs a number between 3 and 90"));
            }
            other => die(&format!("unknown option '{other}' (see --help)")),
        }
    }

    let data = sources::collect_all();
    let report = stats::build(&data, days);

    let out = if json {
        format!("{}\n", serde_json::to_string_pretty(&stats::to_json(&report)).unwrap_or_default())
    } else {
        let width = terminal_size::terminal_size()
            .map(|(w, _)| w.0 as usize)
            .or_else(|| std::env::var("COLUMNS").ok()?.parse().ok())
            .unwrap_or(100)
            .clamp(60, 200);
        render::render(&report, &render::Style { color, width, short })
    };
    let _ = stdout.lock().write_all(out.as_bytes());
}
