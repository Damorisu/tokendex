//! Screen layout, htop-style:
//!
//!   title bar
//!   meters  — 5h window gauges, live sessions | totals, token rate (load average)
//!   chart   — stacked daily columns
//!   panel   — Sessions / Models / Activity
//!   F-key bar

use super::theme::*;
use super::{App, Sort, View};
use crate::fmt::{ago, dur, ellipsize, human, human_f, md, nice_ceil};
use crate::model::Tool;
use crate::stats::{BLOCK_SECS, Report, SPARK_MIN, SessionRow};
use chrono::{Local, TimeZone};
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Cell, Clear, Paragraph, Row, Table, Widget};
use unicode_width::UnicodeWidthStr;

pub fn draw(f: &mut Frame, app: &mut App) {
    let [title, body, footer] =
        Layout::vertical([Constraint::Length(1), Constraint::Fill(1), Constraint::Length(1)]).areas(f.area());
    draw_title(f, title, app);
    draw_footer(f, footer);

    let Some(report) = app.report.take() else {
        let msg = Paragraph::new(Line::styled("Scanning logs…", dim())).alignment(Alignment::Center);
        f.render_widget(msg, Rect { y: body.y + body.height / 2, height: 1, ..body });
        return;
    };
    let r = &report;

    let wide = body.width >= 100;
    let meters_h = if wide { 5 } else { 10 };
    let chart_h = if body.height >= meters_h + 18 { (body.height / 3).clamp(8, 14) } else { 0 };
    let [meters, chart, panel] = Layout::vertical([
        Constraint::Length(meters_h),
        Constraint::Length(chart_h),
        Constraint::Fill(1),
    ])
    .areas(body);

    draw_meters(f, meters, r, wide);
    if chart_h > 0 {
        draw_chart(f, chart, r);
    }
    draw_panel(f, panel, r, app);
    if app.help {
        draw_help(f, body);
    }
    app.report = Some(report);
}

// ── chrome ──────────────────────────────────────────────────────────────────

fn draw_title(f: &mut Frame, area: Rect, app: &App) {
    let left = Line::from(vec![
        Span::styled(" tokendex", bold()),
        Span::styled(format!(" v{}", env!("CARGO_PKG_VERSION")), dim()),
    ]);
    // Optional facts are added only while they fit beside the name.
    let mut right = vec![Span::raw(format!("{} ", Local::now().format("%a %m/%d %H:%M:%S")))];
    let mut room = (area.width as usize).saturating_sub(left.width() + right[0].width() + 2);
    let mut extras = Vec::new();
    if let Some(t) = app.changed_at {
        extras.push(format!(" ·  new data {} ago  ", ago(t.elapsed().as_secs() as i64)));
    }
    extras.push(format!(" ·  scan {}ms every {}s ", app.scan_time.as_millis(), app.refresh.as_secs()));
    for e in extras {
        if e.width() <= room {
            room -= e.width();
            right.push(Span::styled(e, dim()));
        }
    }
    f.render_widget(Paragraph::new(left).style(Style::new().bg(HEADER_BG)), area);
    f.render_widget(Paragraph::new(Line::from(right)).alignment(Alignment::Right), area);
}

fn draw_footer(f: &mut Frame, area: Rect) {
    let keys = [
        ("F1", "Help"),
        ("F2", "Range"),
        ("F3", "Tool"),
        ("F4", "View"),
        ("F5", "Rescan"),
        ("F6", "Sort"),
        ("F10", "Quit"),
    ];
    // Labels shrink on narrow terminals so every key stays visible.
    let per_key = area.width as usize / keys.len();
    let mut spans = Vec::new();
    for (k, label) in keys {
        let w = per_key.saturating_sub(k.len()).clamp(1, 7);
        let cell: String = format!("{label:<w$}").chars().take(w).collect();
        spans.push(Span::styled(k, bold()));
        spans.push(Span::styled(cell, Style::new().fg(KEY_FG).bg(KEY_BG)));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn draw_help(f: &mut Frame, area: Rect) {
    let rows: [(&str, &str); 9] = [
        ("F1  ? h", "this help (any key closes)"),
        ("F2  ] [", "range: 7 / 14 / 30 / 60 / 90 days"),
        ("F3  t", "filter by tool"),
        ("F4  Tab 1-3", "switch view: Sessions / Models / Activity"),
        ("F5  r", "rescan now"),
        ("F6  s", "sort sessions"),
        ("↑↓ PgUp PgDn", "move selection (also j k g G)"),
        ("F10 q", "quit"),
        ("", ""),
    ];
    let mut lines: Vec<Line> = rows
        .iter()
        .map(|(k, v)| Line::from(vec![Span::styled(format!(" {k:<14}"), bold()), Span::raw(*v)]))
        .collect();
    for note in [
        " Gauge %: Codex = its real plan limit;",
        "          Claude, agy = share of your busiest 5h window.",
        " Rate: tokens per minute over the last 1 / 5 / 15 min.",
        " ●  session logged usage in the last 2 minutes.",
    ] {
        lines.push(Line::styled(note, dim()));
    }
    let w = 62.min(area.width);
    let h = (lines.len() as u16 + 2).min(area.height);
    let popup = Rect { x: area.x + (area.width - w) / 2, y: area.y + (area.height - h) / 2, width: w, height: h };
    f.render_widget(Clear, popup);
    let block = Block::bordered().border_style(Style::new().fg(AXIS)).title(Span::styled(" Help ", bold()));
    f.render_widget(Paragraph::new(lines).block(block), popup);
}

// ── small marks ─────────────────────────────────────────────────────────────

fn gauge(frac: f64, cells: usize, c: Color) -> Vec<Span<'static>> {
    let e = (frac.clamp(0.0, 1.0) * (cells * 8) as f64).round() as usize;
    let (full, rem) = (e / 8, e % 8);
    let on = Style::new().fg(c).bg(TRACK);
    let mut v = vec![Span::styled("█".repeat(full), on)];
    let mut used = full;
    if rem > 0 && used < cells {
        v.push(Span::styled(LEFT[rem], on));
        used += 1;
    }
    v.push(Span::styled(" ".repeat(cells - used), Style::new().bg(TRACK)));
    v
}

/// One glyph per value, scaled to the series max; zero shows a faint baseline.
fn spark(values: &[u64], color: impl Fn(usize) -> Color) -> Vec<Span<'static>> {
    let max = values.iter().copied().max().unwrap_or(0).max(1);
    values
        .iter()
        .enumerate()
        .map(|(i, &v)| {
            if v == 0 {
                Span::styled("▁", Style::new().fg(GRID))
            } else {
                let lv = ((v as f64 / max as f64) * 8.0).ceil().clamp(1.0, 8.0) as usize;
                Span::styled(LOWER[lv], Style::new().fg(color(i)))
            }
        })
        .collect()
}

fn hbar(frac: f64, cells: usize, c: Color) -> Span<'static> {
    let e = ((frac.clamp(0.0, 1.0) * (cells * 8) as f64).round() as usize).max(1);
    Span::styled(format!("{}{}", "█".repeat(e / 8), LEFT[e % 8]), Style::new().fg(c))
}

fn right(text: String) -> Cell<'static> {
    Cell::from(Line::from(text).alignment(Alignment::Right))
}

fn tool_label(t: Tool) -> Line<'static> {
    Line::from(vec![Span::styled("■", tool(t.idx())), Span::raw(format!(" {}", t.name()))])
}

// ── meters ──────────────────────────────────────────────────────────────────

fn draw_meters(f: &mut Frame, area: Rect, r: &Report, wide: bool) {
    let (left, right) = if wide {
        let [l, _, rr] = Layout::horizontal([Constraint::Fill(1), Constraint::Length(2), Constraint::Fill(1)]).areas(area);
        (l, rr)
    } else {
        let [l, rr] = Layout::vertical([Constraint::Length(5), Constraint::Length(5)]).areas(area);
        (l, rr)
    };
    f.render_widget(Paragraph::new(window_lines(r, left.width as usize)), left);
    f.render_widget(Paragraph::new(total_lines(r)), right);
}

fn window_lines(r: &Report, width: usize) -> Vec<Line<'static>> {
    let gauge_w = width.saturating_sub(9 + 34).clamp(8, 36);
    let mut lines = Vec::new();
    for t in Tool::ALL {
        let i = t.idx();
        let mut s = vec![Span::raw(" "), Span::styled(format!("{:<8}", t.name()), bold())];
        if !r.sources[i].found {
            s.push(Span::styled("not found", dim()));
            lines.push(Line::from(s));
            continue;
        }
        let codex = r.codex_limits.filter(|_| t == Tool::Codex);
        if let Some((pct, reset)) = codex.and_then(|l| r.codex_window(l.primary)) {
            s.extend(gauge(pct / 100.0, gauge_w, TOOL[i]));
            s.push(Span::raw(format!("{:>5}", format!("{pct:.0}%"))));
            s.push(Span::styled(" of limit", dim()));
            if let Some((wp, _)) = codex.and_then(|l| r.codex_window(l.secondary)) {
                s.push(Span::styled("  wk ", dim()));
                s.push(Span::raw(format!("{wp:.0}%")));
            }
            match reset {
                Some(at) => s.push(Span::styled(format!("  ↻ {}", dur(at - r.now)), dim())),
                None => s.push(Span::styled("  reset", dim())),
            }
            if pct >= 95.0 {
                s.push(Span::styled("  ▲ at limit", Style::new().fg(CRITICAL)));
            } else if pct >= 80.0 {
                s.push(Span::styled("  ▲ near limit", Style::new().fg(WARNING)));
            }
        } else {
            let b = r.tools[i].block;
            if b.active && b.peak > 0 {
                let frac = b.tokens as f64 / b.peak as f64;
                s.extend(gauge(frac, gauge_w, TOOL[i]));
                s.push(Span::raw(format!("{:>5}", format!("{:.0}%", frac * 100.0))));
                s.push(Span::styled(" of peak  ", dim()));
                s.push(Span::raw(human(b.tokens)));
                s.push(Span::styled(format!("  ↻ {}", dur(b.start + BLOCK_SECS - r.now)), dim()));
            } else {
                s.extend(gauge(0.0, gauge_w, TOOL[i]));
                s.push(Span::styled("   idle", dim()));
            }
        }
        lines.push(Line::from(s));
    }

    // Live: sessions active right now + last 30 minutes, each minute coloured by
    // the tool that used the most tokens in it.
    let live: usize = r.tools.iter().map(|t| t.live).sum();
    let mut minutes = [0u64; SPARK_MIN];
    let mut lead = [0usize; SPARK_MIN];
    for m in 0..SPARK_MIN {
        let per: Vec<u64> = r.tools.iter().map(|t| t.minutes[m]).collect();
        minutes[m] = per.iter().fold(0, |a, b| a.saturating_add(*b));
        lead[m] = (0..3).max_by_key(|&k| per[k]).unwrap_or(0);
    }
    let mut s = vec![Span::raw(" "), Span::styled(format!("{:<8}", "Live"), bold())];
    let count = format!("{live} session{}  ", if live == 1 { "" } else { "s" });
    // Newest minutes win when the column is narrow.
    let n = width.saturating_sub(9 + count.width() + 5).min(SPARK_MIN);
    s.push(Span::raw(count));
    if n >= 5 {
        let from = SPARK_MIN - n;
        s.extend(spark(&minutes[from..], |m| TOOL[lead[from + m]]));
        s.push(Span::styled(format!(" {n}m"), dim()));
    }
    lines.push(Line::from(s));
    lines.push(Line::styled(" % Codex: plan limit · Claude/agy: vs. peak 5h", dim()));
    lines
}

fn total_lines(r: &Report) -> Vec<Line<'static>> {
    type Pick = fn(&crate::stats::ToolStats) -> u64;
    let rows: [(&str, Pick); 4] = [
        ("Today", |s| s.today.total()),
        ("7 days", |s| s.week.total()),
        ("30 days", |s| s.month.total()),
        ("All time", |s| s.all.total()),
    ];
    let mut lines = Vec::new();
    for (label, pick) in rows {
        let total = r.tools.iter().map(pick).fold(0u64, u64::saturating_add);
        let mut s = vec![Span::styled(format!(" {label:<9}"), bold()), Span::raw(format!("{:>7}", human(total)))];
        for t in Tool::ALL.into_iter().filter(|t| r.sources[t.idx()].found) {
            s.push(Span::raw("   "));
            s.push(Span::styled("■", tool(t.idx())));
            s.push(Span::raw(format!(" {:<6}", human(pick(&r.tools[t.idx()])))));
        }
        lines.push(Line::from(s));
    }
    let mut s = vec![Span::styled(format!(" {:<9}", "Rate"), bold())];
    for k in 0..3 {
        let v: f64 = r.tools.iter().map(|t| t.rate[k]).sum();
        s.push(Span::raw(format!("{:>7}", human_f(v))));
    }
    s.push(Span::styled("  /min · 1 5 15m", dim()));
    lines.push(Line::from(s));
    lines
}

// ── daily chart ─────────────────────────────────────────────────────────────

fn draw_chart(f: &mut Frame, area: Rect, r: &Report) {
    let totals: Vec<u64> = r.daily.iter().map(|d| d.1.iter().fold(0u64, |a, b| a.saturating_add(*b))).collect();
    let mut title = vec![
        Span::styled(" Daily tokens ", bold()),
        Span::styled(format!("· last {} days ", r.days), dim()),
    ];
    let mut legend = Vec::new();
    for t in Tool::ALL.into_iter().filter(|t| r.sources[t.idx()].found) {
        legend.push(Span::styled(" ■", tool(t.idx())));
        legend.push(Span::styled(format!(" {} ", t.name()), dim()));
    }
    if let Some((pi, &max)) = totals.iter().enumerate().max_by_key(|(_, v)| **v).filter(|(_, v)| **v > 0) {
        let active = totals.iter().filter(|v| **v > 0).count().max(1) as u128;
        let avg = (totals.iter().map(|&v| v as u128).sum::<u128>() / active) as u64;
        // Peak and average are extras: drop them before they collide with the legend.
        let mut used = Line::from(title.clone()).width() + Line::from(legend.clone()).width() + 4;
        for part in [format!("· peak {} {} ", md(r.daily[pi].0), human(max)), format!("· avg {}/day ", human(avg))] {
            if used + part.width() <= area.width as usize {
                used += part.width();
                title.push(Span::styled(part, dim()));
            }
        }
    }
    let block = Block::new()
        .borders(Borders::TOP)
        .border_style(Style::new().fg(AXIS))
        .title_top(Line::from(title))
        .title_top(Line::from(legend).right_aligned());
    let inner = block.inner(area);
    f.render_widget(block, area);
    f.render_widget(StackChart { r }, inner);
}

struct StackChart<'a> {
    r: &'a Report,
}

fn put(buf: &mut Buffer, x: u16, y: u16, sym: &str, fg: Option<Color>, bg: Option<Color>) {
    if let Some(c) = buf.cell_mut((x, y)) {
        c.set_symbol(sym);
        if let Some(fg) = fg {
            c.set_fg(fg);
        }
        if let Some(bg) = bg {
            c.set_bg(bg);
        }
    }
}

impl Widget for StackChart<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        const LABEL: u16 = 7;
        if area.height < 4 || area.width < LABEL + 12 {
            return;
        }
        let rows = (area.height - 2) as usize;
        let plot_x = area.x + LABEL + 1;
        let plot_w = (area.width - LABEL - 1) as usize;
        let all = &self.r.daily;
        if all.is_empty() {
            return;
        }
        // Fit every day with a gap when possible; otherwise show the newest days solid.
        let (shown, slot) = if all.len() * 2 <= plot_w {
            (&all[..], (plot_w / all.len()).clamp(2, 8))
        } else {
            (&all[all.len() - plot_w.min(all.len())..], 1)
        };
        let bw = if slot == 1 { 1 } else { slot - 1 };

        let max = shown.iter().map(|d| d.1.iter().fold(0u64, |a, b| a.saturating_add(*b))).max().unwrap_or(0);
        let top = nice_ceil(max);
        let scale = (rows * 8) as f64 / top as f64;
        let cols: Vec<[usize; 3]> = shown
            .iter()
            .map(|(_, v)| {
                let mut acc = 0u64;
                let mut cum = [0usize; 3];
                for k in 0..3 {
                    acc = acc.saturating_add(v[k]);
                    cum[k] = ((acc as f64 * scale).round() as usize).min(rows * 8);
                }
                if acc > 0 && cum[2] == 0 {
                    let first = (0..3).find(|&k| v[k] > 0).unwrap_or(0);
                    cum[first..].iter_mut().for_each(|x| *x = 1);
                }
                cum
            })
            .collect();

        let mid = (rows / 2).saturating_sub(1);
        for row in 0..rows {
            let y = area.y + (rows - 1 - row) as u16;
            let label = if row == rows - 1 {
                human(top)
            } else if row == mid && rows >= 4 {
                human(top / 2)
            } else {
                String::new()
            };
            let grid = !label.is_empty();
            buf.set_string(area.x, y, format!("{label:>6}"), dim());
            put(buf, area.x + LABEL, y, if grid { "┤" } else { "│" }, Some(AXIS), None);
            if grid {
                for dx in 0..plot_w as u16 {
                    put(buf, plot_x + dx, y, "┈", Some(GRID), None);
                }
            }
            for (i, cum) in cols.iter().enumerate() {
                let x0 = plot_x + (i * slot) as u16;
                for dx in 0..bw as u16 {
                    stack_cell(buf, x0 + dx, y, cum, row);
                }
            }
        }
        let base_y = area.y + rows as u16;
        buf.set_string(area.x, base_y, format!("{:>6}", 0), dim());
        put(buf, area.x + LABEL, base_y, "└", Some(AXIS), None);
        buf.set_string(plot_x, base_y, "─".repeat(plot_w), Style::new().fg(AXIS));

        // Date labels from the newest backwards, one free cell between labels.
        let label_y = base_y + 1;
        let mut limit = plot_w + 1;
        for i in (0..shown.len()).rev() {
            let (d, _) = shown[i];
            let text = md(d);
            let w = text.width();
            let start = (i * slot).min(plot_w.saturating_sub(w));
            if start + w < limit {
                let style = if d == self.r.today { bold() } else { dim() };
                buf.set_string(plot_x + start as u16, label_y, &text, style);
                limit = start;
            }
        }
    }
}

/// One cell of a stacked column: the eighth-block glyph is the lower segment (fg),
/// the cell background is the segment above it.
fn stack_cell(buf: &mut Buffer, x: u16, y: u16, cum: &[usize; 3], row: usize) {
    let base = row * 8;
    let seg_at = |pos: usize| (0..3).find(|&k| pos < cum[k]);
    let Some(bot) = seg_at(base) else { return };
    match seg_at(base + 7) {
        Some(t) if t == bot => put(buf, x, y, "█", Some(TOOL[bot]), None),
        Some(t) => put(buf, x, y, LOWER[cum[bot] - base], Some(TOOL[bot]), Some(TOOL[t])),
        None => put(buf, x, y, LOWER[cum[2] - base], Some(TOOL[bot]), None),
    }
}

// ── panel ───────────────────────────────────────────────────────────────────

fn draw_panel(f: &mut Frame, area: Rect, r: &Report, app: &mut App) {
    let mut tabs = vec![Span::raw(" ")];
    for (i, v) in View::ALL.iter().enumerate() {
        let label = format!(" {} {} ", i + 1, v.name());
        tabs.push(if *v == app.view {
            Span::styled(label, Style::new().fg(KEY_FG).bg(KEY_BG).add_modifier(Modifier::BOLD))
        } else {
            Span::styled(label, dim())
        });
        tabs.push(Span::raw(" "));
    }
    // Status pieces in priority order; each is shown only while it fits beside the tabs.
    let mut pieces = vec![(" tool ", app.filter.map_or("all", |t| t.name()).to_string())];
    pieces.push((" · range ", format!("{}d", r.days)));
    if app.view == View::Sessions {
        pieces.push((" · sort ", app.sort.name().to_string()));
    }
    let mut room = (area.width as usize).saturating_sub(Line::from(tabs.clone()).width() + 4);
    let mut info = Vec::new();
    for (key, value) in pieces {
        let w = key.width() + value.width();
        if w > room {
            break;
        }
        room -= w;
        info.push(Span::styled(key, dim()));
        info.push(Span::raw(value));
    }
    info.push(Span::raw(" "));
    let block = Block::new()
        .borders(Borders::TOP)
        .border_style(Style::new().fg(AXIS))
        .title_top(Line::from(tabs))
        .title_top(Line::from(info).right_aligned());
    let inner = block.inner(area);
    f.render_widget(block, area);
    match app.view {
        View::Sessions => sessions(f, inner, r, app),
        View::Models => models(f, inner, r, app),
        View::Activity => activity(f, inner, r),
    }
}

fn empty(f: &mut Frame, area: Rect, text: String) {
    f.render_widget(Paragraph::new(Line::styled(format!(" {text}"), dim())), area);
}

fn header_style() -> Style {
    Style::new().fg(INK2).bg(HEADER_BG).add_modifier(Modifier::BOLD)
}

fn sessions(f: &mut Frame, area: Rect, r: &Report, app: &mut App) {
    let rows: Vec<&SessionRow> = r.sessions.iter().filter(|s| app.filter.is_none_or(|t| t == s.tool)).collect();
    if rows.is_empty() {
        return empty(f, area, format!("No sessions in the last {} days.", r.days));
    }
    let w = area.width;
    let (show_model, show_started, show_split) = (w >= 72, w >= 92, w >= 118);
    let mark = |s: Sort, name: &str| if app.sort == s { format!("{name}▼") } else { name.to_string() };

    let mut head = vec![Cell::from(""), Cell::from("TOOL"), Cell::from("PROJECT")];
    let mut widths = vec![Constraint::Length(1), Constraint::Length(8), Constraint::Fill(1)];
    if show_model {
        head.push(Cell::from("MODEL"));
        widths.push(Constraint::Length(20));
    }
    if show_started {
        head.push(Cell::from("STARTED"));
        widths.push(Constraint::Length(11));
    }
    head.push(right(mark(Sort::Recent, "LAST")));
    widths.push(Constraint::Length(5));
    head.push(right(mark(Sort::Tokens, "TOKENS")));
    widths.push(Constraint::Length(7));
    if show_split {
        for h in ["INPUT", "OUTPUT", "CACHE"] {
            head.push(right(h.into()));
            widths.push(Constraint::Length(7));
        }
    }
    head.push(Cell::from(mark(Sort::LastHour, "LAST HOUR")));
    widths.push(Constraint::Length(12));

    let today = r.today;
    let body: Vec<Row> = rows
        .iter()
        .map(|s| {
            let i = s.tool.idx();
            let live = s.live(r.now);
            let project = match &s.project {
                Some(p) => Span::raw(p.to_string()),
                None => Span::styled(s.session.chars().take(8).collect::<String>(), dim()),
            };
            let mut cells = vec![
                Cell::from(Span::styled(if live { "●" } else { " " }, tool(i))),
                Cell::from(tool_label(s.tool)),
                Cell::from(Line::from(project)),
            ];
            if show_model {
                cells.push(Cell::from(ellipsize(&s.model, 20)));
            }
            if show_started {
                let started = Local.timestamp_opt(s.first, 0).single().map(|t| {
                    if t.date_naive() == today { t.format("%H:%M").to_string() } else { t.format("%m/%d %H:%M").to_string() }
                });
                cells.push(Cell::from(Span::styled(started.unwrap_or_default(), dim())));
            }
            let last = Line::from(ago(r.now - s.last)).alignment(Alignment::Right);
            cells.push(Cell::from(if live { last.style(bold()) } else { last.style(dim()) }));
            cells.push(right(human(s.usage.total())));
            if show_split {
                cells.push(right(human(s.usage.input)));
                cells.push(right(human(s.usage.output)));
                cells.push(right(human(s.usage.cache())));
            }
            cells.push(Cell::from(Line::from(spark(&s.hour, |_| TOOL[i]))));
            Row::new(cells)
        })
        .collect();

    let table = Table::new(body, widths)
        .header(Row::new(head).style(header_style()))
        .row_highlight_style(Style::new().bg(SELECT_BG))
        .column_spacing(1);
    f.render_stateful_widget(table, area, &mut app.table);
}

fn models(f: &mut Frame, area: Rect, r: &Report, app: &mut App) {
    let rows: Vec<_> = r.models.iter().filter(|m| app.filter.is_none_or(|t| t == m.tool)).collect();
    if rows.is_empty() {
        return empty(f, area, format!("No usage in the last {} days.", r.days));
    }
    let total = rows.iter().fold(0u64, |a, m| a.saturating_add(m.tokens)).max(1);
    let top = rows.iter().map(|m| m.tokens).max().unwrap_or(1).max(1);
    // MODEL(≥20) TOOL(8) TOKENS(7) bar SHARE(5) SESSIONS(8) + spacing
    let bar_w = (area.width as usize).saturating_sub(20 + 8 + 7 + 5 + 8 + 6).clamp(6, 48);
    let body: Vec<Row> = rows
        .iter()
        .map(|m| {
            Row::new(vec![
                Cell::from(m.model.to_string()),
                Cell::from(tool_label(m.tool)),
                right(human(m.tokens)),
                Cell::from(Line::from(hbar(m.tokens as f64 / top as f64, bar_w, TOOL[m.tool.idx()]))),
                right(format!("{:.0}%", m.tokens as f64 * 100.0 / total as f64)),
                right(m.sessions.to_string()),
            ])
        })
        .collect();
    let head = Row::new(vec![
        Cell::from("MODEL"),
        Cell::from("TOOL"),
        right("TOKENS".into()),
        Cell::from("SHARE OF TOP MODEL"),
        right("%".into()),
        right("SESSIONS".into()),
    ])
    .style(header_style());
    let widths = [
        Constraint::Fill(1),
        Constraint::Length(8),
        Constraint::Length(7),
        Constraint::Length(bar_w as u16),
        Constraint::Length(5),
        Constraint::Length(8),
    ];
    let table = Table::new(body, widths)
        .header(head)
        .row_highlight_style(Style::new().bg(SELECT_BG))
        .column_spacing(1);
    f.render_stateful_widget(table, area, &mut app.table);
}

fn activity(f: &mut Frame, area: Rect, r: &Report) {
    let [heat_area, _, table_area] =
        Layout::vertical([Constraint::Length(11), Constraint::Length(1), Constraint::Fill(1)]).areas(area);
    f.render_widget(Paragraph::new(heatmap_lines(r, heat_area.width as usize)), heat_area);

    let head = Row::new(
        ["TOOL", "TODAY", "7 DAYS", "30 DAYS", &format!("{}D", r.days), "INPUT", "OUTPUT", "CACHE", "SESSIONS", "LIVE"]
            .into_iter()
            .enumerate()
            .map(|(k, h)| if k == 0 { Cell::from(h.to_string()) } else { right(h.to_string()) })
            .collect::<Vec<_>>(),
    )
    .style(header_style());
    let mut body = Vec::new();
    for t in Tool::ALL {
        let s = &r.tools[t.idx()];
        if !r.sources[t.idx()].found {
            body.push(Row::new(vec![Cell::from(tool_label(t)), Cell::from(Span::styled("  not found", dim()))]));
            continue;
        }
        body.push(Row::new(vec![
            Cell::from(tool_label(t)),
            right(human(s.today.total())),
            right(human(s.week.total())),
            right(human(s.month.total())),
            right(human(s.range.total())),
            right(human(s.range.input)),
            right(human(s.range.output)),
            right(human(s.range.cache())),
            right(s.sessions_range.to_string()),
            right(s.live.to_string()),
        ]));
    }
    let mut widths = vec![Constraint::Length(8)];
    widths.extend([Constraint::Length(8); 9]);
    let table = Table::new(body, widths).header(head).column_spacing(1);
    let note = Line::styled(format!(" input · output · cache · sessions cover the last {} days", r.days), dim());
    let [t, n] = Layout::vertical([Constraint::Length(5), Constraint::Length(1)]).areas(table_area);
    f.render_widget(table, t);
    f.render_widget(Paragraph::new(note), n);
}

fn heatmap_lines(r: &Report, width: usize) -> Vec<Line<'static>> {
    const LABEL: usize = 10;
    let cell_w = if width >= LABEL + 48 + 8 { 2 } else { 1 };
    let max = r.heat.iter().flat_map(|d| d.1).max().unwrap_or(0);
    let level = |v: u64| -> usize {
        if v == 0 || max == 0 { 0 } else { ((5.0 * (v as f64 / max as f64).sqrt()).ceil() as usize).clamp(1, 5) }
    };
    let cell = |lv: usize| Span::styled(" ".repeat(cell_w), Style::new().bg(HEAT[lv]));

    let mut lines = vec![Line::from(vec![
        Span::styled(" Activity by hour", bold()),
        Span::styled(" · last 7 days, all tools", dim()),
    ])];
    for (d, hours) in &r.heat {
        let label = format!(" {:<9}", d.format("%a %-m/%-d"));
        let mut s = vec![Span::styled(label, if *d == r.today { bold() } else { dim() })];
        s.extend(hours.iter().map(|v| cell(level(*v))));
        let day = hours.iter().fold(0u64, |a, b| a.saturating_add(*b));
        if day > 0 {
            s.push(Span::styled(format!(" {:>6}", human(day)), dim()));
        }
        lines.push(Line::from(s));
    }
    let mut axis = String::from(" ".repeat(LABEL));
    for (h, label) in [(0, "0"), (6, "6"), (12, "12"), (18, "18"), (23, "23")] {
        let col = LABEL + h * cell_w;
        if axis.len() < col {
            axis.push_str(&" ".repeat(col - axis.len()));
        }
        axis.push_str(label);
    }
    lines.push(Line::styled(axis, dim()));
    let mut key = vec![Span::styled(format!("{:<LABEL$}", ""), dim()), Span::styled("none ", dim()), cell(0)];
    key.push(Span::styled("  less ", dim()));
    key.extend((1..=5).map(cell));
    key.push(Span::styled(" more", dim()));
    if max > 0 {
        key.push(Span::styled(format!(" · brightest {} in one hour", human(max)), dim()));
    }
    lines.push(Line::from(key));
    lines
}

#[cfg(test)]
mod tests {
    use super::super::{App, Opts};
    use super::*;
    use crate::model::{Collected, Event, SourceInfo, Usage};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use std::sync::Arc;
    use std::time::Duration;

    fn app_with_data(n: usize) -> App {
        let now = Local::now().timestamp();
        let events = (0..n)
            .flat_map(|i| {
                Tool::ALL.map(|tool| Event {
                    tool,
                    ts: now - (i as i64) * 3700,
                    model: Arc::from("모델-model-with-a-long-name-xyz".repeat(2)),
                    session: Arc::from(format!("session-{}", i % 7)),
                    project: (i % 2 == 0).then(|| Arc::from("tokendex")),
                    usage: Usage { input: 1234, output: 567, cache_read: 89_000, cache_write: 10 },
                })
            })
            .collect();
        let mut app = App::new(&Opts { refresh: Duration::from_secs(2), days: 14 });
        app.data = Some(Arc::new(Collected { events, codex_limits: None, sources: [SourceInfo { found: true, files: 1 }; 3] }));
        app.rebuild();
        app
    }

    #[test]
    fn every_view_renders_at_any_size_without_panicking() {
        for n in [0, 1, 300] {
            let mut app = app_with_data(n);
            for (w, h) in [(40, 10), (60, 20), (80, 24), (100, 30), (120, 40), (220, 60)] {
                let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
                for view in View::ALL {
                    app.set_view(view);
                    for help in [false, true] {
                        app.help = help;
                        term.draw(|f| draw(f, &mut app)).unwrap();
                    }
                }
            }
        }
    }

    #[test]
    fn loading_screen_shows_before_the_first_scan() {
        let mut app = App::new(&Opts { refresh: Duration::from_secs(2), days: 14 });
        let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
        term.draw(|f| draw(f, &mut app)).unwrap();
        let text: String = term.backend().buffer().content().iter().map(|c| c.symbol()).collect();
        assert!(text.contains("Scanning logs"));
    }

    #[test]
    fn tiny_frames_and_wide_text_stay_inside_the_terminal() {
        let mut app = app_with_data(3);
        for w in [0, 1, 2, 5, 10, 20, 39, 40, 60, 120] {
            for h in [0, 1, 2, 3, 5, 9, 10, 24] {
                let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
                for view in View::ALL {
                    app.set_view(view);
                    for help in [false, true] {
                        app.help = help;
                        term.draw(|f| draw(f, &mut app)).unwrap();
                        let text = super::super::buffer_text(term.backend().buffer());
                        assert!(text.lines().all(|line| line.width() <= w as usize));
                        assert_eq!(text.lines().count(), h as usize);
                    }
                }
                let mut loading = App::new(&Opts { refresh: Duration::from_secs(2), days: 14 });
                term.draw(|f| draw(f, &mut loading)).unwrap();
            }
        }
    }
}
