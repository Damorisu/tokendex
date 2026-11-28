# tokendex

A live terminal dashboard for token usage and remaining plan limits across **Claude Code**, **Codex CLI**, and **Antigravity (`agy`)**.

![tokendex dashboard rendered with demo data](docs/images/dashboard-140x45.png)

*All screenshots in this README are generated from deterministic synthetic data (`tokendex --demo`).*

## Features

- **Live totals header**: Today's combined tokens in large block numerals, per-tool breakdown, 7-day / 30-day / yesterday totals, 5-minute burn rate (`tokens/min`), live session count (activity within the last 2 minutes), and a "first to run out" callout when any active allowance is projected to exhaust before reset.
- **Per-tool allowance cards**: Remaining 5-hour and weekly official gauges (`% left`) for Claude, Codex, and `agy`, along with estimated remaining tokens, reset countdowns, 5-minute burn rate + 60-minute sparkline, exhaustion ETA, and status alerts (`▲ low` below 20%, `▲ almost out` below 5%). The `agy` card also displays its separate Claude/GPT (`3p`) allowance when space permits.
- **60-minute live bar chart**: Stacked per-tool usage at 1 column per minute (`tokens/min`), smoothly cropping older minutes on narrow terminals.
- **Responsive 2×2 analytics grid** (adapts from 60 to 220 columns):
  - **Daily tokens**: Stacked daily totals over `7`, `14`, `30`, `60`, or `90` days.
  - **Today · token composition**: Input (`█`), output (`▓`), and cache (`░`) breakdown per tool.
  - **Activity by hour (7d)**: 7-day × 24-hour intensity heatmap across all tools.
  - **Top models**: Highest-usage models in the selected range.
- **Sessions view (`Tab`)**: Filter by tool (`t`), sort by `last active`, `tokens`, or `last hour` (`s`), and inspect project, model, start/last-active timestamps, input/output/cache split, and a 1-hour sparkline for every session.
- **Fast incremental scanning**: Remembers file size, modification time, and Unix device/inode (plus SQLite WAL metadata), reading only newly appended complete lines from uncompressed JSONL logs and reparsing changed compressed logs or SQLite databases — rescans typically complete in a few milliseconds.
- **Color-vision-safe palette**: Tool colors (orange for Claude, blue for Codex, aqua for `agy`) are reserved for markers, bars, and charts; text stays neutral, and warnings pair icons with labels.

## Install

Requires **Rust 1.89+** (Rust 2024 edition), as required by the current dependencies.

Install directly from GitHub:

```bash
cargo install --git https://github.com/Damorisu/tokendex
```

Or build from source:

```bash
git clone https://github.com/Damorisu/tokendex.git
cd tokendex
cargo build --release
./target/release/tokendex --demo
```

## Usage

```bash
# Launch the live full-screen dashboard (default: 2s rescan, 14-day range)
tokendex

# Try with deterministic synthetic data (reads no local files or agy CLI)
tokendex --demo

# Custom rescan interval (1-60s) and range (7, 14, 30, 60, or 90 days)
tokendex -r 5 -d 30

# Disable agy /usage polling (or set TOKENDEX_NO_AGY_QUOTA=1)
tokendex --no-agy-quota

# One-shot snapshots for scripts, terminal checks, or documentation
tokendex --json
tokendex --once --size 120x40
tokendex --screenshot frame.svg --size 140x45
tokendex --demo --screenshot sessions.svg --size 140x45 --view sessions
```

### CLI Options

| Option | Description |
| --- | --- |
| `-r, --refresh <S>` | Rescan interval in seconds (`1`–`60`, default `2`) |
| `-d, --days <N>` | Initial date range: `7`, `14`, `30`, `60`, or `90` (default `14`) |
| `--demo` | Run with deterministic synthetic data instead of reading local logs or `agy` |
| `--json` | Print one aggregated snapshot as pretty JSON and exit |
| `--once` | Print one plain-text frame and exit (like `top -b`) |
| `--screenshot <FILE.svg>` | Export one rendered frame as a standalone SVG and exit |
| `--size <WxH>` | Frame size for `--once` / `--screenshot` (`1x1`–`400x200`; falls back to `COLUMNS`/`LINES`, terminal size, or `120x40`) |
| `--view <dashboard\|sessions>` | Select the initial live view or the view for `--once` / `--screenshot` (default `dashboard`) |
| `--no-agy-quota` | Disable `agy /usage` polling (also `TOKENDEX_NO_AGY_QUOTA=1`) |
| `-h, --help` / `-V, --version` | Show help or version |

### Keybindings

| Key | Scope | Action |
| --- | --- | --- |
| `q` / `Esc` / `Ctrl-C` / `F10` | Global | Quit |
| `r` / `F5` | Global | Rescan logs (and refresh `agy /usage`) immediately |
| `←` / `→` or `[` / `]` (`F2` next) | Global | Step date range (`7` / `14` / `30` / `60` / `90` days) |
| `Tab` / `Shift-Tab` / `F4` | Global | Toggle between Dashboard and Sessions |
| `?` / `h` / `F1` | Global | Open help overlay (any other key closes it) |
| `t` / `F3` | Sessions | Cycle tool filter (`all` → `Claude` → `Codex` → `agy`) |
| `s` / `F6` | Sessions | Cycle sort order (`last active` → `tokens` → `last hour`) |
| `↑` / `↓` or `k` / `j` | Sessions | Move selection up / down |
| `PgUp` / `PgDn` | Sessions | Jump 10 rows up / down |
| `Home` / `End` or `g` / `G` | Sessions | Jump to first / last row |

## Where the numbers come from

| Tool | Token usage source | Remaining allowance source |
| --- | --- | --- |
| **Claude** | `~/.claude/projects/**/*.jsonl` (and `~/.config/claude/projects`; override via `CLAUDE_CONFIG_DIR`). Reads `message.usage` on `assistant` entries and deduplicates streamed/resumed entries by `message.id` + `requestId`. | `~/.claude/usage.json` (or `$CLAUDE_CONFIG_DIR/usage.json`), written by your Claude Code statusline script (`five_hour`, `seven_day`, `at`). |
| **Codex** | `~/.codex/sessions/**/rollout-*.jsonl`, `*.jsonl.zst`, and `archived_sessions` (override via `CODEX_HOME`). Computes per-turn deltas from cumulative `total_token_usage` in `token_count` events, splitting cached tokens out of `input_tokens`. | `rate_limits.primary` (5h) and `rate_limits.secondary` (weekly) embedded in the same `token_count` events. |
| **agy** | `~/.gemini/antigravity{-cli,-ide,}/conversations/*.db` (`gen_metadata.data` protobuf fields `1 → 17 → 2`: input, output, cache read; timestamped via `steps.metadata` at `last_step_index`; deduplicated by conversation ID). Project names come from `conversation_summaries.db` and `antigravity-cli/history.jsonl`. | `agy -p "/usage" --output-format json` polled every 60s (`gemini-5h` / `gemini-weekly`, plus `3p-5h` / `3p-weekly` for Claude/GPT in `agy`). Uses 0 turns / 0 tokens and creates no conversation. |

**How estimates work:**
- **Remaining tokens (`≈ tokens left`)**: `(logged tokens in the official window) ÷ used% × remaining%`, shown once at least `1%` is used and the window reset time is known.
- **Exhaustion ETA**: `estimated remaining tokens ÷ 5-minute burn rate`.
- **Expired windows**: Displayed as `100% left` until a newer snapshot arrives.

### Enabling Claude Code remaining limits

Claude Code does not write `~/.claude/usage.json` on its own. To display Claude's 5-hour and weekly gauges, configure your Claude Code `statusLine` command to save the `rate_limits` field from the JSON payload Claude Code passes on stdin:

```bash
# Inside your Claude Code statusLine script (reads status JSON from stdin):
input=$(cat)
if snapshot=$(printf '%s' "$input" | jq -ce '
  .rate_limits? | select(.five_hour != null or .seven_day != null)
  | {five_hour, seven_day, at: (now | floor)}
' 2>/dev/null); then
  printf '%s\n' "$snapshot" > ~/.claude/usage.json.tmp \
    && mv ~/.claude/usage.json.tmp ~/.claude/usage.json
fi
```

`tokendex` expects `five_hour` and/or `seven_day` objects with `used_percentage` (`0`–`100`) and `resets_at` (Unix seconds), plus `at` (observation time in Unix seconds).

## Architecture & Data Flow

### Pipeline

```mermaid
flowchart LR
    subgraph Sources["Local Sources"]
        CL["Claude JSONL + usage.json"]
        CX["Codex rollout JSONL / .zst"]
        AG["agy SQLite DBs + agy /usage"]
    end

    DM["--demo (synthetic data)"]
    SC["Incremental Scanner (size, mtime, inode, WAL)"]
    ST["Stats Aggregator (totals, windows, ETA, charts, sessions)"]

    subgraph Outputs["Outputs"]
        TUI["Live TUI (ratatui)"]
        ONCE["--once (plain text)"]
        JSON["--json (snapshot)"]
        SVG["--screenshot (SVG)"]
    end

    CL --> SC
    CX --> SC
    AG --> SC
    SC --> ST
    DM --> ST
    ST --> TUI
    ST --> ONCE
    ST --> JSON
    ST --> SVG
```

### Remaining Allowance Flow

```mermaid
flowchart LR
    CCS["Claude Code statusLine"] --> CUJ["~/.claude/usage.json"]
    CUJ --> MRG["RateSnapshot + Logged Window Tokens"]
    CXL["Codex rollout token_count (rate_limits)"] --> MRG
    AGY["agy -p /usage --output-format json (60s)"] --> MRG
    MRG --> EST["WindowStats (5h / weekly)"]
    RATE["5-min Burn Rate"] --> EST
    EST --> CARD["Tool Cards (% left, ~tokens left, ETA, alerts)"]
```

### Live Refresh Cadence

```mermaid
sequenceDiagram
    participant FS as Local Logs and DBs
    participant Scan as Scanner Thread (2s default interval)
    participant Quota as agy Quota Thread (every 60s)
    participant UI as UI Thread (1s rebuild / 200ms keys)

    loop On startup, then 2s after each scan (or on r)
        Scan->>FS: Check size, mtime, inode, WAL
        alt Files changed
            FS-->>Scan: Read only new lines or changed DBs
            Scan->>UI: Msg::Data (new snapshot)
        else No change
            Scan->>UI: Msg::Checked (scan duration)
        end
    end

    loop On startup, then every 60s (or on r, unless --no-agy-quota)
        Quota->>Quota: Run agy -p /usage (temp --log-file)
        Quota->>UI: Msg::Quota (5h, weekly, 3p)
    end

    loop Each UI iteration
        opt New data or 1s elapsed (also on range/sort keys)
            UI->>UI: Rebuild stats (rates, live status, windows)
        end
        UI->>UI: Redraw, then poll keys (up to 200ms)
    end
```

## Screenshots

All screenshots below are rendered from synthetic `--demo` data — no real usage logs, project names, or accounts are shown.

### Compact terminal (`80×30`)

![Compact dashboard at 80x30](docs/images/dashboard-80x30.png)

### Sessions view (`140×45`, toggled with `Tab`)

![Sessions view at 140x45](docs/images/sessions-140x45.png)

## Privacy

- **Local files only**: Usage totals are read solely from local log and database files. `tokendex` makes no network requests of its own.
- **Zero writes to `agy` directories**: SQLite conversation databases are opened with `immutable=1` URI flags so SQLite takes no locks and creates no `-shm`/`-wal` sidecars. When an active database has a non-empty `-wal`, `tokendex` copies the database and WAL into a private `0700` temporary directory, reads the copy, and removes it immediately.
- **No credential files read**: Auth files (`oauth_creds.json`, `auth.json`, `.credentials.json`, etc.) are never opened or parsed.
- **Optional `agy /usage` subprocess**: The only external command `tokendex` spawns is `agy -p "/usage" --output-format json`, using your existing `agy` login with `--log-file` pointed to a temporary directory that is cleaned up after each run. It consumes 0 turns / 0 tokens, creates no conversation, and can be disabled with `--no-agy-quota` or `TOKENDEX_NO_AGY_QUOTA=1`.

## Development

```bash
cargo build --release                                  # keep 0 warnings
cargo test --release                                   # unit and render tests
cargo test --release -- --ignored --nocapture          # benchmark against local logs
COLUMNS=120 LINES=40 ./target/release/tokendex --demo --once
```

Generate demo screenshots (converts SVG to PNG when `qlmanage` and ImageMagick `magick` are available):

```bash
scripts/shot.sh --demo <label>
```

See [AGENTS.md](AGENTS.md) for codebase layout, verified log formats, and UI guidelines.

### License

No license has been chosen yet.

---

## 한국어

**tokendex**는 **Claude Code**, **Codex CLI**, **Antigravity(`agy`)**의 로컬 로그를 읽어 토큰 사용량과 남은 플랜 한도를 실시간으로 집계하는 Rust 터미널 대시보드입니다.

- **주요 기능**: 오늘 누적 토큰과 60분 실시간 막대 그래프, 도구별 5시간·주간 남은 한도 게이지·남은 토큰 추정·소진 ETA, 일별 누적·오늘 토큰 구성·시간대 히트맵·상위 모델, `Tab` 세션 목록, 수 ms 수준의 증분 스캔.
- **설치 및 체험**: Rust 1.89+(Rust 2024 edition) 환경에서 `cargo install --git https://github.com/Damorisu/tokendex`로 설치하며, 실제 로그 없이 `tokendex --demo`로 바로 실행해 볼 수 있습니다.
- **데이터와 프라이버시**: 사용량은 로컬 로그·DB만 읽으며 인증 파일은 읽지 않습니다. `agy` SQLite DB는 `immutable` 모드로 열어 원본 폴더에 아무것도 쓰지 않습니다. Claude 남은 한도는 Claude Code statusline이 `~/.claude/usage.json`에 기록한 값을 읽으며, `agy /usage` 조회는 `--no-agy-quota`로 끌 수 있습니다. 자세한 옵션·키·구조 다이어그램은 위 영문 문서를 참고하세요.
