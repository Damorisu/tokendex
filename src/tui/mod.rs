//! Live dashboard: a background thread rescans the logs, the UI thread
//! redraws every tick and handles keys.

mod draw;
mod theme;

use crate::model::{Collected, Tool};
use crate::scan::Scanner;
use crate::stats::{self, Report};
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::widgets::TableState;
use std::io;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

pub const RANGES: [usize; 5] = [7, 14, 30, 60, 90];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum View {
    Dashboard,
    Sessions,
}

impl View {
    pub const ALL: [View; 2] = [View::Dashboard, View::Sessions];
    pub fn name(self) -> &'static str {
        match self {
            View::Dashboard => "Dashboard",
            View::Sessions => "Sessions",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sort {
    Recent,
    Tokens,
    LastHour,
}

impl Sort {
    pub fn name(self) -> &'static str {
        match self {
            Sort::Recent => "last active",
            Sort::Tokens => "tokens",
            Sort::LastHour => "last hour",
        }
    }
    fn next(self) -> Sort {
        match self {
            Sort::Recent => Sort::Tokens,
            Sort::Tokens => Sort::LastHour,
            Sort::LastHour => Sort::Recent,
        }
    }
}

pub struct Opts {
    pub refresh: Duration,
    pub days: usize,
}

enum Msg {
    /// New data, and how long the scan took.
    Data(Arc<Collected>, Duration),
    /// A scan found nothing new.
    Checked(Duration),
}

pub struct App {
    data: Option<Arc<Collected>>,
    pub report: Option<Report>,
    pub view: View,
    pub sort: Sort,
    pub filter: Option<Tool>,
    pub days: usize,
    pub table: TableState,
    pub help: bool,
    pub checked_at: Option<Instant>,
    pub changed_at: Option<Instant>,
    pub scan_time: Duration,
    pub refresh: Duration,
    quit: bool,
}

impl App {
    pub fn new(opts: &Opts) -> Self {
        App {
            data: None,
            report: None,
            view: View::Dashboard,
            sort: Sort::Recent,
            filter: None,
            days: opts.days,
            table: TableState::default().with_selected(Some(0)),
            help: false,
            checked_at: None,
            changed_at: None,
            scan_time: Duration::ZERO,
            refresh: opts.refresh,
            quit: false,
        }
    }

    fn rebuild(&mut self) {
        let Some(data) = &self.data else { return };
        let mut r = stats::build(data, self.days, chrono::Local::now().timestamp());
        // HashMap iteration changes on each rebuild. Break ties by identity so
        // equal rows do not jump underneath the selection every second.
        r.sessions.sort_by(|a, b| {
            let order = match self.sort {
                Sort::Recent => b.last.cmp(&a.last),
                Sort::Tokens => b.usage.total().cmp(&a.usage.total()),
                Sort::LastHour => b
                    .last_hour()
                    .cmp(&a.last_hour())
                    .then_with(|| b.last.cmp(&a.last)),
            };
            order
                .then_with(|| a.tool.idx().cmp(&b.tool.idx()))
                .then_with(|| a.session.cmp(&b.session))
        });
        self.report = Some(r);
        self.clamp_selection();
    }

    /// Rows of the current view, after the tool filter.
    pub fn row_count(&self) -> usize {
        let Some(r) = &self.report else { return 0 };
        let keep = |t: Tool| self.filter.is_none_or(|f| f == t);
        match self.view {
            View::Sessions => r.sessions.iter().filter(|s| keep(s.tool)).count(),
            View::Dashboard => 0,
        }
    }

    fn clamp_selection(&mut self) {
        let n = self.row_count();
        let sel = self.table.selected().unwrap_or(0);
        self.table
            .select(if n == 0 { None } else { Some(sel.min(n - 1)) });
    }

    fn move_selection(&mut self, delta: isize) {
        let n = self.row_count();
        if n == 0 {
            return;
        }
        let cur = self.table.selected().unwrap_or(0) as isize;
        self.table
            .select(Some((cur + delta).clamp(0, n as isize - 1) as usize));
    }

    fn set_view(&mut self, v: View) {
        if self.view != v {
            self.view = v;
            self.table = TableState::default().with_selected(Some(0));
            self.clamp_selection();
        }
    }

    fn key(&mut self, k: KeyEvent, wake: &Sender<()>) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        if matches!(k.code, KeyCode::Esc | KeyCode::Char('q') | KeyCode::F(10))
            || (k.code == KeyCode::Char('c') && ctrl)
        {
            self.quit = true;
            return;
        }
        if self.help {
            self.help = false;
            return;
        }
        match k.code {
            KeyCode::F(1) | KeyCode::Char('?') | KeyCode::Char('h') => self.help = true,
            KeyCode::F(2) | KeyCode::Right | KeyCode::Char(']') => self.step_range(1),
            KeyCode::Left | KeyCode::Char('[') => self.step_range(-1),
            KeyCode::F(3) | KeyCode::Char('t') if self.view == View::Sessions => {
                self.filter = match self.filter {
                    None => Some(Tool::Claude),
                    Some(Tool::Claude) => Some(Tool::Codex),
                    Some(Tool::Codex) => Some(Tool::Agy),
                    Some(Tool::Agy) => None,
                };
                self.table.select(Some(0));
                self.clamp_selection();
            }
            KeyCode::F(4) | KeyCode::Tab => {
                let i = View::ALL.iter().position(|v| *v == self.view).unwrap_or(0);
                self.set_view(View::ALL[(i + 1) % View::ALL.len()]);
            }
            KeyCode::BackTab => {
                let i = View::ALL.iter().position(|v| *v == self.view).unwrap_or(0);
                self.set_view(View::ALL[(i + View::ALL.len() - 1) % View::ALL.len()]);
            }
            KeyCode::F(5) | KeyCode::Char('r') => {
                let _ = wake.send(());
            }
            KeyCode::F(6) | KeyCode::Char('s') if self.view == View::Sessions => {
                self.sort = self.sort.next();
                self.rebuild();
            }
            KeyCode::Up | KeyCode::Char('k') => self.move_selection(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_selection(1),
            KeyCode::PageUp => self.move_selection(-10),
            KeyCode::PageDown => self.move_selection(10),
            KeyCode::Home | KeyCode::Char('g') => self.move_selection(isize::MIN / 2),
            KeyCode::End | KeyCode::Char('G') => self.move_selection(isize::MAX / 2),
            _ => {}
        }
    }

    fn step_range(&mut self, d: isize) {
        let i = RANGES.iter().position(|r| *r >= self.days).unwrap_or(1) as isize;
        self.days = RANGES[(i + d).clamp(0, RANGES.len() as isize - 1) as usize];
        self.rebuild();
    }
}

fn spawn_worker(refresh: Duration) -> (Receiver<Msg>, Sender<()>) {
    let (tx, rx) = mpsc::channel();
    let (wake_tx, wake_rx) = mpsc::channel::<()>();
    std::thread::spawn(move || {
        let mut scanner = Scanner::default();
        let mut first = true;
        loop {
            let t = Instant::now();
            let changed = scanner.refresh();
            let msg = if changed || first {
                Msg::Data(Arc::new(scanner.collect()), t.elapsed())
            } else {
                Msg::Checked(t.elapsed())
            };
            first = false;
            if tx.send(msg).is_err() {
                return;
            }
            match wake_rx.recv_timeout(refresh) {
                Ok(()) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    });
    (rx, wake_tx)
}

/// Render a single frame as plain text (like `top -b`), for scripts and checks.
pub fn once(opts: &Opts, width: u16, height: u16) -> String {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    if width == 0 || height == 0 {
        return String::new();
    }
    let mut scanner = Scanner::default();
    let t = Instant::now();
    scanner.refresh();
    let mut app = App::new(opts);
    app.data = Some(Arc::new(scanner.collect()));
    app.scan_time = t.elapsed();
    app.changed_at = Some(Instant::now());
    app.rebuild();
    let mut term = match Terminal::new(TestBackend::new(width, height)) {
        Ok(t) => t,
        Err(_) => return String::new(),
    };
    let _ = term.draw(|f| draw::draw(f, &mut app));
    buffer_text(term.backend().buffer())
}

fn buffer_text(buf: &ratatui::buffer::Buffer) -> String {
    let mut out = String::new();
    for y in 0..buf.area.height {
        let mut line = String::new();
        let mut skip = 0;
        for x in 0..buf.area.width {
            if skip > 0 {
                skip -= 1;
                continue;
            }
            let sym = buf[(x, y)].symbol();
            skip = unicode_width::UnicodeWidthStr::width(sym).saturating_sub(1);
            line.push_str(sym);
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

pub fn run(opts: Opts) -> io::Result<()> {
    let (rx, wake) = spawn_worker(opts.refresh);
    let mut app = App::new(&opts);
    let mut terminal = ratatui::init();
    let result = event_loop(&mut terminal, &mut app, &rx, &wake);
    ratatui::restore();
    result
}

fn event_loop(
    terminal: &mut DefaultTerminal,
    app: &mut App,
    rx: &Receiver<Msg>,
    wake: &Sender<()>,
) -> io::Result<()> {
    let mut built = Instant::now();
    while !app.quit {
        let mut fresh = false;
        while let Ok(msg) = rx.try_recv() {
            let now = Instant::now();
            match msg {
                Msg::Data(data, took) => {
                    app.data = Some(data);
                    app.scan_time = took;
                    app.changed_at = Some(now);
                    fresh = true;
                }
                Msg::Checked(took) => app.scan_time = took,
            }
            app.checked_at = Some(now);
        }
        // Rebuild on new data, and every second so "ago", rates and windows tick.
        if fresh || built.elapsed() >= Duration::from_secs(1) {
            app.rebuild();
            built = Instant::now();
        }
        terminal.draw(|f| draw::draw(f, app))?;
        if event::poll(Duration::from_millis(200))?
            && let Event::Key(k) = event::read()?
            && k.kind == KeyEventKind::Press
        {
            app.key(k, wake);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Event as UsageEvent, Usage};

    fn app_with_ties() -> App {
        let now = chrono::Local::now().timestamp();
        let events = Tool::ALL
            .into_iter()
            .flat_map(|tool| {
                ["b", "a"].map(|session| UsageEvent {
                    tool,
                    ts: now - 10,
                    model: Arc::from("m"),
                    session: Arc::from(session),
                    project: None,
                    usage: Usage {
                        input: 100,
                        ..Usage::default()
                    },
                })
            })
            .collect();
        let mut app = App::new(&Opts {
            refresh: Duration::from_secs(2),
            days: 14,
        });
        app.data = Some(Arc::new(Collected {
            events,
            ..Collected::default()
        }));
        app.rebuild();
        app
    }

    #[test]
    fn tied_sessions_and_models_keep_their_order_across_rebuilds() {
        let mut app = app_with_ties();
        let expected: Vec<_> = Tool::ALL
            .into_iter()
            .flat_map(|t| [(t, "a"), (t, "b")])
            .collect();
        for sort in [Sort::Recent, Sort::Tokens, Sort::LastHour] {
            app.sort = sort;
            for _ in 0..4 {
                app.rebuild();
                let r = app.report.as_ref().unwrap();
                assert_eq!(
                    r.sessions
                        .iter()
                        .map(|s| (s.tool, &*s.session))
                        .collect::<Vec<_>>(),
                    expected
                );
                assert_eq!(
                    r.models.iter().map(|m| m.tool).collect::<Vec<_>>(),
                    Tool::ALL
                );
            }
        }
    }

    #[test]
    fn selection_stays_inside_the_filtered_view_and_range() {
        let mut app = app_with_ties();
        app.set_view(View::Sessions);
        let mut events = app.data.as_ref().unwrap().events.clone();
        events.push(UsageEvent {
            tool: Tool::Claude,
            ts: chrono::Local::now().timestamp() - 8 * 86400,
            model: Arc::from("old-model"),
            session: Arc::from("old-session"),
            project: None,
            usage: Usage {
                input: 1,
                ..Usage::default()
            },
        });
        app.data = Some(Arc::new(Collected {
            events,
            ..Collected::default()
        }));
        app.rebuild();
        let (wake, _) = mpsc::channel();
        let check = |app: &App| match app.table.selected() {
            Some(i) => assert!(i < app.row_count()),
            None => assert_eq!(app.row_count(), 0),
        };
        app.key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE), &wake);
        assert_eq!(app.table.selected(), Some(6));
        app.key(KeyEvent::new(KeyCode::Char('['), KeyModifiers::NONE), &wake);
        assert_eq!(app.row_count(), 6);
        assert_eq!(app.table.selected(), Some(5));
        for view in View::ALL {
            app.set_view(view);
            for _ in 0..4 {
                for key in [
                    KeyCode::End,
                    KeyCode::Home,
                    KeyCode::PageDown,
                    KeyCode::PageUp,
                    KeyCode::F(3),
                    KeyCode::F(6),
                    KeyCode::Char('['),
                ] {
                    app.key(KeyEvent::new(key, KeyModifiers::NONE), &wake);
                    check(&app);
                }
            }
        }
        app.data = Some(Arc::new(Collected::default()));
        app.rebuild();
        check(&app);
    }

    #[test]
    fn dashboard_keys_toggle_sessions_change_range_and_rescan() {
        let mut app = app_with_ties();
        let (wake, rx) = mpsc::channel();
        let press = |app: &mut App, code| app.key(KeyEvent::new(code, KeyModifiers::NONE), &wake);
        assert_eq!(app.view, View::Dashboard);
        assert_eq!(app.row_count(), 0);
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.view, View::Sessions);
        assert_eq!(app.row_count(), 6);
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.view, View::Dashboard);
        press(&mut app, KeyCode::BackTab);
        assert_eq!(app.view, View::Sessions);
        for (key, days) in [
            (KeyCode::Left, 7),
            (KeyCode::Left, 7),
            (KeyCode::Right, 14),
            (KeyCode::Char(']'), 30),
            (KeyCode::Right, 60),
            (KeyCode::Right, 90),
            (KeyCode::Right, 90),
            (KeyCode::Char('['), 60),
        ] {
            press(&mut app, key);
            assert_eq!(app.days, days);
        }
        press(&mut app, KeyCode::Char('r'));
        assert_eq!(rx.try_recv(), Ok(()));
        press(&mut app, KeyCode::Char('?'));
        assert!(app.help);
        press(&mut app, KeyCode::Char(' '));
        assert!(!app.help);
        assert!(!app.quit);
    }

    #[test]
    fn quit_keys_work_from_the_dashboard_sessions_and_help() {
        let (wake, _) = mpsc::channel();
        for view in View::ALL {
            for help in [false, true] {
                for key in [
                    KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE),
                    KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
                    KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
                ] {
                    let mut app = app_with_ties();
                    app.set_view(view);
                    app.help = help;
                    app.key(key, &wake);
                    assert!(app.quit);
                }
            }
        }
    }
}
