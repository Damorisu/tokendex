mod draw;
mod screenshot;
mod theme;

use crate::model::{Collected, RateSnapshot, Tool};
use crate::scan::Source;
use crate::sources::agy::{self, QuotaSnapshot, QuotaState};
use crate::sources::codex;
use crate::stats::{self, Report};
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::widgets::TableState;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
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
    pub usd_krw: f64,
    pub refresh: Duration,
    pub days: usize,
    pub agy_quota: bool,
    pub codex_quota: bool,
    pub demo: bool,
    pub view: View,
}

enum Msg {
    Data(Collected, Duration),
    Checked(Duration),
    Quota(Option<QuotaSnapshot>),
    CodexLimits(Option<RateSnapshot>),
}

struct Wake {
    scan: Sender<()>,
    quotas: Vec<QuotaWorker>,
}

impl Wake {
    fn rescan(&self) {
        let _ = self.scan.send(());
        for quota in &self.quotas {
            let _ = quota.wake.send(());
        }
    }
}

struct QuotaWorker {
    wake: Sender<()>,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Drop for QuotaWorker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.wake.send(());
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

pub struct App {
    usd_krw: f64,
    data: Option<Collected>,
    quota: QuotaState,
    codex_limits: Option<RateSnapshot>,
    demo: bool,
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
            usd_krw: opts.usd_krw,
            data: None,
            demo: opts.demo,
            quota: if opts.agy_quota {
                QuotaState::Pending
            } else {
                QuotaState::Off
            },
            codex_limits: None,
            report: None,
            view: opts.view,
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
        self.rebuild_at(chrono::Local::now().timestamp());
    }

    fn rebuild_at(&mut self, now: i64) {
        let Some(data) = &self.data else { return };
        let mut r = stats::build(data, self.days, now);
        r.usd_krw = self.usd_krw;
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

    fn update(&mut self, msg: Msg) -> bool {
        let now = Instant::now();
        self.checked_at = Some(now);
        match msg {
            Msg::Data(mut data, took) => {
                if !self.demo {
                    self.quota.apply(&mut data);
                    codex::show_live(self.codex_limits, &mut data);
                }
                self.data = Some(data);
                self.scan_time = took;
            }
            Msg::Checked(took) => {
                self.scan_time = took;
                return false;
            }
            Msg::Quota(result) => {
                self.quota = QuotaState::Finished(result);
                if let Some(data) = &mut self.data {
                    self.quota.apply(data);
                }
            }
            Msg::CodexLimits(None) => return false,
            Msg::CodexLimits(live) => {
                self.codex_limits = live;
                if let Some(data) = &mut self.data {
                    codex::show_live(live, data);
                }
            }
        }
        self.changed_at = Some(now);
        true
    }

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

    fn key(&mut self, k: KeyEvent, wake: &Wake) {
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
                wake.rescan();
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

const POLL: Duration = Duration::from_secs(60);
const LONGEST: Duration = Duration::from_secs(30);

fn spawn_quota_workers(opts: &Opts, tx: &Sender<Msg>) -> Vec<QuotaWorker> {
    let agy = (opts.agy_quota && !opts.demo).then(|| {
        spawn_quota_worker_with(tx.clone(), POLL, |stopping, forced| {
            let stopped = || stopping.load(Ordering::Relaxed);
            Msg::Quota(agy::query_quota_until(LONGEST, forced, stopped))
        })
    });
    let codex = (opts.codex_quota && !opts.demo).then(|| {
        spawn_quota_worker_with(tx.clone(), POLL, |stopping, forced| {
            let stopped = || stopping.load(Ordering::Relaxed);
            Msg::CodexLimits(codex::query_limits_until(LONGEST, forced, stopped))
        })
    });
    agy.into_iter().chain(codex).collect()
}

fn spawn_quota_worker_with(
    tx: Sender<Msg>,
    interval: Duration,
    mut query: impl FnMut(&AtomicBool, bool) -> Msg + Send + 'static,
) -> QuotaWorker {
    let (wake, rx) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let stopping = stop.clone();
    let handle = std::thread::spawn(move || {
        let mut forced = false;
        while !stopping.load(Ordering::Relaxed) {
            let started = Instant::now();
            let result = query(&stopping, forced);
            if stopping.load(Ordering::Relaxed) || tx.send(result).is_err() {
                return;
            }
            forced = match rx.recv_timeout(interval.saturating_sub(started.elapsed())) {
                Ok(()) => {
                    while rx.try_recv().is_ok() {}
                    true
                }
                Err(RecvTimeoutError::Timeout) => false,
                Err(RecvTimeoutError::Disconnected) => return,
            };
        }
    });
    QuotaWorker {
        wake,
        stop,
        handle: Some(handle),
    }
}

fn spawn_worker(opts: &Opts) -> (Receiver<Msg>, Wake) {
    let (tx, rx) = mpsc::channel();
    let (wake_tx, wake_rx) = mpsc::channel::<()>();
    let quotas = spawn_quota_workers(opts, &tx);
    let (refresh, demo) = (opts.refresh, opts.demo);
    std::thread::spawn(move || {
        let mut source = Source::new(demo, chrono::Local::now().timestamp());
        let mut first = true;
        loop {
            let t = Instant::now();
            let changed = source.refresh(chrono::Local::now().timestamp());
            let msg = if changed || first {
                Msg::Data(source.collect(), t.elapsed())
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
    (
        rx,
        Wake {
            scan: wake_tx,
            quotas,
        },
    )
}

pub fn once(opts: &Opts, width: u16, height: u16) -> String {
    if width == 0 || height == 0 {
        return String::new();
    }
    buffer_text(&snapshot_buffer(opts, width, height))
}

pub fn screenshot(opts: &Opts, width: u16, height: u16) -> String {
    screenshot::to_svg(&snapshot_buffer(opts, width, height))
}

fn snapshot_buffer(opts: &Opts, width: u16, height: u16) -> ratatui::buffer::Buffer {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    if width == 0 || height == 0 {
        return ratatui::buffer::Buffer::empty(ratatui::layout::Rect::new(0, 0, width, height));
    }
    let t = Instant::now();
    let now = chrono::Local::now().timestamp();
    let data = Source::once(opts.demo, opts.agy_quota, opts.codex_quota, now);
    let mut app = App::new(opts);
    app.scan_time = t.elapsed();
    app.data = Some(data);
    app.changed_at = Some(Instant::now());
    app.rebuild();
    let mut term = Terminal::new(TestBackend::new(width, height)).unwrap();
    term.draw(|f| draw::draw(f, &mut app)).unwrap();
    term.backend().buffer().clone()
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
    let (rx, wake) = spawn_worker(&opts);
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
    wake: &Wake,
) -> io::Result<()> {
    let mut built = Instant::now();
    while !app.quit {
        let mut fresh = false;
        while let Ok(msg) = rx.try_recv() {
            fresh |= app.update(msg);
        }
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

    #[test]
    fn demo_worker_refreshes_without_starting_a_quota_worker_or_overwriting_fake_limits() {
        let opts = Opts {
            usd_krw: crate::pricing::DEFAULT_USD_KRW,
            refresh: Duration::from_millis(10),
            days: 14,
            agy_quota: true,
            codex_quota: true,
            demo: true,
            view: View::Sessions,
        };
        let (rx, wake) = spawn_worker(&opts);
        assert!(wake.quotas.is_empty());
        let mut app = App::new(&opts);
        assert_eq!(app.view, View::Sessions);
        let first = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(matches!(first, Msg::Data(..)));
        app.update(first);
        let data = app.data.as_ref().unwrap();
        assert_eq!(data.agy_quota_status, crate::model::AgyQuotaStatus::Ready);
        assert_eq!(data.limits[2].unwrap().primary.unwrap().used_percent, 18.0);
        wake.rescan();
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            Msg::Data(..) | Msg::Checked(..)
        ));
    }

    #[test]
    fn demo_snapshots_select_both_views_and_fit_the_supported_widths() {
        use unicode_width::UnicodeWidthStr;
        for view in View::ALL {
            let opts = Opts {
                usd_krw: crate::pricing::DEFAULT_USD_KRW,
                refresh: Duration::from_secs(2),
                days: 14,
                agy_quota: true,
                codex_quota: true,
                demo: true,
                view,
            };
            for (width, height) in [(60, 20), (80, 30), (120, 40), (140, 45), (220, 60)] {
                let text = once(&opts, width, height);
                assert_eq!(text.lines().count(), height as usize);
                assert!(text.lines().all(|line| line.width() <= width as usize));
                assert!(!text.contains("▲ low"));
                if width == 140 {
                    assert_eq!(text.contains("PROJECT"), view == View::Sessions);
                    if view == View::Dashboard {
                        assert!(text.contains("2 live"));
                        assert!(text.contains("● live"));
                    } else {
                        assert!(text.contains("webapp"));
                        assert!(text.contains("api-server"));
                    }
                    let svg = screenshot(&opts, width, height);
                    assert!(svg.contains("<svg"));
                    let text: String = svg
                        .lines()
                        .filter(|line| line.starts_with("<text "))
                        .filter_map(|line| line.split_once('>')?.1.strip_suffix("</text>"))
                        .collect();
                    assert_eq!(text.contains("PROJECT"), view == View::Sessions);
                }
            }
        }
    }

    #[test]
    fn quota_worker_polls_immediately_on_schedule_and_on_rescan_without_running_agy() {
        let (tx, rx) = mpsc::channel();
        let worker =
            spawn_quota_worker_with(tx, Duration::from_millis(40), |_, _| Msg::Quota(None));
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(1)).unwrap(),
            Msg::Quota(None)
        ));
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(1)).unwrap(),
            Msg::Quota(None)
        ));
        drop(worker);

        let (tx, rx) = mpsc::channel();
        let (seen, forced) = mpsc::channel();
        let worker = spawn_quota_worker_with(tx, Duration::from_secs(60), move |_, force| {
            seen.send(force).unwrap();
            Msg::Quota(None)
        });
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(1)).unwrap(),
            Msg::Quota(None)
        ));
        assert_eq!(forced.recv_timeout(Duration::from_secs(1)), Ok(false));
        let (scan, scans) = mpsc::channel();
        let wake = Wake {
            scan,
            quotas: vec![worker],
        };
        let mut app = app_with_ties();
        app.key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE), &wake);
        assert_eq!(scans.recv_timeout(Duration::from_secs(1)), Ok(()));
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(1)).unwrap(),
            Msg::Quota(None)
        ));
        assert_eq!(forced.recv_timeout(Duration::from_secs(1)), Ok(true));
    }

    #[test]
    fn quota_worker_cancels_an_in_flight_query_on_drop() {
        let (tx, _) = mpsc::channel();
        let (started, ready) = mpsc::channel();
        let worker = spawn_quota_worker_with(tx, Duration::from_secs(60), move |stopping, _| {
            started.send(()).unwrap();
            while !stopping.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(1));
            }
            Msg::Quota(None)
        });
        ready.recv_timeout(Duration::from_secs(1)).unwrap();
        drop(worker);
    }

    #[test]
    fn quota_arriving_before_or_after_scan_survives_rescans_and_failure_clears_it() {
        let snapshot = agy::parse_quota(r#"{"command":{"data":{"groups":[{"buckets":[{"id":"gemini-5h","remaining_fraction":0.25},{"id":"3p-weekly","remaining_fraction":0.5}]}]}}}"#, 123).unwrap();
        for before_scan in [false, true] {
            let mut app = App::new(&Opts {
                usd_krw: crate::pricing::DEFAULT_USD_KRW,
                refresh: Duration::from_secs(2),
                days: 14,
                agy_quota: true,
                codex_quota: true,
                demo: false,
                view: View::Dashboard,
            });
            if !before_scan {
                app.update(Msg::Data(Collected::default(), Duration::ZERO));
            }
            assert!(app.update(Msg::Quota(Some(snapshot))));
            for _ in 0..2 {
                app.update(Msg::Data(Collected::default(), Duration::ZERO));
                let data = app.data.as_ref().unwrap();
                assert_eq!(data.limits[2].unwrap().primary.unwrap().used_percent, 75.0);
                assert!(data.agy_third_party_limits.is_some());
            }
            assert!(app.update(Msg::Quota(None)));
            app.rebuild();
            let report = app.report.as_ref().unwrap();
            assert!(report.limits[2].is_none());
            assert_eq!(
                report.agy_quota_status,
                crate::model::AgyQuotaStatus::Failed
            );
            assert!(report.agy_third_party_limits.is_none());
        }
        let mut off = app_with_ties();
        off.update(Msg::Data(Collected::default(), Duration::ZERO));
        assert_eq!(
            off.data.as_ref().unwrap().agy_quota_status,
            crate::model::AgyQuotaStatus::Off
        );
    }

    #[test]
    fn live_codex_limits_survive_rescans_and_failures_until_newer_ones_come() {
        let at = |ts| RateSnapshot {
            ts,
            primary: None,
            secondary: None,
        };
        let scanned = |ts| {
            let mut data = Collected::default();
            data.limits[1] = Some(at(ts));
            Msg::Data(data, Duration::ZERO)
        };
        let shown = |app: &App| app.data.as_ref().unwrap().limits[1].map(|limits| limits.ts);
        let mut app = app_with_ties();
        assert!(app.update(Msg::CodexLimits(Some(at(20)))));
        assert_eq!(shown(&app), Some(20));
        app.update(scanned(10));
        assert_eq!(shown(&app), Some(20));
        assert!(!app.update(Msg::CodexLimits(None)));
        app.update(scanned(11));
        assert_eq!(shown(&app), Some(20));
        app.update(scanned(30));
        assert_eq!(shown(&app), Some(30));
        assert!(app.update(Msg::CodexLimits(Some(at(40)))));
        assert_eq!(shown(&app), Some(40));
    }

    fn app_with_ties() -> App {
        let now = chrono::Local::now().timestamp();
        let events = Tool::ALL
            .into_iter()
            .flat_map(|tool| {
                ["b", "a"].map(|session| UsageEvent {
                    tool,
                    fast: false,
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
            usd_krw: crate::pricing::DEFAULT_USD_KRW,
            refresh: Duration::from_secs(2),
            days: 14,
            agy_quota: false,
            codex_quota: false,
            demo: false,
            view: View::Dashboard,
        });
        app.data = Some(Collected {
            events,
            ..Collected::default()
        });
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
            fast: false,
            ts: chrono::Local::now().timestamp() - 8 * 86400,
            model: Arc::from("old-model"),
            session: Arc::from("old-session"),
            project: None,
            usage: Usage {
                input: 1,
                ..Usage::default()
            },
        });
        app.data = Some(Collected {
            events,
            ..Collected::default()
        });
        app.rebuild();
        let (scan, _) = mpsc::channel();
        let quotas = Vec::new();
        let wake = Wake { scan, quotas };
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
        app.data = Some(Collected::default());
        app.rebuild();
        check(&app);
    }

    #[test]
    fn dashboard_keys_toggle_sessions_change_range_and_rescan() {
        let mut app = app_with_ties();
        let (scan, rx) = mpsc::channel();
        let quotas = Vec::new();
        let wake = Wake { scan, quotas };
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
        let (scan, _) = mpsc::channel();
        let quotas = Vec::new();
        let wake = Wake { scan, quotas };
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
