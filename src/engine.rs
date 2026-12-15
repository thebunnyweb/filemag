//! Turns parsed events into decisions: show it, hide it as noise, fold it as
//! a repeat, or just update the process table.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::event::{Event, Kind, Op};
use crate::procs::{Attribution, ProcTable};
use crate::rules;
use crate::usage::{Cost, Sample};

#[derive(Debug, Clone)]
pub struct Shown {
    pub attr: Attribution,
    pub op: Op,
    pub path: String,
    pub dest: Option<String>,
    /// Set when a sensitive path was touched by an app that isn't expected to.
    pub sensitive: Option<&'static str>,
}

#[derive(Debug)]
pub enum Outcome {
    Shown(Shown),
    /// Same app, op and path within the repeat window: counted, not printed.
    Repeat(Shown),
    Noise,
    Proc,
    Skip,
    /// From filemag or eslogger themselves.
    Own,
    /// A usage sample, credited to apps.
    Usage(Tick),
}

/// One usage sample, credited to apps the same way file events are.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Tick {
    /// Seconds the sample covers.
    pub secs: f64,
    /// Apps with any CPU or disk use, busiest first.
    pub apps: Vec<(String, Cost)>,
    /// filemag, eslogger and the recorder themselves.
    pub own: Cost,
}

pub struct Engine {
    pub table: ProcTable,
    home: String,
    show_all: bool,
    ignore: Vec<i32>,
    recent: HashMap<(String, Op, String), Instant>,
}

const REPEAT_WINDOW: Duration = Duration::from_secs(2);
const RECENT_MAX: usize = 50_000;

impl Engine {
    pub fn new(table: ProcTable, home: impl Into<String>, show_all: bool) -> Self {
        Engine { table, home: home.into(), show_all, ignore: Vec::new(), recent: HashMap::new() }
    }

    /// Show system noise, own-data and folder listings too (the `n` key).
    pub fn set_show_all(&mut self, on: bool) {
        self.show_all = on;
    }

    pub fn home(&self) -> &str {
        &self.home
    }

    pub fn ignore_pid(&mut self, pid: i32) {
        self.ignore.push(pid);
    }

    pub fn handle(&mut self, ev: Event, now: Instant) -> Outcome {
        let pid = ev.proc_.pid;
        if self.ignore.contains(&pid) {
            return Outcome::Own;
        }
        self.table.observe(&ev.proc_);
        match ev.kind {
            Kind::Exec { target, args, cwd } => {
                self.table.on_exec(&target, args, cwd);
                Outcome::Proc
            }
            Kind::Fork { child } => {
                self.table.on_fork(pid, &child);
                Outcome::Proc
            }
            Kind::Exit => {
                self.table.on_exit(pid);
                Outcome::Proc
            }
            Kind::Skip => Outcome::Skip,
            Kind::File { op, path, dest } => self.file(pid, op, path, dest, now),
        }
    }

    fn file(&mut self, pid: i32, op: Op, path: String, dest: Option<String>, now: Instant) -> Outcome {
        let home = self.home.as_str();
        // A folder is sensitive if what's inside it is: listing ~/.ssh counts.
        let label = if op == Op::List {
            rules::sensitive(&format!("{path}/"), home)
        } else {
            rules::sensitive(&path, home).or_else(|| dest.as_deref().and_then(|d| rules::sensitive(d, home)))
        };

        // Cheap check first: most noise is decided by the path alone.
        if label.is_none() && !self.show_all {
            let dest_noisy = dest.as_deref().is_none_or(|d| rules::is_noise_path(d, op, home));
            if rules::is_noise_path(&path, op, home) && dest_noisy {
                return Outcome::Noise;
            }
        }

        let attr = self.table.attribute(pid);
        // Finder listing a folder is you browsing it.
        let label = label.filter(|_| !(op == Op::List && attr.app == "Finder"));
        if !self.show_all {
            // Apple's background processes (Spotlight indexing, keychain
            // daemons) read sensitive files as part of their job.
            if rules::is_noise_app(&attr.app_exe, &attr.app) {
                return Outcome::Noise;
            }
            if rules::is_own_data(&path, &attr.app, home) && dest.as_deref().is_none_or(|d| rules::is_own_data(d, &attr.app, home)) {
                return Outcome::Noise;
            }
            // Listing folders is constant background work (MTPLX listed "/"
            // 790 times a second); only sensitive folders are worth a line.
            if op == Op::List && label.is_none() {
                return Outcome::Noise;
            }
        }

        let actor = self.table.exe_of(pid).map(rules::basename).unwrap_or("");
        let sensitive = label.filter(|l| !rules::expected_sensitive(l, &attr.app, actor));
        let shown = Shown { attr, op, path, dest, sensitive };

        // Sensitive repeats fold too; the summary counts every one of them.
        let key = (shown.attr.app.clone(), op, shown.path.clone());
        if let Some(t) = self.recent.get(&key) {
            if now.duration_since(*t) < REPEAT_WINDOW {
                return Outcome::Repeat(shown);
            }
        }
        self.recent.insert(key, now);
        Outcome::Shown(shown)
    }

    /// Credit a usage sample's processes to apps. Apple's background
    /// services are left out unless noise is shown, like their file events.
    pub fn cost(&mut self, sample: &Sample) -> Tick {
        let mut own = Cost::default();
        let mut by_app: HashMap<String, Cost> = HashMap::new();
        for (pid, c) in &sample.pids {
            if self.ignore.contains(pid) {
                own.add(c);
                continue;
            }
            let attr = self.table.attribute(*pid);
            if !self.show_all && rules::is_noise_app(&attr.app_exe, &attr.app) {
                continue;
            }
            by_app.entry(attr.app).or_default().add(c);
        }
        let mut apps: Vec<_> = by_app.into_iter().collect();
        apps.sort_by(|a, b| b.1.cpu_us.cmp(&a.1.cpu_us).then(b.1.disk().cmp(&a.1.disk())).then(a.0.cmp(&b.0)));
        Tick { secs: sample.secs, apps, own }
    }

    /// Call every few seconds.
    pub fn housekeeping(&mut self, now: Instant) {
        self.table.purge(now);
        if self.recent.len() > RECENT_MAX {
            self.recent.retain(|_, t| now.duration_since(*t) < REPEAT_WINDOW);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::parse_line;

    const HOME: &str = "/Users/you";

    /// Run the sample recording through the engine and collect what it shows.
    fn run_sample() -> (Vec<Shown>, usize, usize, usize) {
        let data = include_str!("../tests/fixtures/sample.jsonl");
        let mut e = Engine::new(ProcTable::new(false), HOME, false);
        let now = Instant::now();
        let (mut shown, mut noise, mut repeats, mut errors) = (Vec::new(), 0, 0, 0);
        for line in data.lines() {
            match parse_line(line) {
                Ok(ev) => match e.handle(ev, now) {
                    Outcome::Shown(s) => shown.push(s),
                    Outcome::Repeat(_) => repeats += 1,
                    Outcome::Noise => noise += 1,
                    _ => {}
                },
                Err(_) => errors += 1,
            }
        }
        (shown, noise, repeats, errors)
    }

    fn find<'a>(shown: &'a [Shown], path_end: &str) -> &'a Shown {
        shown.iter().find(|s| s.path.ends_with(path_end)).unwrap_or_else(|| panic!("no event for {path_end}"))
    }

    #[test]
    fn sample_recording() {
        let (shown, noise, repeats, errors) = run_sample();

        let head = find(&shown, ".git/HEAD");
        assert_eq!(head.attr.app, "Claude Code");
        assert_eq!(head.attr.via, vec!["zsh", "git"]);
        assert_eq!(head.op, Op::Read);

        let mv = find(&shown, ".git/index.lock");
        assert!(shown.iter().any(|s| s.op == Op::Create && s.path.ends_with(".git/index.lock")));
        assert!(shown.iter().any(|s| s.op == Op::Rename && s.dest.as_deref() == Some("/Users/you/projects/filemag/.git/index")));
        assert_eq!(mv.attr.app, "Claude Code");

        let ssh = find(&shown, ".ssh/config");
        assert_eq!(ssh.attr.app, "Claude Code");
        assert_eq!(ssh.sensitive, Some("ssh keys"));

        let orphan = shown.iter().find(|s| s.attr.app == "python3.12").expect("orphan python");
        assert_eq!(orphan.sensitive, Some("ssh keys"));

        assert!(!shown.iter().any(|s| s.attr.app == "ssh"), "ssh reading ~/.ssh is its own data");

        assert!(!shown.iter().any(|s| s.path.ends_with("Default/Cookies")), "Chrome writing its own profile is own data");

        let dl = find(&shown, "Downloads/invoice.pdf");
        assert_eq!(dl.attr.app, "Google Chrome");

        assert!(!shown.iter().any(|s| s.path.contains("libSystem")), "library loads are noise");
        assert!(!shown.iter().any(|s| s.attr.app == "mds_stores"), "Spotlight is noise");
        assert_eq!(noise, 4, "libSystem read, Spotlight, Chrome own profile, ssh own keys");
        assert_eq!(repeats, 1);
        assert_eq!(errors, 1);
    }
}
