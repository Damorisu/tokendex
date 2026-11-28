//! Shared data model: every source is normalised into `Event`s.

use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Tool {
    Claude,
    Codex,
    Agy,
}

impl Tool {
    pub const ALL: [Tool; 3] = [Tool::Claude, Tool::Codex, Tool::Agy];

    pub fn name(self) -> &'static str {
        match self {
            Tool::Claude => "Claude",
            Tool::Codex => "Codex",
            Tool::Agy => "agy",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Tool::Claude => "claude",
            Tool::Codex => "codex",
            Tool::Agy => "agy",
        }
    }

    pub fn idx(self) -> usize {
        self as usize
    }
}

/// Token counts, normalised so the four fields never overlap.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    /// Uncached input tokens.
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

impl Usage {
    pub fn total(&self) -> u64 {
        self.input
            .saturating_add(self.output)
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_write)
    }

    pub fn cache(&self) -> u64 {
        self.cache_read.saturating_add(self.cache_write)
    }

    pub fn add(&mut self, o: &Usage) {
        self.input = self.input.saturating_add(o.input);
        self.output = self.output.saturating_add(o.output);
        self.cache_read = self.cache_read.saturating_add(o.cache_read);
        self.cache_write = self.cache_write.saturating_add(o.cache_write);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub tool: Tool,
    /// Unix seconds.
    pub ts: i64,
    pub model: Arc<str>,
    pub session: Arc<str>,
    /// Working directory name the session ran in, when the log records it.
    pub project: Option<Arc<str>>,
    pub usage: Usage,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RateWindow {
    pub used_percent: f64,
    pub window_minutes: u64,
    pub resets_at: Option<i64>,
}

/// A tool's officially reported plan limits and their observation time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RateSnapshot {
    pub ts: i64,
    pub primary: Option<RateWindow>,
    pub secondary: Option<RateWindow>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AgyQuotaStatus {
    #[default]
    Pending,
    Ready,
    Off,
    Failed,
}

impl AgyQuotaStatus {
    pub fn note(self) -> &'static str {
        match self {
            Self::Pending => "agy /usage pending",
            Self::Ready => "",
            Self::Off => "agy quota off",
            Self::Failed => "agy /usage failed",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SourceInfo {
    pub found: bool,
    pub files: usize,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Collected {
    pub events: Vec<Event>,
    /// Tool order: Claude, Codex, agy.
    pub limits: [Option<RateSnapshot>; 3],
    pub agy_quota_status: AgyQuotaStatus,
    /// Separate allowance for Claude/GPT models accessed through agy.
    pub agy_third_party_limits: Option<RateSnapshot>,
    pub sources: [SourceInfo; 3],
}

pub fn parse_ts(s: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|d| d.timestamp())
}

/// Byte-substring search, used to skip JSON lines before parsing them.
pub fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

/// Last path component of a working directory, used as the project name.
pub fn project_name(cwd: &str) -> Option<Arc<str>> {
    let name = cwd.trim_end_matches('/').rsplit('/').next()?;
    (!name.is_empty()).then(|| Arc::from(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_saturates_instead_of_wrapping() {
        let mut usage = Usage {
            input: u64::MAX,
            output: 1,
            cache_read: u64::MAX,
            cache_write: 1,
        };
        assert_eq!(usage.total(), u64::MAX);
        assert_eq!(usage.cache(), u64::MAX);
        usage.add(&Usage {
            input: 1,
            output: u64::MAX,
            cache_read: 1,
            cache_write: u64::MAX,
        });
        assert_eq!(
            [
                usage.input,
                usage.output,
                usage.cache_read,
                usage.cache_write
            ],
            [u64::MAX; 4]
        );
    }

    #[test]
    fn project_name_is_the_last_component() {
        assert_eq!(
            project_name("/Users/a/ projects/tokendex/").as_deref(),
            Some("tokendex")
        );
        assert_eq!(project_name("/"), None);
    }
}
