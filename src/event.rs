//! Parse one line of `eslogger` JSON into a small, typed event.
//!
//! eslogger prints one Endpoint Security message per line. We only read the
//! fields we need and ignore the rest, so schema additions don't break us.

use serde_json::Value;

/// What happened to a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Op {
    Read,
    Write,
    Create,
    Rename,
    Delete,
    Link,
    /// Opening a folder to list what's in it.
    List,
}

impl Op {
    pub const ALL: [Op; 7] = [Op::Read, Op::Write, Op::Create, Op::Rename, Op::Delete, Op::Link, Op::List];

    pub fn label(self) -> &'static str {
        match self {
            Op::Read => "READ",
            Op::Write => "WRITE",
            Op::Create => "NEW",
            Op::Rename => "MV",
            Op::Delete => "DEL",
            Op::Link => "LINK",
            Op::List => "LIST",
        }
    }

    pub fn index(self) -> usize {
        self as usize
    }

    pub fn from_label(s: &str) -> Option<Op> {
        Op::ALL.into_iter().find(|op| op.label() == s)
    }
}

/// The process an event came from (or a process an event is about).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProcInfo {
    pub pid: i32,
    /// Parent pid. If the real parent already exited (ppid 1), we keep the
    /// original parent so children of a finished agent still count as its own.
    pub ppid: i32,
    /// The "responsible" process macOS tracks (e.g. the app behind an XPC helper).
    pub rpid: Option<i32>,
    pub exe: String,
    pub signing_id: Option<String>,
    pub team_id: Option<String>,
    pub platform: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    File { op: Op, path: String, dest: Option<String> },
    Exec { target: ProcInfo, args: Vec<String>, cwd: Option<String> },
    Fork { child: ProcInfo },
    Exit,
    /// An event we read but don't show (a close without changes, an open for writing, …).
    Skip,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    /// UTC timestamp as eslogger prints it, e.g. "2026-12-13T14:32:07.412345Z".
    pub time: Option<String>,
    pub proc_: ProcInfo,
    pub kind: Kind,
}

const FWRITE: i64 = 0x2;
const S_IFMT: i64 = 0o170000;
const S_IFDIR: i64 = 0o040000;

/// How to tell that a file was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Writes {
    /// `close` with `modified: true`. Exact, but `close` doubles the event
    /// volume (most closes change nothing), so eslogger works twice as hard.
    OnClose,
    /// An `open` for writing counts as a write. Cheaper; also counts files
    /// that were opened for writing but left unchanged.
    OnOpen,
    /// Replays: OnOpen until the recording shows a `close`, then OnClose.
    Auto { seen_close: bool },
}

pub struct Parser {
    pub writes: Writes,
}

impl Parser {
    pub fn new(writes: Writes) -> Self {
        Parser { writes }
    }

    pub fn parse(&mut self, line: &str) -> Result<Event, String> {
        let v: Value = serde_json::from_str(line).map_err(|e| format!("bad json: {e}"))?;
        let proc_ = parse_proc(&v["process"]).ok_or("missing process")?;
        let time = v["time"].as_str().map(str::to_owned);
        let ev = v["event"].as_object().ok_or("missing event")?;
        let (name, body) = ev.iter().next().ok_or("empty event")?;
        if name == "close" {
            if let Writes::Auto { seen_close } = &mut self.writes {
                *seen_close = true;
            }
        }
        let on_open = matches!(self.writes, Writes::OnOpen | Writes::Auto { seen_close: false });
        let kind = parse_kind(name, body, on_open)?;
        Ok(Event { time, proc_, kind })
    }
}

/// Parse with exact write detection (writes come from `close`).
pub fn parse_line(line: &str) -> Result<Event, String> {
    Parser::new(Writes::OnClose).parse(line)
}

fn parse_kind(name: &str, b: &Value, writes_on_open: bool) -> Result<Kind, String> {
    Ok(match name {
        "open" => {
            let f = &b["file"];
            let mode = f["stat"]["st_mode"].as_i64().unwrap_or(0);
            if mode & S_IFMT == S_IFDIR {
                file(Op::List, path_of(f), None)?
            } else if b["fflag"].as_i64().unwrap_or(0) & FWRITE == 0 {
                file(Op::Read, path_of(f), None)?
            } else if writes_on_open {
                file(Op::Write, path_of(f), None)?
            } else {
                // Opening for writing doesn't mean anything changed; the
                // matching `close` with `modified: true` tells us it did.
                Kind::Skip
            }
        }
        "close" => {
            if writes_on_open {
                Kind::Skip
            } else if b["modified"].as_bool() == Some(true) {
                file(Op::Write, path_of(&b["target"]), None)?
            } else {
                Kind::Skip
            }
        }
        "write" | "truncate" => file(Op::Write, path_of(&b["target"]), None)?,
        "create" => file(Op::Create, dest_of(&b["destination"]), None)?,
        "rename" => file(Op::Rename, path_of(&b["source"]), dest_of(&b["destination"]))?,
        "unlink" => file(Op::Delete, path_of(&b["target"]), None)?,
        "link" => file(
            Op::Link,
            path_of(&b["source"]),
            join(path_of(&b["target_dir"]), b["target_filename"].as_str()),
        )?,
        "exec" => Kind::Exec {
            target: parse_proc(&b["target"]).ok_or("exec without target")?,
            args: b["args"]
                .as_array()
                .map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect())
                .unwrap_or_default(),
            cwd: path_of(&b["cwd"]),
        },
        "fork" => Kind::Fork { child: parse_proc(&b["child"]).ok_or("fork without child")? },
        "exit" => Kind::Exit,
        _ => Kind::Skip,
    })
}

pub fn parse_proc(v: &Value) -> Option<ProcInfo> {
    let pid = v["audit_token"]["pid"].as_i64()? as i32;
    let ppid = v["ppid"].as_i64().unwrap_or(0) as i32;
    let original = v["original_ppid"].as_i64().unwrap_or(0) as i32;
    Some(ProcInfo {
        pid,
        ppid: if ppid <= 1 && original > 1 { original } else { ppid },
        rpid: v["responsible_audit_token"]["pid"].as_i64().map(|p| p as i32),
        exe: v["executable"]["path"].as_str().unwrap_or("").to_owned(),
        signing_id: v["signing_id"].as_str().map(str::to_owned),
        team_id: v["team_id"].as_str().map(str::to_owned),
        platform: v["is_platform_binary"].as_bool().unwrap_or(false),
    })
}

fn file(op: Op, path: Option<String>, dest: Option<String>) -> Result<Kind, String> {
    path.map(|path| Kind::File { op, path, dest })
        .ok_or_else(|| format!("{} event without a path", op.label()))
}

fn path_of(v: &Value) -> Option<String> {
    v["path"].as_str().map(str::to_owned)
}

/// A create/rename destination is either an existing file or (dir, filename).
fn dest_of(v: &Value) -> Option<String> {
    if let Some(p) = path_of(&v["existing_file"]) {
        return Some(p);
    }
    let np = if v["new_path"].is_null() { v } else { &v["new_path"] };
    join(path_of(&np["dir"]), np["filename"].as_str())
}

fn join(dir: Option<String>, name: Option<&str>) -> Option<String> {
    let (d, n) = (dir?, name?);
    Some(if d.ends_with('/') { format!("{d}{n}") } else { format!("{d}/{n}") })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proc_json(pid: i32, ppid: i32, exe: &str) -> String {
        format!(
            r#"{{"audit_token":{{"pid":{pid}}},"ppid":{ppid},"original_ppid":{ppid},"executable":{{"path":"{exe}"}},"signing_id":null,"team_id":null,"is_platform_binary":false}}"#
        )
    }

    fn line(event: &str) -> String {
        format!(r#"{{"time":"2026-12-13T14:32:07.412Z","process":{},"event":{event}}}"#, proc_json(10, 1, "/bin/cat"))
    }

    #[test]
    fn open_for_read_is_a_read() {
        let e = parse_line(&line(r#"{"open":{"fflag":1,"file":{"path":"/a/b"}}}"#)).unwrap();
        assert_eq!(e.kind, Kind::File { op: Op::Read, path: "/a/b".into(), dest: None });
        assert_eq!(e.proc_.pid, 10);
    }

    #[test]
    fn open_for_write_waits_for_close() {
        let e = parse_line(&line(r#"{"open":{"fflag":3,"file":{"path":"/a/b"}}}"#)).unwrap();
        assert_eq!(e.kind, Kind::Skip);
        let e = parse_line(&line(r#"{"close":{"modified":true,"target":{"path":"/a/b"}}}"#)).unwrap();
        assert_eq!(e.kind, Kind::File { op: Op::Write, path: "/a/b".into(), dest: None });
        let e = parse_line(&line(r#"{"close":{"modified":false,"target":{"path":"/a/b"}}}"#)).unwrap();
        assert_eq!(e.kind, Kind::Skip);
    }

    #[test]
    fn open_for_write_counts_without_close() {
        let mut p = Parser::new(Writes::OnOpen);
        let e = p.parse(&line(r#"{"open":{"fflag":3,"file":{"path":"/a/b"}}}"#)).unwrap();
        assert_eq!(e.kind, Kind::File { op: Op::Write, path: "/a/b".into(), dest: None });
        let e = p.parse(&line(r#"{"close":{"modified":true,"target":{"path":"/a/b"}}}"#)).unwrap();
        assert_eq!(e.kind, Kind::Skip);
    }

    #[test]
    fn auto_switches_to_close_once_seen() {
        let mut p = Parser::new(Writes::Auto { seen_close: false });
        let open_w = line(r#"{"open":{"fflag":3,"file":{"path":"/a/b"}}}"#);
        assert!(matches!(p.parse(&open_w).unwrap().kind, Kind::File { op: Op::Write, .. }));
        p.parse(&line(r#"{"close":{"modified":false,"target":{"path":"/a/b"}}}"#)).unwrap();
        assert_eq!(p.parse(&open_w).unwrap().kind, Kind::Skip);
    }

    #[test]
    fn folder_open_is_a_list() {
        // st_mode 16877 = 0o40755, a directory (real eslogger output).
        let e = parse_line(&line(r#"{"open":{"fflag":17825793,"file":{"path":"/usr/bin","stat":{"st_mode":16877}}}}"#)).unwrap();
        assert_eq!(e.kind, Kind::File { op: Op::List, path: "/usr/bin".into(), dest: None });
        let e = parse_line(&line(r#"{"open":{"fflag":1,"file":{"path":"/a/b","stat":{"st_mode":33188}}}}"#)).unwrap();
        assert_eq!(e.kind, Kind::File { op: Op::Read, path: "/a/b".into(), dest: None });
    }

    #[test]
    fn create_and_rename_destinations() {
        let e = parse_line(&line(
            r#"{"create":{"destination_type":1,"destination":{"new_path":{"dir":{"path":"/d"},"filename":"f.txt","mode":420}}}}"#,
        ))
        .unwrap();
        assert_eq!(e.kind, Kind::File { op: Op::Create, path: "/d/f.txt".into(), dest: None });

        let e = parse_line(&line(
            r#"{"rename":{"source":{"path":"/d/a.lock"},"destination_type":0,"destination":{"existing_file":{"path":"/d/a"}}}}"#,
        ))
        .unwrap();
        assert_eq!(e.kind, Kind::File { op: Op::Rename, path: "/d/a.lock".into(), dest: Some("/d/a".into()) });
    }

    #[test]
    fn exec_fork_exit() {
        let ev = format!(r#"{{"exec":{{"target":{},"args":["git","status"],"cwd":{{"path":"/p"}}}}}}"#, proc_json(10, 9, "/usr/bin/git"));
        let e = parse_line(&line(&ev)).unwrap();
        match e.kind {
            Kind::Exec { target, args, cwd } => {
                assert_eq!(target.exe, "/usr/bin/git");
                assert_eq!(args, vec!["git", "status"]);
                assert_eq!(cwd.as_deref(), Some("/p"));
            }
            k => panic!("{k:?}"),
        }
        let ev = format!(r#"{{"fork":{{"child":{}}}}}"#, proc_json(11, 10, "/bin/cat"));
        assert!(matches!(parse_line(&line(&ev)).unwrap().kind, Kind::Fork { child } if child.pid == 11));
        assert_eq!(parse_line(&line(r#"{"exit":{"stat":0}}"#)).unwrap().kind, Kind::Exit);
    }

    #[test]
    fn orphan_keeps_original_parent() {
        let v: Value = serde_json::from_str(
            r#"{"audit_token":{"pid":5},"ppid":1,"original_ppid":4,"executable":{"path":"/x"}}"#,
        )
        .unwrap();
        assert_eq!(parse_proc(&v).unwrap().ppid, 4);
    }

    #[test]
    fn bad_lines_are_errors_not_panics() {
        assert!(parse_line("not json").is_err());
        assert!(parse_line("{}").is_err());
        assert_eq!(parse_line(&line(r#"{"lookup":{}}"#)).unwrap().kind, Kind::Skip);
    }
}
