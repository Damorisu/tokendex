pub mod agy;
pub mod claude;
pub mod codex;
pub mod pb;

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

pub fn lossy(bytes: Vec<u8>) -> String {
    match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
    }
}

/// A separate directory for each database snapshot or test fixture.
pub(crate) struct TempDir(PathBuf);

impl TempDir {
    pub fn new() -> std::io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let p = std::env::temp_dir().join(format!(
                "tokendex-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let mut builder = std::fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            match builder.create(&p) {
                Ok(()) => return Ok(Self(p)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Default)]
pub struct LineCursor {
    offset: u64,
    /// Verify the consumed boundary before treating a longer file as an append.
    tail: Vec<u8>,
}

pub struct NewLines {
    pub text: String,
    pub cursor: LineCursor,
    pub reset: bool,
}

/// Text appended to `p` since the cursor, cut after the last complete line so a
/// line that is still being written is picked up on the next read.
/// Stop at the scanned length, even if the writer appends while we are reading.
/// A changed boundary means the file was rewritten, even if it grew in place.
pub fn read_new_lines(p: &Path, cursor: &LineCursor, len: u64, append: bool) -> Option<NewLines> {
    const TAIL: usize = 128;
    let mut f = File::open(p).ok()?;
    let mut reset = !append || cursor.offset > len;
    let mut offset = if reset { 0 } else { cursor.offset };
    if offset > 0 {
        f.seek(SeekFrom::Start(offset - cursor.tail.len() as u64)).ok()?;
        let mut tail = vec![0; cursor.tail.len()];
        f.read_exact(&mut tail).ok()?;
        if tail != cursor.tail {
            reset = true;
            offset = 0;
        }
    }
    let remaining = len.checked_sub(offset)?;
    f.seek(SeekFrom::Start(offset)).ok()?;
    let mut buf = Vec::new();
    f.take(remaining).read_to_end(&mut buf).ok()?;
    if buf.len() as u64 != remaining {
        return None;
    }
    let end = buf.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    buf.truncate(end);
    let mut tail = if reset { Vec::new() } else { cursor.tail.clone() };
    tail.extend_from_slice(&buf[buf.len().saturating_sub(TAIL)..]);
    if tail.len() > TAIL {
        tail.drain(..tail.len() - TAIL);
    }
    Some(NewLines {
        text: lossy(buf),
        cursor: LineCursor { offset: offset + end as u64, tail },
        reset,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn partial_lines_wait_for_their_newline() {
        let dir = TempDir::new().unwrap();
        let p = dir.path().join("a.jsonl");
        let mut f = File::create(&p).unwrap();
        f.write_all(b"one\ntw").unwrap();
        let read = read_new_lines(&p, &LineCursor::default(), 6, false).unwrap();
        assert_eq!((read.text.as_str(), read.cursor.offset), ("one\n", 4));
        f.write_all(b"o\n").unwrap();
        let read = read_new_lines(&p, &read.cursor, 8, true).unwrap();
        assert_eq!((read.text.as_str(), read.cursor.offset), ("two\n", 8));
        assert!(!read.reset);
    }

    #[test]
    fn reads_stop_at_the_scanned_length_and_reject_short_reads() {
        let dir = TempDir::new().unwrap();
        let p = dir.path().join("a.jsonl");
        std::fs::write(&p, "one\ntwo\n").unwrap();
        let read = read_new_lines(&p, &LineCursor::default(), 4, false).unwrap();
        assert_eq!((read.text.as_str(), read.cursor.offset), ("one\n", 4));
        let read = read_new_lines(&p, &read.cursor, 8, true).unwrap();
        assert_eq!((read.text.as_str(), read.cursor.offset), ("two\n", 8));
        assert!(read_new_lines(&p, &LineCursor::default(), 9, false).is_none());
    }
}
