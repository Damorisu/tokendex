pub mod agy;
pub mod claude;
pub mod codex;
pub mod pb;

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

pub fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

pub fn lossy(bytes: Vec<u8>) -> String {
    match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
    }
}

/// Text appended to `p` since byte `offset`, cut after the last complete line so a
/// line that is still being written is picked up on the next read.
/// Returns the text and the offset to resume from.
pub fn read_new_lines(p: &Path, offset: u64) -> Option<(String, u64)> {
    let mut f = File::open(p).ok()?;
    f.seek(SeekFrom::Start(offset)).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    let end = buf.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    buf.truncate(end);
    Some((lossy(buf), offset + end as u64))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn partial_lines_wait_for_their_newline() {
        let dir = std::env::temp_dir().join(format!("tokendex-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.jsonl");
        let mut f = File::create(&p).unwrap();
        f.write_all(b"one\ntw").unwrap();
        let (text, off) = read_new_lines(&p, 0).unwrap();
        assert_eq!((text.as_str(), off), ("one\n", 4));
        f.write_all(b"o\n").unwrap();
        let (text, off) = read_new_lines(&p, off).unwrap();
        assert_eq!((text.as_str(), off), ("two\n", 8));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
