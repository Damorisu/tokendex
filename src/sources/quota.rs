use super::home;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const FRESH: Duration = Duration::from_secs(55);

pub(super) struct Shelf<T> {
    pub(super) name: &'static str,
    pub(super) parse: fn(&str, i64) -> Option<T>,
}

pub(super) fn query<T>(
    shelf: Shelf<T>,
    timeout: Duration,
    forced: bool,
    cancelled: impl Fn() -> bool,
    fetch: impl Fn(Duration) -> Option<String>,
) -> Option<T> {
    let deadline = Instant::now() + timeout;
    let not_before = if forced {
        SystemTime::now()
    } else {
        UNIX_EPOCH
    };
    let fetch = || fetch(deadline.saturating_duration_since(Instant::now()));
    match dirs::cache_dir() {
        Some(dir) => shared(
            &dir.join("tokendex"),
            shelf,
            deadline,
            not_before,
            cancelled,
            fetch,
        ),
        None => fetch().and_then(|text| (shelf.parse)(&text, chrono::Local::now().timestamp())),
    }
}

pub(super) fn known(name: &str) -> [PathBuf; 3] {
    [
        Path::new("/opt/homebrew/bin").join(name),
        Path::new("/usr/local/bin").join(name),
        home().join(".local/bin").join(name),
    ]
}

pub(super) fn find_program(
    name: &str,
    path: Option<OsString>,
    known: &[PathBuf],
) -> Option<PathBuf> {
    path.iter()
        .flat_map(std::env::split_paths)
        .map(|dir| dir.join(name))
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

fn shared<T>(
    dir: &Path,
    shelf: Shelf<T>,
    deadline: Instant,
    not_before: SystemTime,
    cancelled: impl Fn() -> bool,
    mut fetch: impl FnMut() -> Option<String>,
) -> Option<T> {
    let parse_keeping_text = |text: String| {
        (shelf.parse)(&text, chrono::Local::now().timestamp()).map(|parsed| (parsed, text))
    };
    if std::fs::create_dir_all(dir).is_err() {
        return fetch()
            .and_then(parse_keeping_text)
            .map(|(parsed, _)| parsed);
    }
    let cache = dir.join(format!("{}.json", shelf.name));
    let lock = dir.join(format!("{}.lock", shelf.name));
    loop {
        if let Some(parsed) = fresh(&cache, not_before, shelf.parse) {
            return Some(parsed);
        }
        if cancelled() || Instant::now() >= deadline {
            return None;
        }
        let held = match Lock::acquire(&lock) {
            Ok(held) => held,
            Err(_) => {
                return fetch()
                    .and_then(parse_keeping_text)
                    .map(|(parsed, _)| parsed);
            }
        };
        if let Some(_held) = held {
            if let Some(parsed) = fresh(&cache, not_before, shelf.parse) {
                return Some(parsed);
            }
            let (parsed, text) = fetch().and_then(parse_keeping_text)?;
            store(&cache, &text);
            return Some(parsed);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn fresh<T>(cache: &Path, not_before: SystemTime, parse: fn(&str, i64) -> Option<T>) -> Option<T> {
    let modified = cache.metadata().ok()?.modified().ok()?;
    if modified < not_before || modified.elapsed().ok()? > FRESH {
        return None;
    }
    let text = std::fs::read_to_string(cache).ok()?;
    let ts = i64::try_from(modified.duration_since(UNIX_EPOCH).ok()?.as_secs()).ok()?;
    parse(&text, ts)
}

fn store(cache: &Path, text: &str) {
    let tmp = cache.with_extension(format!("{}.tmp", std::process::id()));
    if std::fs::write(&tmp, text).is_err() || std::fs::rename(&tmp, cache).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

struct Lock(std::fs::File);

impl Lock {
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

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::TempDir;

    const SHELF: Shelf<i64> = Shelf {
        name: "a-quota",
        parse: |text, _| text.parse().ok(),
    };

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
        let path = dir.join("tool");
        std::fs::write(&path, "").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[cfg(unix)]
    #[test]
    fn a_program_is_found_on_path_first_then_in_known_install_dirs() {
        let (on_path, brew, empty) = (
            TempDir::new().unwrap(),
            TempDir::new().unwrap(),
            TempDir::new().unwrap(),
        );
        let brew_tool = executable(brew.path());
        let known = [empty.path().join("tool"), brew_tool.clone()];
        let without = std::env::join_paths([empty.path()]).unwrap();
        assert_eq!(
            find_program("tool", Some(without.clone()), &known),
            Some(brew_tool.clone())
        );
        assert_eq!(find_program("tool", None, &known), Some(brew_tool));
        let path_tool = executable(on_path.path());
        let with = std::env::join_paths([empty.path(), on_path.path()]).unwrap();
        assert_eq!(find_program("tool", Some(with), &known), Some(path_tool));
        std::fs::write(empty.path().join("tool"), "").unwrap();
        assert_eq!(
            find_program("tool", Some(without), &[empty.path().join("tool")]),
            None
        );
    }

    #[test]
    fn a_shared_query_fetches_once_and_reuses_the_fresh_cache() {
        let dir = TempDir::new().unwrap();
        let mut calls = 0;
        let first = shared(
            dir.path(),
            SHELF,
            soon(),
            UNIX_EPOCH,
            || false,
            || {
                calls += 1;
                Some("7".to_string())
            },
        )
        .unwrap();
        let second = shared(
            dir.path(),
            SHELF,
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
        assert_eq!((first, second), (7, 7));
        assert!(
            Lock::acquire(&dir.path().join("a-quota.lock"))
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
                        shared(
                            dir.path(),
                            SHELF,
                            soon(),
                            UNIX_EPOCH,
                            || false,
                            || {
                                calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                std::thread::sleep(Duration::from_millis(100));
                                Some("7".to_string())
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
    fn cache_and_lock_write_failures_still_return_what_was_fetched() {
        let dir = TempDir::new().unwrap();
        let cache = dir.path().join("a-quota.json");
        std::fs::create_dir(&cache).unwrap();
        assert!(
            shared(
                dir.path(),
                SHELF,
                soon(),
                UNIX_EPOCH,
                || false,
                || Some("7".to_string())
            )
            .is_some()
        );
        assert!(
            Lock::acquire(&dir.path().join("a-quota.lock"))
                .unwrap()
                .is_some()
        );
        std::fs::remove_file(dir.path().join("a-quota.lock")).unwrap();
        std::fs::create_dir(dir.path().join("a-quota.lock")).unwrap();
        assert!(
            shared(
                dir.path(),
                SHELF,
                soon(),
                UNIX_EPOCH,
                || false,
                || Some("7".to_string())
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
        let cache = dir.path().join("a-quota.json");
        std::fs::write(&cache, "7").unwrap();
        set_age(&cache, 120);
        let mut calls = 0;
        assert!(
            shared(
                dir.path(),
                SHELF,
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
        assert!(fresh(&cache, UNIX_EPOCH, SHELF.parse).is_none());
        assert!(
            Lock::acquire(&dir.path().join("a-quota.lock"))
                .unwrap()
                .is_some()
        );
        assert!(
            shared(
                dir.path(),
                SHELF,
                soon(),
                UNIX_EPOCH,
                || false,
                || {
                    calls += 1;
                    Some("7".to_string())
                }
            )
            .is_some()
        );
        assert_eq!(calls, 2);
        assert!(fresh(&cache, UNIX_EPOCH, SHELF.parse).is_some());
    }

    #[test]
    fn a_forced_query_ignores_a_cache_written_before_it_started() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("a-quota.json"), "7").unwrap();
        set_age(&dir.path().join("a-quota.json"), 1);
        let mut calls = 0;
        assert!(
            shared(
                dir.path(),
                SHELF,
                soon(),
                SystemTime::now(),
                || false,
                || {
                    calls += 1;
                    Some("7".to_string())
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
            dir.path().join("a-quota.lock"),
            dir.path().join("a-quota.json"),
        );
        let held = Lock::acquire(&lock).unwrap().unwrap();
        let holder = {
            let cache = cache.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                std::fs::write(&cache, "7").unwrap();
                drop(held);
            })
        };
        let mut calls = 0;
        let got = shared(
            dir.path(),
            SHELF,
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
        let lock = dir.path().join("a-quota.lock");
        let held = Lock::acquire(&lock).unwrap().unwrap();
        let mut calls = 0;
        let start = Instant::now();
        assert!(
            shared(
                dir.path(),
                SHELF,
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
            shared(
                dir.path(),
                SHELF,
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
            shared(
                dir.path(),
                SHELF,
                soon(),
                UNIX_EPOCH,
                || false,
                || {
                    calls += 1;
                    Some("7".to_string())
                }
            )
            .is_some()
        );
        assert_eq!(calls, 1);
        assert!(Lock::acquire(&lock).unwrap().is_some());
    }
}
