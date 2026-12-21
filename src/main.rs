//! filemag: see which app touches which file.
//!
//!   sudo filemag                         live terminal UI
//!   sudo filemag --plain                 one line per event instead
//!   sudo filemag --quiet --for 60        just measure: event rate and CPU
//!   sudo filemag --record raw.jsonl      also save the raw eslogger output
//!   filemag --replay raw.jsonl           re-run a recording, no root needed
//!   sudo filemag install                 record in the background; then plain `filemag`

use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::process::Child;
#[cfg(target_os = "macos")]
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use filemag::daemon::{self, Broadcast};
use filemag::engine::{Engine, Outcome};
use filemag::event::Writes;
use filemag::history;
use filemag::usage;
use filemag::live::Live;
use filemag::output::{commas, pct, Printer, Totals};
use filemag::pipeline::Pipeline;
use filemag::procs::ProcTable;
use filemag::sys;
use filemag::tui::{self, Screen, Shared, Source, Ui};

#[cfg(target_os = "macos")]
const ESLOGGER: &str = "/usr/bin/eslogger";
const DEFAULT_EVENTS: &[&str] = &["open", "create", "rename", "unlink", "link", "truncate", "exec", "fork", "exit"];

const HELP: &str = "filemag: see which app touches which file

usage:
  filemag [options]                watch live, from the background recorder
  sudo filemag [options]           watch live without it (root; on macOS also Full Disk Access)
  filemag --replay FILE [options]  re-run a recording (FILE or - for stdin)
  filemag top|who|app|export …     ask the history (filemag top --help)

background recorder (records history even with the UI closed):
  sudo filemag install             install or update it (see filemag status)
  sudo filemag uninstall           remove it (--purge also deletes the history)
  filemag status                   is it running, signed, recording?
  filemag --version                print the version

display:
  (default)         live terminal UI: overview and trace screens, ? for keys
  --plain           one line per event instead of the UI
  --quiet           no events, only the stats line and summary
  --all             show hidden noise too (Spotlight, caches, folder listings, apps' own data)
  --no-color        plain text (with --plain)

capture:
  --for SECONDS     stop after this many seconds
  --record FILE     save the raw eslogger JSON lines to FILE
  --exact-writes    macOS: also subscribe to close, so WRITE means the file really
                    changed (not just opened for writing); doubles eslogger's work.
                    (Linux always reports writes when a file is closed after writing.)
  --events a,b,c    macOS: eslogger events to subscribe to
                    (default: open,create,rename,unlink,link,truncate,exec,fork,exit)
  --every SECONDS   how often to print the stats line with --plain/--quiet (default 5, 0 = never)
  --home DIR        home folder for ~ and sensitive paths (default: yours)
  --direct          run eslogger here even if the background recorder is running
  --socket PATH     the recorder's socket (default /var/run/filemag.sock)

history (on by default when watching live; never leaves this Mac):
  --no-history      don't save events
  --db FILE         history file (default: in your home folder, filemag status shows it);
                    with --replay, saves the recording's events there too
  --keep DAYS       delete history older than this (default 7, 0 = keep all)

replay:
  --speed X         replay at X times real speed (1 = as recorded); default: all at once

snapshots (for docs; no terminal needed):
  --snapshot WxH    replay, then print one frame of the UI with ANSI colors
  --screen NAME     overview or trace (with --snapshot)
  --filter TEXT     start the trace with this filter

The UI quits with q; --plain and --quiet stop with Ctrl-C. Both print a summary.";

const NEED_ROOT: &str = "filemag needs root to read file events, and the background recorder isn't running.

  either install the recorder once, then run filemag as you:
         sudo filemag install
  or run it with sudo each time:
         sudo filemag
         (macOS: give your terminal app Full Disk Access: System Settings → Privacy & Security →
          Full Disk Access → add Terminal / iTerm / Ghostty)

  no root?  try a recording:  filemag --replay tests/fixtures/sample.jsonl --home /Users/you";

const FDA_HINT: &str = "eslogger stopped with an error.

  Most likely your terminal app doesn't have Full Disk Access yet:
  System Settings → Privacy & Security → Full Disk Access → add your terminal app,
  then quit and reopen the terminal and run sudo filemag again.";

/// (CPU nanoseconds, resident bytes).
type Usage = Option<(u64, u64)>;

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_sigint(_: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

struct Opts {
    replay: Option<String>,
    record: Option<String>,
    all: bool,
    quiet: bool,
    plain: bool,
    color: bool,
    events: Vec<String>,
    every: u64,
    max_secs: Option<u64>,
    home: Option<String>,
    speed: Option<f64>,
    snapshot: Option<(u16, u16)>,
    screen: Screen,
    filter: Option<String>,
    no_history: bool,
    db: Option<String>,
    keep_days: u64,
    direct: bool,
    socket: String,
}

fn parse_args(argv: Vec<String>) -> Result<Opts, String> {
    let mut o = Opts {
        replay: None,
        record: None,
        all: false,
        quiet: false,
        plain: false,
        color: sys::stdout_is_tty() && std::env::var_os("NO_COLOR").is_none(),
        events: DEFAULT_EVENTS.iter().map(|s| s.to_string()).collect(),
        every: 5,
        max_secs: None,
        home: None,
        speed: None,
        snapshot: None,
        screen: Screen::Overview,
        filter: None,
        no_history: false,
        db: None,
        keep_days: history::DEFAULT_KEEP_DAYS,
        direct: false,
        socket: daemon::SOCKET.into(),
    };
    let mut args = argv.into_iter();
    while let Some(a) = args.next() {
        let mut value = |name: &str| args.next().ok_or_else(|| format!("{name} needs a value"));
        match a.as_str() {
            "--replay" => o.replay = Some(value("--replay")?),
            "--record" => o.record = Some(value("--record")?),
            "--all" => o.all = true,
            "--exact-writes" => o.events.push("close".into()),
            "--quiet" => o.quiet = true,
            "--plain" => o.plain = true,
            "--no-color" => o.color = false,
            "--events" => o.events = value("--events")?.split(',').map(|s| s.trim().to_string()).collect(),
            "--every" => o.every = value("--every")?.parse().map_err(|_| "--every needs a number")?,
            "--for" => o.max_secs = Some(value("--for")?.parse().map_err(|_| "--for needs a number")?),
            "--home" => o.home = Some(value("--home")?),
            "--speed" => {
                let x: f64 = value("--speed")?.parse().map_err(|_| "--speed needs a number")?;
                o.speed = Some(x).filter(|x| *x > 0.0);
            }
            "--snapshot" => {
                let v = value("--snapshot")?;
                let (w, h) = v.split_once('x').ok_or("--snapshot needs WIDTHxHEIGHT, e.g. 132x38")?;
                let n = |s: &str| s.parse::<u16>().map_err(|_| "--snapshot needs WIDTHxHEIGHT, e.g. 132x38");
                o.snapshot = Some((n(w)?.max(40), n(h)?.max(10)));
            }
            "--screen" => {
                o.screen = match value("--screen")?.as_str() {
                    "overview" | "1" => Screen::Overview,
                    "trace" | "2" => Screen::Trace,
                    "app" | "3" => Screen::App,
                    "folders" | "4" => Screen::Folders,
                    other => return Err(format!("unknown screen {other} (overview or trace)")),
                }
            }
            "--filter" => o.filter = Some(value("--filter")?),
            "--no-history" => o.no_history = true,
            "--db" => o.db = Some(value("--db")?),
            "--keep" => o.keep_days = value("--keep")?.parse().map_err(|_| "--keep needs a number of days")?,
            "--direct" => o.direct = true,
            "--socket" => o.socket = value("--socket")?,
            "-h" | "--help" => {
                println!("{HELP}");
                std::process::exit(0);
            }
            "-V" | "--version" => {
                println!("filemag {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            other => return Err(format!("unknown option {other} (try --help)")),
        }
    }
    if o.snapshot.is_some() && o.replay.is_none() {
        return Err("--snapshot works with --replay FILE".into());
    }
    Ok(o)
}

fn main() {
    // `filemag top | head` should just stop, not panic on a closed pipe.
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.first().is_some_and(|c| filemag::cli::COMMANDS.contains(&c.as_str())) {
        if let Err(e) = filemag::cli::run(&argv) {
            eprintln!("filemag: {e}");
            std::process::exit(1);
        }
        return;
    }
    let result = match argv.first().map(String::as_str) {
        Some("daemon") => parse_args(argv[1..].to_vec()).and_then(run_daemon),
        Some("install") => filemag::install::install(&argv[1..]),
        Some("uninstall") => filemag::install::uninstall(&argv[1..]),
        Some("status") => filemag::install::status(&argv[1..]),
        _ => parse_args(argv).and_then(run),
    };
    if let Err(e) = result {
        eprintln!("filemag: {e}");
        std::process::exit(1);
    }
}

fn run(mut o: Opts) -> Result<(), String> {
    let home = o.home.clone().unwrap_or_else(sys::user_home);
    let live = o.replay.is_none();
    let ui_mode = o.snapshot.is_none() && !o.plain && !o.quiet && sys::stdout_is_tty();

    let mut engine = Engine::new(ProcTable::new(live), home.clone(), o.all);
    for (id, app) in sys::installed_app_ids() {
        engine.table.add_app_id(&id, &app);
    }
    let me = std::process::id() as i32;
    engine.ignore_pid(me);

    let mut child: Option<Child> = None;
    // The background recorder, if it's running: no root needed, and it keeps the history.
    let from_daemon = if live && !o.direct && o.record.is_none() { daemon::connect(&o.socket) } else { None };
    let via_daemon = from_daemon.is_some();
    if via_daemon {
        o.no_history = true;
    }
    let reader: Box<dyn BufRead + Send> = match (o.replay.as_deref(), from_daemon) {
        (_, Some((hello, lines))) => {
            for pid in hello.pids {
                engine.ignore_pid(pid);
            }
            lines
        }
        (Some("-"), None) => Box::new(BufReader::new(io::stdin())),
        (Some(path), None) => Box::new(BufReader::new(File::open(path).map_err(|e| format!("can't open {path}: {e}"))?)),
        (None, None) => {
            if !sys::is_root() {
                return Err(NEED_ROOT.into());
            }
            let (lines, c, _) = start_collector(&o.events, ui_mode)?;
            if let Some(c) = &c {
                engine.ignore_pid(c.id() as i32);
            }
            child = c;
            lines
        }
    };
    let child_pid = child.as_ref().map(|c| c.id() as i32);

    let writes = if !live {
        Writes::Auto { seen_close: false }
    } else if o.events.iter().any(|e| e == "close") {
        Writes::OnClose
    } else {
        Writes::OnOpen
    };
    let mut pipe = Pipeline::new(engine, writes, &home, live);
    if let Some(p) = &o.record {
        let f = open_record(p).map_err(|e| format!("can't write {p}: {e}"))?;
        pipe.record_to(Box::new(BufWriter::new(f)));
    }

    let writer = start_history(&o, &home, live);
    if let Some(w) = &writer {
        pipe.history = Some(w.tx.clone());
    }

    let started = Instant::now();
    let source = match (live, via_daemon) {
        (true, true) => Source::Daemon,
        (true, false) => Source::Eslogger,
        _ => Source::Replay,
    };
    let (totals, interrupted) = if let Some((w, h)) = o.snapshot {
        return snapshot(pipe, reader, &o, &home, source, w, h);
    } else if ui_mode {
        run_ui(pipe, reader, &o, &home, source, child_pid)?
    } else {
        run_plain(pipe, reader, &o, &home, child_pid, source)
    };
    let stored = writer.map(|w| (w.finish(), history_path(&o, &home)));

    let mut eslogger_failed = false;
    if let Some(mut c) = child {
        match c.try_wait() {
            Ok(Some(status)) => eslogger_failed = !status.success() && !interrupted,
            _ => {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
    }
    if eslogger_failed && totals.lines == 0 {
        return Err(FDA_HINT.into());
    }

    let printer = Printer { color: o.color, width: sys::term_width(), home: home.clone() };
    print!("{}", totals.summary(&printer, started.elapsed().as_secs_f64()));
    if let Some(p) = &o.record {
        println!("{}", printer.dim(&format!("raw events saved to {p} ({} lines)", commas(totals.lines))));
    }
    match stored {
        Some((Ok(n), path)) => println!(
            "{}",
            printer.dim(&format!("history: {} events saved to {} · try: filemag top --since 1h", commas(n), path.display()))
        ),
        Some((Err(e), path)) => eprintln!("filemag: couldn't save history to {}: {e}", path.display()),
        None => {}
    }
    Ok(())
}

/// `filemag daemon`: the background recorder launchd runs. eslogger → history + socket.
fn run_daemon(o: Opts) -> Result<(), String> {
    let log = |msg: &str| eprintln!("{} filemag daemon: {msg}", sys::iso_local(sys::epoch_now()));
    let home = o.home.clone().unwrap_or_else(sys::user_home);
    let live = o.replay.is_none();
    if live && !sys::is_root() {
        return Err("the daemon needs root (it's started by launchd after sudo filemag install)".into());
    }
    #[cfg(target_os = "macos")]
    if live {
        filemag::install::cap_log();
    }
    let mut engine = Engine::new(ProcTable::new(live), home.clone(), false);
    for (id, app) in sys::installed_app_ids() {
        engine.table.add_app_id(&id, &app);
    }
    let me = std::process::id() as i32;
    engine.ignore_pid(me);

    let mut child: Option<Child> = None;
    let reader: Box<dyn BufRead + Send> = match o.replay.as_deref() {
        Some(path) => Box::new(BufReader::new(File::open(path).map_err(|e| format!("can't open {path}: {e}"))?)),
        None => {
            let (lines, c, note) = start_collector(&o.events, false)?;
            if let Some(c) = &c {
                engine.ignore_pid(c.id() as i32);
            }
            if !note.is_empty() {
                log(&note);
            }
            child = c;
            lines
        }
    };
    let mut pids = vec![me];
    pids.extend(child.as_ref().map(|c| c.id() as i32));
    let clients = Broadcast::listen(&o.socket, daemon::hello_line(&pids)).map_err(|e| format!("can't serve {}: {e}", o.socket))?;

    let writes = if !live {
        Writes::Auto { seen_close: false }
    } else if o.events.iter().any(|e| e == "close") {
        Writes::OnClose
    } else {
        Writes::OnOpen
    };
    let mut pipe = Pipeline::new(engine, writes, &home, live);
    // start_history saves replays only with --db; the daemon always saves.
    let db = history_path(&o, &home).display().to_string();
    let socket = o.socket.clone();
    let speed = o.speed;
    let replaying = o.replay.is_some();
    let writer = start_history(&Opts { db: Some(db.clone()), ..o }, &home, true);
    if let Some(w) = &writer {
        pipe.history = Some(w.tx.clone());
    }
    let saving = if writer.is_some() { db.as_str() } else { "off" };
    log(&format!("started (pids {pids:?}) for {home}; history: {saving}; socket: {socket}"));

    let mut pacer = Pacer { speed, first: None };
    let mut last_housekeeping = Instant::now();
    for line in reader.lines() {
        let Ok(line) = line else { break };
        clients.send(&line);
        let now = Instant::now();
        if let Some(fed) = pipe.feed(&line, now) {
            pacer.wait(fed.epoch);
        }
        if last_housekeeping.elapsed() >= Duration::from_secs(2) {
            pipe.engine.housekeeping(now);
            last_housekeeping = now;
        }
    }
    pipe.flush();
    pipe.history = None;
    let saved = writer.map(|w| w.finish());
    let lines = pipe.totals.lines;
    if let Some(mut c) = child {
        let status = c.wait().map_err(|e| e.to_string())?;
        if lines == 0 {
            log(&format!(
                "eslogger exited ({status}) before any event: give /Library/PrivilegedHelperTools/filemagd \
                 Full Disk Access (System Settings → Privacy & Security → Full Disk Access); launchd retries in 30 s"
            ));
            return Err("no Full Disk Access yet".into());
        }
        log(&format!("eslogger exited ({status}) after {} events", commas(lines)));
        return Err("eslogger stopped".into());
    }
    if !replaying {
        log(&format!("{} stopped after {} events", sys::SOURCE, commas(lines)));
        return Err(format!("{} stopped", sys::SOURCE));
    }
    log(&format!("replay done: {} lines, {:?} saved", commas(lines), saved.map(|r| r.unwrap_or(0))));
    Ok(())
}

/// The event lines, the child process making them (if any), and a note for the log.
type Collector = (Box<dyn BufRead + Send>, Option<Child>, String);

/// Start this system's event source, with a usage sample added every second:
/// eslogger on macOS (a child process), fanotify and the process connector on
/// Linux (threads in this process). The note says what's being watched.
#[cfg(target_os = "macos")]
fn start_collector(events: &[String], quiet: bool) -> Result<Collector, String> {
    let mut c = Command::new(ESLOGGER)
        .args(events)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        // In the UI, eslogger's complaints would scribble over the screen.
        .stderr(if quiet { Stdio::null() } else { Stdio::inherit() })
        .spawn()
        .map_err(|e| format!("couldn't start {ESLOGGER}: {e}"))?;
    let out = c.stdout.take().ok_or("no eslogger output")?;
    let lines = usage::with_samples(Box::new(BufReader::with_capacity(1 << 20, out)));
    Ok((lines, Some(c), String::new()))
}

#[cfg(target_os = "linux")]
fn start_collector(_events: &[String], _quiet: bool) -> Result<Collector, String> {
    let (lines, note) = filemag::collect_linux::start()?;
    Ok((usage::with_samples(lines), None, note))
}

fn history_path(o: &Opts, home: &str) -> std::path::PathBuf {
    o.db.as_ref().map(std::path::PathBuf::from).unwrap_or_else(|| history::default_path(home))
}

/// Open the history file and start its writer. Live runs save by default;
/// replays only with --db. A failure only costs history, not the run.
fn start_history(o: &Opts, home: &str, live: bool) -> Option<history::Writer> {
    if o.no_history || o.snapshot.is_some() || (!live && o.db.is_none()) {
        return None;
    }
    let path = history_path(o, home);
    let mut made = Vec::new();
    if let Some(dir) = path.parent() {
        let mut d = Some(dir);
        while let Some(x) = d.filter(|x| !x.as_os_str().is_empty() && !x.exists()) {
            made.push(x.to_path_buf());
            d = x.parent();
        }
        if let Err(e) = std::fs::create_dir_all(dir) {
            eprintln!("filemag: no history ({}: {e})", dir.display());
            return None;
        }
    }
    match history::open(&path) {
        Ok(conn) => {
            let base = path.display().to_string();
            made.extend([path.clone(), format!("{base}-wal").into(), format!("{base}-shm").into()]);
            sys::give_to_sudo_user(&made);
            Some(history::spawn_writer(conn, o.keep_days))
        }
        Err(e) => {
            eprintln!("filemag: no history ({}: {e})", path.display());
            None
        }
    }
}

/// Sleep so a replay runs at `speed` times the recorded pace.
struct Pacer {
    speed: Option<f64>,
    first: Option<(f64, Instant)>,
}

impl Pacer {
    fn wait(&mut self, epoch: f64) {
        let Some(speed) = self.speed else { return };
        let (e0, t0) = *self.first.get_or_insert((epoch, Instant::now()));
        let due = Duration::from_secs_f64(((epoch - e0) / speed).max(0.0));
        if let Some(ahead) = due.checked_sub(t0.elapsed()) {
            std::thread::sleep(ahead.min(Duration::from_secs(2)));
        }
    }
}

/// The terminal UI: a collector thread fills the shared state, this thread draws.
fn run_ui(
    pipe: Pipeline,
    reader: Box<dyn BufRead + Send>,
    o: &Opts,
    home: &str,
    source: Source,
    child_pid: Option<i32>,
) -> Result<(Totals, bool), String> {
    let shared = Arc::new(Mutex::new(Shared { pipe, live: Live::new(home), done: false }));

    let feeder = Arc::clone(&shared);
    let speed = o.speed;
    std::thread::spawn(move || {
        let mut pacer = Pacer { speed, first: None };
        let mut last_housekeeping = Instant::now();
        for line in reader.lines() {
            let Ok(line) = line else { break };
            let now = Instant::now();
            let epoch = {
                let mut g = feeder.lock().unwrap_or_else(|e| e.into_inner());
                let g = &mut *g;
                let Some(fed) = g.pipe.feed(&line, now) else { continue };
                g.live.on(&fed);
                if last_housekeeping.elapsed() >= Duration::from_secs(2) {
                    g.pipe.engine.housekeeping(now);
                    last_housekeeping = now;
                }
                fed.epoch
            };
            pacer.wait(epoch);
        }
        let mut g = feeder.lock().unwrap_or_else(|e| e.into_inner());
        g.pipe.flush();
        g.done = true;
    });

    let mut ui = Ui::new(source, home, o.all);
    ui.screen = o.screen;
    if let Some(f) = &o.filter {
        ui.screen = Screen::Trace;
        ui.filter_text.clone_from(f);
        ui.filter = tui::Filter::parse(f, home);
    }
    let opts = tui::RunOpts { max_secs: o.max_secs, eslogger_pid: child_pid };
    tui::run(Arc::clone(&shared), ui, opts).map_err(|e| format!("terminal UI failed: {e}"))?;

    let mut g = shared.lock().unwrap_or_else(|e| e.into_inner());
    g.pipe.flush();
    g.pipe.history = None;
    Ok((std::mem::take(&mut g.pipe.totals), true))
}

/// Replay everything, then print one UI frame.
fn snapshot(
    mut pipe: Pipeline,
    reader: Box<dyn BufRead + Send>,
    o: &Opts,
    home: &str,
    source: Source,
    w: u16,
    h: u16,
) -> Result<(), String> {
    let mut live = Live::new(home);
    for line in reader.lines() {
        let Ok(line) = line else { break };
        if let Some(fed) = pipe.feed(&line, Instant::now()) {
            live.on(&fed);
        }
    }
    let shared = Shared { pipe, live, done: true };
    let mut ui = Ui::new(source, home, o.all);
    ui.screen = o.screen;
    if let Some(f) = &o.filter {
        ui.screen = Screen::Trace;
        ui.filter_text.clone_from(f);
        ui.filter = tui::Filter::parse(f, home);
    }
    print!("{}", tui::snapshot(&shared, &mut ui, w, h));
    Ok(())
}

/// One line per event (or nothing with --quiet), plus a stats line.
fn run_plain(
    mut pipe: Pipeline,
    reader: Box<dyn BufRead + Send>,
    o: &Opts,
    home: &str,
    child_pid: Option<i32>,
    source: Source,
) -> (Totals, bool) {
    unsafe { libc::signal(libc::SIGINT, on_sigint as *const () as libc::sighandler_t) };
    let live = o.replay.is_none();
    let printer = Printer { color: o.color, width: sys::term_width(), home: home.to_string() };
    let mut out = BufWriter::new(io::stdout().lock());
    if !o.quiet {
        let source = match source {
            Source::Daemon => "background recorder".to_string(),
            Source::Eslogger if cfg!(target_os = "macos") => format!("eslogger ({})", o.events.join(" ")),
            Source::Eslogger => sys::SOURCE.to_string(),
            Source::Replay => "replay".to_string(),
        };
        let noise = if o.all { "showing noise" } else { "noise hidden (--all to show)" };
        let _ = writeln!(out, "{}", printer.dim(&format!("filemag · {source} · {noise} · Ctrl-C for summary")));
        let _ = writeln!(
            out,
            "{}",
            printer.dim(&format!("{:<12}  {:<16}  {:<20}  {:<5}  {}", "time", "app", "via", "op", "path"))
        );
        let _ = out.flush();
    }

    let started = Instant::now();
    let me = std::process::id() as i32;
    let mut pacer = Pacer { speed: o.speed, first: None };
    let mut last_tick = Instant::now();
    let mut last_cpu = (sys::task_usage(me), child_pid.and_then(sys::task_usage));
    let mut last_totals = Snapshot::of(&pipe.totals);

    for line in reader.lines() {
        if STOP.load(Ordering::SeqCst) || o.max_secs.is_some_and(|m| started.elapsed().as_secs() >= m) {
            break;
        }
        let Ok(line) = line else { break };
        if let Some(fed) = pipe.feed(&line, Instant::now()) {
            if let (Outcome::Shown(s), false) = (&fed.outcome, o.quiet) {
                let _ = writeln!(out, "{}", printer.line(&fed.time, s));
                if live {
                    let _ = out.flush();
                }
            }
            pacer.wait(fed.epoch);
        }

        if o.every > 0 && last_tick.elapsed() >= Duration::from_secs(o.every) {
            let secs = last_tick.elapsed().as_secs_f64();
            let now_cpu = (sys::task_usage(me), child_pid.and_then(sys::task_usage));
            let now_totals = Snapshot::of(&pipe.totals);
            let _ = out.flush();
            if live {
                let w = now_totals.minus(&last_totals);
                let line = stats_line(&w, secs, last_cpu, now_cpu, pipe.engine.table.len());
                eprintln!("{}", printer.dim(&line));
            }
            last_cpu = now_cpu;
            last_totals = now_totals;
            last_tick = Instant::now();
            pipe.engine.housekeeping(Instant::now());
        }
    }
    let _ = out.flush();
    pipe.flush();
    let interrupted = STOP.load(Ordering::SeqCst);
    (pipe.totals, interrupted)
}

/// The counters a stats line needs, so a window is the difference of two.
#[derive(Default, Clone, Copy)]
struct Snapshot {
    lines: u64,
    shown: u64,
    noise: u64,
    repeats: u64,
    parsed: u64,
    parse_ns: u64,
}

impl Snapshot {
    fn of(t: &Totals) -> Snapshot {
        Snapshot {
            lines: t.lines,
            shown: t.shown,
            noise: t.noise,
            repeats: t.repeats,
            parsed: t.parsed,
            parse_ns: t.parse_ns,
        }
    }

    fn minus(&self, b: &Snapshot) -> Snapshot {
        Snapshot {
            lines: self.lines - b.lines,
            shown: self.shown - b.shown,
            noise: self.noise - b.noise,
            repeats: self.repeats - b.repeats,
            parsed: self.parsed - b.parsed,
            parse_ns: self.parse_ns - b.parse_ns,
        }
    }
}

/// Create the recording file, and any missing folders above it. Under sudo,
/// hand the new folders and the file back to the real user so they can read
/// and delete them without root.
fn open_record(p: &str) -> io::Result<File> {
    let path = std::path::Path::new(p);
    let mut made = Vec::new();
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        let mut missing = Vec::new();
        let mut d = Some(dir);
        while let Some(x) = d.filter(|x| !x.as_os_str().is_empty() && !x.exists()) {
            missing.push(x.to_path_buf());
            d = x.parent();
        }
        std::fs::create_dir_all(dir)?;
        made.extend(missing);
    }
    let f = File::create(path)?;
    made.push(path.to_path_buf());
    sys::give_to_sudo_user(&made);
    Ok(f)
}


fn cpu_pct(before: Usage, after: Usage, secs: f64) -> Option<(f64, u64)> {
    let (b, a) = (before?, after?);
    Some((a.0.saturating_sub(b.0) as f64 / (secs * 1e9) * 100.0, a.1))
}

fn stats_line(w: &Snapshot, secs: f64, before: (Usage, Usage), after: (Usage, Usage), procs: usize) -> String {
    let rate = |n: u64| commas((n as f64 / secs.max(0.001)) as u64);
    let file_events = w.shown + w.noise + w.repeats;
    let mut s = format!(
        "── {} ev/s · shown {}/s · noise {:.0}% · repeats {:.0}% · parse {:.1}µs",
        rate(w.lines),
        rate(w.shown),
        pct(w.noise, file_events),
        pct(w.repeats, file_events),
        w.parse_ns as f64 / w.parsed.max(1) as f64 / 1000.0,
    );
    if let Some((cpu, rss)) = cpu_pct(before.0, after.0, secs) {
        s += &format!(" · filemag {cpu:.1}% CPU {} MB", rss / (1024 * 1024));
    }
    if let Some((cpu, rss)) = cpu_pct(before.1, after.1, secs) {
        s += &format!(" · eslogger {cpu:.1}% CPU {} MB", rss / (1024 * 1024));
    }
    s += &format!(" · {procs} procs");
    s
}
