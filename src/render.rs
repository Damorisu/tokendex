//! Terminal rendering: fastfetch-style header + charts drawn with block glyphs.
//!
//! Colours are the dark-mode steps of a CVD-validated categorical palette
//! (tool identity), a single-hue blue ramp for the heatmap (magnitude), and
//! neutral inks for all text. Text never wears a series colour.

use crate::model::{RateWindow, Tool};
use crate::stats::{BLOCK_SECS, Report};
use chrono::{Local, NaiveDate, TimeZone};
use std::fmt::Write as _;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

#[derive(Clone, Copy, PartialEq)]
pub struct Rgb(u8, u8, u8);

const fn hex(h: u32) -> Rgb {
    Rgb((h >> 16) as u8, (h >> 8) as u8, h as u8)
}

/// Claude = orange, Codex = blue, agy = aqua (validated: all-pairs CVD ΔE ≥ 12.8).
const TOOL: [Rgb; 3] = [hex(0xe76624), hex(0x338ced), hex(0x00a888)];
const INK2: Rgb = hex(0x9c9c9c);
const AXIS: Rgb = hex(0x474747);
const GRID: Rgb = hex(0x303030);
const TRACK: Rgb = hex(0x2a2a2a);
const OTHER: Rgb = hex(0x6b6b6b);
const WARNING: Rgb = hex(0xfbb315);
const CRITICAL: Rgb = hex(0xdc3c3d);
/// Sequential blue, stepped for a dark surface: near-zero recedes, high is bright.
const HEAT: [Rgb; 6] = [
    hex(0x242424),
    hex(0x0f4a96),
    hex(0x1b64be),
    hex(0x257de0),
    hex(0x519ced),
    hex(0x9dc8f7),
];

const LEFT: [&str; 8] = ["", "▏", "▎", "▍", "▌", "▋", "▊", "▉"];
const LOWER: [&str; 9] = [" ", "▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];
const MONO: [&str; 3] = ["█", "▓", "░"];

const LOGO: [&str; 6] = [
    "   ▄▄██████▄▄   ",
    " ▄██▀▀    ▀▀██▄ ",
    " ██  ▀▀██▀▀  ██ ",
    " ██    ██    ██ ",
    " ▀██▄  ▀▀  ▄██▀ ",
    "   ▀▀██████▀▀   ",
];
const LOGO_W: usize = 16;

pub struct Style {
    pub color: bool,
    pub width: usize,
    pub short: bool,
}

// ── line builder ────────────────────────────────────────────────────────────

struct Line {
    s: String,
    w: usize,
    color: bool,
}

impl Line {
    fn new(color: bool) -> Self {
        Line { s: String::new(), w: 0, color }
    }

    fn styled(&mut self, fg: Option<Rgb>, bg: Option<Rgb>, bold: bool, t: &str) -> &mut Self {
        if t.is_empty() {
            return self;
        }
        if self.color && (fg.is_some() || bg.is_some() || bold) {
            let mut codes: Vec<String> = Vec::new();
            if bold {
                codes.push("1".into());
            }
            if let Some(Rgb(r, g, b)) = fg {
                codes.push(format!("38;2;{r};{g};{b}"));
            }
            if let Some(Rgb(r, g, b)) = bg {
                codes.push(format!("48;2;{r};{g};{b}"));
            }
            let _ = write!(self.s, "\x1b[{}m{t}\x1b[0m", codes.join(";"));
        } else {
            self.s.push_str(t);
        }
        self.w += t.width();
        self
    }

    fn text(&mut self, t: &str) -> &mut Self {
        self.styled(None, None, false, t)
    }
    fn fg(&mut self, c: Rgb, t: &str) -> &mut Self {
        self.styled(Some(c), None, false, t)
    }
    fn dim(&mut self, t: &str) -> &mut Self {
        self.fg(INK2, t)
    }
    fn bold(&mut self, t: &str) -> &mut Self {
        self.styled(None, None, true, t)
    }
    fn pad(&mut self, to: usize) -> &mut Self {
        if self.w < to {
            let n = to - self.w;
            self.text(&" ".repeat(n));
        }
        self
    }
    /// Tool identity marker. Colour carries identity, the name next to it repeats it.
    fn marker(&mut self, t: usize) -> &mut Self {
        if self.color { self.fg(TOOL[t], "■") } else { self.text(MONO[t]) }
    }
}

// ── formatting ──────────────────────────────────────────────────────────────

pub fn human(n: u64) -> String {
    let f = n as f64;
    let (v, s) = match n {
        0..1_000 => return n.to_string(),
        1_000..1_000_000 => (f / 1e3, "K"),
        1_000_000..1_000_000_000 => (f / 1e6, "M"),
        _ => (f / 1e9, "B"),
    };
    if v >= 99.95 {
        format!("{v:.0}{s}")
    } else if v >= 9.995 {
        format!("{v:.1}{s}")
    } else {
        format!("{v:.2}{s}")
    }
}

fn dur(secs: i64) -> String {
    if secs <= 0 {
        return "now".into();
    }
    let (d, h, m) = (secs / 86400, secs % 86400 / 3600, secs % 3600 / 60);
    if d > 0 {
        format!("{d}d{h}h")
    } else if h > 0 {
        format!("{h}h{m:02}m")
    } else {
        format!("{m}m")
    }
}

/// Round up to a clean value (1, 2, 2.5, 3, 4, 5, 6, 8 × 10^k) whose half is
/// also clean, so both axis labels read well without wasting headroom.
fn nice_ceil(v: u64) -> u64 {
    let v = v.max(1);
    let mut p = 1u64;
    while let Some(next) = p.checked_mul(10).filter(|&next| next <= v) {
        p = next;
    }
    for m in [1.0, 2.0, 2.5, 3.0, 4.0, 5.0, 6.0, 8.0, 10.0] {
        let c = (p as f64 * m) as u64;
        if c >= v {
            return c;
        }
    }
    p.saturating_mul(10)
}

fn token_sum(values: impl IntoIterator<Item = u64>) -> u64 {
    values.into_iter().fold(0, u64::saturating_add)
}

fn ellipsize(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_string();
    }
    let mut end = 0;
    for (i, ch) in text.char_indices() {
        let next = i + ch.len_utf8();
        if text[..next].width() > width.saturating_sub(1) {
            break;
        }
        end = next;
    }
    format!("{}…", &text[..end])
}

fn md(d: NaiveDate) -> String {
    d.format("%-m/%-d").to_string()
}

fn gauge(l: &mut Line, frac: f64, cells: usize, c: Rgb) {
    let e = (frac.clamp(0.0, 1.0) * (cells * 8) as f64).round() as usize;
    let (full, rem) = (e / 8, e % 8);
    if !l.color {
        let half = usize::from(rem >= 4);
        l.text(&"█".repeat(full)).text(&"▌".repeat(half));
        l.text(&"░".repeat(cells - full - half));
        return;
    }
    l.styled(Some(c), Some(TRACK), false, &"█".repeat(full));
    let mut used = full;
    if rem > 0 {
        l.styled(Some(c), Some(TRACK), false, LEFT[rem]);
        used += 1;
    }
    l.styled(None, Some(TRACK), false, &" ".repeat(cells - used));
}

fn hbar(l: &mut Line, frac: f64, cells: usize, c: Rgb) {
    let e = (frac.clamp(0.0, 1.0) * (cells * 8) as f64).round() as usize;
    let e = e.max(1);
    let (full, rem) = (e / 8, e % 8);
    if l.color {
        l.fg(c, &format!("{}{}", "█".repeat(full), LEFT[rem]));
    } else {
        l.text(&"█".repeat(full.max(1)));
    }
}

// ── sections ────────────────────────────────────────────────────────────────

fn header(r: &Report, st: &Style) -> Vec<Line> {
    let c = st.color;
    let mut v = Vec::new();
    let now = Local.timestamp_opt(r.now, 0).single().unwrap_or_else(Local::now);

    let mut l = Line::new(c);
    l.bold("tokendex")
        .dim(&format!("  v{} · {}", env!("CARGO_PKG_VERSION"), now.format("%a %m/%d %H:%M")));
    v.push(l);
    let mut l = Line::new(c);
    l.fg(AXIS, &"─".repeat(st.width.min(58)));
    v.push(l);

    type Pick = fn(&crate::stats::ToolStats) -> u64;
    let rows: [(&str, Pick); 4] = [
        ("Today", |s| s.today.total()),
        ("7 days", |s| s.week.total()),
        ("30 days", |s| s.month.total()),
        ("All time", |s| s.all.total()),
    ];
    for (label, pick) in rows {
        let mut l = Line::new(c);
        let total = token_sum(r.tools.iter().map(pick));
        l.bold(label).pad(10).text(&format!("{:>7}", human(total))).pad(20);
        for t in Tool::ALL {
            if !r.sources[t.idx()].found {
                continue;
            }
            l.marker(t.idx()).text(" ").text(&format!("{:<8}", human(pick(&r.tools[t.idx()]))));
        }
        v.push(l);
    }

    v.push(Line::new(c));
    let mut l = Line::new(c);
    l.bold("5h window");
    if let Some(f) = r.first_ts.and_then(|t| Local.timestamp_opt(t, 0).single()) {
        l.pad(20).dim(&format!("tracking since {}", f.format("%Y-%m-%d")));
    }
    v.push(l);
    for t in Tool::ALL {
        v.push(window_line(r, t, c));
    }
    let mut l = Line::new(c);
    l.dim("% = Codex plan limit · Claude/agy vs. your busiest 5h");
    v.push(l);
    v
}

fn window_line(r: &Report, t: Tool, c: bool) -> Line {
    let i = t.idx();
    let mut l = Line::new(c);
    l.marker(i).text(" ").text(t.name()).pad(10);
    if !r.sources[i].found {
        l.dim("not found");
        return l;
    }
    let b = r.tools[i].block;
    let reset = |at: i64| format!("↻ {}", dur(at.saturating_sub(r.now)));

    // Codex reports its real plan usage; prefer it over the estimate.
    if t == Tool::Codex
        && let Some(lim) = r.codex_limits
        && let Some(p) = lim.primary
    {
        let live = |w: RateWindow| w.resets_at.is_none_or(|at| at > r.now);
        let pct = if live(p) { p.used_percent } else { 0.0 };
        gauge(&mut l, pct / 100.0, 16, TOOL[i]);
        l.text(&format!("{:>5}", format!("{pct:.0}%"))).dim(" of limit");
        if let Some(w) = lim.secondary {
            let wp = if live(w) { w.used_percent } else { 0.0 };
            l.dim("  wk ").text(&format!("{wp:.0}%"));
        }
        match p.resets_at {
            Some(at) if live(p) => {
                l.dim("  ").dim(&reset(at));
            }
            _ => {
                l.dim("  reset");
            }
        }
        if pct >= 95.0 {
            l.fg(CRITICAL, "  ▲ at limit");
        } else if pct >= 80.0 {
            l.fg(WARNING, "  ▲ near limit");
        }
        return l;
    }

    if !b.active {
        gauge(&mut l, 0.0, 16, TOOL[i]);
        l.dim("   idle");
        return l;
    }
    let frac = if b.peak > 0 { b.tokens as f64 / b.peak as f64 } else { 0.0 };
    gauge(&mut l, frac, 16, TOOL[i]);
    l.text(&format!("{:>5}", format!("{:.0}%", frac * 100.0)))
        .dim(" of peak  ")
        .text(&human(b.tokens))
        .dim("  ")
        .dim(&reset(b.start + BLOCK_SECS));
    l
}

fn daily(r: &Report, st: &Style) -> Vec<Line> {
    let c = st.color;
    let days = r.daily.len();
    const H: usize = 8;

    let totals: Vec<u64> = r.daily.iter().map(|d| token_sum(d.1)).collect();
    let max = totals.iter().copied().max().unwrap_or(0);
    let top = nice_ceil(max);
    let scale = (H * 8) as f64 / top as f64;
    let label_w = human(top).width().max(6) + 1;
    let available = st.width.saturating_sub(label_w + 1);
    // Split long ranges into evenly sized panels (e.g. 30 days → 15 + 15, not 24 + 6).
    let panels = days.div_ceil((available / 2).max(1)).max(1);
    let panel_days = days.div_ceil(panels).max(1);
    let widest_plot = (available / panel_days).clamp(2, 6) * panel_days.min(days);

    let mut out = Vec::new();
    let mut l = Line::new(c);
    l.bold("Daily tokens").dim(&format!(" · last {days} days"));
    legend(&mut l, (label_w + 1 + widest_plot).min(st.width), r);
    out.push(l);

    // Keep every requested day; wrap long ranges into panels with the same scale.
    for (panel_index, panel) in r.daily.chunks(panel_days).enumerate() {
        if panel_index > 0 {
            out.push(Line::new(c));
        }
        let slot = (available / panel.len()).clamp(2, 6);
        let bw = slot - 1;
        let plot_w = slot * panel.len();
        let cols: Vec<[usize; 3]> = panel
            .iter()
            .map(|(_, v)| {
                let mut acc = 0u64;
                let mut cum = [0usize; 3];
                for k in 0..3 {
                    acc = acc.saturating_add(v[k]);
                    cum[k] = (acc as f64 * scale).round() as usize;
                }
                if acc > 0 && cum[2] == 0 {
                    let first = (0..3).find(|&k| v[k] > 0).unwrap_or(0);
                    cum[first..].iter_mut().for_each(|x| *x = 1);
                }
                cum
            })
            .collect();

        for row in (0..H).rev() {
            let mut l = Line::new(c);
            let label = if row == H - 1 {
                human(top)
            } else if row == H / 2 - 1 {
                human(top / 2)
            } else {
                String::new()
            };
            let grid = !label.is_empty();
            l.dim(&format!("{label:>width$} ", width = label_w - 1))
                .fg(AXIS, if grid { "┤" } else { "│" });
            for cum in &cols {
                stack_cell(&mut l, cum, row, bw, grid);
                if grid { l.fg(GRID, "┈") } else { l.text(" ") };
            }
            out.push(l);
        }
        let mut l = Line::new(c);
        l.dim(&format!("{:>width$} ", 0, width = label_w - 1))
            .fg(AXIS, "└").fg(AXIS, &"─".repeat(plot_w));
        out.push(l);

        // Place the latest label first, then leave a cell between labels.
        let mut labels = Vec::new();
        let mut right = plot_w + 1;
        for i in (0..panel.len()).rev() {
            let d = panel[i].0;
            let text = md(d);
            let start = (i * slot).min(plot_w.saturating_sub(text.width()));
            if start + text.width() < right {
                right = start;
                labels.push((start, text, d == r.today));
            }
        }
        let mut l = Line::new(c);
        for (start, text, is_today) in labels.into_iter().rev() {
            l.pad(label_w + 1 + start);
            if is_today { l.bold(&text) } else { l.dim(&text) };
        }
        out.push(l);
    }

    let mut l = Line::new(c);
    if max > 0 {
        let (pi, _) = totals.iter().enumerate().max_by_key(|(_, v)| **v).unwrap();
        let active = totals.iter().filter(|v| **v > 0).count().max(1);
        let avg = (totals.iter().map(|&v| v as u128).sum::<u128>() / active as u128) as u64;
        l.pad(label_w + 1);
        // Drop trailing facts rather than wrapping when the terminal is narrow.
        let parts = [
            ("peak ", format!("{} {}", md(r.daily[pi].0), human(max))),
            ("  ·  avg ", format!("{}/day", human(avg))),
            ("  ·  today ", human(*totals.last().unwrap_or(&0))),
        ];
        for (key, value) in parts {
            if l.w + key.width() + value.width() > st.width {
                break;
            }
            l.dim(key).text(&value);
        }
    } else {
        l.pad(label_w + 1).dim("no usage in this range");
    }
    out.push(l);
    out
}

/// One cell of a stacked column. A cell can show two colours: the eighth-block
/// glyph is the lower segment (fg) and the cell background is the upper one.
fn stack_cell(l: &mut Line, cum: &[usize; 3], row: usize, bw: usize, grid: bool) {
    let base = row * 8;
    let seg_at = |pos: usize| (0..3).find(|&k| pos < cum[k]);
    let empty = |l: &mut Line| {
        if grid { l.fg(GRID, &"┈".repeat(bw)) } else { l.text(&" ".repeat(bw)) };
    };
    if !l.color {
        match seg_at(base + 3).or_else(|| seg_at(base)) {
            Some(k) => l.text(&MONO[k].repeat(bw)),
            None => {
                empty(l);
                l
            }
        };
        return;
    }
    let Some(bot) = seg_at(base) else { return empty(l) };
    match seg_at(base + 7) {
        Some(t) if t == bot => {
            l.fg(TOOL[bot], &"█".repeat(bw));
        }
        Some(t) => {
            let k = cum[bot] - base;
            l.styled(Some(TOOL[bot]), Some(TOOL[t]), false, &LOWER[k].repeat(bw));
        }
        None => {
            let k = cum[2] - base;
            l.fg(TOOL[bot], &LOWER[k].repeat(bw));
        }
    }
}

fn legend(l: &mut Line, right_edge: usize, r: &Report) {
    let mut items = Line::new(l.color);
    for t in Tool::ALL {
        if r.sources[t.idx()].found {
            items.text("  ").marker(t.idx()).text(" ").dim(t.name());
        }
    }
    if right_edge > l.w + items.w {
        l.pad(right_edge - items.w);
    }
    l.s.push_str(&items.s);
    l.w += items.w;
}

fn tool_table(r: &Report, st: &Style) -> Vec<Line> {
    let c = st.color;
    let wide = st.width >= 88;
    let mut out = Vec::new();
    let num = |l: &mut Line, v: u64| {
        l.text(&format!("{:>9}", human(v)));
    };

    let mut l = Line::new(c);
    l.bold("By tool").pad(10);
    for h in ["today", "7 days", "30 days"] {
        l.dim(&format!("{h:>9}"));
    }
    if wide {
        l.fg(AXIS, "  │");
        for h in ["input", "output", "cache", "sessions"] {
            l.dim(&format!("{h:>9}"));
        }
    }
    out.push(l);

    let mut sum = [0u64; 7];
    for t in Tool::ALL {
        let i = t.idx();
        let s = &r.tools[i];
        let mut l = Line::new(c);
        l.marker(i).text(" ").text(t.name()).pad(10);
        if !r.sources[i].found {
            l.dim("      not found");
            out.push(l);
            continue;
        }
        let vals = [
            s.today.total(),
            s.week.total(),
            s.month.total(),
            s.month.input,
            s.month.output,
            s.month.cache(),
            s.sessions_month as u64,
        ];
        for (k, v) in vals.iter().enumerate() {
            sum[k] = sum[k].saturating_add(*v);
            if k == 3 {
                if !wide {
                    break;
                }
                l.fg(AXIS, "  │");
            }
            if k == 6 {
                l.text(&format!("{v:>9}"));
            } else {
                num(&mut l, *v);
            }
        }
        out.push(l);
    }
    let mut l = Line::new(c);
    l.bold("Total").pad(10);
    for (k, v) in sum.iter().enumerate() {
        if k == 3 {
            if !wide {
                break;
            }
            l.fg(AXIS, "  │");
        }
        let s = if k == 6 { v.to_string() } else { human(*v) };
        l.bold(&format!("{s:>9}"));
    }
    out.push(l);
    if wide {
        let mut l = Line::new(c);
        l.pad(39).dim("    └ input · output · cache · sessions over 30 days");
        out.push(l);
    }
    out
}

fn models(r: &Report, st: &Style) -> Vec<Line> {
    let c = st.color;
    let mut out = Vec::new();
    let mut l = Line::new(c);
    l.bold("Top models").dim(" · 30 days");
    out.push(l);
    if r.models.is_empty() {
        let mut l = Line::new(c);
        l.dim("no usage in the last 30 days");
        out.push(l);
        return out;
    }
    const SHOW: usize = 6;
    let total = token_sum(r.models.iter().map(|m| m.2));
    let mut rows: Vec<(Option<Tool>, String, u64)> = r
        .models
        .iter()
        .take(SHOW)
        .map(|(t, m, v)| (Some(*t), m.clone(), *v))
        .collect();
    if r.models.len() > SHOW {
        let rest = &r.models[SHOW..];
        rows.push((None, format!("other ({})", rest.len()), token_sum(rest.iter().map(|m| m.2))));
    }
    let name_w = rows.iter().map(|r| r.1.width()).max().unwrap_or(10).clamp(10, 28);
    let bar_w = st.width.saturating_sub(name_w + 2 + 16).clamp(10, 48);
    let max = rows.iter().map(|r| r.2).max().unwrap_or(1).max(1);
    for (t, name, v) in rows {
        let mut l = Line::new(c);
        let shown = ellipsize(&name, name_w);
        l.text(&shown).pad(name_w + 2);
        let color = t.map_or(OTHER, |t| TOOL[t.idx()]);
        hbar(&mut l, v as f64 / max as f64, bar_w, color);
        l.pad(name_w + 2 + bar_w + 1)
            .text(&format!("{:>7}", human(v)))
            .dim(&format!("{:>5}", format!("{:.0}%", v as f64 * 100.0 / total.max(1) as f64)));
        out.push(l);
    }
    out
}

fn heatmap(r: &Report, st: &Style) -> Vec<Line> {
    let c = st.color;
    const LABEL: usize = 10;
    let mut out = Vec::new();
    let max = r.heat.iter().flat_map(|d| d.1).max().unwrap_or(0);
    let total_w = r.heat.iter().map(|d| human(token_sum(d.1)).width()).max().unwrap_or(0).max(6) + 1;
    let cell_w = if LABEL + 48 + total_w <= st.width { 2 } else { 1 };
    let level = |v: u64| -> usize {
        if v == 0 || max == 0 {
            0
        } else {
            ((5.0 * (v as f64 / max as f64).sqrt()).ceil() as usize).clamp(1, 5)
        }
    };
    let cell = |l: &mut Line, lv: usize| {
        if l.color {
            l.styled(None, Some(HEAT[lv]), false, &" ".repeat(cell_w));
        } else {
            let glyph = ["·", "░", "▒", "▓", "█", "█"][lv];
            if lv == 0 && cell_w == 2 { l.text("· "); } else { l.text(&glyph.repeat(cell_w)); }
        }
    };

    let mut l = Line::new(c);
    l.bold("Activity by hour").dim(" · last 7 days, all tools");
    out.push(l);

    for (d, hours) in &r.heat {
        let mut l = Line::new(c);
        let label = d.format("%a %-m/%-d").to_string();
        if *d == r.today { l.bold(&label) } else { l.dim(&label) };
        l.pad(LABEL);
        for v in hours {
            cell(&mut l, level(*v));
        }
        let day = token_sum(*hours);
        if day > 0 {
            l.text(" ").dim(&format!("{:>6}", human(day)));
        }
        out.push(l);
    }
    let mut l = Line::new(c);
    for (h, s) in [(0, "0"), (6, "6"), (12, "12"), (18, "18"), (23, "23")] {
        l.pad(LABEL + h * cell_w).dim(s);
    }
    out.push(l);
    if max > 0 {
        let mut l = Line::new(c);
        l.pad(LABEL).dim("none ");
        cell(&mut l, 0);
        l.dim("  less ");
        for lv in 1..=5 {
            cell(&mut l, lv);
        }
        l.dim(" more · brightest ").text(&human(max)).dim(" in one hour");
        out.push(l);
    }
    out
}

// ── assembly ────────────────────────────────────────────────────────────────

/// Wrap text without counting SGR colour sequences as terminal cells.
fn write_line(out: &mut String, text: &str, width: usize) {
    let mut rest = text.trim_end();
    loop {
        let mut chars = rest.char_indices().peekable();
        let mut cells = 0;
        let mut last_space = None;
        let mut end = rest.len();
        while let Some((i, ch)) = chars.next() {
            if ch == '\x1b' && chars.peek().is_some_and(|&(_, c)| c == '[') {
                for (_, c) in chars.by_ref() {
                    if c == 'm' { break; }
                }
                continue;
            }
            let w = ch.width().unwrap_or(0);
            if cells + w > width.max(2) {
                end = last_space.filter(|&at| at > 0).unwrap_or(i);
                break;
            }
            cells += w;
            if ch == ' ' {
                last_space = Some(i);
            }
        }
        out.push_str("  ");
        out.push_str(rest[..end].trim_end());
        out.push('\n');
        if end == rest.len() {
            break;
        }
        rest = rest[end..].trim_start_matches(' ');
    }
}

pub fn render(r: &Report, st: &Style) -> String {
    let c = st.color;
    let inner = Style { color: c, width: st.width.saturating_sub(4), short: st.short };
    let mut lines: Vec<Line> = Vec::new();

    let show_logo = inner.width >= 84;
    let header_style = Style {
        color: c,
        width: inner.width.saturating_sub(if show_logo { LOGO_W + 3 } else { 0 }),
        short: st.short,
    };
    let info = header(r, &header_style);
    for (i, info_line) in info.into_iter().enumerate() {
        let mut l = Line::new(c);
        if show_logo {
            let logo_row = i.checked_sub(1).and_then(|k| LOGO.get(k));
            if let Some(row) = logo_row {
                l.fg(TOOL[(i - 1) / 2], row);
            }
            l.pad(LOGO_W + 3);
        }
        l.s.push_str(&info_line.s);
        l.w += info_line.w;
        lines.push(l);
    }

    if !st.short {
        for section in [daily(r, &inner), tool_table(r, &inner), models(r, &inner), heatmap(r, &inner)] {
            lines.push(Line::new(c));
            lines.extend(section);
        }
    }

    let mut s = String::from("\n");
    for l in lines {
        write_line(&mut s, &l.s, inner.width);
    }
    s.push('\n');
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Collected, Event, RateSnapshot, SourceInfo, Usage};

    fn report(days: usize, tokens: u64) -> Report {
        let now = Local::now().timestamp();
        let events = (0..days)
            .flat_map(|day| Tool::ALL.map(|tool| Event {
                tool,
                ts: now - day as i64 * 86400,
                model: "模型".repeat(30),
                session: format!("session-{day}"),
                usage: Usage { input: tokens, ..Usage::default() },
            }))
            .collect();
        crate::stats::build(&Collected {
            events,
            codex_limits: Some(RateSnapshot {
                ts: now,
                primary: Some(RateWindow { used_percent: 99.0, window_minutes: 300, resets_at: Some(now + 18000) }),
                secondary: Some(RateWindow { used_percent: 100.0, window_minutes: 10080, resets_at: Some(now + 604800) }),
            }),
            sources: [SourceInfo { found: true, files: 1 }; 3],
        }, days)
    }

    fn plain(text: &str) -> String {
        let mut out = String::new();
        let mut chars = text.chars();
        while let Some(ch) = chars.next() {
            if ch == '\x1b' {
                assert_eq!(chars.next(), Some('['));
                for ch in chars.by_ref() {
                    if ch == 'm' { break; }
                }
            } else {
                out.push(ch);
            }
        }
        out
    }

    #[test]
    fn output_fits_terminal_for_all_supported_ranges_and_colors() {
        for days in [0, 3, 14, 30, 90] {
            let report = report(days, 1000);
            for width in [60, 80, 88, 100, 200] {
                for color in [false, true] {
                    for short in [false, true] {
                        let rendered = plain(&render(&report, &Style { width, color, short }));
                        for line in rendered.lines() {
                            assert!(line.width() <= width, "{days} days, width {width}: {line}");
                        }
                    }
                }
                let style = Style { width: width - 4, color: false, short: false };
                let chart = daily(&report, &style);
                let panels = chart.iter().filter(|line| line.s.contains('└')).count();
                assert_eq!(panels, days.div_ceil((style.width.saturating_sub(8) / 2).max(1)));
                for line in chart.iter().filter(|line| line.s.contains(['┤', '│', '└'])) {
                    assert!(line.w <= style.width, "chart split across rows");
                }
            }
        }
    }

    #[test]
    fn maximum_token_counts_render_without_overflow() {
        let report = report(90, u64::MAX);
        for width in [60, 100, 200] {
            for color in [false, true] {
                let rendered = plain(&render(&report, &Style { width, color, short: false }));
                assert!(rendered.lines().all(|line| line.width() <= width));
            }
        }
        for value in [0, 1, 1001, u64::MAX - 1, u64::MAX] {
            assert!(nice_ceil(value) >= value.max(1));
        }
    }

    #[test]
    fn model_names_are_truncated_by_display_width() {
        let shown = ellipsize(&"模型".repeat(30), 28);
        assert!(shown.ends_with('…'));
        assert!(shown.width() <= 28);
        assert_eq!(ellipsize("e\u{301}".repeat(30).as_str(), 28).width(), 28);
    }

    #[test]
    fn small_nonzero_columns_remain_visible_without_color() {
        let mut line = Line::new(false);
        stack_cell(&mut line, &[1, 1, 1], 0, 1, false);
        assert_eq!(line.s, MONO[0]);
    }
}
