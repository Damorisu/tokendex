use super::pb::{self, Val};
use super::{TempDir, home};
use crate::model::{
    AgyQuotaStatus, Collected, Event, RateSnapshot, RateWindow, Tool, Usage, parse_ts, project_name,
};
use rusqlite::{Connection, OpenFlags};
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug)]
pub struct QuotaSnapshot {
    pub gemini: RateSnapshot,
    pub third_party: Option<RateSnapshot>,
}

#[derive(Clone, Copy, Debug)]
pub enum QuotaState {
    Pending,
    Off,
    Finished(Option<QuotaSnapshot>),
}

impl QuotaState {
    pub fn once(enabled: bool) -> Self {
        if enabled {
            Self::Finished(query_quota_until(Duration::from_secs(20), false, || false))
        } else {
            Self::Off
        }
    }

    pub fn apply(self, data: &mut Collected) {
        let (snapshot, status) = match self {
            Self::Pending => (None, AgyQuotaStatus::Pending),
            Self::Off => (None, AgyQuotaStatus::Off),
            Self::Finished(Some(snapshot)) => (Some(snapshot), AgyQuotaStatus::Ready),
            Self::Finished(None) => (None, AgyQuotaStatus::Failed),
        };
        data.limits[Tool::Agy.idx()] = snapshot.map(|s| s.gemini);
        data.agy_third_party_limits = snapshot.and_then(|s| s.third_party);
        data.agy_quota_status = status;
    }
}

const QUOTA_FRESH: Duration = Duration::from_secs(55);

pub fn query_quota_until(
    timeout: Duration,
    forced: bool,
    cancelled: impl Fn() -> bool,
) -> Option<QuotaSnapshot> {
    let deadline = Instant::now() + timeout;
    let not_before = if forced {
        SystemTime::now()
    } else {
        UNIX_EPOCH
    };
    let fetch = || {
        fetch_quota_text(
            deadline.saturating_duration_since(Instant::now()),
            &cancelled,
        )
    };
    match dirs::cache_dir() {
        Some(dir) => shared_quota(
            &dir.join("tokendex"),
            deadline,
            not_before,
            &cancelled,
            fetch,
        ),
        None => fetch().and_then(|text| parse_quota(&text, chrono::Local::now().timestamp())),
    }
}

fn fetch_quota_text(timeout: Duration, cancelled: impl Fn() -> bool) -> Option<String> {
    let agy = find_agy(std::env::var_os("PATH"), &known_agy())?;
    let dir = TempDir::new().ok()?;
    let mut command = Command::new(agy);
    command
        .arg("--log-file")
        .arg(dir.path().join("agy.log"))
        .args(["-p", "/usage", "--output-format", "json"]);
    run_quota_command_in(command, &dir, timeout, cancelled)
}

fn known_agy() -> Vec<PathBuf> {
    vec![
        PathBuf::from("/opt/homebrew/bin/agy"),
        PathBuf::from("/usr/local/bin/agy"),
        home().join(".local/bin/agy"),
    ]
}

fn find_agy(path: Option<OsString>, known: &[PathBuf]) -> Option<PathBuf> {
    path.iter()
        .flat_map(std::env::split_paths)
        .map(|dir| dir.join("agy"))
        .chain(known.iter().cloned())
        .find(|candidate| is_executable(candidate))
        .and_then(|candidate| std::path::absolute(candidate).ok())
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

fn shared_quota(
    dir: &Path,
    deadline: Instant,
    not_before: SystemTime,
    cancelled: impl Fn() -> bool,
    mut fetch: impl FnMut() -> Option<String>,
) -> Option<QuotaSnapshot> {
    let parse_keeping_text =
        |text: String| parse_quota(&text, chrono::Local::now().timestamp()).map(|s| (s, text));
    if std::fs::create_dir_all(dir).is_err() {
        return fetch()
            .and_then(parse_keeping_text)
            .map(|(snapshot, _)| snapshot);
    }
    let cache = dir.join("agy-quota.json");
    let lock = dir.join("agy-quota.lock");
    loop {
        if let Some(snapshot) = fresh_quota(&cache, not_before) {
            return Some(snapshot);
        }
        if cancelled() || Instant::now() >= deadline {
            return None;
        }
        let held = match QuotaLock::acquire(&lock) {
            Ok(held) => held,
            Err(_) => {
                return fetch()
                    .and_then(parse_keeping_text)
                    .map(|(snapshot, _)| snapshot);
            }
        };
        if let Some(_held) = held {
            if let Some(snapshot) = fresh_quota(&cache, not_before) {
                return Some(snapshot);
            }
            let (snapshot, text) = fetch().and_then(parse_keeping_text)?;
            store_quota(&cache, &text);
            return Some(snapshot);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn fresh_quota(cache: &Path, not_before: SystemTime) -> Option<QuotaSnapshot> {
    let modified = cache.metadata().ok()?.modified().ok()?;
    if modified < not_before || modified.elapsed().ok()? > QUOTA_FRESH {
        return None;
    }
    let text = std::fs::read_to_string(cache).ok()?;
    let ts = i64::try_from(modified.duration_since(UNIX_EPOCH).ok()?.as_secs()).ok()?;
    parse_quota(&text, ts)
}

fn store_quota(cache: &Path, text: &str) {
    let tmp = cache.with_extension(format!("{}.tmp", std::process::id()));
    if std::fs::write(&tmp, text).is_err() || std::fs::rename(&tmp, cache).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

struct QuotaLock(std::fs::File);

impl QuotaLock {
    fn acquire(path: &Path) -> std::io::Result<Option<Self>> {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Self(file))),
            Err(std::fs::TryLockError::WouldBlock) => Ok(None),
            Err(std::fs::TryLockError::Error(error)) => Err(error),
        }
    }
}

impl Drop for QuotaLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

#[cfg(test)]
fn run_quota_command(
    command: Command,
    timeout: Duration,
    cancelled: impl Fn() -> bool,
) -> Option<QuotaSnapshot> {
    let dir = TempDir::new().ok()?;
    run_quota_command_in(command, &dir, timeout, cancelled)
        .and_then(|text| parse_quota(&text, chrono::Local::now().timestamp()))
}

fn run_quota_command_in(
    mut command: Command,
    dir: &TempDir,
    timeout: Duration,
    cancelled: impl Fn() -> bool,
) -> Option<String> {
    if cancelled() {
        return None;
    }
    let deadline = Instant::now() + timeout.min(Duration::from_secs(30));
    let output = dir.path().join("usage.json");
    let stdout = std::fs::File::create(&output).ok()?;
    let mut child = command
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    loop {
        if cancelled() || Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) => return None,
            Ok(None) => std::thread::sleep(Duration::from_millis(25)),
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let mut text = String::new();
    std::fs::File::open(output)
        .ok()?
        .take(1_048_577)
        .read_to_string(&mut text)
        .ok()?;
    if text.len() > 1_048_576 {
        return None;
    }
    Some(text)
}

pub fn parse_quota(text: &str, ts: i64) -> Option<QuotaSnapshot> {
    fn parse(value: &serde_json::Value, ts: i64) -> Option<QuotaSnapshot> {
        let groups = value
            .get("command")?
            .get("data")?
            .get("groups")?
            .as_array()?;
        let mut windows = [None; 4];
        for bucket in groups
            .iter()
            .filter_map(|g| g.get("buckets")?.as_array())
            .flatten()
        {
            let (idx, window_minutes) = match bucket.get("id").and_then(|v| v.as_str()) {
                Some("gemini-5h") => (0, 300),
                Some("gemini-weekly") => (1, 10080),
                Some("3p-5h") => (2, 300),
                Some("3p-weekly") => (3, 10080),
                _ => continue,
            };
            let Some(remaining) = bucket.get("remaining_fraction").and_then(|v| v.as_f64()) else {
                continue;
            };
            if !remaining.is_finite() || !(0.0..=1.0).contains(&remaining) {
                continue;
            }
            windows[idx] = Some(RateWindow {
                used_percent: (1.0 - remaining) * 100.0,
                window_minutes,
                resets_at: bucket
                    .get("reset_time")
                    .and_then(|v| v.as_str())
                    .and_then(parse_ts)
                    .filter(|&t| t != 0),
            });
        }
        if windows[..2].iter().all(Option::is_none) {
            return None;
        }
        Some(QuotaSnapshot {
            gemini: RateSnapshot {
                ts,
                primary: windows[0],
                secondary: windows[1],
            },
            third_party: windows[2..]
                .iter()
                .any(Option::is_some)
                .then_some(RateSnapshot {
                    ts,
                    primary: windows[2],
                    secondary: windows[3],
                }),
        })
    }
    if let Ok(value) = serde_json::from_str(text) {
        return parse(&value, ts);
    }
    text.lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .find_map(|value| parse(&value, ts))
}

pub fn roots() -> Vec<PathBuf> {
    let g = home().join(".gemini");
    [
        g.join("antigravity-cli/conversations"),
        g.join("antigravity/conversations"),
        g.join("antigravity-ide/conversations"),
    ]
    .into_iter()
    .filter(|r| r.is_dir())
    .collect()
}

pub fn files(roots: &[PathBuf]) -> Vec<PathBuf> {
    roots
        .iter()
        .filter_map(|r| std::fs::read_dir(r).ok())
        .flatten()
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "db"))
        .collect()
}

pub fn merge<'a>(files: impl IntoIterator<Item = (&'a Path, &'a [Event])>) -> Vec<Event> {
    let mut conversations = BTreeMap::new();
    for (path, events) in files {
        let Some(id) = path.file_name() else { continue };
        let chosen = conversations.entry(id).or_insert((path, events));
        if events.len() > chosen.1.len() || (events.len() == chosen.1.len() && path < chosen.0) {
            *chosen = (path, events);
        }
    }
    conversations
        .values()
        .flat_map(|(_, events)| events.iter().cloned())
        .collect()
}

pub fn workspace_sources() -> Vec<PathBuf> {
    let g = home().join(".gemini");
    vec![
        g.join("antigravity-cli/conversation_summaries.db"),
        g.join("antigravity/conversation_summaries.db"),
        g.join("antigravity-ide/conversation_summaries.db"),
        g.join("antigravity-cli/history.jsonl"),
    ]
}

pub fn workspaces() -> HashMap<String, Arc<str>> {
    let mut map = HashMap::new();
    let src = workspace_sources();
    let Some((history, databases)) = src.split_last() else {
        return map;
    };
    if let Ok(text) = std::fs::read_to_string(history) {
        #[derive(Deserialize)]
        struct H {
            #[serde(rename = "conversationId")]
            conversation_id: Option<String>,
            workspace: Option<String>,
        }
        for line in text.lines() {
            if let Ok(H {
                conversation_id: Some(id),
                workspace: Some(ws),
            }) = serde_json::from_str::<H>(line)
                && let Some(name) = project_name(&ws)
            {
                map.insert(id, name);
            }
        }
    }
    for db in databases {
        if !db.is_file() {
            continue;
        }
        let rows = with_db(db, |c| {
            let mut stmt =
                c.prepare("select conversation_id, workspace_uris from conversation_summaries")?;
            let rows =
                stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            Ok(rows.flatten().collect::<Vec<_>>())
        });
        for (id, uris) in rows.unwrap_or_default() {
            let first = serde_json::from_str::<Vec<String>>(&uris)
                .ok()
                .and_then(|v| v.into_iter().next());
            if let Some(name) = first.as_deref().and_then(|u| project_name(&uri_path(u))) {
                map.insert(id, name);
            }
        }
    }
    map
}

fn uri_path(uri: &str) -> String {
    let raw = uri.strip_prefix("file://").unwrap_or(uri).as_bytes();
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if raw[i] == b'%'
            && let (Some(h), Some(l)) = (
                raw.get(i + 1).and_then(|b| hex(*b)),
                raw.get(i + 2).and_then(|b| hex(*b)),
            )
        {
            out.push((h * 16 + l) as u8);
            i += 3;
            continue;
        }
        out.push(raw[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn wal_path(p: &Path) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push("-wal");
    PathBuf::from(s)
}

pub fn parse_db(p: &Path, workspaces: &HashMap<String, Arc<str>>) -> Option<Vec<Event>> {
    with_db(p, |c| read_events(c, p, workspaces)).ok()
}

fn uri_escape(p: &Path) -> String {
    let mut out = String::new();
    for b in p.to_string_lossy().bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn open_immutable(p: &Path) -> rusqlite::Result<Connection> {
    Connection::open_with_flags(
        format!("file:{}?immutable=1", uri_escape(p)),
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
}

fn with_db<T>(p: &Path, f: impl Fn(&Connection) -> rusqlite::Result<T>) -> rusqlite::Result<T> {
    let wal = wal_path(p);
    if std::fs::metadata(&wal).map(|m| m.len()).unwrap_or(0) == 0 {
        return f(&open_immutable(p)?);
    }
    let io_error = |e: std::io::Error| {
        rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_IOERR),
            Some(e.to_string()),
        )
    };
    let dir = TempDir::new().map_err(io_error)?;
    let copy = dir.path().join("snapshot.db");
    let copy_wal = wal_path(&copy);
    std::fs::copy(p, &copy)
        .and_then(|_| std::fs::copy(&wal, &copy_wal))
        .map_err(io_error)?;
    let conn = Connection::open_with_flags(
        &copy,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    f(&conn)
}

fn read_events(
    conn: &Connection,
    p: &Path,
    workspaces: &HashMap<String, Arc<str>>,
) -> rusqlite::Result<Vec<Event>> {
    let has_gen: i64 = conn.query_row(
        "select count(*) from sqlite_master where type='table' and name='gen_metadata'",
        [],
        |r| r.get(0),
    )?;
    if has_gen == 0 {
        return Ok(Vec::new());
    }

    let steps = step_times(conn).unwrap_or_default();
    let mtime = std::fs::metadata(p)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let stem = p
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let project = workspaces.get(&stem).cloned();
    let session: Arc<str> = Arc::from(stem);

    let mut stmt = conn.prepare("select data from gen_metadata order by idx")?;
    let rows = stmt.query_map([], |r| r.get::<_, Vec<u8>>(0))?;
    let mut models: HashMap<String, Arc<str>> = HashMap::new();
    let mut out = Vec::new();
    for data in rows.flatten() {
        let Some(g) = parse_gen(&data) else { continue };
        if g.usage.total() == 0 {
            continue;
        }
        let ts = g
            .step
            .and_then(|s| steps.range(..=s).next_back().map(|(_, t)| *t))
            .unwrap_or(mtime);
        let name = g.model.unwrap_or_else(|| "gemini".into());
        let model = models
            .entry(name.clone())
            .or_insert_with(|| Arc::from(name))
            .clone();
        out.push(Event {
            tool: Tool::Agy,
            fast: false,
            ts,
            model,
            session: session.clone(),
            project: project.clone(),
            usage: g.usage,
        });
    }
    Ok(out)
}

fn step_times(conn: &Connection) -> rusqlite::Result<BTreeMap<i64, i64>> {
    let mut stmt = conn.prepare("select idx, metadata from steps")?;
    let rows = stmt.query_map([], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, Option<Vec<u8>>>(1)?))
    })?;
    let mut map = BTreeMap::new();
    for (idx, meta) in rows.flatten() {
        let ts = meta.as_deref().and_then(|m| {
            let f = pb::fields(m)?;
            let created = pb::fields(pb::bytes(&f, 1)?)?;
            pb::varint_field(&created, 1)
        });
        if let Some(ts) = ts.and_then(|ts| i64::try_from(ts).ok()) {
            map.insert(idx, ts);
        }
    }
    Ok(map)
}

struct Gen {
    usage: Usage,
    model: Option<String>,
    step: Option<i64>,
}

fn parse_gen(data: &[u8]) -> Option<Gen> {
    let top = pb::fields(data)?;
    let inner = pb::fields(pb::bytes(&top, 1)?)?;
    let mut g = Gen {
        usage: Usage::default(),
        model: None,
        step: None,
    };
    let mut found = false;
    for (f, v) in &inner {
        let Val::Bytes(b) = v else { continue };
        match f {
            17 => {
                let wrap = pb::fields(b)?;
                if let Some(u) = pb::bytes(&wrap, 2).and_then(pb::fields) {
                    g.usage = Usage {
                        input: pb::varint_field(&u, 2).unwrap_or(0),
                        output: pb::varint_field(&u, 3).unwrap_or(0),
                        cache_read: pb::varint_field(&u, 5).unwrap_or(0),
                        cache_write: 0,
                        cache_write_1h: 0,
                    };
                    found = true;
                }
            }
            19 => g.model = std::str::from_utf8(b).ok().map(str::to_owned),
            20 => {
                if let Some(kv) = pb::fields(b)
                    && pb::bytes(&kv, 1) == Some(b"last_step_index".as_slice())
                {
                    g.step = pb::bytes(&kv, 2)
                        .and_then(|v| std::str::from_utf8(v).ok())
                        .and_then(|s| s.parse().ok());
                }
            }
            _ => {}
        }
    }
    found.then_some(g)
}

#[cfg(test)]
mod quota_tests {
    use super::*;

    const QUOTA: &str = r#"{
        "num_turns": 0, "usage": {"input_tokens": 0, "output_tokens": 0},
        "command": {"data": {"groups": [
            {"buckets": [
                {"id": "gemini-5h", "name": "Gemini", "window": 300, "remaining_fraction": 0.75, "reset_time": "2026-11-29T01:00:00+09:00"},
                {"id": "gemini-weekly", "name": "Gemini", "window": 10080, "remaining_fraction": 0.5, "reset_time": "1970-01-01T00:00:00Z"}
            ]},
            {"buckets": [
                {"id": "3p-5h", "name": "Claude/GPT", "window": 300, "remaining_fraction": 0.25, "reset_time": "2026-11-29T01:00:00+09:00"},
                {"id": "3p-weekly", "name": "Claude/GPT", "window": 10080, "remaining_fraction": 1.0, "reset_time": "1970-01-01T00:00:00Z"}
            ]}
        ]}}
    }"#;

    #[test]
    fn quota_buckets_map_to_separate_fixed_windows_and_epoch_means_unknown() {
        let quota = parse_quota(QUOTA, 123).unwrap();
        let primary = quota.gemini.primary.unwrap();
        let secondary = quota.gemini.secondary.unwrap();
        assert_eq!(quota.gemini.ts, 123);
        assert_eq!(primary.used_percent, 25.0);
        assert_eq!(primary.window_minutes, 300);
        assert_eq!(primary.resets_at, parse_ts("2026-11-28T16:00:00Z"));
        assert_eq!(secondary.used_percent, 50.0);
        assert_eq!(secondary.window_minutes, 10080);
        assert_eq!(secondary.resets_at, None);
        let third = quota.third_party.unwrap();
        assert_eq!(third.primary.unwrap().used_percent, 75.0);
        assert_eq!(third.secondary.unwrap().used_percent, 0.0);
        assert_eq!(third.secondary.unwrap().resets_at, None);
        let compact =
            serde_json::to_string(&serde_json::from_str::<serde_json::Value>(QUOTA).unwrap())
                .unwrap();
        assert!(parse_quota(&format!("{{\"type\":\"progress\"}}\n{compact}\n"), 123).is_some());
    }

    #[test]
    fn quota_rejects_missing_or_invalid_gemini_buckets_and_keeps_partial_windows() {
        for text in [
            "",
            "not json",
            "{}",
            r#"{"command":{"data":{"groups":[]}}}"#,
        ] {
            assert!(parse_quota(text, 0).is_none());
        }
        let mut value: serde_json::Value = serde_json::from_str(QUOTA).unwrap();
        let buckets = value["command"]["data"]["groups"][0]["buckets"]
            .as_array_mut()
            .unwrap();
        buckets[0]["remaining_fraction"] = serde_json::json!(0);
        buckets[1]["remaining_fraction"] = serde_json::json!(1.1);
        buckets.insert(0, serde_json::json!({"name": "unrelated"}));
        let quota = parse_quota(&value.to_string(), 123).unwrap();
        assert_eq!(quota.gemini.primary.unwrap().used_percent, 100.0);
        assert!(quota.gemini.secondary.is_none());
        value["command"]["data"]["groups"][0]["buckets"][1]["remaining_fraction"] =
            serde_json::json!(-0.1);
        assert!(parse_quota(&value.to_string(), 123).is_none());
    }

    #[test]
    fn quota_off_and_failure_clear_previous_values_without_touching_other_tools() {
        let snapshot = parse_quota(QUOTA, 123).unwrap();
        let mut data = Collected::default();
        data.limits[0] = Some(snapshot.gemini);
        for (state, expected) in [
            (QuotaState::Off, AgyQuotaStatus::Off),
            (QuotaState::Finished(None), AgyQuotaStatus::Failed),
        ] {
            QuotaState::Finished(Some(snapshot)).apply(&mut data);
            assert!(data.limits[2].is_some());
            assert!(data.agy_third_party_limits.is_some());
            state.apply(&mut data);
            assert!(data.limits[0].is_some());
            assert!(data.limits[2].is_none());
            assert!(data.agy_third_party_limits.is_none());
            assert_eq!(data.agy_quota_status, expected);
        }
        assert!(matches!(QuotaState::once(false), QuotaState::Off));
    }

    fn set_age(path: &Path, seconds: u64) {
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - Duration::from_secs(seconds))
            .unwrap();
    }

    fn soon() -> Instant {
        Instant::now() + Duration::from_secs(5)
    }

    #[cfg(unix)]
    fn executable(dir: &Path) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("agy");
        std::fs::write(&path, "").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[cfg(unix)]
    #[test]
    fn agy_is_found_on_path_first_then_in_known_install_dirs() {
        let (on_path, brew, empty) = (
            TempDir::new().unwrap(),
            TempDir::new().unwrap(),
            TempDir::new().unwrap(),
        );
        let brew_agy = executable(brew.path());
        let known = [empty.path().join("agy"), brew_agy.clone()];
        let without = std::env::join_paths([empty.path()]).unwrap();
        assert_eq!(
            find_agy(Some(without.clone()), &known),
            Some(brew_agy.clone())
        );
        assert_eq!(find_agy(None, &known), Some(brew_agy));
        let path_agy = executable(on_path.path());
        let with = std::env::join_paths([empty.path(), on_path.path()]).unwrap();
        assert_eq!(find_agy(Some(with), &known), Some(path_agy));
        std::fs::write(empty.path().join("agy"), "").unwrap();
        assert_eq!(find_agy(Some(without), &[empty.path().join("agy")]), None);
    }

    #[test]
    fn shared_quota_fetches_once_and_reuses_the_fresh_cache() {
        let dir = TempDir::new().unwrap();
        let mut calls = 0;
        let first = shared_quota(
            dir.path(),
            soon(),
            UNIX_EPOCH,
            || false,
            || {
                calls += 1;
                Some(QUOTA.to_string())
            },
        )
        .unwrap();
        let second = shared_quota(
            dir.path(),
            soon(),
            UNIX_EPOCH,
            || false,
            || {
                calls += 1;
                None
            },
        )
        .unwrap();
        assert_eq!(calls, 1);
        assert_eq!(first.gemini.primary, second.gemini.primary);
        assert_eq!(
            first.third_party.map(|t| t.primary),
            second.third_party.map(|t| t.primary)
        );
        assert!(
            QuotaLock::acquire(&dir.path().join("agy-quota.lock"))
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn concurrent_queries_fetch_once() {
        let dir = TempDir::new().unwrap();
        let calls = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|scope| {
            let handles: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        shared_quota(
                            dir.path(),
                            soon(),
                            UNIX_EPOCH,
                            || false,
                            || {
                                calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                std::thread::sleep(Duration::from_millis(100));
                                Some(QUOTA.to_string())
                            },
                        )
                    })
                })
                .collect();
            for handle in handles {
                assert!(handle.join().unwrap().is_some());
            }
        });
        assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 1);
    }

    #[test]
    fn cache_and_lock_write_failures_still_return_fetched_quota() {
        let dir = TempDir::new().unwrap();
        let cache = dir.path().join("agy-quota.json");
        std::fs::create_dir(&cache).unwrap();
        assert!(
            shared_quota(
                dir.path(),
                soon(),
                UNIX_EPOCH,
                || false,
                || Some(QUOTA.to_string())
            )
            .is_some()
        );
        assert!(
            QuotaLock::acquire(&dir.path().join("agy-quota.lock"))
                .unwrap()
                .is_some()
        );
        std::fs::remove_file(dir.path().join("agy-quota.lock")).unwrap();
        std::fs::create_dir(dir.path().join("agy-quota.lock")).unwrap();
        assert!(
            shared_quota(
                dir.path(),
                soon(),
                UNIX_EPOCH,
                || false,
                || Some(QUOTA.to_string())
            )
            .is_some()
        );
        assert!(
            !cache
                .with_extension(format!("{}.tmp", std::process::id()))
                .exists()
        );
    }

    #[test]
    fn stale_cache_is_refetched_and_a_failed_fetch_writes_nothing() {
        let dir = TempDir::new().unwrap();
        let cache = dir.path().join("agy-quota.json");
        std::fs::write(&cache, QUOTA).unwrap();
        set_age(&cache, 120);
        let mut calls = 0;
        assert!(
            shared_quota(
                dir.path(),
                soon(),
                UNIX_EPOCH,
                || false,
                || {
                    calls += 1;
                    None
                }
            )
            .is_none()
        );
        assert!(fresh_quota(&cache, UNIX_EPOCH).is_none());
        assert!(
            QuotaLock::acquire(&dir.path().join("agy-quota.lock"))
                .unwrap()
                .is_some()
        );
        assert!(
            shared_quota(
                dir.path(),
                soon(),
                UNIX_EPOCH,
                || false,
                || {
                    calls += 1;
                    Some(QUOTA.to_string())
                }
            )
            .is_some()
        );
        assert_eq!(calls, 2);
        assert!(fresh_quota(&cache, UNIX_EPOCH).is_some());
    }

    #[test]
    fn a_forced_query_ignores_a_cache_written_before_it_started() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("agy-quota.json"), QUOTA).unwrap();
        set_age(&dir.path().join("agy-quota.json"), 1);
        let mut calls = 0;
        assert!(
            shared_quota(
                dir.path(),
                soon(),
                SystemTime::now(),
                || false,
                || {
                    calls += 1;
                    Some(QUOTA.to_string())
                }
            )
            .is_some()
        );
        assert_eq!(calls, 1);
    }

    #[test]
    fn waiting_instance_uses_the_cache_written_by_the_lock_holder() {
        let dir = TempDir::new().unwrap();
        let (lock, cache) = (
            dir.path().join("agy-quota.lock"),
            dir.path().join("agy-quota.json"),
        );
        let held = QuotaLock::acquire(&lock).unwrap().unwrap();
        let holder = {
            let cache = cache.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                std::fs::write(&cache, QUOTA).unwrap();
                drop(held);
            })
        };
        let mut calls = 0;
        let got = shared_quota(
            dir.path(),
            soon(),
            UNIX_EPOCH,
            || false,
            || {
                calls += 1;
                None
            },
        );
        holder.join().unwrap();
        assert!(got.is_some());
        assert_eq!(calls, 0);
    }

    #[test]
    fn a_live_lock_waits_until_deadline_or_cancel_and_an_abandoned_lock_is_reused() {
        let dir = TempDir::new().unwrap();
        let lock = dir.path().join("agy-quota.lock");
        let held = QuotaLock::acquire(&lock).unwrap().unwrap();
        let mut calls = 0;
        let start = Instant::now();
        assert!(
            shared_quota(
                dir.path(),
                start + Duration::from_millis(300),
                UNIX_EPOCH,
                || false,
                || {
                    calls += 1;
                    None
                }
            )
            .is_none()
        );
        assert!(
            start.elapsed() >= Duration::from_millis(300)
                && start.elapsed() < Duration::from_secs(2)
        );
        assert!(
            shared_quota(
                dir.path(),
                soon(),
                UNIX_EPOCH,
                || true,
                || {
                    calls += 1;
                    None
                }
            )
            .is_none()
        );
        assert_eq!(calls, 0);
        drop(held);
        set_age(&lock, 120);
        assert!(
            shared_quota(
                dir.path(),
                soon(),
                UNIX_EPOCH,
                || false,
                || {
                    calls += 1;
                    Some(QUOTA.to_string())
                }
            )
            .is_some()
        );
        assert_eq!(calls, 1);
        assert!(QuotaLock::acquire(&lock).unwrap().is_some());
    }

    #[cfg(unix)]
    #[test]
    fn quota_command_runs_in_temp_with_null_stdin_and_handles_missing_or_failed_commands() {
        let mut command = Command::new("/bin/sh");
        command.env("TOKENDEX_TEST_USAGE", QUOTA).args([
            "-c",
            r#"
            case "$PWD" in */tokendex-*) ;; *) exit 2;; esac
            if read -r line; then exit 3; fi
            printf '%s' "$TOKENDEX_TEST_USAGE"
        "#,
        ]);
        assert!(run_quota_command(command, Duration::from_secs(2), || false).is_some());
        assert!(
            run_quota_command(
                Command::new("/tokendex-missing-agy"),
                Duration::from_secs(2),
                || false
            )
            .is_none()
        );
        let mut failed = Command::new("/bin/sh");
        failed
            .env("TOKENDEX_TEST_USAGE", QUOTA)
            .args(["-c", "printf '%s' \"$TOKENDEX_TEST_USAGE\"; exit 1"]);
        assert!(run_quota_command(failed, Duration::from_secs(2), || false).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn quota_timeout_and_cancellation_kill_and_reap_the_process() {
        for cancel in [false, true] {
            let dir = TempDir::new().unwrap();
            let pid_path = dir.path().join("pid");
            let mut command = Command::new("/bin/sh");
            command.env("TOKENDEX_TEST_PID", &pid_path).args([
                "-c",
                "printf '%s' $$ > \"$TOKENDEX_TEST_PID\"; exec /bin/sleep 30",
            ]);
            let start = Instant::now();
            let timeout = if cancel {
                Duration::from_secs(30)
            } else {
                Duration::from_millis(200)
            };
            assert!(
                run_quota_command(command, timeout, || cancel
                    && start.elapsed() >= Duration::from_millis(200))
                .is_none()
            );
            assert!(start.elapsed() < Duration::from_secs(2));
            let pid = std::fs::read_to_string(pid_path).unwrap();
            assert!(
                !Command::new("/bin/kill")
                    .args(["-0", &pid])
                    .stderr(Stdio::null())
                    .status()
                    .unwrap()
                    .success()
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_stays_at_fields_1_17_2() {
        let data = [0x0a, 11, 0x8a, 1, 8, 0x12, 6, 0x10, 7, 0x18, 11, 0x28, 13];
        let usage = parse_gen(&data).unwrap().usage;
        assert_eq!(
            [
                usage.input,
                usage.output,
                usage.cache_read,
                usage.cache_write
            ],
            [7, 11, 13, 0]
        );
    }

    #[test]
    fn workspace_uris_decode_to_project_names() {
        assert_eq!(
            uri_path("file:///Users/a/%20projects/my-app"),
            "/Users/a/ projects/my-app"
        );
        assert_eq!(uri_path("file:///x/100%"), "/x/100%");
    }

    #[test]
    fn uri_escaping_keeps_paths_with_spaces_openable() {
        assert_eq!(uri_escape(Path::new("/a b/c?.db")), "/a%20b/c%3F.db");
    }

    fn db_file(conn: &Connection) -> rusqlite::Result<PathBuf> {
        conn.query_row(
            "select file from pragma_database_list where name = 'main'",
            [],
            |r| r.get::<_, String>(0).map(PathBuf::from),
        )
    }

    fn contents(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|e| {
                let p = e.unwrap().path();
                (p.file_name().unwrap().into(), std::fs::read(&p).unwrap())
            })
            .collect()
    }

    #[test]
    fn wal_snapshots_with_the_same_name_are_isolated_and_do_not_touch_sources() {
        let a = TempDir::new().unwrap();
        let b = TempDir::new().unwrap();
        let paths = [a.path().join("same.db"), b.path().join("same.db")];
        let writers: Vec<_> = paths.iter().enumerate().map(|(i, p)| {
            let c = Connection::open(p).unwrap();
            c.execute_batch("pragma journal_mode=WAL; pragma wal_autocheckpoint=0; create table marker(value integer);").unwrap();
            c.execute("insert into marker values (?)", [i as i64]).unwrap();
            c
        }).collect();
        let before = [contents(a.path()), contents(b.path())];
        let copies = with_db(&paths[0], |ca| {
            with_db(&paths[1], |cb| {
                let copy_a = db_file(ca)?;
                let copy_b = db_file(cb)?;
                assert_ne!(copy_a, copy_b);
                assert_ne!(copy_a, paths[0]);
                assert_ne!(copy_b, paths[1]);
                assert_eq!(
                    ca.query_row("select value from marker", [], |r| r.get::<_, i64>(0))?,
                    0
                );
                assert_eq!(
                    cb.query_row("select value from marker", [], |r| r.get::<_, i64>(0))?,
                    1
                );
                Ok([copy_a, copy_b])
            })
        })
        .unwrap();
        assert_eq!([contents(a.path()), contents(b.path())], before);
        for p in copies {
            assert!(!p.parent().unwrap().exists());
        }
        drop(writers);
    }

    #[test]
    fn immutable_reads_do_not_create_sidecars() {
        let dir = TempDir::new().unwrap();
        let p = dir.path().join("immutable.db");
        Connection::open(&p)
            .unwrap()
            .execute_batch("create table marker(value integer);")
            .unwrap();
        let before = contents(dir.path());
        assert_eq!(
            with_db(&p, db_file).unwrap(),
            std::fs::canonicalize(&p).unwrap()
        );
        assert_eq!(contents(dir.path()), before);
    }

    #[test]
    fn duplicate_conversations_keep_the_copy_with_more_events_without_touching_sources() {
        let dir = TempDir::new().unwrap();
        let roots: Vec<_> = ["antigravity", "antigravity-ide", "antigravity-cli"]
            .iter()
            .map(|name| dir.path().join(name).join("conversations"))
            .collect();
        let data: [u8; 13] = [0x0a, 11, 0x8a, 1, 8, 0x12, 6, 0x10, 7, 0x18, 11, 0x28, 13];
        for (root, count) in roots.iter().zip([1, 3, 2]) {
            std::fs::create_dir_all(root).unwrap();
            let conn = Connection::open(root.join("same.db")).unwrap();
            conn.execute_batch("create table gen_metadata(idx integer, data blob);")
                .unwrap();
            for idx in 0..count {
                conn.execute(
                    "insert into gen_metadata values (?, ?)",
                    rusqlite::params![idx, data.as_slice()],
                )
                .unwrap();
            }
        }
        std::fs::copy(roots[0].join("same.db"), roots[1].join("unique.db")).unwrap();
        let before: Vec<_> = roots.iter().map(|r| contents(r)).collect();
        let mut parsed: Vec<_> = files(&roots)
            .into_iter()
            .map(|p| {
                let events = parse_db(&p, &HashMap::new()).unwrap();
                (p, events)
            })
            .collect();
        for _ in 0..2 {
            let events = merge(parsed.iter().map(|(p, e)| (p.as_path(), e.as_slice())));
            assert_eq!(events.len(), 4);
            assert_eq!(events.iter().filter(|e| &*e.session == "same").count(), 3);
            assert_eq!(events.iter().map(|e| e.usage.total()).sum::<u64>(), 124);
            parsed.reverse();
        }
        assert_eq!(
            roots.iter().map(|r| contents(r)).collect::<Vec<_>>(),
            before
        );
    }

    #[test]
    fn duplicate_event_count_ties_choose_a_stable_path_instead_of_summing_tokens() {
        let event = |tokens| Event {
            tool: Tool::Agy,
            fast: false,
            ts: 1,
            model: Arc::from("gemini"),
            session: Arc::from("same"),
            project: None,
            usage: Usage {
                input: tokens,
                ..Usage::default()
            },
        };
        let legacy = [event(100)];
        let ide = [event(900)];
        let paths = [
            Path::new("antigravity/conversations/same.db"),
            Path::new("antigravity-ide/conversations/same.db"),
        ];
        for files in [
            [(paths[0], legacy.as_slice()), (paths[1], ide.as_slice())],
            [(paths[1], ide.as_slice()), (paths[0], legacy.as_slice())],
        ] {
            let events = merge(files);
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].usage.total(), 100);
        }
    }
}
