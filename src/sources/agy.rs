//! Antigravity (agy CLI + IDE): `~/.gemini/antigravity{-cli,}/conversations/*.db`.
//!
//! Each conversation is a SQLite file. `gen_metadata.data` holds one protobuf per
//! model call; usage lives at field 1 → 17 → 2:
//!   2 = uncached input, 3 = output (= 9 + 10), 5 = cache read.
//! Timestamps are not stored there, so each call is dated by the `steps` row it
//! points at (`last_step_index`), whose metadata field 1 is a protobuf Timestamp.
//!
//! agy's files are never touched: a database is opened `immutable` (no locks, no
//! `-shm`), and when it has an un-checkpointed WAL a private copy is read instead.

use super::{TempDir, home};
use super::pb::{self, Val};
use crate::model::{Event, Tool, Usage, project_name};
use rusqlite::{Connection, OpenFlags};
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

pub fn roots() -> Vec<PathBuf> {
    let g = home().join(".gemini");
    [g.join("antigravity-cli/conversations"), g.join("antigravity/conversations")]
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

/// Files that say which workspace each conversation ran in (CLI + IDE).
pub fn workspace_sources() -> Vec<PathBuf> {
    let g = home().join(".gemini");
    vec![
        g.join("antigravity-cli/conversation_summaries.db"),
        g.join("antigravity/conversation_summaries.db"),
        g.join("antigravity-cli/history.jsonl"),
    ]
}

/// conversation id → project name.
pub fn workspaces() -> HashMap<String, Arc<str>> {
    let mut map = HashMap::new();
    let src = workspace_sources();
    // Oldest source first so the summaries databases win.
    if let Ok(text) = std::fs::read_to_string(&src[2]) {
        #[derive(Deserialize)]
        struct H {
            #[serde(rename = "conversationId")]
            conversation_id: Option<String>,
            workspace: Option<String>,
        }
        for line in text.lines() {
            if let Ok(H { conversation_id: Some(id), workspace: Some(ws) }) = serde_json::from_str::<H>(line)
                && let Some(name) = project_name(&ws)
            {
                map.insert(id, name);
            }
        }
    }
    for db in &src[..2] {
        if !db.is_file() {
            continue;
        }
        let rows = with_db(db, |c| {
            let mut stmt = c.prepare("select conversation_id, workspace_uris from conversation_summaries")?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            Ok(rows.flatten().collect::<Vec<_>>())
        });
        for (id, uris) in rows.unwrap_or_default() {
            let first = serde_json::from_str::<Vec<String>>(&uris).ok().and_then(|v| v.into_iter().next());
            if let Some(name) = first.as_deref().and_then(|u| project_name(&uri_path(u))) {
                map.insert(id, name);
            }
        }
    }
    map
}

/// `file:///Users/a/%20projects/x` → `/Users/a/ projects/x`
fn uri_path(uri: &str) -> String {
    let raw = uri.strip_prefix("file://").unwrap_or(uri).as_bytes();
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if raw[i] == b'%'
            && let (Some(h), Some(l)) = (raw.get(i + 1).and_then(|b| hex(*b)), raw.get(i + 2).and_then(|b| hex(*b)))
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
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn open_immutable(p: &Path) -> rusqlite::Result<Connection> {
    Connection::open_with_flags(
        format!("file:{}?immutable=1", uri_escape(p)),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
}

/// Run `f` against `p` without writing anything next to it: `immutable` when the WAL
/// is empty, otherwise against a private copy of the database + WAL so SQLite can
/// replay the WAL in our own temp directory.
fn with_db<T>(p: &Path, f: impl Fn(&Connection) -> rusqlite::Result<T>) -> rusqlite::Result<T> {
    let wal = wal_path(p);
    if std::fs::metadata(&wal).map(|m| m.len()).unwrap_or(0) == 0 {
        return f(&open_immutable(p)?);
    }
    let io_error = |e: std::io::Error| rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_IOERR), Some(e.to_string())
    );
    let dir = TempDir::new().map_err(io_error)?;
    let copy = dir.path().join("snapshot.db");
    let copy_wal = wal_path(&copy);
    std::fs::copy(p, &copy).and_then(|_| std::fs::copy(&wal, &copy_wal)).map_err(io_error)?;
    let conn = Connection::open_with_flags(&copy, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    f(&conn)
}

fn read_events(conn: &Connection, p: &Path, workspaces: &HashMap<String, Arc<str>>) -> rusqlite::Result<Vec<Event>> {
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
    let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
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
        let model = models.entry(name.clone()).or_insert_with(|| Arc::from(name)).clone();
        out.push(Event { tool: Tool::Agy, ts, model, session: session.clone(), project: project.clone(), usage: g.usage });
    }
    Ok(out)
}

/// step idx → unix seconds (from `steps.metadata` field 1 → seconds).
fn step_times(conn: &Connection) -> rusqlite::Result<BTreeMap<i64, i64>> {
    let mut stmt = conn.prepare("select idx, metadata from steps")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<Vec<u8>>>(1)?)))?;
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
    let mut g = Gen { usage: Usage::default(), model: None, step: None };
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
mod tests {
    use super::*;

    #[test]
    fn usage_stays_at_fields_1_17_2() {
        let data = [0x0a, 11, 0x8a, 1, 8, 0x12, 6, 0x10, 7, 0x18, 11, 0x28, 13];
        let usage = parse_gen(&data).unwrap().usage;
        assert_eq!([usage.input, usage.output, usage.cache_read, usage.cache_write], [7, 11, 13, 0]);
    }

    #[test]
    fn workspace_uris_decode_to_project_names() {
        assert_eq!(uri_path("file:///Users/a/%20projects/AI_DOC"), "/Users/a/ projects/AI_DOC");
        assert_eq!(uri_path("file:///x/100%"), "/x/100%");
    }

    #[test]
    fn uri_escaping_keeps_paths_with_spaces_openable() {
        assert_eq!(uri_escape(Path::new("/a b/c?.db")), "/a%20b/c%3F.db");
    }

    fn db_file(conn: &Connection) -> rusqlite::Result<PathBuf> {
        conn.query_row("select file from pragma_database_list where name = 'main'", [], |r| {
            r.get::<_, String>(0).map(PathBuf::from)
        })
    }

    fn contents(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        std::fs::read_dir(dir).unwrap().map(|e| {
            let p = e.unwrap().path();
            (p.file_name().unwrap().into(), std::fs::read(&p).unwrap())
        }).collect()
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
                assert_eq!(ca.query_row("select value from marker", [], |r| r.get::<_, i64>(0))?, 0);
                assert_eq!(cb.query_row("select value from marker", [], |r| r.get::<_, i64>(0))?, 1);
                Ok([copy_a, copy_b])
            })
        }).unwrap();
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
        Connection::open(&p).unwrap().execute_batch("create table marker(value integer);").unwrap();
        let before = contents(dir.path());
        assert_eq!(with_db(&p, db_file).unwrap(), std::fs::canonicalize(&p).unwrap());
        assert_eq!(contents(dir.path()), before);
    }
}
