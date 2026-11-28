# tokendex

A live terminal dashboard for token usage and remaining plan limits across Claude Code, Codex CLI, and Antigravity (`agy`).

![tokendex dashboard](docs/images/dashboard-140x45.png)

## Features

- **Totals header**: Today's combined tokens, per-tool split, 7d / 30d / yesterday totals, 5-minute burn rate, live session count, and the first limit projected to run out.
- **Allowance cards**: Remaining 5-hour and weekly limits (`% left`), estimated remaining tokens, reset countdowns, 5-minute burn rate, exhaustion ETA, and low-limit alerts (`agy` also shows its `3p` Claude/GPT allowance).
- **60-minute live chart**: Stacked per-tool usage at 1 minute per column.
- **Analytics grid**: Daily totals (`7`–`90` days), today's input/output/cache composition, 7-day × 24-hour activity heatmap, and top models.
- **Sessions view (`Tab`)**: Filter by tool, sort by last active / tokens / last hour, and inspect project, model, token split, and 1-hour sparkline.

## Install

Requires Rust 1.89+.

```bash
cargo install --git https://github.com/Damorisu/tokendex
```

## Usage

Run `tokendex` for the live dashboard, or `tokendex --demo` to try it with synthetic data.

### Options

| Option | Description |
| --- | --- |
| `-r, --refresh <S>` | Rescan interval in seconds (`1`–`60`, default `2`) |
| `-d, --days <N>` | Initial range: `7`, `14`, `30`, `60`, or `90` days (default `14`) |
| `--demo` | Use synthetic data only (no local logs or `agy`) |
| `--json` | Print one snapshot as JSON and exit |
| `--once` | Print one plain-text frame and exit |
| `--screenshot <FILE.svg>` | Save one frame as SVG and exit |
| `--size <WxH>` | Frame size for `--once` / `--screenshot` (`1x1`–`400x200`; falls back to `COLUMNS`/`LINES`, terminal size, or `120x40`) |
| `--view <dashboard\|sessions>` | Initial live view or frame view (default `dashboard`) |
| `--no-agy-quota` | Disable `agy /usage` polling (also `TOKENDEX_NO_AGY_QUOTA=1`) |
| `-h, --help` / `-V, --version` | Show help or version |

### Keybindings

| Key | Scope | Action |
| --- | --- | --- |
| `q` / `Esc` / `Ctrl-C` / `F10` | Global | Quit |
| `r` / `F5` | Global | Rescan logs and refresh `agy /usage` |
| `←` / `→` or `[` / `]` (`F2` next) | Global | Step date range (`7`–`90` days) |
| `Tab` / `Shift-Tab` / `F4` | Global | Toggle Dashboard and Sessions |
| `?` / `h` / `F1` | Global | Open help overlay |
| `t` / `F3` | Sessions | Cycle tool filter (`all` / `Claude` / `Codex` / `agy`) |
| `s` / `F6` | Sessions | Cycle sort (`last active` / `tokens` / `last hour`) |
| `↑` / `↓` or `k` / `j` | Sessions | Move selection |
| `PgUp` / `PgDn` | Sessions | Jump 10 rows |
| `Home` / `End` or `g` / `G` | Sessions | Jump to first / last row |

## Architecture

```mermaid
flowchart LR
    CL["Claude logs + usage.json"] --> SC["Scanner"]
    CX["Codex sessions"] --> SC
    AG["agy conversations + /usage"] --> SC
    SC --> ST["Stats Aggregator"]
    DM["--demo"] --> ST
    ST --> TUI["Live TUI"]
    ST --> OUT["--once / --json / --screenshot"]
```

### Remaining Limits

```mermaid
flowchart LR
    CL["Claude statusLine"] --> CUJ["~/.claude/usage.json"]
    CUJ --> LIM["Official Limits (5h / weekly)"]
    CX["Codex session logs"] --> LIM
    AG["agy /usage (every 60s)"] --> LIM
    LIM --> EST["Remaining Estimate + ETA"]
    LOG["Window Tokens + 5m Burn Rate"] --> EST
    EST --> CARD["Tool Cards (% left, ETA, alerts)"]
```

Claude remaining limits require configuring your Claude Code `statusLine` command to write rate-limit snapshots to `~/.claude/usage.json` (or `$CLAUDE_CONFIG_DIR/usage.json`).

## Screenshots

All screenshots in this README use synthetic `--demo` data; no real logs, projects, or accounts are shown.

### Compact (`80×30`)

![Compact dashboard at 80x30](docs/images/dashboard-80x30.png)

### Sessions (`140×45`)

![Sessions view at 140x45](docs/images/sessions-140x45.png)
