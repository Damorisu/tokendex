//! Antigravity (agy CLI + IDE): `~/.gemini/antigravity{-cli,}/conversations/*.db`.
//!
//! Each conversation is a SQLite file. `gen_metadata.data` holds one protobuf per
//! model call; usage lives at field 1 → 17 → 2:
//!   2 = uncached input, 3 = output (= 9 + 10), 5 = cache read.
//! Timestamps are not stored there, so each call is dated by the `steps` row it
//! points at (`last_step_index`), whose metadata field 1 is a protobuf Timestamp.

use super::home;
use super::pb::{self, Val};
use crate::model::{Event, SourceInfo, Tool, Usage};
use rayon::prelude::*;
use rusqlite::{Connection, OpenFlags};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

fn roots() -> Vec<PathBuf> {
    let g = home().join(".gemini");
    vec![g.join("antigravity-cli/conversations"), g.join("antigravity/conversations")]
}

pub fn collect() -> (Vec<Event>, SourceInfo) {
    let roots: Vec<PathBuf> = roots().into_iter().filter(|r| r.is_dir()).collect();
    let files: Vec<PathBuf> = roots
        .iter()
        .filter_map(|r| std::fs::read_dir(r).ok())
        .flatten()
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "db"))
        .collect();
    let events: Vec<Event> = files
        .par_iter()
        .flat_map_iter(|p| parse_db(p).unwrap_or_default())
        .collect();
    let info = SourceInfo { found: !roots.is_empty(), files: files.len() };
    (events, info)
}

fn parse_db(p: &Path) -> rusqlite::Result<Vec<Event>> {
    let conn = Connection::open_with_flags(
        p,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(Duration::from_millis(300))?;

    let has_gen: i64 = conn.query_row(
        "select count(*) from sqlite_master where type='table' and name='gen_metadata'",
        [],
        |r| r.get(0),
    )?;
    if has_gen == 0 {
        return Ok(Vec::new());
    }

    let steps = step_times(&conn).unwrap_or_default();
    let mtime = std::fs::metadata(p)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let session = p
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();

    let mut stmt = conn.prepare("select data from gen_metadata order by idx")?;
    let rows = stmt.query_map([], |r| r.get::<_, Vec<u8>>(0))?;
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
        out.push(Event {
            tool: Tool::Agy,
            ts,
            model: g.model.unwrap_or_else(|| "gemini".into()),
            session: session.clone(),
            usage: g.usage,
        });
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
        if let Some(ts) = ts {
            map.insert(idx, ts as i64);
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
}
