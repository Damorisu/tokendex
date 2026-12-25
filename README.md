# tokendex

A live terminal dashboard for token usage, remaining plan limits, and API list-price equivalent cost (KRW) across Claude Code, Codex CLI, and Antigravity (`agy`).

![tokendex dashboard](docs/images/dashboard-140x45.png)

## Features

- **Totals header**: Today's combined tokens and one combined API list-price equivalent total in KRW, per-tool token split, 7d / 30d / yesterday token totals, 5-minute burn rate, live session count, and the first limit projected to run out.
- **Allowance cards**: Remaining 5-hour and weekly limits (`% left`), estimated remaining tokens, reset countdowns, 5-minute burn rate, exhaustion ETA, low-limit alerts (`agy` also shows its `3p` Claude/GPT allowance).
- **60-minute live chart**: Stacked per-tool usage at 1 minute per column.
- **Analytics grid**: Daily totals (`7`–`90` days), today's input/output/cache composition, 7-day × 24-hour activity heatmap, and top models.
- **Sessions view (`Tab`)**: Filter by tool, sort by last active / tokens / last hour, and inspect project, model, token split and 1-hour sparkline.
- **API list-price cost (KRW)**: Sums all models across all three tools using per-model API list prices (input, output, cache read/write, long-prompt tiers, and date-effective price changes), converted to KRW at a fixed rate. Not a subscription bill; unpriced tokens remain in JSON as `unpriced_tokens`.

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
| `--demo` | Use synthetic data only (no local logs, `agy` or `codex`) |
| `--json` | Print one snapshot as JSON and exit |
| `--once` | Print one plain-text frame and exit |
| `--screenshot <FILE.svg>` | Save one frame as SVG and exit |
| `--size <WxH>` | Frame size for `--once` / `--screenshot` (`1x1`–`400x200`; falls back to `COLUMNS`/`LINES`, terminal size, or `120x40`) |
| `--view <dashboard\|sessions>` | Initial live view or frame view (default `dashboard`) |
| `--krw-rate <KRW>` | KRW per USD exchange rate (`100`–`10000`, default `1335.4`; also `TOKENDEX_USD_KRW`, option takes precedence) |
| `--no-agy-quota` | Disable `agy /usage` polling (also `TOKENDEX_NO_AGY_QUOTA=1`) |
| `--no-codex-quota` | Disable `codex app-server` polling and show only the limits found in session logs (also `TOKENDEX_NO_CODEX_QUOTA=1`) |
| `-h, --help` / `-V, --version` | Show help or version |

### Keybindings

| Key | Scope | Action |
| --- | --- | --- |
| `q` / `Esc` / `Ctrl-C` / `F10` | Global | Quit |
| `r` / `F5` | Global | Rescan logs and ask `agy` and `codex` for fresh limits |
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
    CX["Codex sessions + app-server"] --> SC
    AG["agy conversations + /usage"] --> SC
    SC --> ST["Stats Aggregator"]
    DM["--demo"] --> ST
    PR["Price table"] --> ST
    ST --> TUI["Live TUI"]
    ST --> OUT["--once / --json / --screenshot"]
```

### Remaining Limits

```mermaid
flowchart LR
    CL["Claude statusLine"] --> CUJ["~/.claude/usage.json"]
    CUJ --> LIM["Official Limits (5h / weekly)"]
    CX["Codex session logs"] --> LIM
    CA["codex app-server (every 60s)"] --> LIM
    AG["agy /usage (every 60s)"] --> LIM
    LIM --> EST["Remaining Estimate + ETA"]
    LOG["Window Tokens + 5m Burn Rate"] --> EST
    EST --> CARD["Tool Cards (% left, ETA, alerts)"]
```

`agy` and `codex` are looked up on `PATH`, then in `/opt/homebrew/bin`, `/usr/local/bin` and `~/.local/bin`. Running instances share one answer from each through the user cache directory (`tokendex/agy-quota.json` and `tokendex/codex-quota.json`, reused for 55 seconds), so several dashboards poll each tool only once.

Codex limits come from the newer of two places: the session logs and `codex app-server`, which is asked only for the account's rate limits and never starts a conversation. When it cannot be reached, the logged limits stay on screen with their age.

Claude remaining limits require configuring your Claude Code `statusLine` command to write rate-limit snapshots to `~/.claude/usage.json` (or `$CLAUDE_CONFIG_DIR/usage.json`).

## Screenshots

All screenshots in this README use synthetic `--demo` data; no real logs, projects, or accounts are shown.

### Compact (`80×30`)

![Compact dashboard at 80x30](docs/images/dashboard-80x30.png)

### Sessions (`140×45`)

![Sessions view at 140x45](docs/images/sessions-140x45.png)
