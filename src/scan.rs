//! Incremental scanner. Remembers every log file's size and mtime and only re-reads
//! what changed: growing JSONL files are read from where the last pass stopped.

use crate::model::{Collected, Event, SourceInfo};
use crate::sources::{agy, claude, codex};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
struct Stamp {
    len: u64,
    mtime: Option<SystemTime>,
    /// agy only: the WAL also carries new rows.
    wal_len: u64,
    wal_mtime: Option<SystemTime>,
}

fn stamp(p: &Path) -> Option<Stamp> {
    let m = std::fs::metadata(p).ok()?;
    Some(Stamp { len: m.len(), mtime: m.modified().ok(), ..Stamp::default() })
}

struct Entry<T> {
    stamp: Stamp,
    dirty: bool,
    data: T,
}

type Files<T> = HashMap<PathBuf, Entry<T>>;

/// Bring `map` in line with `found`, then update dirty entries in parallel.
/// Returns whether anything changed.
fn sync<T: Send>(
    map: &mut Files<T>,
    found: Vec<(PathBuf, Stamp)>,
    new: impl Fn(&Path) -> T,
    update: impl Fn(&Path, &Stamp, &mut T) + Sync,
) -> bool {
    let present: HashSet<&PathBuf> = found.iter().map(|(p, _)| p).collect();
    let before = map.len();
    map.retain(|p, _| present.contains(p));
    let mut changed = map.len() != before;
    for (p, st) in &found {
        match map.get_mut(p) {
            Some(e) if e.stamp == *st => {}
            Some(e) => {
                e.stamp = *st;
                e.dirty = true;
            }
            None => {
                map.insert(p.clone(), Entry { stamp: *st, dirty: true, data: new(p) });
            }
        }
    }
    changed |= map.values().any(|e| e.dirty);
    map.par_iter_mut().filter(|(_, e)| e.dirty).for_each(|(p, e)| {
        update(p, &e.stamp, &mut e.data);
        e.dirty = false;
    });
    changed
}

fn stamped(paths: Vec<PathBuf>) -> Vec<(PathBuf, Stamp)> {
    paths.into_iter().filter_map(|p| stamp(&p).map(|s| (p, s))).collect()
}

#[derive(Default)]
pub struct Scanner {
    claude: Files<claude::ClaudeFile>,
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
        let found = [!c_roots.is_empty(), !x_roots.is_empty(), !a_roots.is_empty()];
        let mut changed = found != self.found;
        self.found = found;

        changed |= sync(
            &mut self.claude,
            stamped(claude::files(&c_roots)),
            claude::ClaudeFile::new,
            |p, st, f| f.update(p, st.len),
        );
        changed |= sync(
            &mut self.codex,
            stamped(codex::files(&x_roots)),
            codex::CodexFile::new,
            |p, st, f| f.update(p, st.len),
        );

        // A new workspace mapping relabels every agy conversation.
        let ws_stamps: Vec<Option<Stamp>> = agy::workspace_sources()
            .iter()
            .map(|p| {
                let mut s = stamp(p)?;
                if let Some(w) = stamp(&agy::wal_path(p)) {
                    s.wal_len = w.len;
                    s.wal_mtime = w.mtime;
                }
                Some(s)
            })
            .collect();
        if ws_stamps != self.agy_ws_stamps {
            self.agy_ws_stamps = ws_stamps;
            self.workspaces = Arc::new(agy::workspaces());
            self.agy.values_mut().for_each(|e| e.stamp = Stamp::default());
        }
        let agy_files = agy::files(&a_roots)
            .into_iter()
            .filter_map(|p| {
                let mut s = stamp(&p)?;
                if let Some(w) = stamp(&agy::wal_path(&p)) {
                    s.wal_len = w.len;
                    s.wal_mtime = w.mtime;
                }
                Some((p, s))
            })
            .collect();
        let ws = self.workspaces.clone();
        changed |= sync(&mut self.agy, agy_files, |_| Vec::new(), |p, _, ev| *ev = agy::parse_db(p, &ws));
        changed
    }

    pub fn collect(&self) -> Collected {
        let mut events = claude::merge(self.claude.values().map(|e| &e.data));
        let mut codex_files: Vec<(&PathBuf, &codex::CodexFile)> =
            self.codex.iter().map(|(p, e)| (p, &e.data)).collect();
        codex_files.sort_by(|a, b| a.0.cmp(b.0));
        let (codex_events, codex_limits) = codex::merge(codex_files.into_iter().map(|(_, f)| f));
        events.extend(codex_events);
        events.extend(self.agy.values().flat_map(|e| e.data.iter().cloned()));
        let info = |i: usize, n: usize| SourceInfo { found: self.found[i], files: n };
        Collected {
            events,
            codex_limits,
            sources: [info(0, self.claude.len()), info(1, self.codex.len()), info(2, self.agy.len())],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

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
        println!("first {first:?} · rescan {second:?} · collect {:?} · {} events", t.elapsed(), c.events.len());
        assert!(second < first);
    }
}
