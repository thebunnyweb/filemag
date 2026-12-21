//! History: every shown event, rolled up per minute, in a local SQLite file.
//!
//! One row per (minute, app, op, path) with a count, so a busy week stays
//! small. Written from its own thread in batches; read by `filemag top`,
//! `who` and `app`. Nothing ever leaves this file.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use rusqlite::{params, Connection, OptionalExtension};

use crate::engine::Shown;
use crate::event::Op;
use crate::usage::Cost;

pub const DEFAULT_KEEP_DAYS: u64 = 7;
const FLUSH_EVERY: Duration = Duration::from_secs(2);
const PRUNE_EVERY: Duration = Duration::from_secs(3600);
/// Unused space below this isn't worth rewriting the file for.
const SLIM_ABOVE: i64 = 1024 * 1024;

/// The write-ahead log is cut back to this after it's been larger.
const WAL_LIMIT: i64 = 4 * 1024 * 1024;

// No indexes besides the primary key: every query has a time range, which the key
// covers. On a real week (378,000 rows) indexes on path and app took 101 of 158 MB
// and no query needed them.
const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS events (
    minute    INTEGER NOT NULL,  -- unix time / 60
    app       TEXT    NOT NULL,
    op        TEXT    NOT NULL,  -- READ WRITE NEW MV DEL LINK LIST
    path      TEXT    NOT NULL,
    dest      TEXT,              -- rename / link target
    via       TEXT,              -- process chain, outermost first: 'zsh → git'
    sensitive TEXT,              -- why it's sensitive, if flagged
    pid       INTEGER,
    count     INTEGER NOT NULL,
    first     REAL    NOT NULL,  -- unix seconds
    last      REAL    NOT NULL,
    PRIMARY KEY (minute, app, op, path)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS costs (
    minute        INTEGER NOT NULL,  -- unix time / 60
    app           TEXT    NOT NULL,
    cpu_us        INTEGER NOT NULL,  -- CPU time, microseconds
    bytes_read    INTEGER NOT NULL,  -- disk
    bytes_written INTEGER NOT NULL,
    PRIMARY KEY (minute, app)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT);
";

/// The real user's history file: `~/Library/Application Support/filemag/history.db`
/// on macOS, `~/.local/share/filemag/history.db` on Linux.
pub fn default_path(home: &str) -> PathBuf {
    if cfg!(target_os = "macos") {
        Path::new(home).join("Library/Application Support/filemag/history.db")
    } else {
        Path::new(home).join(".local/share/filemag/history.db")
    }
}

/// One event (or a repeat of it) for the writer thread.
#[derive(Debug, Clone)]
pub struct Record {
    pub epoch: f64,
    pub app: String,
    pub op: Op,
    pub path: String,
    pub dest: Option<String>,
    pub via: String,
    pub sensitive: Option<&'static str>,
    pub pid: i32,
}

/// What the writer thread is sent.
#[derive(Debug, Clone)]
pub enum Msg {
    Event(Record),
    /// One app's CPU and disk use in one usage sample.
    Cost { epoch: f64, app: String, cost: Cost },
}

impl From<Record> for Msg {
    fn from(r: Record) -> Msg {
        Msg::Event(r)
    }
}

impl Record {
    pub fn of(s: &Shown, epoch: f64) -> Record {
        Record {
            epoch,
            app: s.attr.app.clone(),
            op: s.op,
            path: s.path.clone(),
            dest: s.dest.clone(),
            via: s.attr.via.join(" → "),
            sensitive: s.sensitive,
            pid: s.attr.app_pid,
        }
    }
}

pub fn open(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    conn.busy_timeout(Duration::from_secs(5))?;
    // WAL: the CLI can read while a live run writes.
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "journal_size_limit", WAL_LIMIT)?;
    conn.execute_batch(SCHEMA)?;
    conn.execute("INSERT OR IGNORE INTO meta (key, value) VALUES ('schema', '1')", [])?;
    Ok(conn)
}

/// Open read-only, for queries. None if there's no history yet.
pub fn open_read(path: &Path) -> rusqlite::Result<Option<Connection>> {
    if !path.exists() {
        return Ok(None);
    }
    let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.busy_timeout(Duration::from_secs(5))?;
    Ok(Some(conn))
}

pub struct Writer {
    pub tx: Sender<Msg>,
    handle: JoinHandle<rusqlite::Result<u64>>,
}

impl Writer {
    /// Stop: flush what's buffered and return how many events were stored.
    pub fn finish(self) -> rusqlite::Result<u64> {
        drop(self.tx);
        self.handle.join().unwrap_or(Ok(0))
    }
}

/// Start the writer thread. `keep_days` = 0 keeps everything.
pub fn spawn_writer(conn: Connection, keep_days: u64) -> Writer {
    let (tx, rx) = mpsc::channel();
    let handle = std::thread::spawn(move || write_loop(conn, rx, keep_days));
    Writer { tx, handle }
}

type Key = (i64, String, Op, String);

struct Agg {
    count: u64,
    first: f64,
    last: f64,
    dest: Option<String>,
    via: String,
    sensitive: Option<&'static str>,
    pid: i32,
}

fn write_loop(mut conn: Connection, rx: Receiver<Msg>, keep_days: u64) -> rusqlite::Result<u64> {
    let mut buf: HashMap<Key, Agg> = HashMap::new();
    let mut costs: HashMap<(i64, String), Cost> = HashMap::new();
    let mut stored = 0u64;
    let mut last_flush = Instant::now();
    let mut last_prune: Option<Instant> = None;
    // Only saves space, so a failure (say, another filemag is busy) waits for next time.
    let _ = slim(&conn);
    loop {
        let msg = rx.recv_timeout(FLUSH_EVERY);
        match msg {
            Ok(Msg::Cost { epoch, app, cost }) => {
                costs.entry(((epoch / 60.0).floor() as i64, app)).or_default().add(&cost);
            }
            Ok(Msg::Event(r)) => {
                stored += 1;
                let key = ((r.epoch / 60.0).floor() as i64, r.app, r.op, r.path);
                let a = buf.entry(key).or_insert_with(|| Agg {
                    count: 0,
                    first: r.epoch,
                    last: r.epoch,
                    dest: r.dest.clone(),
                    via: r.via.clone(),
                    sensitive: r.sensitive,
                    pid: r.pid,
                });
                a.count += 1;
                a.first = a.first.min(r.epoch);
                a.last = a.last.max(r.epoch);
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                flush(&mut conn, &mut buf, &mut costs)?;
                return Ok(stored);
            }
        }
        if last_flush.elapsed() >= FLUSH_EVERY {
            flush(&mut conn, &mut buf, &mut costs)?;
            last_flush = Instant::now();
        }
        if keep_days > 0 && last_prune.is_none_or(|t| t.elapsed() >= PRUNE_EVERY) {
            prune(&conn, keep_days, crate::sys::epoch_now())?;
            last_prune = Some(Instant::now());
        }
    }
}

fn flush(conn: &mut Connection, buf: &mut HashMap<Key, Agg>, costs: &mut HashMap<(i64, String), Cost>) -> rusqlite::Result<()> {
    if buf.is_empty() && costs.is_empty() {
        return Ok(());
    }
    let tx = conn.transaction()?;
    {
        let mut st = tx.prepare_cached(
            "INSERT INTO events (minute, app, op, path, dest, via, sensitive, pid, count, first, last)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT (minute, app, op, path) DO UPDATE SET
                count = count + excluded.count,
                first = min(first, excluded.first),
                last  = max(last, excluded.last)",
        )?;
        for ((minute, app, op, path), a) in buf.drain() {
            st.execute(params![
                minute,
                app,
                op.label(),
                path,
                a.dest,
                a.via,
                a.sensitive,
                a.pid,
                a.count as i64,
                a.first,
                a.last
            ])?;
        }
        let mut st = tx.prepare_cached(
            "INSERT INTO costs (minute, app, cpu_us, bytes_read, bytes_written) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (minute, app) DO UPDATE SET
                cpu_us = cpu_us + excluded.cpu_us,
                bytes_read = bytes_read + excluded.bytes_read,
                bytes_written = bytes_written + excluded.bytes_written",
        )?;
        for ((minute, app), c) in costs.drain() {
            st.execute(params![minute, app, c.cpu_us as i64, c.read as i64, c.written as i64])?;
        }
    }
    tx.commit()
}

/// Drop rows older than `keep_days`.
pub fn prune(conn: &Connection, keep_days: u64, now: f64) -> rusqlite::Result<usize> {
    let cutoff = ((now - keep_days as f64 * 86400.0) / 60.0).floor() as i64;
    conn.execute("DELETE FROM costs WHERE minute < ?1", [cutoff])?;
    conn.execute("DELETE FROM events WHERE minute < ?1", [cutoff])
}

/// Drop the indexes 0.1.0 made, and give the space back once a quarter of a
/// sizeable file is unused. Returns whether the file was rewritten.
pub fn slim(conn: &Connection) -> rusqlite::Result<bool> {
    conn.execute_batch("DROP INDEX IF EXISTS events_path; DROP INDEX IF EXISTS events_app;")?;
    let n = |pragma: &str| conn.query_row(&format!("PRAGMA {pragma}"), [], |r| r.get::<_, i64>(0));
    let (free, pages, size) = (n("freelist_count")?, n("page_count")?, n("page_size")?);
    if free * size < SLIM_ABOVE || free * 4 < pages {
        return Ok(false);
    }
    conn.execute_batch("VACUUM")?;
    // The rewrite goes through the write-ahead log: move it into the file and empty the log.
    conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
    Ok(true)
}

// ───────────────────────────── Queries ─────────────────────────────

/// Events grouped by app, op, path (and the chain they came through).
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub app: String,
    pub op: Op,
    pub path: String,
    pub dest: Option<String>,
    pub via: String,
    pub sensitive: Option<String>,
    pub count: u64,
    pub first: f64,
    pub last: f64,
}

#[derive(Debug, Default, Clone)]
pub struct Scope {
    /// Unix seconds; only events at or after this.
    pub since: f64,
    /// Exact app name.
    pub app: Option<String>,
    /// A folder or file: matches it and everything under it.
    pub under: Option<String>,
}

pub fn hits(conn: &Connection, scope: &Scope) -> rusqlite::Result<Vec<Hit>> {
    let min_minute = (scope.since / 60.0).floor() as i64;
    let mut sql = String::from(
        "SELECT app, op, path, max(dest), max(via), max(sensitive), sum(count), min(first), max(last)
         FROM events WHERE minute >= ?1",
    );
    let mut args: Vec<rusqlite::types::Value> = vec![min_minute.into()];
    if let Some(app) = &scope.app {
        args.push(app.clone().into());
        sql += &format!(" AND app = ?{}", args.len());
    }
    if let Some(dir) = &scope.under {
        let dir = dir.trim_end_matches('/');
        // path = dir, or path inside dir: '/a/b/' <= path < '/a/b0' ('0' follows '/').
        args.push(dir.to_string().into());
        let n = args.len();
        args.push(format!("{dir}/").into());
        args.push(format!("{dir}0").into());
        sql += &format!(
            " AND (path = ?{n} OR (path >= ?{} AND path < ?{}) OR (dest >= ?{} AND dest < ?{}))",
            n + 1,
            n + 2,
            n + 1,
            n + 2
        );
    }
    sql += " GROUP BY app, op, path ORDER BY sum(count) DESC";
    let mut st = conn.prepare(&sql)?;
    let rows = st.query_map(rusqlite::params_from_iter(args), |r| {
        let op: String = r.get(1)?;
        Ok(Hit {
            app: r.get(0)?,
            op: Op::from_label(&op).unwrap_or(Op::Read),
            path: r.get(2)?,
            dest: r.get(3)?,
            via: r.get::<_, Option<String>>(4)?.unwrap_or_default(),
            sensitive: r.get(5)?,
            count: r.get::<_, i64>(6)? as u64,
            first: r.get(7)?,
            last: r.get(8)?,
        })
    })?;
    rows.collect()
}

/// App names seen since `since`, busiest first.
pub fn apps(conn: &Connection, since: f64) -> rusqlite::Result<Vec<(String, u64)>> {
    let mut st = conn.prepare(
        "SELECT app, sum(count) FROM events WHERE minute >= ?1 GROUP BY app ORDER BY sum(count) DESC",
    )?;
    let rows = st.query_map([(since / 60.0).floor() as i64], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? as u64)))?;
    rows.collect()
}

/// CPU and disk use per app since `since` (optionally one app), busiest
/// first. Empty for history saved before filemag recorded costs.
pub fn costs(conn: &Connection, since: f64, app: Option<&str>) -> rusqlite::Result<HashMap<String, Cost>> {
    let has: bool = conn
        .query_row("SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'costs'", [], |r| r.get::<_, i64>(0))
        .map(|n| n > 0)?;
    if !has {
        return Ok(HashMap::new());
    }
    let mut st = conn.prepare(
        "SELECT app, sum(cpu_us), sum(bytes_read), sum(bytes_written) FROM costs
         WHERE minute >= ?1 AND (?2 IS NULL OR app = ?2) GROUP BY app",
    )?;
    let rows = st.query_map(params![(since / 60.0).floor() as i64, app], |r| {
        Ok((
            r.get::<_, String>(0)?,
            Cost { cpu_us: r.get::<_, i64>(1)? as u64, read: r.get::<_, i64>(2)? as u64, written: r.get::<_, i64>(3)? as u64 },
        ))
    })?;
    rows.collect()
}

/// The latest event saved.
pub fn newest(conn: &Connection) -> rusqlite::Result<Option<f64>> {
    conn.query_row("SELECT max(last) FROM events", [], |r| r.get::<_, Option<f64>>(0)).optional().map(Option::flatten)
}

/// When history starts (the oldest event kept).
pub fn oldest(conn: &Connection) -> rusqlite::Result<Option<f64>> {
    conn.query_row("SELECT min(first) FROM events", [], |r| r.get::<_, Option<f64>>(0)).optional().map(Option::flatten)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(epoch: f64, app: &str, op: Op, path: &str) -> Record {
        Record {
            epoch,
            app: app.into(),
            op,
            path: path.into(),
            dest: None,
            via: "zsh → git".into(),
            sensitive: None,
            pid: 7,
        }
    }

    fn temp_db(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("filemag-test-{name}-{}.db", std::process::id()));
        for ext in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{ext}", p.display()));
        }
        p
    }

    #[test]
    fn rolls_up_per_minute_and_queries() {
        let p = temp_db("rollup");
        let w = spawn_writer(open(&p).unwrap(), 0);
        for t in [600.0, 610.0, 650.0] {
            w.tx.send(Msg::from(rec(t, "Claude Code", Op::Read, "/Users/x/p/a.rs"))).unwrap();
        }
        w.tx.send(Msg::from(rec(700.0, "Claude Code", Op::Read, "/Users/x/p/a.rs"))).unwrap(); // next minute
        w.tx.send(Msg::from(rec(700.0, "Claude Code", Op::Write, "/Users/x/p/b.rs"))).unwrap();
        let mut s = rec(705.0, "python3", Op::Read, "/Users/x/.ssh/id_ed25519");
        s.sensitive = Some("ssh keys");
        w.tx.send(s.into()).unwrap();
        w.tx.send(Msg::from(rec(706.0, "zsh", Op::Read, "/Users/x/.sshx"))).unwrap(); // not under ~/.ssh
        let c1 = Cost { cpu_us: 1_000, read: 10, written: 20 };
        w.tx.send(Msg::Cost { epoch: 600.0, app: "Claude Code".into(), cost: c1 }).unwrap();
        w.tx.send(Msg::Cost { epoch: 650.0, app: "Claude Code".into(), cost: c1 }).unwrap();
        w.tx.send(Msg::Cost { epoch: 700.0, app: "Claude Code".into(), cost: c1 }).unwrap();
        assert_eq!(w.finish().unwrap(), 7);

        let c = open_read(&p).unwrap().unwrap();
        let n: i64 = c.query_row("SELECT count(*) FROM events", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 5, "a.rs read in two minutes = two rows");

        let all = hits(&c, &Scope::default()).unwrap();
        let a = all.iter().find(|h| h.path.ends_with("a.rs")).unwrap();
        assert_eq!((a.count, a.first, a.last), (4, 600.0, 700.0));
        assert_eq!(a.via, "zsh → git");

        let ssh = hits(&c, &Scope { under: Some("/Users/x/.ssh".into()), ..Default::default() }).unwrap();
        assert_eq!(ssh.len(), 1);
        assert_eq!(ssh[0].app, "python3");
        assert_eq!(ssh[0].sensitive.as_deref(), Some("ssh keys"));

        let claude = hits(&c, &Scope { app: Some("Claude Code".into()), since: 660.0, ..Default::default() }).unwrap();
        assert_eq!(claude.iter().map(|h| h.count).sum::<u64>(), 2, "only the 11th minute on");

        assert_eq!(apps(&c, 0.0).unwrap()[0], ("Claude Code".to_string(), 5));
        assert_eq!(oldest(&c).unwrap(), Some(600.0));
        let all_costs = costs(&c, 0.0, None).unwrap();
        assert_eq!(all_costs["Claude Code"], Cost { cpu_us: 3_000, read: 30, written: 60 });
        assert_eq!(costs(&c, 660.0, Some("Claude Code")).unwrap()["Claude Code"].cpu_us, 1_000);
        assert!(costs(&c, 0.0, Some("zsh")).unwrap().is_empty());
        drop(c);

        let c = open(&p).unwrap();
        assert_eq!(prune(&c, 1, 86400.0 + 660.0).unwrap(), 1, "only the minute-10 row goes");
        assert_eq!(costs(&c, 0.0, None).unwrap()["Claude Code"].cpu_us, 1_000, "minute-10 costs go too");
    }

    #[test]
    fn drops_old_indexes_and_shrinks() {
        let p = temp_db("slim");
        let c = open(&p).unwrap();
        // A history as 0.1.0 left it.
        c.execute_batch(
            "CREATE INDEX events_path ON events (path);
             CREATE INDEX events_app ON events (app, minute);
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 20000)
             INSERT INTO events (minute, app, op, path, count, first, last)
             SELECT i, 'git', 'READ', '/Users/x/projects/some/fairly/long/folder/name/file-' || i, 1, i * 60, i * 60 FROM n;
             PRAGMA wal_checkpoint(TRUNCATE);",
        )
        .unwrap();
        let size = || std::fs::metadata(&p).unwrap().len();
        let before = size();
        let hits_before = hits(&c, &Scope { app: Some("git".into()), ..Default::default() }).unwrap().len();
        assert!(slim(&c).unwrap(), "rewritten once");
        assert!(size() * 3 < before * 2, "{before} -> {}", size());
        let left: i64 = c.query_row("SELECT count(*) FROM sqlite_master WHERE name LIKE 'events_%'", [], |r| r.get(0)).unwrap();
        assert_eq!(left, 0);
        assert_eq!(hits(&c, &Scope { app: Some("git".into()), ..Default::default() }).unwrap().len(), hits_before);
        assert!(!slim(&c).unwrap(), "nothing to do the second time");
        drop(c);
        let _ = std::fs::remove_file(&p);
    }
}
