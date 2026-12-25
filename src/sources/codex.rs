use super::quota::{self, Shelf};
use super::{LineCursor, TempDir, home, lossy, read_new_lines};
use crate::model::{
    Collected, Event, RateSnapshot, RateWindow, Tool, Usage, contains, parse_ts, project_name,
};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};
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
    cwd: Option<String>,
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
        self.total_tokens.unwrap_or_else(|| {
            self.input_tokens
                .unwrap_or(0)
                .saturating_add(self.output_tokens.unwrap_or(0))
        })
    }

    fn minus(&self, p: &Tok) -> Tok {
        let d =
            |a: Option<u64>, b: Option<u64>| Some(a.unwrap_or(0).saturating_sub(b.unwrap_or(0)));
        Tok {
            input_tokens: d(self.input_tokens, p.input_tokens),
            cached_input_tokens: d(self.cached_input_tokens, p.cached_input_tokens),
            cache_write_input_tokens: d(self.cache_write_input_tokens, p.cache_write_input_tokens),
            output_tokens: d(self.output_tokens, p.output_tokens),
            total_tokens: Some(self.total().saturating_sub(p.total())),
        }
    }

    fn usage(&self) -> Usage {
        let cr = self.cached_input_tokens.unwrap_or(0);
        let cw = self.cache_write_input_tokens.unwrap_or(0);
        Usage {
            input: self
                .input_tokens
                .unwrap_or(0)
                .saturating_sub(cr)
                .saturating_sub(cw),
            output: self.output_tokens.unwrap_or(0),
            cache_read: cr,
            cache_write: cw,
            cache_write_1h: 0,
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
            resets_at: self
                .resets_at
                .or_else(|| self.resets_in_seconds.and_then(|s| ts.checked_add(s))),
        })
    }
}

const QUESTIONS: &str = concat!(
    r#"{"id":1,"method":"initialize","params":{"clientInfo":{"name":"tokendex","title":"tokendex","version":""#,
    env!("CARGO_PKG_VERSION"),
    "\"}}}\n",
    r#"{"method":"initialized"}"#,
    "\n",
    r#"{"id":2,"method":"account/rateLimits/read"}"#,
    "\n"
);
const ANSWER_ID: u64 = 2;
const MAX_ANSWERS: u64 = 1 << 20;
const FAREWELL: Duration = Duration::from_secs(1);
const SHELF: Shelf<RateSnapshot> = Shelf {
    name: "codex-quota",
    parse: parse_answer,
};

#[derive(Deserialize)]
struct Envelope {
    id: Option<u64>,
    method: Option<String>,
}

#[derive(Deserialize)]
struct Answer {
    result: Option<Rates>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Rates {
    rate_limits: Option<LiveLimits>,
    rate_limits_by_limit_id: Option<HashMap<String, LiveLimits>>,
}

#[derive(Deserialize)]
struct LiveLimits {
    primary: Option<LiveWin>,
    secondary: Option<LiveWin>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LiveWin {
    used_percent: f64,
    window_duration_mins: Option<u64>,
    resets_at: Option<i64>,
}

impl LiveWin {
    fn to_window(&self) -> Option<RateWindow> {
        (0.0..=100.0)
            .contains(&self.used_percent)
            .then_some(RateWindow {
                used_percent: self.used_percent,
                window_minutes: self.window_duration_mins.unwrap_or(0),
                resets_at: self.resets_at,
            })
    }
}

pub fn query_limits_until(
    timeout: Duration,
    forced: bool,
    cancelled: impl Fn() -> bool,
) -> Option<RateSnapshot> {
    quota::query(SHELF, timeout, forced, &cancelled, |left| {
        let path = std::env::var_os("PATH");
        let codex = quota::find_program("codex", path, &quota::known("codex"))?;
        let mut command = Command::new(codex);
        command.args(["app-server", "--disable", "plugins"]);
        ask_limits(command, left, &cancelled)
    })
}

pub fn show_live(live: Option<RateSnapshot>, data: &mut Collected) {
    let shown = &mut data.limits[Tool::Codex.idx()];
    if live.is_some_and(|live| shown.is_none_or(|shown| live.ts >= shown.ts)) {
        *shown = live;
    }
}

fn ask_limits(
    mut command: Command,
    timeout: Duration,
    cancelled: impl Fn() -> bool,
) -> Option<String> {
    let deadline = Instant::now() + timeout.min(Duration::from_secs(30));
    let dir = TempDir::new().ok()?;
    let mut child = command
        .current_dir(dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let (tell, told) = mpsc::channel();
    if let Some(stdout) = child.stdout.take() {
        std::thread::spawn(move || {
            let lines = BufReader::new(stdout.take(MAX_ANSWERS)).lines();
            for line in lines.map_while(Result::ok) {
                if tell.send(line).is_err() {
                    return;
                }
            }
        });
    }
    let asked = child
        .stdin
        .as_mut()
        .is_some_and(|stdin| stdin.write_all(QUESTIONS.as_bytes()).is_ok());
    let mut answer = None;
    while asked && answer.is_none() && !cancelled() && Instant::now() < deadline {
        match told.recv_timeout(Duration::from_millis(25)) {
            Ok(line) if is_answer(&line) => answer = Some(line),
            Ok(_) | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    drop(child.stdin.take());
    let patience = Instant::now() + FAREWELL;
    while answer.is_some() && Instant::now() < patience {
        if !matches!(child.try_wait(), Ok(None)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = child.kill();
    let _ = child.wait();
    answer
}

fn is_answer(line: &str) -> bool {
    serde_json::from_str::<Envelope>(line)
        .is_ok_and(|line| line.id == Some(ANSWER_ID) && line.method.is_none())
}

fn parse_answer(text: &str, ts: i64) -> Option<RateSnapshot> {
    let rates = serde_json::from_str::<Answer>(text).ok()?.result?;
    let own = rates
        .rate_limits_by_limit_id
        .and_then(|mut all| all.remove("codex"));
    let limits = own.or(rates.rate_limits)?;
    let window = |win: Option<LiveWin>| win.and_then(|win| win.to_window());
    let (primary, secondary) = (window(limits.primary), window(limits.secondary));
    (primary.is_some() || secondary.is_some()).then_some(RateSnapshot {
        ts,
        primary,
        secondary,
    })
}

pub fn roots() -> Vec<PathBuf> {
    let base = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".codex"));
    [base.join("sessions"), base.join("archived_sessions")]
        .into_iter()
        .filter(|r| r.is_dir())
        .collect()
}

pub fn files(roots: &[PathBuf]) -> Vec<PathBuf> {
    roots
        .iter()
        .flat_map(|r| WalkDir::new(r).into_iter().filter_map(Result::ok))
        .filter(|e| {
            let n = e.file_name().to_string_lossy();
            e.file_type().is_file() && (n.ends_with(".jsonl") || n.ends_with(".jsonl.zst"))
        })
        .map(|e| e.into_path())
        .collect()
}

pub struct CodexFile {
    cursor: LineCursor,
    session: Arc<str>,
    project: Option<Arc<str>>,
    model: Arc<str>,
    prev: Option<Tok>,
    pub events: Vec<(String, Event)>,
    pub limits: Option<RateSnapshot>,
}

impl CodexFile {
    pub fn new(p: &Path) -> Self {
        let name = p
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        CodexFile {
            cursor: LineCursor::default(),
            session: Arc::from(name),
            project: None,
            model: Arc::from("unknown"),
            prev: None,
            events: Vec::new(),
            limits: None,
        }
    }

    pub fn update(&mut self, p: &Path, len: u64, append: bool) -> bool {
        if p.extension().is_some_and(|x| x == "zst") {
            let decoded = std::fs::File::open(p)
                .ok()
                .and_then(|f| zstd::stream::decode_all(f).ok());
            let Some(bytes) = decoded else { return false };
            *self = Self::new(p);
            self.parse_lines(&lossy(bytes));
            return true;
        }
        let Some(read) = read_new_lines(p, &self.cursor, len, append) else {
            return false;
        };
        if read.reset {
            *self = Self::new(p);
        }
        self.parse_lines(&read.text);
        self.cursor = read.cursor;
        true
    }

    fn parse_lines(&mut self, text: &str) {
        for line in text.lines() {
            let b = line.as_bytes();
            let head = &b[..b.len().min(200)];
            if !contains(head, b"\"token_count\"")
                && !contains(head, b"\"turn_context\"")
                && !contains(head, b"\"session_meta\"")
            {
                continue;
            }
            let Ok(l) = serde_json::from_str::<Line>(line) else {
                continue;
            };
            let Some(pl) = l.payload else { continue };
            match l.kind.as_deref() {
                Some("session_meta") => {
                    if let Some(id) = pl.id {
                        self.session = Arc::from(id);
                    }
                    if let Some(cwd) = pl.cwd {
                        self.project = project_name(&cwd);
                    }
                }
                Some("turn_context") => {
                    if let Some(m) = pl.model {
                        self.model = Arc::from(m);
                    }
                    if self.project.is_none()
                        && let Some(cwd) = pl.cwd
                    {
                        self.project = project_name(&cwd);
                    }
                }
                Some("event_msg") if pl.kind.as_deref() == Some("token_count") => {
                    let Some(ts_str) = l.timestamp else { continue };
                    let Some(ts) = parse_ts(&ts_str) else {
                        continue;
                    };
                    if let Some(rl) = &pl.rate_limits {
                        self.note_limits(rl, ts);
                    }
                    let Some(info) = pl.info else { continue };
                    let delta = match (info.total_token_usage, self.prev) {
                        (Some(cur), Some(p)) if cur.total() >= p.total() => cur.minus(&p),
                        (Some(cur), None) => cur,
                        _ => info.last_token_usage.unwrap_or_default(),
                    };
                    let key_total = info.total_token_usage.map(|t| t.total()).unwrap_or(0);
                    if info.total_token_usage.is_some() {
                        self.prev = info.total_token_usage;
                    }
                    let usage = delta.usage();
                    if usage.total() == 0 {
                        continue;
                    }
                    self.events.push((
                        format!("{ts_str}:{key_total}:{}", delta.total()),
                        Event {
                            tool: Tool::Codex,
                            fast: false,
                            ts,
                            model: self.model.clone(),
                            session: self.session.clone(),
                            project: self.project.clone(),
                            usage,
                        },
                    ));
                }
                _ => {}
            }
        }
    }

    fn note_limits(&mut self, rl: &Limits, ts: i64) {
        if rl.limit_id.as_deref().is_some_and(|id| id != "codex") {
            return;
        }
        let snap = RateSnapshot {
            ts,
            primary: rl.primary.as_ref().and_then(|w| w.to_window(ts)),
            secondary: rl.secondary.as_ref().and_then(|w| w.to_window(ts)),
        };
        if snap.primary.is_some() && self.limits.is_none_or(|c| ts >= c.ts) {
            self.limits = Some(snap);
        }
    }
}

pub fn merge<'a>(files: impl Iterator<Item = &'a CodexFile>) -> (Vec<Event>, Option<RateSnapshot>) {
    let mut seen = HashSet::new();
    let mut events = Vec::new();
    let mut limits: Option<RateSnapshot> = None;
    for f in files {
        if let Some(l) = f.limits
            && limits.is_none_or(|cur| l.ts > cur.ts)
        {
            limits = Some(l);
        }
        for (key, ev) in &f.events {
            if seen.insert(key.as_str()) {
                events.push(ev.clone());
            }
        }
    }
    (events, limits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cumulative_deltas_keep_cached_tokens_separate() {
        let prev = Tok {
            input_tokens: Some(100),
            cached_input_tokens: Some(20),
            output_tokens: Some(10),
            total_tokens: Some(110),
            ..Tok::default()
        };
        let cur = Tok {
            input_tokens: Some(160),
            cached_input_tokens: Some(50),
            output_tokens: Some(25),
            total_tokens: Some(185),
            ..Tok::default()
        };
        let delta = cur.minus(&prev);
        let usage = delta.usage();
        assert_eq!([usage.input, usage.output, usage.cache_read], [30, 15, 30]);
        assert_eq!(usage.total(), 75);
        assert_eq!(cur.minus(&cur).usage().total(), 0);
    }

    #[test]
    fn large_counts_and_reset_intervals_do_not_overflow() {
        let tok = Tok {
            input_tokens: Some(u64::MAX),
            output_tokens: Some(1),
            cached_input_tokens: Some(u64::MAX),
            cache_write_input_tokens: Some(u64::MAX),
            ..Tok::default()
        };
        assert_eq!(tok.total(), u64::MAX);
        assert_eq!(tok.usage().input, 0);
        let mut window = Win {
            used_percent: Some(5.0),
            window_minutes: None,
            resets_at: Some(42),
            resets_in_seconds: Some(i64::MAX),
        };
        assert_eq!(window.to_window(1).unwrap().resets_at, Some(42));
        window.resets_at = None;
        assert_eq!(window.to_window(1).unwrap().resets_at, None);
    }

    const ANSWER: &str = r#"{"id":2,"result":{"rateLimits":{"limitId":"other","primary":{"usedPercent":99,"windowDurationMins":300,"resetsAt":1},"secondary":null},"rateLimitsByLimitId":{"codex":{"limitId":"codex","primary":{"usedPercent":6,"windowDurationMins":300,"resetsAt":1800},"secondary":{"usedPercent":79.5,"windowDurationMins":10080,"resetsAt":null}}}}}"#;

    #[test]
    fn a_live_answer_tells_the_limits_of_codex_itself() {
        let window = |used_percent, window_minutes, resets_at| {
            Some(RateWindow {
                used_percent,
                window_minutes,
                resets_at,
            })
        };
        let told = parse_answer(ANSWER, 7).unwrap();
        assert_eq!(told.ts, 7);
        assert_eq!(told.primary, window(6.0, 300, Some(1800)));
        assert_eq!(told.secondary, window(79.5, 10080, None));
        let plain = ANSWER.replace("\"codex\":{", "\"else\":{");
        let told = parse_answer(&plain, 7).unwrap();
        assert_eq!(told.primary, window(99.0, 300, Some(1)));
        assert_eq!(told.secondary, None);
        let odd = ANSWER.replace("\"usedPercent\":6,", "\"usedPercent\":-1,");
        assert_eq!(parse_answer(&odd, 7).unwrap().primary, None);
        for none in [
            r#"{"id":2,"error":{"code":-32600,"message":"not signed in"}}"#,
            r#"{"id":2,"result":{"rateLimits":{"primary":null,"secondary":null}}}"#,
            r#"{"id":2,"result":{}}"#,
            "",
        ] {
            assert_eq!(parse_answer(none, 7), None);
        }
    }

    #[test]
    fn the_newer_of_the_logged_and_the_live_limits_is_shown() {
        let at = |ts| RateSnapshot {
            ts,
            primary: None,
            secondary: None,
        };
        let shown = |logged: Option<i64>, live: Option<i64>| {
            let mut data = Collected::default();
            data.limits[Tool::Codex.idx()] = logged.map(at);
            show_live(live.map(at), &mut data);
            assert!(data.limits[Tool::Claude.idx()].is_none());
            data.limits[Tool::Codex.idx()].map(|snapshot| snapshot.ts)
        };
        assert_eq!(shown(Some(1), Some(2)), Some(2));
        assert_eq!(shown(Some(3), Some(2)), Some(3));
        assert_eq!(shown(Some(1), None), Some(1));
        assert_eq!(shown(None, Some(2)), Some(2));
        assert_eq!(shown(None, None), None);
    }

    #[cfg(unix)]
    fn stand_in(script: &str) -> Command {
        let mut command = Command::new("/bin/sh");
        command.env("ANSWER", ANSWER).args(["-c", script]);
        command
    }

    #[cfg(unix)]
    #[test]
    fn the_limits_are_asked_in_order_and_other_lines_are_passed_over() {
        let script = r#"
            case "$PWD" in */tokendex-*) ;; *) exit 2;; esac
            read -r a; read -r b; read -r c
            case "$a$b$c" in *initialize*initialized*account/rateLimits/read*) ;; *) exit 3;; esac
            printf '%s\n' 'not json' '{"id":1,"result":{}}' '{"id":2,"method":"ask"}' "$ANSWER"
            while read -r more; do :; done
        "#;
        let start = Instant::now();
        let told = ask_limits(stand_in(script), Duration::from_secs(5), || false);
        assert_eq!(told.as_deref(), Some(ANSWER));
        assert!(start.elapsed() < FAREWELL);
        let start = Instant::now();
        let odd =
            r#"read -r a; printf '%s\n' '{"id":2,"result":{"rateLimits":7}}'; exec /bin/sleep 30"#;
        let told = ask_limits(stand_in(odd), Duration::from_secs(30), || false).unwrap();
        assert_eq!(parse_answer(&told, 7), None);
        assert!(start.elapsed() < FAREWELL * 3);
        let missing = Command::new("/tokendex-missing-codex");
        assert_eq!(ask_limits(missing, Duration::from_secs(5), || false), None);
        let start = Instant::now();
        let gone = stand_in("read -r a; exit 1");
        assert_eq!(ask_limits(gone, Duration::from_secs(5), || false), None);
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[cfg(unix)]
    #[test]
    fn a_silent_or_unwanted_query_is_ended() {
        for cancel in [false, true] {
            let dir = TempDir::new().unwrap();
            let kept = dir.path().join("pid");
            let mut command = stand_in("printf '%s' $$ > \"$KEPT\"; exec /bin/sleep 30");
            command.env("KEPT", &kept);
            let start = Instant::now();
            let short = Duration::from_millis(200);
            let timeout = if cancel { short * 100 } else { short };
            let told = ask_limits(command, timeout, || cancel && start.elapsed() >= short);
            assert_eq!(told, None);
            assert!(start.elapsed() < Duration::from_secs(2));
            let pid = std::fs::read_to_string(kept).unwrap();
            let mut look = Command::new("/bin/kill");
            let look = look.args(["-0", &pid]).stderr(Stdio::null());
            assert!(!look.status().unwrap().success());
        }
    }

    #[test]
    fn appended_turns_continue_the_cumulative_delta() {
        let line = |ts: &str, total: u64| {
            format!(
                r#"{{"timestamp":"{ts}","type":"event_msg","payload":{{"type":"token_count","info":{{"total_token_usage":{{"input_tokens":{total},"output_tokens":0,"total_tokens":{total}}}}}}}}}"#
            )
        };
        let mut f = CodexFile::new(Path::new("x.jsonl"));
        f.parse_lines(&line("2026-01-01T00:00:00Z", 100));
        f.parse_lines(&line("2026-01-01T00:01:00Z", 250));
        let totals: Vec<u64> = f.events.iter().map(|(_, e)| e.usage.total()).collect();
        assert_eq!(totals, [100, 150]);
    }
}
