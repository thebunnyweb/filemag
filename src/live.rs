//! What the terminal UI shows, kept up to date by the collector thread:
//! recent events (repeats folded into a count), per-app totals with a
//! per-second history, folders and who is in them, and sensitive accesses.

use std::collections::{HashMap, HashSet, VecDeque};

use crate::engine::{Outcome, Shown};
use crate::event::Op;
use crate::output::shorten;
use crate::pipeline::Fed;
use crate::usage::Cost;

/// Seconds of history kept for sparklines.
pub const HISTORY: usize = 600;
const MAX_ROWS: usize = 20_000;
const MAX_SENSITIVE: usize = 500;
const MAX_FILES_PER_APP: usize = 20_000;

#[derive(Debug, Clone)]
pub struct Row {
    pub seq: u64,
    pub time: String,
    pub app: String,
    pub via: String,
    pub op: Op,
    pub path: String,
    pub dest: Option<String>,
    pub sensitive: Option<&'static str>,
    pub pid: i32,
    /// This line plus folded repeats.
    pub count: u32,
    /// Unix seconds of the first and the latest of them.
    pub first: f64,
    pub last: f64,
}

/// Events per second for the last HISTORY seconds; the last slot is "now".
#[derive(Debug, Clone)]
pub struct History {
    pub slots: VecDeque<u32>,
}

impl Default for History {
    fn default() -> Self {
        History { slots: VecDeque::from(vec![0; HISTORY]) }
    }
}

impl History {
    fn advance(&mut self, by: u64) {
        for _ in 0..by.min(HISTORY as u64) {
            self.slots.pop_front();
            self.slots.push_back(0);
        }
    }

    /// Set "now" to at least `v`.
    fn set(&mut self, v: u32) {
        if let Some(last) = self.slots.back_mut() {
            *last = (*last).max(v);
        }
    }

    fn bump(&mut self) {
        if let Some(last) = self.slots.back_mut() {
            *last = last.saturating_add(1);
        }
    }

    /// The last `n` slots, oldest first.
    pub fn last(&self, n: usize) -> impl Iterator<Item = u32> + '_ {
        self.slots.iter().skip(HISTORY.saturating_sub(n)).copied()
    }

    /// The most recent complete second.
    pub fn rate(&self) -> u32 {
        self.slots.get(HISTORY - 2).copied().unwrap_or(0)
    }
}

#[derive(Debug, Clone, Default)]
pub struct AppStat {
    pub ops: [u64; 7],
    pub sensitive: u64,
    pub files: HashSet<String>,
    pub history: History,
    pub last_seen: f64,
}

impl AppStat {
    pub fn total(&self) -> u64 {
        self.ops.iter().sum()
    }
    pub fn reads(&self) -> u64 {
        self.ops[Op::Read.index()] + self.ops[Op::List.index()]
    }
    pub fn writes(&self) -> u64 {
        self.total() - self.reads()
    }
}

/// One app's CPU and disk use, from usage samples.
#[derive(Debug, Clone, Default)]
pub struct AppCost {
    /// Since filemag started.
    pub total: Cost,
    /// The latest sample, and the seconds it covers.
    pub now: Cost,
    pub now_secs: f64,
    /// CPU % (of one core) per second, for sparklines.
    pub cpu: History,
}

impl AppCost {
    pub fn cpu_now(&self) -> f64 {
        self.now.cpu_pct(self.now_secs)
    }

    /// Disk bytes per second in the latest sample.
    pub fn disk_now(&self) -> f64 {
        self.now.disk() as f64 / self.now_secs.max(0.001)
    }
}

#[derive(Debug, Clone, Default)]
pub struct FolderStat {
    pub total: u64,
    pub sensitive: bool,
    pub by_app: HashMap<String, u64>,
}

#[derive(Default)]
pub struct Live {
    pub rows: VecDeque<Row>,
    next_seq: u64,
    /// app+op+path -> seq of its latest row, for folding repeats.
    last_row: HashMap<(String, Op, String), u64>,
    pub apps: HashMap<String, AppStat>,
    pub all: History,
    pub folders: HashMap<String, FolderStat>,
    pub sensitive: VecDeque<Row>,
    /// CPU and disk per app; empty when there are no usage samples (replays
    /// of recordings made before filemag sampled them).
    pub costs: HashMap<String, AppCost>,
    /// filemag's own use (and eslogger's, and the recorder's) in the latest sample.
    pub own_now: Option<(Cost, f64)>,
    /// Unix second the last history slot stands for.
    pub now_sec: u64,
    pub home: String,
}

impl Live {
    pub fn new(home: &str) -> Self {
        Live { home: home.to_string(), ..Default::default() }
    }

    /// Move the history window so its last slot is `epoch`'s second.
    pub fn tick(&mut self, epoch: f64) {
        let sec = epoch.max(0.0) as u64;
        if self.now_sec == 0 {
            self.now_sec = sec;
            return;
        }
        if sec <= self.now_sec {
            return;
        }
        let by = sec - self.now_sec;
        self.now_sec = sec;
        self.all.advance(by);
        for a in self.apps.values_mut() {
            a.history.advance(by);
        }
        for c in self.costs.values_mut() {
            c.cpu.advance(by);
        }
    }

    fn usage(&mut self, tick: &crate::engine::Tick, epoch: f64) {
        self.tick(epoch);
        for c in self.costs.values_mut() {
            c.now = Cost::default();
        }
        for (app, cost) in &tick.apps {
            let c = self.costs.entry(app.clone()).or_default();
            c.total.add(cost);
            c.now = *cost;
            c.now_secs = tick.secs;
            c.cpu.set(cost.cpu_pct(tick.secs).round() as u32);
        }
        self.own_now = Some((tick.own, tick.secs));
    }

    pub fn on(&mut self, fed: &Fed) {
        let (s, repeat) = match &fed.outcome {
            Outcome::Shown(s) => (s, false),
            Outcome::Repeat(s) => (s, true),
            Outcome::Usage(t) => return self.usage(t, fed.epoch),
            _ => return,
        };
        self.tick(fed.epoch);
        self.all.bump();
        self.count(s, fed.epoch);

        let key = (s.attr.app.clone(), s.op, s.path.clone());
        if repeat {
            if let Some(&seq) = self.last_row.get(&key) {
                if let Some(r) = self.row_mut(seq) {
                    r.count = r.count.saturating_add(1);
                    r.last = fed.epoch;
                    let r = r.clone();
                    if r.sensitive.is_some() {
                        if let Some(sr) = self.sensitive.iter_mut().rev().find(|x| x.seq == seq) {
                            sr.count = r.count;
                        }
                    }
                    return;
                }
            }
        }

        let row = Row {
            seq: self.next_seq,
            time: fed.time.clone(),
            app: s.attr.app.clone(),
            via: s.attr.via.join(" → "),
            op: s.op,
            path: s.path.clone(),
            dest: s.dest.clone(),
            sensitive: s.sensitive,
            pid: s.attr.app_pid,
            count: 1,
            first: fed.epoch,
            last: fed.epoch,
        };
        self.next_seq += 1;
        self.last_row.insert(key, row.seq);
        if row.sensitive.is_some() {
            self.sensitive.push_back(row.clone());
            if self.sensitive.len() > MAX_SENSITIVE {
                self.sensitive.pop_front();
            }
        }
        self.rows.push_back(row);
        if self.rows.len() > MAX_ROWS {
            self.rows.pop_front();
            if self.last_row.len() > MAX_ROWS * 2 {
                let oldest = self.rows.front().map(|r| r.seq).unwrap_or(0);
                self.last_row.retain(|_, seq| *seq >= oldest);
            }
        }
    }

    fn row_mut(&mut self, seq: u64) -> Option<&mut Row> {
        let first = self.rows.front()?.seq;
        let i = seq.checked_sub(first)? as usize;
        self.rows.get_mut(i).filter(|r| r.seq == seq)
    }

    fn count(&mut self, s: &Shown, epoch: f64) {
        let a = self.apps.entry(s.attr.app.clone()).or_default();
        a.ops[s.op.index()] += 1;
        a.history.bump();
        a.last_seen = epoch;
        if s.sensitive.is_some() {
            a.sensitive += 1;
        }
        if a.files.len() < MAX_FILES_PER_APP {
            a.files.insert(s.path.clone());
        }
        let dir = folder_of(&s.path, s.op, &self.home);
        let f = self.folders.entry(dir).or_default();
        f.total += 1;
        f.sensitive |= s.sensitive.is_some();
        *f.by_app.entry(s.attr.app.clone()).or_default() += 1;
    }

    /// Apps by total events, busiest first.
    pub fn top_apps(&self) -> Vec<(&String, &AppStat)> {
        let mut v: Vec<_> = self.apps.iter().collect();
        v.sort_by(|a, b| b.1.total().cmp(&a.1.total()).then(a.0.cmp(b.0)));
        v
    }

    pub fn top_folders(&self) -> Vec<(&String, &FolderStat)> {
        let mut v: Vec<_> = self.folders.iter().collect();
        v.sort_by(|a, b| b.1.total.cmp(&a.1.total).then(a.0.cmp(b.0)));
        v
    }

    /// Share of each op across all apps, in Op::ALL order.
    pub fn op_totals(&self) -> [u64; 7] {
        let mut t = [0; 7];
        for a in self.apps.values() {
            for (i, n) in a.ops.iter().enumerate() {
                t[i] += n;
            }
        }
        t
    }
}

/// The folder an event belongs to, as shown (~ for home): a listed folder
/// is itself, a file is its parent.
pub fn folder_of(path: &str, op: Op, home: &str) -> String {
    if op == Op::List {
        return shorten(path, home);
    }
    match path.rfind('/') {
        Some(0) => "/".to_string(),
        Some(i) => shorten(&path[..i], home),
        None => path.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::procs::{AppKind, Attribution};

    fn shown(app: &str, op: Op, path: &str, sensitive: Option<&'static str>) -> Shown {
        Shown {
            attr: Attribution {
                app: app.into(),
                kind: AppKind::Bare,
                app_pid: 1,
                app_exe: String::new(),
                via: vec!["zsh".into(), "cat".into()],
                cwd: None,
            },
            op,
            path: path.into(),
            dest: None,
            sensitive,
        }
    }

    fn fed(epoch: f64, o: Outcome) -> Fed {
        Fed { time: "12:00:00.000".into(), epoch, outcome: o }
    }

    #[test]
    fn repeats_fold_into_one_row() {
        let mut l = Live::new("/Users/x");
        l.on(&fed(100.0, Outcome::Shown(shown("git", Op::Read, "/Users/x/p/a", None))));
        l.on(&fed(100.5, Outcome::Repeat(shown("git", Op::Read, "/Users/x/p/a", None))));
        l.on(&fed(100.6, Outcome::Repeat(shown("git", Op::Read, "/Users/x/p/a", None))));
        assert_eq!(l.rows.len(), 1);
        assert_eq!(l.rows[0].count, 3);
        assert_eq!(l.rows[0].via, "zsh → cat");
        assert_eq!(l.apps["git"].total(), 3);
        assert_eq!(l.apps["git"].files.len(), 1);
        assert_eq!(l.folders["~/p"].total, 3);
    }

    #[test]
    fn history_moves_with_event_time() {
        let mut l = Live::new("/Users/x");
        l.on(&fed(100.2, Outcome::Shown(shown("a", Op::Read, "/1", None))));
        l.on(&fed(100.7, Outcome::Shown(shown("a", Op::Read, "/2", None))));
        l.on(&fed(103.1, Outcome::Shown(shown("a", Op::Write, "/3", None))));
        let last: Vec<u32> = l.all.last(4).collect();
        assert_eq!(last, vec![2, 0, 0, 1]);
        assert_eq!(l.apps["a"].history.last(4).collect::<Vec<_>>(), vec![2, 0, 0, 1]);
        assert_eq!(l.apps["a"].reads(), 2);
        assert_eq!(l.apps["a"].writes(), 1);
    }

    #[test]
    fn sensitive_rows_track_their_count() {
        let mut l = Live::new("/Users/x");
        l.on(&fed(1.0, Outcome::Shown(shown("py", Op::Read, "/Users/x/.ssh/id", Some("ssh keys")))));
        l.on(&fed(1.1, Outcome::Repeat(shown("py", Op::Read, "/Users/x/.ssh/id", Some("ssh keys")))));
        assert_eq!(l.sensitive.len(), 1);
        assert_eq!(l.sensitive[0].count, 2);
        assert!(l.folders["~/.ssh"].sensitive);
    }

    #[test]
    fn usage_is_credited_per_app() {
        use crate::engine::Tick;
        let mut l = Live::new("/Users/x");
        let c = |cpu_us, written| Cost { cpu_us, read: 0, written };
        let t1 = Tick { secs: 1.0, apps: vec![("Claude Code".into(), c(400_000, 1000))], own: c(10_000, 0) };
        l.on(&fed(100.0, Outcome::Usage(t1)));
        let t2 = Tick { secs: 1.0, apps: vec![("Cursor".into(), c(50_000, 0))], own: c(0, 0) };
        l.on(&fed(101.0, Outcome::Usage(t2)));
        let claude = &l.costs["Claude Code"];
        assert_eq!(claude.total.written, 1000);
        assert_eq!(claude.cpu_now(), 0.0, "not in the latest sample");
        assert_eq!(claude.cpu.last(2).collect::<Vec<_>>(), vec![40, 0]);
        assert_eq!(l.costs["Cursor"].cpu_now(), 5.0);
        assert!(l.apps.is_empty() && l.rows.is_empty(), "usage isn't a file event");
    }

    #[test]
    fn noise_is_ignored() {
        let mut l = Live::new("/Users/x");
        l.on(&fed(1.0, Outcome::Noise));
        assert!(l.rows.is_empty() && l.apps.is_empty());
    }
}
