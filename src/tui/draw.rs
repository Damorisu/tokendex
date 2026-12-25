use super::theme::*;
use super::{App, Sort, View};
use crate::fmt::{ago, dur, ellipsize, human, human_f, krw, md, nice_ceil};
use crate::model::{Tool, Usage};
use crate::stats::{Report, SPARK_MIN, SessionRow, WindowStats};
use chrono::{Local, TimeZone};
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Cell, Clear, Paragraph, Row, Table, Widget, Wrap};
use unicode_width::UnicodeWidthStr;

pub fn draw(f: &mut Frame, app: &mut App) {
    let [body, footer] =
        Layout::vertical([Constraint::Fill(1), Constraint::Length(1)]).areas(f.area());
    draw_footer(f, footer, app.view);
    let Some(report) = app.report.take() else {
        if body.height > 0 {
            f.render_widget(
                Paragraph::new(Line::styled("Scanning logs…", dim())).alignment(Alignment::Center),
                Rect {
                    y: body.y + body.height / 2,
                    height: 1,
                    ..body
                },
            );
        }
        return;
    };
    match app.view {
        View::Dashboard => dashboard(f, body, &report),
        View::Sessions => session_panel(f, body, &report, app),
    }
    if app.help {
        draw_help(f, body, app, report.usd_krw);
    }
    app.report = Some(report);
}

fn panel(title: impl Into<Line<'static>>) -> Block<'static> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(AXIS))
        .title(title)
}

fn draw_footer(f: &mut Frame, area: Rect, view: View) {
    let target = if view == View::Dashboard {
        "sessions"
    } else {
        "dashboard"
    };
    f.render_widget(
        Paragraph::new(Line::styled(
            format!("q quit · r rescan · ←/→ range · Tab {target} · ? help"),
            dim(),
        )),
        area,
    );
}

fn draw_help(f: &mut Frame, area: Rect, app: &App, rate: f64) {
    let cost_help =
        format!("Cost = API list-price equivalent at {rate} KRW/USD (not a subscription bill)");
    let lines = [
        "q / Esc / Ctrl-C  quit",
        "r                 rescan now",
        "← / → or [ / ]    range: 7 / 14 / 30 / 60 / 90 days",
        "Tab / Shift-Tab   dashboard / sessions",
        "?                 help (any other key closes)",
        "Sessions: t filter · s sort · ↑↓ / j k select · PgUp/PgDn",
        "",
        "Gauges fill with the remaining official allowance.",
        "≈ tokens left and ETA are estimates from logged tokens.",
        "ETA uses the last 5 minutes; below 1% used it is unknown.",
        "Expired windows show 100% left until a fresh snapshot.",
        "● live: usage recorded in the last 2 minutes.",
        &cost_help,
    ]
    .map(|s| Line::styled(s, dim()));
    let w = area.width.min(86);
    let content_width = w.saturating_sub(2).max(1) as usize;
    let content_height: usize = lines
        .iter()
        .map(|line| line.width().max(1).div_ceil(content_width))
        .sum();
    let h = area.height.min(content_height as u16 + 2);
    let popup = Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    );
    f.render_widget(Clear, popup);
    let title = Line::from(vec![
        Span::styled(" ? Help ", Style::new().fg(KEY_FG).bg(KEY_BG)),
        Span::styled(format!("· rescan every {}s ", app.refresh.as_secs()), dim()),
    ]);
    f.render_widget(
        Paragraph::new(lines.to_vec())
            .wrap(Wrap { trim: false })
            .block(panel(title)),
        popup,
    );
}

fn dashboard(f: &mut Frame, area: Rect, r: &Report) {
    let stacked = area.width < 80;
    let min_cards = if stacked { 6 } else { 2 };
    let header_h = area.height.saturating_sub(min_cards).min(7);
    let cards_h = area
        .height
        .saturating_sub(header_h)
        .min(if stacked { 27 } else { 9 });
    let [header, cards, charts] = Layout::vertical([
        Constraint::Length(header_h),
        Constraint::Length(cards_h),
        Constraint::Fill(1),
    ])
    .areas(area);
    draw_header(f, header, r);
    let card_areas: [Rect; 3] = if stacked {
        Layout::vertical([Constraint::Fill(1); 3]).areas(cards)
    } else {
        Layout::horizontal([Constraint::Fill(1); 3]).areas(cards)
    };
    for (t, card) in Tool::ALL.into_iter().zip(card_areas) {
        draw_card(f, card, r, t);
    }
    draw_grid(f, charts, r);
}

fn draw_header(f: &mut Frame, area: Rect, r: &Report) {
    let left_pct = if area.width >= 120 {
        55
    } else if area.width >= 80 {
        65
    } else {
        100
    };
    let [totals, graph] = Layout::horizontal([
        Constraint::Percentage(left_pct),
        Constraint::Percentage(100 - left_pct),
    ])
    .areas(area);
    let block = panel(Span::styled(" tokendex · today ", bold()));
    let inner = block.inner(totals);
    f.render_widget(block, totals);
    let sum = |pick: fn(&crate::stats::ToolStats) -> u64| {
        r.tools.iter().map(pick).fold(0u64, u64::saturating_add)
    };
    let today = sum(|s| s.today.total());
    let mut number = human(today);
    while block_number(&number)[0].width() > inner.width as usize {
        let Some(dot) = number.find('.') else { break };
        let end = number.len() - usize::from(number.ends_with(['K', 'M', 'B']));
        if end > dot + 1 {
            number.remove(end - 1);
        }
        if number
            .as_bytes()
            .get(dot + 1)
            .is_none_or(|c| !c.is_ascii_digit())
        {
            number.remove(dot);
        }
    }
    let digits = block_number(&number);
    let digits_width = digits[0].width();
    let amount = krw(
        r.tools.iter().map(|s| s.today_cost.cost_usd).sum(),
        r.usd_krw,
    );
    let large = inner.height >= 3 && digits_width + 2 + amount.width() + 2 <= inner.width as usize;
    let mut lines: Vec<Line> = if large {
        digits
            .into_iter()
            .map(|s| Line::styled(s, bold()))
            .collect()
    } else {
        let tokens = format!("{} tokens today", human(today));
        let priced = format!("{tokens} · {amount}");
        vec![Line::styled(
            if priced.width() <= inner.width as usize {
                priced
            } else {
                tokens
            },
            bold(),
        )]
    };
    let mut values = Vec::new();
    for t in Tool::ALL {
        values.push(Span::styled("■", tool(t.idx())));
        values.push(Span::raw(format!(
            " {}  ",
            human(r.tools[t.idx()].today.total())
        )));
    }
    lines.push(Line::from(values));
    let tokens_summary = format!(
        "7d {} · 30d {} · yday {}",
        human(sum(|s| s.week.total())),
        human(sum(|s| s.month.total())),
        human(sum(|s| s.yesterday.total()))
    );
    lines.push(Line::styled(tokens_summary, dim()));
    f.render_widget(Paragraph::new(lines), inner);
    if large && digits_width + 2 < inner.width as usize {
        let info = Rect::new(
            inner.x + digits_width as u16 + 2,
            inner.y,
            inner.width - digits_width as u16 - 2,
            3,
        );
        let rate: f64 = r.tools.iter().map(|s| s.rate[1]).sum();
        let live: usize = r.tools.iter().map(|s| s.live).sum();
        let current = format!("now ~{}/min", human_f(rate));
        let live_note = format!("{current} · {live} live");
        let mut notes = vec![
            amount,
            if live_note.width() <= info.width as usize {
                live_note
            } else {
                current
            },
        ];
        if let Some(first) = first_to_run_out(r) {
            notes.push(first);
        }
        let lines: Vec<_> = notes
            .into_iter()
            .map(|s| {
                if s.width() <= info.width as usize {
                    Line::styled(s, dim())
                } else {
                    Line::default()
                }
            })
            .collect();
        f.render_widget(Paragraph::new(lines), info);
    }
    draw_live_chart(f, graph, r);
}

fn first_to_run_out(r: &Report) -> Option<String> {
    Tool::ALL
        .into_iter()
        .flat_map(|t| {
            r.tools[t.idx()]
                .windows
                .into_iter()
                .enumerate()
                .filter_map(move |(i, w)| {
                    let w = w?;
                    let minutes = w.eta_minutes?;
                    (minutes.is_finite()
                        && minutes >= 0.0
                        && w.resets_at
                            .is_none_or(|at| minutes * 60.0 < at.saturating_sub(r.now) as f64))
                    .then_some((t, i, minutes))
                })
        })
        .min_by(|a, b| a.2.total_cmp(&b.2))
        .map(|(t, i, minutes)| {
            format!(
                "first to run out: {} {} in ~{}",
                t.name(),
                if i == 0 { "5h" } else { "week" },
                dur((minutes * 60.0).ceil() as i64)
            )
        })
}

fn block_number(text: &str) -> [String; 3] {
    let mut rows: [String; 3] = Default::default();
    for c in text.chars() {
        let glyph = match c {
            '0' => ["█▀█", "█ █", "█▄█"],
            '1' => [" ▀█", "  █", "  █"],
            '2' => ["▀▀█", "▄▀▀", "█▄▄"],
            '3' => ["▀▀█", " ▀█", "▄▄█"],
            '4' => ["█ █", "▀▀█", "  █"],
            '5' => ["█▀▀", "▀▀█", "▄▄█"],
            '6' => ["█▀▀", "█▀█", "█▄█"],
            '7' => ["▀▀█", "  █", "  █"],
            '8' => ["█▀█", "█▀█", "█▄█"],
            '9' => ["█▀█", "▀▀█", "▄▄█"],
            '.' => [" ", " ", "▄"],
            'K' => ["█ █", "██ ", "█ █"],
            'M' => ["█▄ ▄█", "█ ▀ █", "█   █"],
            'B' => ["█▀▄", "█▀▄", "█▄▀"],
            _ => [" ", " ", " "],
        };
        for (row, glyph) in rows.iter_mut().zip(glyph) {
            if !row.is_empty() {
                row.push(' ');
            }
            row.push_str(glyph);
        }
    }
    rows
}

fn tool_legend() -> Line<'static> {
    let mut spans = Vec::new();
    for t in Tool::ALL {
        spans.push(Span::styled(" ■", tool(t.idx())));
        spans.push(Span::styled(format!(" {} ", t.name()), dim()));
    }
    Line::from(spans)
}

fn draw_live_chart(f: &mut Frame, area: Rect, r: &Report) {
    let block = panel(Span::styled(" 60m · tokens/min ", bold())).title_bottom(tool_legend());
    let inner = block.inner(area);
    f.render_widget(block, area);
    f.render_widget(MinuteChart { r }, inner);
}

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
    v.push(Span::styled(
        " ".repeat(cells - used),
        Style::new().bg(TRACK),
    ));
    v
}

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

fn minute_spark(values: &[u64; SPARK_MIN], cells: usize, t: Tool) -> Vec<Span<'static>> {
    let n = cells.min(SPARK_MIN);
    let buckets: Vec<u64> = (0..n)
        .map(|i| {
            values[i * SPARK_MIN / n..(i + 1) * SPARK_MIN / n]
                .iter()
                .copied()
                .max()
                .unwrap_or(0)
        })
        .collect();
    spark(&buckets, |_| TOOL[t.idx()])
}

fn warning(left: f64) -> Option<(&'static str, Color)> {
    if left < 5.0 {
        Some(("▲ almost out", CRITICAL))
    } else if left < 20.0 {
        Some(("▲ low", WARNING))
    } else {
        None
    }
}

fn window_line(label: &str, w: Option<WindowStats>, width: usize, t: Tool) -> Line<'static> {
    let Some(w) = w else {
        return Line::styled(format!("{label} limits not reported"), dim());
    };
    let left = 100.0 - w.used_percent;
    let alert = warning(left);
    let mut suffix = format!(" {left:.0}% left");
    let badge_w = alert.map_or(0, |(s, _)| s.width() + 1);
    if label.width() + 2 + suffix.width() + badge_w > width && alert.is_some() {
        suffix = format!(" {left:.0}%");
    }
    let cells = width
        .saturating_sub(label.width() + 1 + suffix.width() + badge_w)
        .min(24);
    let mut spans = vec![Span::raw(format!("{label} "))];
    spans.extend(gauge(left / 100.0, cells, TOOL[t.idx()]));
    spans.push(Span::raw(suffix));
    if let Some((text, color)) = alert {
        spans.push(Span::styled(format!(" {text}"), Style::new().fg(color)));
    }
    Line::from(spans)
}

fn window_detail(w: Option<WindowStats>, now: i64, width: usize) -> Line<'static> {
    let Some(w) = w else { return Line::default() };
    let reset = w
        .resets_at
        .map_or_else(|| "unknown".into(), |at| dur(at.saturating_sub(now)));
    let tokens = w.remaining_tokens.map(human_f);
    let text = match tokens {
        Some(tokens) => {
            let full = format!("≈ {tokens} tokens left · resets {reset}");
            if full.width() <= width {
                full
            } else {
                format!("≈{tokens} left · ↻{reset}")
            }
        }
        None => format!("estimate pending · resets {reset}"),
    };
    let text = if text.width() > width && w.remaining_tokens.is_none() {
        format!("resets {reset} · estimate n/a")
    } else {
        text
    };
    Line::styled(text, dim())
}

fn draw_card(f: &mut Frame, area: Rect, r: &Report, t: Tool) {
    let i = t.idx();
    let s = &r.tools[i];
    let mut title = tool_label(t).spans;
    title.insert(0, Span::raw(" "));
    if s.live > 0 {
        title.extend([Span::styled(" ●", tool(i)), Span::raw(" live")]);
    }
    title.push(Span::raw(" "));
    let mut block = panel(Line::from(title));
    if let Some(snapshot) = r.limits[i] {
        block = block.title_bottom(Line::styled(
            format!(" as of {} ago ", ago(r.now.saturating_sub(snapshot.ts))),
            dim(),
        ));
    }
    let inner = block.inner(area);
    f.render_widget(block, area);
    let width = inner.width as usize;
    let now = format!("now ~{}/min ", human_f(s.rate[1]));
    let mut current = vec![Span::raw(now.clone())];
    current.extend(minute_spark(
        &s.minutes,
        width.saturating_sub(now.width()),
        t,
    ));
    let current = Line::from(current);
    let totals = Line::from(format!(
        "today {} · 7d {}",
        human(s.today.total()),
        human(s.week.total())
    ));
    let has_limits = s.windows.iter().any(Option::is_some);
    let eta = if s.rate[1] == 0.0 {
        "ETA idle".into()
    } else {
        let (label, w) = if s.windows[0].is_some() {
            ("5h", s.windows[0])
        } else {
            ("week", s.windows[1])
        };
        match w.and_then(|w| w.eta_minutes) {
            Some(minutes) => {
                let duration = dur((minutes * 60.0).ceil() as i64);
                let full = format!("ETA {label} limit in ~{duration} at this rate");
                if full.width() <= width {
                    full
                } else {
                    format!("ETA {label} limit in ~{duration}")
                }
            }
            None => "ETA unavailable".into(),
        }
    };
    let mut lines = if has_limits {
        match inner.height {
            0 => vec![],
            1 => vec![current],
            2 => vec![current, totals],
            3 | 4 => vec![window_line("5h", s.windows[0], width, t), current, totals],
            5 | 6 => vec![
                window_line("5h", s.windows[0], width, t),
                window_line("week", s.windows[1], width, t),
                current,
                Line::styled(eta, dim()),
                totals,
            ],
            _ => vec![
                window_line("5h", s.windows[0], width, t),
                window_detail(s.windows[0], r.now, width),
                window_line("week", s.windows[1], width, t),
                window_detail(s.windows[1], r.now, width),
                current,
                Line::styled(eta, dim()),
                totals,
            ],
        }
    } else if inner.height < 4 {
        let note = if t == Tool::Agy {
            r.agy_quota_status.note()
        } else {
            "limits not reported"
        };
        vec![Line::styled(note, dim()), current, totals]
    } else {
        let note = if t == Tool::Agy {
            r.agy_quota_status.note()
        } else {
            ""
        };
        vec![
            Line::styled("limits not reported", dim()),
            Line::styled(note, dim()),
            Line::default(),
            current,
            totals,
        ]
    };
    if t == Tool::Agy
        && inner.height >= 5
        && let Some(third_party) = third_party_line(r, width)
    {
        if lines.len() >= inner.height as usize {
            lines.remove(if lines.len() == 7 { 3 } else { lines.len() - 1 });
        }
        lines.push(Line::styled(third_party, dim()));
    }
    f.render_widget(Paragraph::new(lines), inner);
}

fn third_party_line(r: &Report, width: usize) -> Option<String> {
    let s = r.agy_third_party_limits?;
    let left = |w: Option<crate::model::RateWindow>| {
        w.map_or_else(
            || "?".into(),
            |w| {
                let left = if w.resets_at.is_some_and(|at| at <= r.now) {
                    100.0
                } else {
                    100.0 - w.used_percent.clamp(0.0, 100.0)
                };
                format!("{left:.0}%")
            },
        )
    };
    let text = format!(
        "Claude/GPT in agy · 5h {} · wk {} left",
        left(s.primary),
        left(s.secondary)
    );
    (text.width() <= width).then_some(text)
}

fn draw_grid(f: &mut Frame, area: Rect, r: &Report) {
    if area.height == 0 {
        return;
    }
    if area.width >= 120 {
        if area.height >= 18 {
            let [top, bottom] =
                Layout::vertical([Constraint::Fill(1), Constraint::Length(12)]).areas(area);
            let [daily, composition] = Layout::horizontal([Constraint::Fill(1); 2]).areas(top);
            let [heat, models] = Layout::horizontal([Constraint::Fill(1); 2]).areas(bottom);
            draw_daily(f, daily, r);
            draw_composition(f, composition, r);
            draw_heat(f, heat, r);
            draw_models(f, models, r);
        } else {
            let [top, models] = Layout::vertical([
                Constraint::Fill(1),
                Constraint::Length(if area.height >= 12 { 6 } else { 0 }),
            ])
            .areas(area);
            let [daily, composition] = Layout::horizontal([Constraint::Fill(1); 2]).areas(top);
            draw_daily(f, daily, r);
            draw_composition(f, composition, r);
            if models.height > 0 {
                draw_models(f, models, r);
            }
        }
    } else {
        let heat_h = if area.height >= 35 { 11 } else { 0 };
        let models_h = if area.height >= 24 { 8 } else { 0 };
        let [daily, composition, heat, models] = Layout::vertical([
            Constraint::Fill(1),
            Constraint::Fill(1),
            Constraint::Length(heat_h),
            Constraint::Length(models_h),
        ])
        .areas(area);
        draw_daily(f, daily, r);
        draw_composition(f, composition, r);
        if heat.height > 0 {
            draw_heat(f, heat, r);
        }
        if models.height > 0 {
            draw_models(f, models, r);
        }
    }
}

fn draw_daily(f: &mut Frame, area: Rect, r: &Report) {
    let block = panel(Line::from(vec![
        Span::styled(" Daily tokens ", bold()),
        Span::styled(format!("· {}d ", r.days), dim()),
    ]))
    .title_bottom(tool_legend());
    let inner = block.inner(area);
    f.render_widget(block, area);
    f.render_widget(StackChart { r }, inner);
}

fn composition_bar(u: &Usage, cells: usize, t: Tool) -> Vec<Span<'static>> {
    let values = [u.input as u128, u.output as u128, u.cache() as u128];
    let total = values.iter().sum::<u128>();
    if total == 0 {
        return vec![Span::styled(" ".repeat(cells), Style::new().bg(TRACK))];
    }
    let mut sum = 0;
    let mut prev = 0;
    values
        .into_iter()
        .zip(["█", "▓", "░"])
        .map(|(value, glyph)| {
            sum += value;
            let end = (sum * cells as u128 / total) as usize;
            let span = Span::styled(glyph.repeat(end - prev), tool(t.idx()));
            prev = end;
            span
        })
        .collect()
}

fn draw_composition(f: &mut Frame, area: Rect, r: &Report) {
    let block = panel(Span::styled(" Today · token composition ", bold()));
    let inner = block.inner(area);
    f.render_widget(block, area);
    let mut lines = vec![Line::styled("█ input · ▓ output · ░ cache (100%)", dim())];
    for t in Tool::ALL {
        let s = &r.tools[t.idx()].today;
        let mut label = tool_label(t).spans;
        if inner.height >= 7 {
            label.push(Span::raw(format!(
                "  input {} · output {} · cache {}",
                human(s.input),
                human(s.output),
                human(s.cache())
            )));
            lines.push(Line::from(label));
            lines.push(Line::from(composition_bar(s, inner.width as usize, t)));
        } else {
            label.push(Span::raw(
                " ".repeat(8usize.saturating_sub(t.name().width() + 2)),
            ));
            let numbers = format!(
                " I:{} O:{} C:{}",
                human(s.input),
                human(s.output),
                human(s.cache())
            );
            let cells = (inner.width as usize)
                .saturating_sub(Line::from(label.clone()).width() + numbers.width() + 1);
            label.extend(composition_bar(s, cells, t));
            label.push(Span::raw(numbers));
            lines.push(Line::from(label));
        }
    }
    f.render_widget(Paragraph::new(lines), inner);
}

fn draw_heat(f: &mut Frame, area: Rect, r: &Report) {
    let block = panel(Span::styled(" Activity by hour · 7d ", bold()));
    let inner = block.inner(area);
    f.render_widget(block, area);
    f.render_widget(
        Paragraph::new(
            heatmap_lines(r, inner.width as usize)
                .into_iter()
                .skip(1)
                .collect::<Vec<_>>(),
        ),
        inner,
    );
}

fn draw_models(f: &mut Frame, area: Rect, r: &Report) {
    let block = panel(Span::styled(format!(" Top models · {}d ", r.days), bold()));
    let inner = block.inner(area);
    f.render_widget(block, area);
    if r.models.is_empty() {
        return empty(f, inner, "No usage in this range.".into());
    }
    let top = r.models[0].tokens.max(1);
    let name_w = (inner.width as usize / 3).clamp(1, 32);
    let bar_w = (inner.width as usize).saturating_sub(name_w + 12);
    let lines = r
        .models
        .iter()
        .take(inner.height as usize)
        .map(|m| {
            let name = ellipsize(&m.model, name_w);
            let spans = vec![
                Span::styled("■ ", tool(m.tool.idx())),
                Span::raw(format!(
                    "{name}{} ",
                    " ".repeat(name_w.saturating_sub(name.width()))
                )),
                hbar(m.tokens as f64 / top as f64, bar_w, TOOL[m.tool.idx()]),
                Span::raw(format!(" {:>7}", human(m.tokens))),
            ];
            Line::from(spans)
        })
        .collect::<Vec<_>>();
    f.render_widget(Paragraph::new(lines), inner);
}

fn hbar(frac: f64, cells: usize, c: Color) -> Span<'static> {
    let e = (frac.clamp(0.0, 1.0) * (cells * 8) as f64).round() as usize;
    let e = if frac > 0.0 && cells > 0 { e.max(1) } else { e };
    let full = e / 8;
    let rem = if e % 8 == 0 { "" } else { LEFT[e % 8] };
    Span::styled(
        format!(
            "{}{rem}{}",
            "█".repeat(full),
            " ".repeat(cells.saturating_sub(full + usize::from(!rem.is_empty())))
        ),
        Style::new().fg(c),
    )
}

fn tool_label(t: Tool) -> Line<'static> {
    Line::from(vec![
        Span::styled("■", tool(t.idx())),
        Span::raw(format!(" {}", t.name())),
    ])
}

fn right(text: String) -> Cell<'static> {
    Cell::from(Line::from(text).alignment(Alignment::Right))
}

fn session_panel(f: &mut Frame, area: Rect, r: &Report, app: &mut App) {
    let title = Line::from(vec![
        Span::styled(format!(" {} ", app.view.name()), bold()),
        Span::styled(
            format!(
                "· {}d · tool {} · sort {} · t filter · s sort ",
                r.days,
                app.filter.map_or("all", Tool::name),
                app.sort.name()
            ),
            dim(),
        ),
    ]);
    let block = panel(title);
    let inner = block.inner(area);
    f.render_widget(block, area);
    sessions(f, inner, r, app);
}

struct StackChart<'a> {
    r: &'a Report,
}

struct MinuteChart<'a> {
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

impl Widget for MinuteChart<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        const LABEL: u16 = 7;
        if area.height < 3 || area.width < LABEL + 6 {
            return;
        }
        let rows = usize::from(area.height - 2);
        let plot_w = usize::from(area.width - LABEL - 1).min(SPARK_MIN);
        let plot_x = area.right() - plot_w as u16;
        let axis_x = plot_x - 1;
        let label_x = axis_x - LABEL;
        let values: Vec<[u64; 3]> = (SPARK_MIN - plot_w..SPARK_MIN)
            .map(|m| std::array::from_fn(|t| self.r.tools[t].minutes[m]))
            .collect();
        let top = nice_ceil(
            values
                .iter()
                .map(|v| v.iter().fold(0u64, |a, b| a.saturating_add(*b)))
                .max()
                .unwrap_or(0),
        );
        let cols: Vec<_> = values.iter().map(|v| stack_heights(v, rows, top)).collect();
        for row in 0..rows {
            let y = area.y + (rows - 1 - row) as u16;
            let is_top = row == rows - 1;
            if is_top {
                let label = ellipsize(&human(top), 6);
                buf.set_string(label_x, y, format!("{label:>6}"), dim());
            }
            put(
                buf,
                axis_x,
                y,
                if is_top { "┤" } else { "│" },
                Some(AXIS),
                None,
            );
            if is_top {
                buf.set_string(plot_x, y, "┈".repeat(plot_w), Style::new().fg(GRID));
            }
            for (m, cum) in cols.iter().enumerate() {
                stack_cell(buf, plot_x + m as u16, y, cum, row);
            }
        }
        let base_y = area.y + rows as u16;
        buf.set_string(label_x, base_y, format!("{:>6}", 0), dim());
        put(buf, axis_x, base_y, "└", Some(AXIS), None);
        buf.set_string(plot_x, base_y, "─".repeat(plot_w), Style::new().fg(AXIS));

        let label_y = base_y + 1;
        let now_x = plot_w - "now".len();
        buf.set_string(plot_x + now_x as u16, label_y, "now", dim());
        let start = format!("-{plot_w}m");
        if start.len() < now_x {
            buf.set_string(plot_x, label_y, &start, dim());
        }
        if plot_w > 30 {
            let mid = plot_w - 30;
            if mid > start.len() && mid + "-30m".len() < now_x {
                buf.set_string(plot_x + mid as u16, label_y, "-30m", dim());
            }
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
        let (shown, slot) = if all.len() * 2 <= plot_w {
            (&all[..], (plot_w / all.len()).clamp(2, 8))
        } else {
            (&all[all.len() - plot_w.min(all.len())..], 1)
        };
        let bw = if slot == 1 { 1 } else { slot - 1 };

        let max = shown
            .iter()
            .map(|d| d.1.iter().fold(0u64, |a, b| a.saturating_add(*b)))
            .max()
            .unwrap_or(0);
        let top = nice_ceil(max);
        let cols: Vec<[usize; 3]> = shown
            .iter()
            .map(|(_, v)| stack_heights(v, rows, top))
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
            put(
                buf,
                area.x + LABEL,
                y,
                if grid { "┤" } else { "│" },
                Some(AXIS),
                None,
            );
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

fn stack_heights(values: &[u64; 3], rows: usize, top: u64) -> [usize; 3] {
    let scale = (rows * 8) as f64 / top as f64;
    let mut acc = 0u64;
    let mut cum = [0usize; 3];
    for k in 0..3 {
        acc = acc.saturating_add(values[k]);
        cum[k] = ((acc as f64 * scale).round() as usize).min(rows * 8);
    }
    if acc > 0 && cum[2] == 0 {
        let first = (0..3).find(|&k| values[k] > 0).unwrap_or(0);
        cum[first..].iter_mut().for_each(|x| *x = 1);
    }
    cum
}

fn stack_cell(buf: &mut Buffer, x: u16, y: u16, cum: &[usize; 3], row: usize) {
    let base = row * 8;
    let seg_at = |pos: usize| (0..3).find(|&k| pos < cum[k]);
    let Some(bot) = seg_at(base) else { return };
    match seg_at(base + 7) {
        Some(t) if t == bot => put(buf, x, y, "█", Some(TOOL[bot]), None),
        Some(t) => put(
            buf,
            x,
            y,
            LOWER[cum[bot] - base],
            Some(TOOL[bot]),
            Some(TOOL[t]),
        ),
        None => put(buf, x, y, LOWER[cum[2] - base], Some(TOOL[bot]), None),
    }
}

fn empty(f: &mut Frame, area: Rect, text: String) {
    f.render_widget(
        Paragraph::new(Line::styled(format!(" {text}"), dim())),
        area,
    );
}

fn header_style() -> Style {
    Style::new()
        .fg(INK2)
        .bg(HEADER_BG)
        .add_modifier(Modifier::BOLD)
}

fn sessions(f: &mut Frame, area: Rect, r: &Report, app: &mut App) {
    let rows: Vec<&SessionRow> = r
        .sessions
        .iter()
        .filter(|s| app.filter.is_none_or(|t| t == s.tool))
        .collect();
    if rows.is_empty() {
        return empty(f, area, format!("No sessions in the last {} days.", r.days));
    }
    let w = area.width;
    let (show_model, show_started, show_split) = (w >= 72, w >= 92, w >= 118);
    let mark = |s: Sort, name: &str| {
        if app.sort == s {
            format!("{name}▼")
        } else {
            name.to_string()
        }
    };

    let mut head = vec![Cell::from(""), Cell::from("TOOL"), Cell::from("PROJECT")];
    let mut widths = vec![
        Constraint::Length(1),
        Constraint::Length(8),
        Constraint::Fill(1),
    ];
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
                    if t.date_naive() == today {
                        t.format("%H:%M").to_string()
                    } else {
                        t.format("%m/%d %H:%M").to_string()
                    }
                });
                cells.push(Cell::from(Span::styled(started.unwrap_or_default(), dim())));
            }
            let last = Line::from(ago(r.now - s.last)).alignment(Alignment::Right);
            cells.push(Cell::from(if live {
                last.style(bold())
            } else {
                last.style(dim())
            }));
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

fn heatmap_lines(r: &Report, width: usize) -> Vec<Line<'static>> {
    const LABEL: usize = 10;
    let cell_w = if width >= LABEL + 48 + 8 { 2 } else { 1 };
    let max = r.heat.iter().flat_map(|d| d.1).max().unwrap_or(0);
    let level = |v: u64| -> usize {
        if v == 0 || max == 0 {
            0
        } else {
            ((5.0 * (v as f64 / max as f64).sqrt()).ceil() as usize).clamp(1, 5)
        }
    };
    let cell = |lv: usize| Span::styled(" ".repeat(cell_w), Style::new().bg(HEAT[lv]));

    let mut lines = vec![Line::from(vec![
        Span::styled(" Activity by hour", bold()),
        Span::styled(" · last 7 days, all tools", dim()),
    ])];
    for (d, hours) in &r.heat {
        let label = format!(" {:<9}", d.format("%a %-m/%-d"));
        let mut s = vec![Span::styled(
            label,
            if *d == r.today { bold() } else { dim() },
        )];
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
    let mut key = vec![
        Span::styled(format!("{:<LABEL$}", ""), dim()),
        Span::styled("none ", dim()),
        cell(0),
    ];
    key.push(Span::styled("  less ", dim()));
    key.extend((1..=5).map(cell));
    key.push(Span::styled(" more", dim()));
    if max > 0 {
        let detail = format!(" · brightest {} in one hour", human(max));
        if key.iter().map(Span::width).sum::<usize>() + detail.width() <= width {
            key.push(Span::styled(detail, dim()));
        }
    }
    lines.push(Line::from(key));
    lines
}
#[cfg(test)]
mod tests {
    use super::super::{App, Opts};
    use super::*;
    use crate::model::{Collected, Event, RateSnapshot, RateWindow, SourceInfo};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use std::sync::Arc;
    use std::time::Duration;

    const NOW: i64 = 1_800_000_000;

    fn app_with_data(n: usize) -> App {
        app_with_data_at(n, NOW)
    }

    fn app_with_data_at(n: usize, now: i64) -> App {
        let events = (0..n)
            .flat_map(|i| {
                Tool::ALL.map(|tool| Event {
                    tool,
                    fast: false,
                    ts: now - i as i64 * 3700,
                    model: Arc::from("모델-model-with-a-long-name-xyz".repeat(2)),
                    session: Arc::from(format!("session-{}", i % 7)),
                    project: (i % 2 == 0).then(|| Arc::from("tokendex")),
                    usage: Usage {
                        input: 1234,
                        output: 567,
                        cache_read: 89_000,
                        cache_write: 10,
                        cache_write_1h: 0,
                    },
                })
            })
            .collect();
        let snapshot = |primary, secondary| {
            Some(RateSnapshot {
                ts: now - 180,
                primary: Some(RateWindow {
                    used_percent: primary,
                    window_minutes: 300,
                    resets_at: Some(now + 4200),
                }),
                secondary: Some(RateWindow {
                    used_percent: secondary,
                    window_minutes: 10080,
                    resets_at: Some(now + 86400),
                }),
            })
        };
        let mut app = App::new(&Opts {
            refresh: Duration::from_secs(2),
            days: 14,
            agy_quota: true,
            codex_quota: true,
            demo: false,
            usd_krw: crate::pricing::DEFAULT_USD_KRW,
            view: View::Dashboard,
        });
        app.data = Some(Collected {
            events,
            limits: [snapshot(64.0, 96.0), snapshot(84.0, 50.0), None],
            sources: [SourceInfo {
                found: true,
                files: 1,
            }; 3],
            ..Collected::default()
        });
        app.rebuild_at(now);
        app
    }

    fn render(app: &mut App, w: u16, h: u16) -> String {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| draw(f, app)).unwrap();
        let text = super::super::buffer_text(term.backend().buffer());
        assert!(
            text.lines().all(|line| line.width() <= w as usize),
            "overflow at {w}×{h}"
        );
        assert_eq!(text.lines().count(), h as usize);
        text
    }

    #[test]
    fn unit_glyphs_have_distinct_m_peak_k_arms_and_b_bowls() {
        for (unit, width, pixels) in [
            (
                'M',
                5,
                ["#...#", "##.##", "#.#.#", "#...#", "#...#", "#...#"],
            ),
            ('K', 3, ["#.#", "#.#", "##.", "##.", "#.#", "#.#"]),
            ('B', 3, ["##.", "#.#", "##.", "#.#", "#.#", "##."]),
        ] {
            let rows = block_number(&unit.to_string());
            assert!(rows.iter().all(|row| row.width() == width));
            let mut actual = Vec::new();
            for row in &rows {
                for half in 0..2 {
                    actual.push(
                        row.chars()
                            .map(|c| match c {
                                '█' => '#',
                                '▀' if half == 0 => '#',
                                '▄' if half == 1 => '#',
                                _ => '.',
                            })
                            .collect::<String>(),
                    );
                }
            }
            assert_eq!(actual, pixels, "{unit}");
            for other in "0123456789KMB".chars().filter(|&c| c != unit) {
                assert_ne!(rows, block_number(&other.to_string()), "{unit} vs {other}");
            }
        }
        let number = block_number("78.0M");
        assert!(number.iter().all(|row| row.width() == 19));
    }

    #[test]
    fn minute_bars_use_one_cell_per_minute_and_scale_the_stacked_total() {
        let mut app = app_with_data(0);
        let r = app.report.as_mut().unwrap();
        for s in &mut r.tools {
            s.minutes[0] = 10;
        }
        r.tools[0].minutes[1] = 5;
        r.tools[1].minutes[1] = 5;
        r.tools[0].minutes[59] = 5;
        for width in [68, 88, 128] {
            let area = Rect::new(3, 2, width, 5);
            let mut buf = Buffer::empty(Rect::new(0, 0, area.right(), area.bottom()));
            MinuteChart { r }.render(area, &mut buf);
            let x = area.right() - 60;
            for (y, t) in [(2, 2), (3, 1), (4, 0)] {
                assert_eq!(buf[(x, y)].symbol(), "█");
                assert_eq!(buf[(x, y)].fg, TOOL[t]);
            }
            assert_eq!(buf[(x + 1, 4)].symbol(), "▄");
            assert_eq!(buf[(x + 1, 4)].fg, TOOL[0]);
            assert_eq!(buf[(x + 1, 4)].bg, TOOL[1]);
            assert_eq!(buf[(x + 59, 4)].symbol(), "▄");
            assert_eq!(buf[(x + 59, 4)].fg, TOOL[0]);
            assert!(buf.content().iter().all(|c| {
                !c.symbol()
                    .chars()
                    .any(|ch| ('\u{2800}'..='\u{28ff}').contains(&ch))
            }));
            let text = super::super::buffer_text(&buf);
            assert!(text.lines().nth(2).unwrap().contains("30 ┤"), "{text}");
            let labels = text.lines().last().unwrap();
            assert!(labels.contains("-60m"));
            assert!(labels.contains("-30m"));
            assert!(labels.ends_with("now"));
        }
    }

    #[test]
    fn narrow_minute_bars_crop_old_minutes_and_keep_small_activity_visible() {
        let mut app = app_with_data(0);
        let r = app.report.as_mut().unwrap();
        r.tools[0].minutes[29] = 1_000_000;
        r.tools[0].minutes[30] = 1;
        r.tools[1].minutes[59] = 10;
        r.tools[2].minutes[59] = 20;
        let area = Rect::new(3, 2, 38, 5);
        let mut buf = Buffer::empty(Rect::new(0, 0, area.right(), area.bottom()));
        MinuteChart { r }.render(area, &mut buf);
        let x = area.x + 8;
        assert_eq!(buf[(x, 4)].symbol(), "▁");
        assert_eq!(buf[(x, 4)].fg, TOOL[0]);
        assert_eq!(buf[(x + 29, 4)].fg, TOOL[1]);
        assert_eq!(buf[(x + 29, 3)].fg, TOOL[2]);
        assert_eq!(buf[(x + 29, 2)].fg, TOOL[2]);
        let text = super::super::buffer_text(&buf);
        assert!(text.lines().nth(2).unwrap().contains("30 ┤"), "{text}");
        let labels = text.lines().last().unwrap();
        assert!(labels.contains("-30m"));
        assert!(labels.ends_with("now"));
        assert!(!labels.contains("-60m"));
    }

    #[test]
    fn agy_quota_and_third_party_allowance_fit_or_hide_at_card_breakpoints() {
        let mut app = app_with_data(3);
        let data = app.data.as_mut().unwrap();
        data.limits[2] = data.limits[0];
        data.agy_third_party_limits = data.limits[1];
        data.agy_quota_status = crate::model::AgyQuotaStatus::Ready;
        app.rebuild_at(NOW);
        let text = render(&mut app, 140, 45);
        assert!(
            text.contains("Claude/GPT in agy · 5h 16% · wk 50% left"),
            "{text}"
        );
        assert!(!render(&mut app, 120, 45).contains("Claude/GPT in agy"));
        for w in [0, 40, 60, 79, 80, 100, 119, 120, 140, 220] {
            for h in [0, 10, 20, 30, 45, 60] {
                render(&mut app, w, h);
            }
        }
        for (state, note) in [
            (crate::sources::agy::QuotaState::Off, "agy quota off"),
            (
                crate::sources::agy::QuotaState::Finished(None),
                "agy /usage failed",
            ),
        ] {
            state.apply(app.data.as_mut().unwrap());
            app.rebuild_at(NOW);
            assert!(render(&mut app, 140, 45).contains(note));
        }
    }

    #[test]
    fn card_now_uses_the_same_five_minute_rate_as_eta() {
        let mut app = app_with_data(1);
        for event in &mut app.data.as_mut().unwrap().events {
            event.ts -= 90;
        }
        app.rebuild_at(NOW);
        let stats = &app.report.as_ref().unwrap().tools[0];
        assert_eq!(stats.rate[0], 0.0);
        assert!(stats.rate[1] > 0.0);
        assert!(stats.windows[0].unwrap().eta_minutes.is_some());
        let text = render(&mut app, 140, 45);
        assert_eq!(text.matches("now ~18.2K/min").count(), 3, "{text}");
        assert!(text.contains("now ~54.5K/min"));
    }

    #[test]
    fn header_shows_the_first_limit_that_will_run_out_before_its_reset() {
        let mut app = app_with_data(1);
        let r = app.report.as_mut().unwrap();
        for s in &mut r.tools {
            for w in s.windows.iter_mut().flatten() {
                w.eta_minutes = None;
            }
        }
        r.tools[0].windows[0].as_mut().unwrap().eta_minutes = Some(69.0);
        r.tools[1].windows[0].as_mut().unwrap().eta_minutes = Some(80.0);
        r.tools[1].windows[1].as_mut().unwrap().eta_minutes = Some(70.0);
        assert_eq!(
            first_to_run_out(r).as_deref(),
            Some("first to run out: Claude 5h in ~1h09m")
        );
        let text = render(&mut app, 140, 45);
        assert!(
            text.contains("first to run out: Claude 5h in ~1h09m"),
            "{text}"
        );
        assert!(text.contains("3 live"));
    }

    #[test]
    fn heatmap_legend_drops_the_entire_brightest_suffix_when_it_does_not_fit() {
        let app = app_with_data(3);
        let r = app.report.as_ref().unwrap();
        for width in 40..=220 {
            assert!(heatmap_lines(r, width).last().unwrap().width() <= width);
        }
        let legend = |width| heatmap_lines(r, width).last().unwrap().to_string();
        assert!(!legend(40).contains("brightest"));
        assert!(legend(120).contains(" · brightest "));
    }

    #[test]
    fn dashboard_and_sessions_render_empty_and_busy_data_at_all_sizes() {
        for n in [0, 1, 300] {
            let mut app = app_with_data(n);
            for (w, h) in [
                (40, 10),
                (60, 20),
                (79, 40),
                (80, 30),
                (100, 30),
                (119, 60),
                (120, 40),
                (140, 45),
                (220, 60),
            ] {
                for view in View::ALL {
                    app.set_view(view);
                    for help in [false, true] {
                        app.help = help;
                        render(&mut app, w, h);
                    }
                }
            }
        }
    }

    #[test]
    fn only_today_header_shows_money_at_every_supported_width() {
        let mut app = app_with_data(3);
        let r = app.report.as_mut().unwrap();
        for tool in &mut r.tools {
            tool.today_cost = crate::stats::Cost {
                cost_usd: 10.0,
                unpriced_tokens: 1,
            };
        }
        let amount = krw(30.0, r.usd_krw);
        for width in 60..=220 {
            app.set_view(View::Dashboard);
            let text = render(&mut app, width, 45);
            assert_eq!(text.matches('₩').count(), 1, "width {width}:\n{text}");
            assert!(text.contains(&amount), "width {width}:\n{text}");
            assert!(text.lines().take(7).any(|line| line.contains(&amount)));
            assert!(!text.lines().skip(7).any(|line| line.contains('₩')));
            assert!(!text.contains("at API prices"));
            app.set_view(View::Sessions);
            let text = render(&mut app, width, 45);
            assert!(!text.contains('₩'), "width {width}:\n{text}");
            assert!(!text.contains("COST"));
        }
    }

    #[test]
    fn narrow_header_omits_money_that_does_not_fit() {
        let mut app = app_with_data(3);
        for tool in &mut app.report.as_mut().unwrap().tools {
            tool.today_cost.cost_usd = 1e30;
        }
        let text = render(&mut app, 60, 45);
        assert!(text.contains("tokens today"));
        assert!(!text.contains('₩'));
    }

    #[test]
    fn tiny_frames_and_layout_breakpoints_never_overflow() {
        let mut app = app_with_data(3);
        for w in [
            0, 1, 2, 5, 10, 20, 39, 40, 60, 79, 80, 81, 119, 120, 121, 220,
        ] {
            for h in [0, 1, 2, 3, 5, 9, 10, 20, 24, 30, 45, 60] {
                for view in View::ALL {
                    app.set_view(view);
                    for help in [false, true] {
                        app.help = help;
                        render(&mut app, w, h);
                    }
                }
                let mut loading = App::new(&Opts {
                    refresh: Duration::from_secs(2),
                    days: 14,
                    agy_quota: true,
                    codex_quota: true,
                    demo: false,
                    usd_krw: crate::pricing::DEFAULT_USD_KRW,
                    view: View::Dashboard,
                });
                render(&mut loading, w, h);
            }
        }
    }

    #[test]
    fn dashboard_shows_limits_graphs_and_plain_key_hints() {
        let mut app = app_with_data(3);
        assert_eq!(app.view, View::Dashboard);
        let text = render(&mut app, 140, 45);
        for label in [
            "tokendex · today",
            "60m · tokens/min",
            "-30m",
            "■ Claude",
            "● live",
            "36% left",
            "▲ low",
            "▲ almost out",
            "as of 3m ago",
            "tokens left · resets 1h10m",
            "limits not reported",
            "agy /usage pending",
            "Daily tokens",
            "Today · token composition",
            "Activity by hour",
            "Top models",
            "q quit · r rescan · ←/→ range · Tab sessions · ? help",
        ] {
            assert!(text.contains(label), "missing {label}:\n{text}");
        }
        assert!(!text.contains("PROJECT"));
        assert!(!text.contains("F1"));
        assert!(text.starts_with('╭'));
        app.set_view(View::Sessions);
        let sessions = render(&mut app, 140, 45);
        assert!(sessions.contains("PROJECT"));
        assert!(!sessions.contains("60m · tokens/min"));
        assert!(sessions.contains("Tab dashboard"));
    }

    #[test]
    fn medium_layout_drops_heat_before_models_and_keeps_all_tool_cards() {
        let mut app = app_with_data(3);
        let small = render(&mut app, 80, 30);
        for label in [
            "■ Claude",
            "■ Codex",
            "■ agy",
            "▲ almost out",
            "▲ low",
            "↻1h10m",
            "Daily tokens",
            "Today · token composition",
        ] {
            assert!(small.contains(label), "missing {label}:\n{small}");
        }
        assert!(!small.contains("Activity by hour"));
        assert!(!small.contains("Top models"));
        assert_eq!(
            small
                .lines()
                .filter(|line| line.contains("I:") && line.contains("O:") && line.contains("C:"))
                .count(),
            3
        );
        let medium = render(&mut app, 100, 45);
        assert!(medium.contains("Top models"));
        assert!(!medium.contains("Activity by hour"));
        let tall = render(&mut app, 100, 60);
        assert!(tall.contains("Activity by hour"));
        assert!(tall.contains("Top models"));
        let narrow = render(&mut app, 79, 60);
        let titles: Vec<_> = narrow
            .lines()
            .enumerate()
            .filter(|(_, line)| line.starts_with("╭ ■"))
            .collect();
        assert_eq!(titles.len(), 3);
        assert!(titles[0].1.contains("Claude"));
        assert!(titles[1].1.contains("Codex"));
        assert!(titles[2].1.contains("agy"));
    }

    #[test]
    fn reset_labels_follow_explicit_time_across_minute_hour_and_day_boundaries() {
        for (hour, minute) in [(12, 0), (12, 59), (23, 59)] {
            let now = Local
                .with_ymd_and_hms(2026, 11, 29, hour, minute, 59)
                .single()
                .unwrap()
                .timestamp();
            let mut app = app_with_data_at(3, now);
            for (width, before, after) in [
                (80, "↻1h10m", "↻1h09m"),
                (
                    140,
                    "tokens left · resets 1h10m",
                    "tokens left · resets 1h09m",
                ),
            ] {
                app.rebuild_at(now);
                assert_eq!(app.report.as_ref().unwrap().now, now);
                let original = render(&mut app, width, 45);
                assert!(original.contains(before), "{original}");
                app.rebuild_at(now + 1);
                let advanced = render(&mut app, width, 45);
                assert!(advanced.contains(after), "{advanced}");
                assert!(!advanced.contains(before), "{advanced}");
                app.rebuild_at(now);
                assert_eq!(render(&mut app, width, 45), original);
            }
        }
    }

    #[test]
    fn tool_colors_are_reserved_for_marks_and_graphs() {
        let mut app = app_with_data(3);
        for view in View::ALL {
            app.set_view(view);
            let mut term = Terminal::new(TestBackend::new(140, 45)).unwrap();
            term.draw(|f| draw(f, &mut app)).unwrap();
            for cell in term.backend().buffer().content() {
                if TOOL.contains(&cell.fg) {
                    assert!(
                        !cell.symbol().chars().any(|c| c.is_alphanumeric()),
                        "colored text: {}",
                        cell.symbol()
                    );
                }
            }
        }
    }

    #[test]
    fn loading_screen_shows_before_the_first_scan() {
        let mut app = App::new(&Opts {
            refresh: Duration::from_secs(2),
            days: 14,
            agy_quota: true,
            codex_quota: true,
            demo: false,
            usd_krw: crate::pricing::DEFAULT_USD_KRW,
            view: View::Dashboard,
        });
        assert!(render(&mut app, 80, 24).contains("Scanning logs"));
    }
}
