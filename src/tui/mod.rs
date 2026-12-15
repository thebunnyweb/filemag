//! The live terminal UI: Overview, Live trace, App and Folder screens.
//!
//! A collector thread feeds events into `Shared` (pipeline + live state);
//! this thread draws ~10 frames a second and handles keys.

mod detail;
mod filter;
mod view;

use std::io;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::Terminal;

pub use filter::Filter;

use crate::live::Live;
use crate::pipeline::Pipeline;
use crate::sys;

/// Everything both threads touch.
pub struct Shared {
    pub pipe: Pipeline,
    pub live: Live,
    /// The event source ended (replay finished, or eslogger exited).
    pub done: bool,
}

pub type SharedRef = Arc<Mutex<Shared>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Overview,
    Trace,
    App,
    Folders,
}

impl Screen {
    pub const ALL: [Screen; 4] = [Screen::Overview, Screen::Trace, Screen::App, Screen::Folders];

    fn next(self) -> Screen {
        let i = Screen::ALL.iter().position(|s| *s == self).unwrap_or(0);
        Screen::ALL[(i + 1) % Screen::ALL.len()]
    }

    fn prev(self) -> Screen {
        let i = Screen::ALL.iter().position(|s| *s == self).unwrap_or(0);
        Screen::ALL[(i + Screen::ALL.len() - 1) % Screen::ALL.len()]
    }
}

/// Where events come from, for the header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Eslogger,
    /// The background recorder, over its socket.
    Daemon,
    Replay,
}

/// Numbers refreshed once a second.
#[derive(Debug, Default, Clone)]
pub struct Stats {
    pub events_per_sec: u64,
    pub my_cpu: Option<f64>,
    pub my_mb: Option<u64>,
    pub es_cpu: Option<f64>,
    pub es_mb: Option<u64>,
}

pub struct Ui {
    pub screen: Screen,
    pub source: Source,
    pub home: String,
    /// Selected row in Overview's top apps (and the App screen's app).
    pub app_sel: usize,
    /// Selected folder on the Folders screen.
    pub folder_sel: usize,
    pub filter_text: String,
    pub filter: Filter,
    pub editing: bool,
    /// Showing rows up to this seq only; new events keep coming in.
    pub paused: Option<u64>,
    /// Rows scrolled down from the newest.
    pub scroll: usize,
    pub help: bool,
    pub show_noise: bool,
    pub stats: Stats,
    /// Rows the trace table had room for last frame (for PgUp/PgDn).
    pub page: usize,
    /// A message shown in the footer for a few seconds (e.g. "saved …").
    pub notice: Option<(String, Instant)>,
}

impl Ui {
    pub fn new(source: Source, home: &str, show_noise: bool) -> Ui {
        Ui {
            screen: Screen::Overview,
            source,
            home: home.to_string(),
            app_sel: 0,
            folder_sel: 0,
            filter_text: String::new(),
            filter: Filter::default(),
            editing: false,
            paused: None,
            scroll: 0,
            help: false,
            show_noise,
            stats: Stats::default(),
            page: 20,
            notice: None,
        }
    }

    fn set_filter(&mut self, text: String) {
        self.filter = Filter::parse(&text, &self.home);
        self.filter_text = text;
        self.scroll = 0;
    }

    fn pause_toggle(&mut self, shared: &Shared) {
        self.paused = match self.paused {
            Some(_) => {
                self.scroll = 0;
                None
            }
            None => Some(shared.live.rows.back().map(|r| r.seq).unwrap_or(0)),
        };
    }

    /// Scrolling away from the newest row pauses, so rows stay put.
    fn scroll_by(&mut self, shared: &Shared, delta: isize) {
        if delta > 0 && self.paused.is_none() {
            self.pause_toggle(shared);
        }
        self.scroll = self.scroll.saturating_add_signed(delta);
    }

    /// `e`: what's on screen as a Markdown report, saved next to you and copied to the clipboard.
    fn export(&mut self, s: &Shared) {
        use crate::export::{hits_of_rows, render, Format, Report};
        use crate::live::folder_of;
        let live = &s.live;
        let (scope, hits) = match self.screen {
            Screen::App => {
                let Some((name, _)) = live.top_apps().get(self.app_sel).map(|(n, a)| (n.to_string(), *a)) else {
                    return self.say("nothing to export yet".into());
                };
                let hits = hits_of_rows(live.rows.iter().filter(|r| r.app == name));
                (name, hits)
            }
            Screen::Folders => {
                let Some(dir) = live.top_folders().get(self.folder_sel).map(|(d, _)| d.to_string()) else {
                    return self.say("nothing to export yet".into());
                };
                let hits = hits_of_rows(live.rows.iter().filter(|r| folder_of(&r.path, r.op, &live.home) == dir));
                (dir, hits)
            }
            Screen::Overview | Screen::Trace => {
                let hits = hits_of_rows(
                    live.rows.iter().filter(|r| self.paused.is_none_or(|p| r.seq <= p) && self.filter.matches(r)),
                );
                (self.filter_text.clone(), hits)
            }
        };
        if hits.is_empty() {
            return self.say("nothing to export: no events match".into());
        }
        let rep = Report {
            scope,
            range: if self.source == Source::Replay { "replay".into() } else { "this session".into() },
            home: self.home.clone(),
            full_paths: false,
            max_rows: 500,
            costs: s.live.costs.iter().map(|(app, c)| (app.clone(), c.total)).collect(),
        };
        let text = render(&hits, Format::Markdown, &rep);
        let path = std::env::current_dir()
            .unwrap_or_default()
            .join(format!("filemag-{}.md", sys::stamp_local(sys::epoch_now())));
        let saved = std::fs::write(&path, &text);
        sys::give_to_sudo_user(std::slice::from_ref(&path));
        let copied = crate::cli::copy_to_clipboard(&text).is_ok();
        let msg = match (saved, copied) {
            (Ok(()), true) => format!("copied to clipboard · saved {}", crate::output::shorten(&path.display().to_string(), &self.home)),
            (Ok(()), false) => format!("saved {}", crate::output::shorten(&path.display().to_string(), &self.home)),
            (Err(e), true) => format!("copied to clipboard (can't save: {e})"),
            (Err(e), false) => format!("export failed: {e}"),
        };
        self.say(msg);
    }

    fn say(&mut self, msg: String) {
        self.notice = Some((msg, Instant::now()));
    }

    /// Returns false to quit.
    pub fn key(&mut self, k: KeyEvent, shared: &mut Shared) -> bool {
        if k.modifiers.contains(KeyModifiers::CONTROL) && matches!(k.code, KeyCode::Char('c') | KeyCode::Char('d')) {
            return false;
        }
        if self.editing {
            match k.code {
                KeyCode::Enter => self.editing = false,
                KeyCode::Esc => {
                    self.editing = false;
                    self.set_filter(String::new());
                }
                KeyCode::Backspace => {
                    let mut t = self.filter_text.clone();
                    t.pop();
                    self.set_filter(t);
                }
                KeyCode::Char('u') if k.modifiers.contains(KeyModifiers::CONTROL) => self.set_filter(String::new()),
                KeyCode::Char(c) => {
                    let t = format!("{}{c}", self.filter_text);
                    self.set_filter(t);
                }
                _ => {}
            }
            return true;
        }
        if self.help {
            self.help = false;
            return !matches!(k.code, KeyCode::Char('q'));
        }
        match k.code {
            KeyCode::Char('q') => return false,
            KeyCode::Char('?') | KeyCode::Char('h') => self.help = true,
            KeyCode::Char('1') => self.screen = Screen::Overview,
            KeyCode::Char('2') => self.screen = Screen::Trace,
            KeyCode::Char('3') => self.screen = Screen::App,
            KeyCode::Char('4') => self.screen = Screen::Folders,
            KeyCode::Tab => self.screen = self.screen.next(),
            KeyCode::BackTab => self.screen = self.screen.prev(),
            KeyCode::Left | KeyCode::Char('[') if self.screen == Screen::App => self.app_sel = self.app_sel.saturating_sub(1),
            KeyCode::Right | KeyCode::Char(']') if self.screen == Screen::App => {
                self.app_sel = (self.app_sel + 1).min(shared.live.apps.len().saturating_sub(1))
            }
            KeyCode::Char('t') if self.screen == Screen::App => {
                if let Some((name, _)) = shared.live.top_apps().get(self.app_sel) {
                    let f = format!("app:\"{name}\"");
                    self.screen = Screen::Trace;
                    self.set_filter(f);
                }
            }
            KeyCode::Char('t') | KeyCode::Enter if self.screen == Screen::Folders => {
                if let Some((dir, _)) = shared.live.top_folders().get(self.folder_sel) {
                    let f = format!("\"{dir}\"");
                    self.screen = Screen::Trace;
                    self.set_filter(f);
                }
            }
            KeyCode::Char('/') => {
                self.screen = Screen::Trace;
                self.editing = true;
            }
            KeyCode::Char('s') => {
                self.screen = Screen::Trace;
                self.set_filter("is:sensitive".into());
            }
            KeyCode::Char('e') => self.export(shared),
            KeyCode::Char('n') => {
                self.show_noise = !self.show_noise;
                shared.pipe.engine.set_show_all(self.show_noise);
            }
            KeyCode::Char(' ') | KeyCode::Char('p') => self.pause_toggle(shared),
            KeyCode::Esc => {
                if !self.filter_text.is_empty() {
                    self.set_filter(String::new());
                } else if self.paused.is_some() {
                    self.pause_toggle(shared);
                } else {
                    self.screen = Screen::Overview;
                }
            }
            KeyCode::Up | KeyCode::Char('k') => match self.screen {
                Screen::Overview | Screen::App => self.app_sel = self.app_sel.saturating_sub(1),
                Screen::Trace => self.scroll_by(shared, -1),
                Screen::Folders => self.folder_sel = self.folder_sel.saturating_sub(1),
            },
            KeyCode::Down | KeyCode::Char('j') => match self.screen {
                Screen::Overview | Screen::App => {
                    self.app_sel = (self.app_sel + 1).min(shared.live.apps.len().saturating_sub(1))
                }
                Screen::Trace => self.scroll_by(shared, 1),
                Screen::Folders => self.folder_sel = (self.folder_sel + 1).min(shared.live.folders.len().saturating_sub(1)),
            },
            KeyCode::PageDown => self.scroll_by(shared, self.page as isize),
            KeyCode::PageUp => self.scroll_by(shared, -(self.page as isize)),
            KeyCode::Home | KeyCode::Char('g') => {
                self.scroll = 0;
                self.paused = None;
            }
            KeyCode::Enter if self.screen == Screen::Overview => self.screen = Screen::App,
            _ => {}
        }
        true
    }
}

pub struct RunOpts {
    pub max_secs: Option<u64>,
    pub eslogger_pid: Option<i32>,
}

/// Run the UI until the user quits (or --for runs out).
pub fn run(shared: SharedRef, mut ui: Ui, opts: RunOpts) -> io::Result<()> {
    let mut term = ratatui::try_init()?;
    let result = ui_loop(&mut term, &shared, &mut ui, &opts);
    ratatui::restore();
    result
}

fn ui_loop(term: &mut ratatui::DefaultTerminal, shared: &SharedRef, ui: &mut Ui, opts: &RunOpts) -> io::Result<()> {
    let started = Instant::now();
    let me = std::process::id() as i32;
    let mut last = Instant::now();
    let mut last_lines = 0u64;
    let mut last_cpu = (sys::task_usage(me), opts.eslogger_pid.and_then(sys::task_usage));
    loop {
        if last.elapsed() >= Duration::from_secs(1) {
            let secs = last.elapsed().as_secs_f64();
            let now_cpu = (sys::task_usage(me), opts.eslogger_pid.and_then(sys::task_usage));
            let mut g = shared.lock().unwrap_or_else(|e| e.into_inner());
            let lines = g.pipe.totals.lines;
            ui.stats.events_per_sec = ((lines - last_lines) as f64 / secs) as u64;
            last_lines = lines;
            let cpu = |a: Option<(u64, u64)>, b: Option<(u64, u64)>| {
                let (a, b) = (a?, b?);
                Some((b.0.saturating_sub(a.0) as f64 / (secs * 1e9) * 100.0, b.1 / (1024 * 1024)))
            };
            if let Some((c, m)) = cpu(last_cpu.0, now_cpu.0) {
                ui.stats.my_cpu = Some(c);
                ui.stats.my_mb = Some(m);
            }
            if let Some((c, m)) = cpu(last_cpu.1, now_cpu.1) {
                ui.stats.es_cpu = Some(c);
                ui.stats.es_mb = Some(m);
            }
            last_cpu = now_cpu;
            if ui.source != Source::Replay {
                g.live.tick(sys::epoch_now());
            }
            drop(g);
            last = Instant::now();
        }

        {
            let g = shared.lock().unwrap_or_else(|e| e.into_inner());
            term.draw(|f| view::draw(f, &g, ui))?;
        }

        if event::poll(Duration::from_millis(100))? {
            match event::read()? {
                Event::Key(k) if k.kind == KeyEventKind::Press => {
                    let mut g = shared.lock().unwrap_or_else(|e| e.into_inner());
                    if !ui.key(k, &mut g) {
                        return Ok(());
                    }
                }
                _ => {}
            }
        }
        if opts.max_secs.is_some_and(|m| started.elapsed().as_secs() >= m) {
            return Ok(());
        }
    }
}

/// Draw one frame into a `width`×`height` buffer and return it as text with
/// ANSI colors. For screenshots, docs and tests: no real terminal needed.
pub fn snapshot(shared: &Shared, ui: &mut Ui, width: u16, height: u16) -> String {
    let mut term = Terminal::new(TestBackend::new(width, height)).expect("test backend");
    term.draw(|f| view::draw(f, shared, ui)).expect("draw");
    view::to_ansi(term.backend().buffer())
}
