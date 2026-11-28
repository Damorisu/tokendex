//! Incremental scanner. Remembers every log file's size and mtime and only re-reads
//! what changed: growing JSONL files are read from where the last pass stopped.

use crate::model::{Collected, Event, RateSnapshot, SourceInfo};
use crate::sources::{agy, claude, codex};
use rayon::prelude::*;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

/// Choose the data source before any filesystem scan or quota command can run.
pub enum Source {
    Local(Scanner),
    Demo(crate::demo::Demo),
}

impl Source {
    pub fn new(demo: bool, now: i64) -> Self {
        if demo {
            Self::Demo(crate::demo::Demo::new(now))
        } else {
            Self::Local(Scanner::default())
        }
    }

    pub fn refresh(&mut self, now: i64) -> bool {
        match self {
            Self::Local(scanner) => scanner.refresh(),
            Self::Demo(demo) => demo.refresh(now),
        }
    }

    pub fn collect(&self) -> Collected {
        match self {
            Self::Local(scanner) => scanner.collect(),
            Self::Demo(demo) => demo.collect(),
        }
    }

    pub fn once(demo: bool, agy_quota: bool, now: i64) -> Collected {
        let mut source = Self::new(demo, now);
        source.refresh(now);
        let mut data = source.collect();
        if !demo {
            agy::QuotaState::once(agy_quota).apply(&mut data);
        }
        data
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
struct Stamp {
    len: u64,
    mtime: Option<SystemTime>,
    #[cfg(unix)]
    file_id: (u64, u64),
    /// agy only: the WAL also carries new rows.
    wal_len: u64,
    wal_mtime: Option<SystemTime>,
    #[cfg(unix)]
    wal_id: (u64, u64),
}

fn stamp(p: &Path) -> Option<Stamp> {
    let m = std::fs::metadata(p).ok()?;
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    Some(Stamp {
        len: m.len(),
        mtime: m.modified().ok(),
        #[cfg(unix)]
        file_id: (m.dev(), m.ino()),
        ..Stamp::default()
    })
}

impl Stamp {
    fn appended_to(self, prev: Self) -> bool {
        #[cfg(unix)]
        if self.file_id != prev.file_id {
            return false;
        }
        self.len > prev.len
    }
}

struct Entry<T> {
    /// Last successfully read snapshot. Failed reads must be retried.
    stamp: Option<Stamp>,
    data: T,
}

type Files<T> = HashMap<PathBuf, Entry<T>>;

/// Bring `map` in line with `found`, then update changed entries in parallel.
/// Returns whether anything changed.
fn sync<T: Send>(
    map: &mut Files<T>,
    found: Vec<(PathBuf, Stamp)>,
    new: impl Fn(&Path) -> T,
    update: impl Fn(&Path, &Stamp, bool, &mut T) -> bool + Sync,
) -> bool {
    let found: HashMap<PathBuf, Stamp> = found.into_iter().collect();
    let before = map.len();
    map.retain(|p, _| found.contains_key(p));
    let removed = map.len() != before;
    let retained = map.len();
    for p in found.keys() {
        map.entry(p.clone()).or_insert_with(|| Entry {
            stamp: None,
            data: new(p),
        });
    }
    let added = map.len() != retained;
    let updated = map
        .par_iter_mut()
        .map(|(p, e)| {
            let st = found[p];
            if e.stamp == Some(st) {
                return false;
            }
            let append = e.stamp.is_some_and(|prev| st.appended_to(prev));
            if update(p, &st, append, &mut e.data) {
                e.stamp = Some(st);
                return true;
            }
            false
        })
        .reduce(|| false, |a, b| a || b);
    removed || added || updated
}

fn stamped(paths: Vec<PathBuf>) -> Vec<(PathBuf, Stamp)> {
    paths
        .into_iter()
        .filter_map(|p| stamp(&p).map(|s| (p, s)))
        .collect()
}

#[derive(Default)]
pub struct Scanner {
    claude: Files<claude::ClaudeFile>,
    claude_limits: Files<Option<RateSnapshot>>,
    codex: Files<codex::CodexFile>,
    agy: Files<Vec<Event>>,
    agy_ws_stamps: Vec<Option<Stamp>>,
    workspaces: Arc<HashMap<String, Arc<str>>>,
    found: [bool; 3],
}

impl Scanner {
    /// One pass over all sources. Returns whether anything changed.
    pub fn refresh(&mut self) -> bool {
        let (c_roots, x_roots, a_roots) = (claude::roots(), codex::roots(), agy::roots());
        let found = [
            !c_roots.is_empty(),
            !x_roots.is_empty(),
            !a_roots.is_empty(),
        ];
        let mut changed = found != self.found;
        self.found = found;

        changed |= sync(
            &mut self.claude,
            stamped(claude::files(&c_roots)),
            claude::ClaudeFile::new,
            |p, st, append, f| f.update(p, st.len, append),
        );
        changed |= self.refresh_claude_limits(claude::usage_files());
        changed |= sync(
            &mut self.codex,
            stamped(codex::files(&x_roots)),
            codex::CodexFile::new,
            |p, st, append, f| f.update(p, st.len, append),
        );

        // A new workspace mapping relabels every agy conversation.
        let ws_stamps: Vec<Option<Stamp>> = agy::workspace_sources()
            .iter()
            .map(|p| {
                let mut s = stamp(p)?;
                if let Some(w) = stamp(&agy::wal_path(p)) {
                    s.wal_len = w.len;
                    s.wal_mtime = w.mtime;
                    #[cfg(unix)]
                    {
                        s.wal_id = w.file_id;
                    }
                }
                Some(s)
            })
            .collect();
        if ws_stamps != self.agy_ws_stamps {
            self.agy_ws_stamps = ws_stamps;
            self.workspaces = Arc::new(agy::workspaces());
            self.agy.values_mut().for_each(|e| e.stamp = None);
        }
        let agy_files = agy::files(&a_roots)
            .into_iter()
            .filter_map(|p| {
                let mut s = stamp(&p)?;
                if let Some(w) = stamp(&agy::wal_path(&p)) {
                    s.wal_len = w.len;
                    s.wal_mtime = w.mtime;
                    #[cfg(unix)]
                    {
                        s.wal_id = w.file_id;
                    }
                }
                Some((p, s))
            })
            .collect();
        let ws = self.workspaces.clone();
        changed |= sync(
            &mut self.agy,
            agy_files,
            |_| Vec::new(),
            |p, _, _, ev| {
                let Some(events) = agy::parse_db(p, &ws) else {
                    return false;
                };
                *ev = events;
                true
            },
        );
        changed
    }

    fn refresh_claude_limits(&mut self, paths: Vec<PathBuf>) -> bool {
        sync(
            &mut self.claude_limits,
            stamped(paths),
            |_| None,
            |p, _, _, data| {
                // An invalid or unreadable snapshot must clear the previous limits.
                *data = std::fs::read_to_string(p)
                    .ok()
                    .and_then(|text| claude::parse_limits(&text));
                true
            },
        )
    }

    pub fn collect(&self) -> Collected {
        let mut events = claude::merge(self.claude.values().map(|e| &e.data));
        let mut codex_files: Vec<(&PathBuf, &codex::CodexFile)> =
            self.codex.iter().map(|(p, e)| (p, &e.data)).collect();
        codex_files.sort_by(|a, b| a.0.cmp(b.0));
        let (codex_events, codex_limits) = codex::merge(codex_files.into_iter().map(|(_, f)| f));
        events.extend(codex_events);
        events.extend(agy::merge(
            self.agy
                .iter()
                .map(|(p, e)| (p.as_path(), e.data.as_slice())),
        ));
        let info = |i: usize, n: usize| SourceInfo {
            found: self.found[i],
            files: n,
        };
        Collected {
            events,
            limits: [
                self.claude_limits
                    .values()
                    .filter_map(|e| e.data)
                    .max_by_key(|s| s.ts),
                codex_limits,
                None,
            ],
            sources: [
                info(0, self.claude.len()),
                info(1, self.codex.len()),
                info(2, self.agy.len()),
            ],
            ..Collected::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Tool;
    use crate::sources::TempDir;
    use std::io::Write;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;
    use std::time::Instant;

    fn line(tool: Tool, id: usize, tokens: u64) -> String {
        (match tool {
            Tool::Claude => format!(
                r#"{{"type":"assistant","timestamp":"2026-01-01T00:00:{id:02}Z","message":{{"id":"m{id}","usage":{{"input_tokens":{tokens}}}}}}}"#
            ),
            Tool::Codex => format!(
                r#"{{"timestamp":"2026-01-01T00:00:{id:02}Z","type":"event_msg","payload":{{"type":"token_count","info":{{"total_token_usage":{{"input_tokens":{tokens},"total_tokens":{tokens}}}}}}}}}"#
            ),
            Tool::Agy => unreachable!(),
        }) + "\n"
    }

    fn refresh_file(s: &mut Scanner, tool: Tool, p: &Path) -> bool {
        let found = stamped(vec![p.to_owned()]);
        match tool {
            Tool::Claude => sync(
                &mut s.claude,
                found,
                claude::ClaudeFile::new,
                |p, st, append, f| f.update(p, st.len, append),
            ),
            Tool::Codex => sync(
                &mut s.codex,
                found,
                codex::CodexFile::new,
                |p, st, append, f| f.update(p, st.len, append),
            ),
            Tool::Agy => unreachable!(),
        }
    }

    fn assert_usage(s: &Scanner, count: usize, tokens: u64) {
        let c = s.collect();
        assert_eq!(c.events.len(), count);
        assert_eq!(
            c.events.iter().map(|e| e.usage.total()).sum::<u64>(),
            tokens
        );
    }

    fn rewrite(p: &Path, text: &str) {
        let modified = std::fs::metadata(p).unwrap().modified().unwrap();
        std::fs::write(p, text).unwrap();
        std::fs::File::open(p)
            .unwrap()
            .set_modified(modified + Duration::from_secs(1))
            .unwrap();
    }

    #[test]
    fn jsonl_appends_partial_lines_and_rewrites_do_not_lose_or_repeat_events() {
        for tool in [Tool::Claude, Tool::Codex] {
            let dir = TempDir::new().unwrap();
            let p = dir.path().join("log.jsonl");
            let mut s = Scanner::default();
            let a = line(tool, 1, 100);
            let b = line(tool, 2, 250);
            let half = b.len() / 2;
            std::fs::write(&p, format!("{a}{}", &b[..half])).unwrap();
            assert!(refresh_file(&mut s, tool, &p));
            assert_usage(&s, 1, 100);
            std::fs::OpenOptions::new()
                .append(true)
                .open(&p)
                .unwrap()
                .write_all(b[half..].as_bytes())
                .unwrap();
            assert!(refresh_file(&mut s, tool, &p));
            assert_usage(&s, 2, if tool == Tool::Codex { 250 } else { 350 });
            assert!(!refresh_file(&mut s, tool, &p));

            let replacement = line(tool, 3, 900) + &line(tool, 4, 950);
            assert_eq!(replacement.len(), a.len() + b.len());
            rewrite(&p, &replacement);
            assert!(refresh_file(&mut s, tool, &p));
            assert_usage(&s, 2, if tool == Tool::Codex { 950 } else { 1850 });

            // A truncate-and-rewrite can grow past the old length between scans.
            rewrite(&p, &(a.clone() + &b + &line(tool, 5, 300)));
            assert!(refresh_file(&mut s, tool, &p));
            assert_usage(&s, 3, if tool == Tool::Codex { 300 } else { 650 });

            // Shrink the physical file while keeping it longer than the offset
            // of the last complete line.
            std::fs::OpenOptions::new()
                .append(true)
                .open(&p)
                .unwrap()
                .write_all(&vec![b'x'; 4096])
                .unwrap();
            assert!(refresh_file(&mut s, tool, &p));
            rewrite(
                &p,
                &(line(tool, 3, 900)
                    + &line(tool, 4, 950)
                    + &line(tool, 5, 975)
                    + &line(tool, 6, 999)),
            );
            assert!(refresh_file(&mut s, tool, &p));
            assert_usage(&s, 4, if tool == Tool::Codex { 999 } else { 3824 });

            #[cfg(unix)]
            {
                let other = dir.path().join("replacement.jsonl");
                std::fs::write(
                    &other,
                    a + &b + &line(tool, 5, 300) + &line(tool, 6, 400) + &line(tool, 7, 500),
                )
                .unwrap();
                std::fs::rename(&other, &p).unwrap();
                assert!(refresh_file(&mut s, tool, &p));
                assert_usage(&s, 5, if tool == Tool::Codex { 500 } else { 1550 });
            }
            std::fs::remove_file(&p).unwrap();
            assert!(refresh_file(&mut s, tool, &p));
            assert_usage(&s, 0, 0);
        }
    }

    #[test]
    fn failed_reads_are_retried_without_another_metadata_change() {
        let mut files = Files::<usize>::new();
        let p = PathBuf::from("log.jsonl");
        let attempts = AtomicUsize::new(0);
        let refresh = |files: &mut Files<usize>| {
            sync(
                files,
                vec![(p.clone(), Stamp::default())],
                |_| 7,
                |_, _, _, value| {
                    if attempts.fetch_add(1, Ordering::Relaxed) == 0 {
                        return false;
                    }
                    *value = 42;
                    true
                },
            )
        };
        assert!(refresh(&mut files));
        assert_eq!(files[&p].data, 7);
        assert!(refresh(&mut files));
        assert_eq!(files[&p].data, 42);
        assert!(!refresh(&mut files));
        assert_eq!(attempts.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn claude_limits_track_size_mtime_corruption_and_removal() {
        let dir = TempDir::new().unwrap();
        let p = dir.path().join("usage.json");
        let mut scanner = Scanner::default();
        let refresh = |scanner: &mut Scanner| scanner.refresh_claude_limits(vec![p.clone()]);
        let snapshot = |pct| {
            format!(r#"{{"five_hour":{{"used_percentage":{pct},"resets_at":20000}},"at":19000}}"#)
        };
        let used = |s: &Scanner| {
            s.collect().limits[Tool::Claude.idx()]
                .unwrap()
                .primary
                .unwrap()
                .used_percent
        };
        assert!(!refresh(&mut scanner));
        assert!(scanner.collect().limits.iter().all(Option::is_none));
        std::fs::write(&p, snapshot(64)).unwrap();
        assert!(refresh(&mut scanner));
        assert_eq!(used(&scanner), 64.0);
        assert!(!refresh(&mut scanner));
        // Same length, different mtime.
        rewrite(&p, &snapshot(42));
        assert!(refresh(&mut scanner));
        assert_eq!(used(&scanner), 42.0);
        // Size alone changes while the mtime is kept.
        let modified = std::fs::metadata(&p).unwrap().modified().unwrap();
        std::fs::write(&p, snapshot(7)).unwrap();
        std::fs::File::open(&p)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        assert!(refresh(&mut scanner));
        assert_eq!(used(&scanner), 7.0);
        rewrite(&p, "{");
        assert!(refresh(&mut scanner));
        assert!(scanner.collect().limits[0].is_none());
        assert!(!refresh(&mut scanner));
        rewrite(&p, &snapshot(10));
        assert!(refresh(&mut scanner));
        assert_eq!(used(&scanner), 10.0);
        std::fs::remove_file(&p).unwrap();
        assert!(refresh(&mut scanner));
        assert!(scanner.collect().limits[0].is_none());
    }

    /// Run against the real logs: `cargo test --release -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn rescans_after_the_first_are_cheap() {
        let mut s = Scanner::default();
        let t = Instant::now();
        s.refresh();
        let first = t.elapsed();
        let t = Instant::now();
        s.refresh();
        let second = t.elapsed();
        let t = Instant::now();
        let c = s.collect();
        println!(
            "first {first:?} · rescan {second:?} · collect {:?} · {} events",
            t.elapsed(),
            c.events.len()
        );
        assert!(second < first);
    }
}
