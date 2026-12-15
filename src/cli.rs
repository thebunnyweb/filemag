//! Questions for the history, no root needed:
//!
//!   filemag top --since 1h                what was busiest
//!   filemag who ~/.ssh --since 24h        who touched this folder or file
//!   filemag app "Claude Code" --since 2h  what this app touched
//!   filemag export --since 2h --copy      a report to paste into an LLM

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::event::Op;
use crate::history::{self, Hit, Scope};
use crate::output::{app_color, commas, fit, fit_left, op_color, shorten, Printer};
use crate::sys;
use crate::usage;

pub const COMMANDS: &[&str] = &["top", "who", "app", "export"];

const HELP: &str = "filemag history commands (no root needed)

  filemag top [--since 1h]              busiest apps, folders and sensitive accesses
  filemag who PATH [--since 24h]        every app that touched a folder or file
  filemag app NAME [--since 2h]         everything one app touched (name: any part of it)
  filemag export [PATH] [--since 2h]    a report: Markdown (summary first), JSONL or CSV

export options:
  --app NAME     only this app                  PATH    only this folder or file
  --sensitive    only sensitive accesses        --full-paths  keep /Users/you (default ~)
  --format F     md, jsonl or csv (default md, or from -o's extension)
  -o FILE        write to FILE instead of the terminal
  --copy         copy to the clipboard (paste into an LLM)
  --limit N      most event rows in Markdown (default 500)

options:
  --since TIME   how far back: 90s, 30m, 2h, 7d, 2w or all (default 24h)
  --limit N      rows per list (default 15)
  --db FILE      history file (default: in your home folder, filemag status shows it)
  --home DIR     home folder for ~ (default: yours)
  --no-color     plain text

History is saved while `sudo filemag` runs (unless --no-history).";

struct Args {
    cmd: String,
    target: Option<String>,
    since: f64,
    since_label: String,
    limit: usize,
    db: Option<String>,
    home: Option<String>,
    color: bool,
    limit_set: bool,
    app: Option<String>,
    sensitive: bool,
    full_paths: bool,
    format: Option<String>,
    out: Option<String>,
    copy: bool,
}

/// Parse "90s", "30m", "2h", "7d", "2w", "all" into seconds back from now.
pub fn parse_since(s: &str) -> Option<f64> {
    if s == "all" {
        return Some(f64::INFINITY);
    }
    let (num, unit) = s.split_at(s.find(|c: char| !c.is_ascii_digit() && c != '.')?);
    let n: f64 = num.parse().ok()?;
    let mult = match unit {
        "s" => 1.0,
        "m" | "min" => 60.0,
        "h" => 3600.0,
        "d" => 86400.0,
        "w" => 7.0 * 86400.0,
        _ => return None,
    };
    Some(n * mult)
}

fn parse(argv: &[String]) -> Result<Args, String> {
    let mut a = Args {
        cmd: argv[0].clone(),
        target: None,
        since: sys::epoch_now() - 86400.0,
        since_label: "last 24h".into(),
        limit: 15,
        db: None,
        home: None,
        color: sys::stdout_is_tty() && std::env::var_os("NO_COLOR").is_none(),
        limit_set: false,
        app: None,
        sensitive: false,
        full_paths: false,
        format: None,
        out: None,
        copy: false,
    };
    let mut it = argv.iter().skip(1);
    while let Some(x) = it.next() {
        let mut value = |name: &str| it.next().cloned().ok_or_else(|| format!("{name} needs a value"));
        match x.as_str() {
            "--since" => {
                let v = value("--since")?;
                let back = parse_since(&v).ok_or_else(|| format!("--since {v}: try 30m, 2h, 7d or all"))?;
                a.since = if back.is_infinite() { 0.0 } else { sys::epoch_now() - back };
                a.since_label = if back.is_infinite() { "all history".into() } else { format!("last {v}") };
            }
            "--limit" => {
                a.limit = value("--limit")?.parse().map_err(|_| "--limit needs a number")?;
                a.limit_set = true;
            }
            "--app" if a.cmd == "export" => a.app = Some(value("--app")?),
            "--sensitive" if a.cmd == "export" => a.sensitive = true,
            "--full-paths" if a.cmd == "export" => a.full_paths = true,
            "--format" if a.cmd == "export" => a.format = Some(value("--format")?),
            "-o" | "--out" if a.cmd == "export" => a.out = Some(value("-o")?),
            "--copy" if a.cmd == "export" => a.copy = true,
            "--db" => a.db = Some(value("--db")?),
            "--home" => a.home = Some(value("--home")?),
            "--no-color" => a.color = false,
            "-h" | "--help" => {
                println!("{HELP}");
                std::process::exit(0);
            }
            other if other.starts_with("--") => return Err(format!("unknown option {other} (try filemag {} --help)", a.cmd)),
            other => {
                if a.target.is_some() {
                    return Err(format!("one {} at a time (quote names with spaces)", if a.cmd == "who" { "path" } else { "app" }));
                }
                a.target = Some(other.to_string());
            }
        }
    }
    Ok(a)
}

/// `argv` starts with the command name.
pub fn run(argv: &[String]) -> Result<(), String> {
    let a = parse(argv)?;
    let home = a.home.clone().unwrap_or_else(sys::user_home);
    let db = a.db.as_ref().map(PathBuf::from).unwrap_or_else(|| history::default_path(&home));
    let Some(conn) = history::open_read(&db).map_err(|e| format!("can't read {}: {e}", db.display()))? else {
        return Err(format!(
            "no history yet at {}\n  it's saved while the background recorder (sudo filemag install) or `sudo filemag` runs",
            db.display()
        ));
    };
    let p = Printer { color: a.color, width: sys::term_width(), home: home.clone() };
    let out = match a.cmd.as_str() {
        "top" => top(&conn, &a, &p),
        "who" => {
            let target = a.target.as_deref().ok_or("which folder or file? e.g. filemag who ~/.ssh")?;
            who(&conn, &a, &p, &resolve(target, &home))
        }
        "app" => {
            let target = a.target.as_deref().ok_or("which app? e.g. filemag app claude")?;
            app(&conn, &a, &p, target)
        }
        "export" => return export(&conn, &a, &home),
        _ => unreachable!(),
    }
    .map_err(|e| e.to_string())?;
    let oldest = history::oldest(&conn).ok().flatten();
    print!("{out}");
    if let Some(t) = oldest {
        println!("{}", p.dim(&format!("history from {} · {}", sys::short_when(t), db.display())));
    }
    Ok(())
}

type R = Result<String, Box<dyn std::error::Error>>;

fn export(conn: &rusqlite::Connection, a: &Args, home: &str) -> Result<(), String> {
    use crate::export::{render, Format, Report};
    let fmt = match (&a.format, &a.out) {
        (Some(f), _) => Format::named(f).ok_or_else(|| format!("--format {f}: md, jsonl or csv"))?,
        (None, Some(o)) => Format::of_path(o).unwrap_or(Format::Markdown),
        _ => Format::Markdown,
    };
    let app = a.app.as_deref().map(|q| pick_app(conn, a.since, q)).transpose()?;
    let under = a.target.as_deref().map(|t| resolve(t, home));
    let mut hits = history::hits(conn, &Scope { since: a.since, app: app.clone(), under: under.clone() })
        .map_err(|e| e.to_string())?;
    if a.sensitive {
        hits.retain(|h| h.sensitive.is_some());
    }
    let mut scope: Vec<String> = Vec::new();
    scope.extend(app);
    scope.extend(under.map(|u| shorten(&u, home)));
    if a.sensitive {
        scope.push("sensitive only".into());
    }
    let rep = Report {
        scope: scope.join(" · "),
        range: a.since_label.clone(),
        home: home.to_string(),
        full_paths: a.full_paths,
        max_rows: if a.limit_set { a.limit } else { 500 },
        costs: history::costs(conn, a.since, None).map_err(|e| e.to_string())?,
    };
    let text = render(&hits, fmt, &rep);
    let rows = hits.len();
    let mut said = false;
    if let Some(out) = &a.out {
        let path = resolve_new(out, home);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("can't create {}: {e}", dir.display()))?;
        }
        std::fs::write(&path, &text).map_err(|e| format!("can't write {}: {e}", path.display()))?;
        sys::give_to_sudo_user(std::slice::from_ref(&path));
        eprintln!("filemag: {} rows saved to {}", commas(rows as u64), path.display());
        said = true;
    }
    if a.copy {
        copy_to_clipboard(&text)?;
        eprintln!("filemag: {} rows copied to the clipboard ({} KB)", commas(rows as u64), text.len().div_ceil(1024));
        said = true;
    }
    if !said {
        print!("{text}");
    }
    Ok(())
}

/// Like `resolve`, for a file that may not exist yet.
fn resolve_new(target: &str, home: &str) -> PathBuf {
    if let Some(rest) = target.strip_prefix('~') {
        PathBuf::from(format!("{home}{rest}"))
    } else {
        std::env::current_dir().unwrap_or_default().join(target)
    }
}

/// `FILEMAG_NO_CLIPBOARD=1` leaves the clipboard alone (tests, scripts).
pub fn copy_to_clipboard(text: &str) -> Result<(), String> {
    use std::io::Write;
    if std::env::var_os("FILEMAG_NO_CLIPBOARD").is_some() {
        return Err("clipboard turned off".into());
    }
    // macOS has pbcopy; Linux desktops have one of the others.
    let tools: &[(&str, &[&str])] = if cfg!(target_os = "macos") {
        &[("/usr/bin/pbcopy", &[])]
    } else {
        &[("wl-copy", &[]), ("xclip", &["-selection", "clipboard"]), ("xsel", &["--clipboard", "--input"])]
    };
    for (tool, args) in tools {
        let Ok(mut child) = std::process::Command::new(tool).args(*args).stdin(std::process::Stdio::piped()).spawn() else {
            continue;
        };
        child.stdin.take().ok_or("no clipboard input")?.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
        let ok = child.wait().map_err(|e| e.to_string())?.success();
        return if ok { Ok(()) } else { Err(format!("{tool} failed")) };
    }
    Err("no clipboard tool (install wl-clipboard or xclip)".into())
}

/// `~/x`, relative paths and /tmp-style symlinks to the path eslogger reports.
fn resolve(target: &str, home: &str) -> String {
    let p = if let Some(rest) = target.strip_prefix('~') {
        PathBuf::from(format!("{home}{rest}"))
    } else {
        let p = Path::new(target);
        if p.is_absolute() { p.to_path_buf() } else { std::env::current_dir().unwrap_or_default().join(p) }
    };
    let p = std::fs::canonicalize(&p).unwrap_or(p);
    let s = p.display().to_string();
    if s.len() > 1 { s.trim_end_matches('/').to_string() } else { s }
}

fn parent(path: &str, home: &str) -> String {
    match path.rfind('/') {
        Some(0) => "/".into(),
        Some(i) => shorten(&path[..i], home),
        None => path.into(),
    }
}

fn op_cell(p: &Printer, op: Op) -> String {
    p.paint(op_color(op), &format!("{:<5}", op.label()))
}

fn pad(s: &str, w: usize) -> String {
    format!("{:<w$}", fit(s, w))
}

fn heading(p: &Printer, title: &str, detail: &str) -> String {
    format!("\n{} {}\n", p.bold(&format!("── {title}")), p.dim(detail))
}

fn sensitive_lines(p: &Printer, hits: &[&Hit], home: &str, limit: usize, with_app: bool) -> String {
    let mut o = String::new();
    for h in hits.iter().take(limit) {
        let app = if with_app { p.paint(app_color(&h.app), &pad(&h.app, 16)) + "  " } else { String::new() };
        let via = if h.via.is_empty() { String::new() } else { format!("via {} · ", h.via) };
        o += &format!(
            "  {app}{}  {}  {}\n",
            op_cell(p, h.op),
            p.red(&format!("{}  ⚠ {}", fit_left(&shorten(&h.path, home), 60), h.sensitive.as_deref().unwrap_or(""))),
            p.dim(&format!("{via}×{} · {}", commas(h.count), sys::short_when(h.last)))
        );
    }
    o
}

fn top(conn: &rusqlite::Connection, a: &Args, p: &Printer) -> R {
    let hits = history::hits(conn, &Scope { since: a.since, ..Default::default() })?;
    let total: u64 = hits.iter().map(|h| h.count).sum();
    let mut o = heading(p, "filemag top", &format!("· {} · {} events", a.since_label, commas(total)));
    if hits.is_empty() {
        return Ok(o + &p.dim("  nothing recorded in this time\n"));
    }

    #[derive(Default)]
    struct AppRow {
        ops: [u64; 7],
        files: HashSet<String>,
        sensitive: u64,
    }
    let mut apps: HashMap<&str, AppRow> = HashMap::new();
    let mut folders: HashMap<String, (u64, HashMap<&str, u64>)> = HashMap::new();
    for h in &hits {
        let r = apps.entry(&h.app).or_default();
        r.ops[h.op.index()] += h.count;
        r.files.insert(h.path.clone());
        if h.sensitive.is_some() {
            r.sensitive += h.count;
        }
        let f = folders.entry(parent(&h.path, &p.home)).or_default();
        f.0 += h.count;
        *f.1.entry(&h.app).or_default() += h.count;
    }
    let mut apps: Vec<_> = apps.into_iter().collect();
    apps.sort_by(|x, y| y.1.ops.iter().sum::<u64>().cmp(&x.1.ops.iter().sum()).then(x.0.cmp(y.0)));

    let costs = history::costs(conn, a.since, None)?;
    let cost_head = if costs.is_empty() { String::new() } else { format!("{:>9}{:>10}{:>10}", "CPU", "disk read", "written") };
    o += &p.dim(&format!(
        "\n{:<21}{:>8}{:>8}{:>7}{:>6}{:>6}{:>6}{:>6}{:>7}{:>7}{:>5}{cost_head}\n",
        "app", "total", "READ", "WRITE", "NEW", "MV", "DEL", "LINK", "LIST", "files", "⚠"
    ));
    for (name, r) in apps.iter().take(a.limit) {
        let n = |op: Op| commas(r.ops[op.index()]);
        let warn = if r.sensitive > 0 { p.red(&format!("{:>5}", commas(r.sensitive))) } else { format!("{:>5}", "") };
        let cost = match (costs.is_empty(), costs.get(*name)) {
            (true, _) => String::new(),
            (false, None) => format!("{:>9}{:>10}{:>10}", "–", "–", "–"),
            (false, Some(c)) => {
                format!("{:>9}{:>10}{:>10}", usage::cpu_time(c.cpu_us), usage::bytes(c.read), usage::bytes(c.written))
            }
        };
        o += &format!(
            "{}{:>8}{:>8}{:>7}{:>6}{:>6}{:>6}{:>6}{:>7}{:>7}{warn}{cost}\n",
            p.paint(app_color(name), &pad(name, 21)),
            commas(r.ops.iter().sum()),
            n(Op::Read),
            n(Op::Write),
            n(Op::Create),
            n(Op::Rename),
            n(Op::Delete),
            n(Op::Link),
            n(Op::List),
            commas(r.files.len() as u64),
        );
    }
    if apps.len() > a.limit {
        o += &p.dim(&format!("… {} more apps (--limit)\n", apps.len() - a.limit));
    }

    let mut folders: Vec<_> = folders.into_iter().collect();
    folders.sort_by(|x, y| y.1 .0.cmp(&x.1 .0).then(x.0.cmp(&y.0)));
    o += &p.dim("\ntop folders                                                    events  mostly\n");
    for (dir, (n, by)) in folders.iter().take(a.limit) {
        let top = by.iter().max_by(|x, y| x.1.cmp(y.1).then(y.0.cmp(x.0))).map(|(a, _)| *a).unwrap_or("");
        o += &format!("  {:<60}{:>8}  {}\n", fit_left(dir, 58), commas(*n), p.paint(app_color(top), top));
    }

    let mut sens: Vec<&Hit> = hits.iter().filter(|h| h.sensitive.is_some()).collect();
    if !sens.is_empty() {
        sens.sort_by(|x, y| y.last.total_cmp(&x.last));
        o += &p.red(&format!("\nsensitive ({} distinct, {} total)\n", sens.len(), commas(sens.iter().map(|h| h.count).sum())));
        o += &sensitive_lines(p, &sens, &p.home, a.limit, true);
    }
    Ok(o)
}

fn who(conn: &rusqlite::Connection, a: &Args, p: &Printer, target: &str) -> R {
    let hits = history::hits(conn, &Scope { since: a.since, under: Some(target.to_string()), ..Default::default() })?;
    let shown = shorten(target, &p.home);
    let label = crate::rules::sensitive(&format!("{target}/"), &p.home).or_else(|| crate::rules::sensitive(target, &p.home));
    let tag = label.map(|l| format!(" ⚠ {l}")).unwrap_or_default();
    let mut o = heading(p, &format!("who touched {shown}"), &format!("· {}{tag}", a.since_label));
    if hits.is_empty() {
        return Ok(o + &p.dim("  nobody, as far as the history knows\n"));
    }

    struct Who {
        files: HashSet<String>,
        reads: u64,
        writes: u64,
        flagged: u64,
        first: f64,
        last: f64,
        via: HashMap<String, u64>,
    }
    let mut by: HashMap<&str, Who> = HashMap::new();
    for h in &hits {
        let w = by.entry(&h.app).or_insert(Who {
            files: HashSet::new(),
            reads: 0,
            writes: 0,
            flagged: 0,
            first: f64::MAX,
            last: 0.0,
            via: HashMap::new(),
        });
        w.files.insert(h.path.clone());
        if matches!(h.op, Op::Read | Op::List) {
            w.reads += h.count;
        } else {
            w.writes += h.count;
        }
        if h.sensitive.is_some() {
            w.flagged += h.count;
        }
        w.first = w.first.min(h.first);
        w.last = w.last.max(h.last);
        if !h.via.is_empty() {
            *w.via.entry(h.via.clone()).or_default() += h.count;
        }
    }
    let mut rows: Vec<_> = by.into_iter().collect();
    rows.sort_by(|x, y| y.1.flagged.cmp(&x.1.flagged).then((y.1.reads + y.1.writes).cmp(&(x.1.reads + x.1.writes))));

    o += &p.dim(&format!(
        "\n{:<20}{:>6}{:>8}{:>8}  {:<13}{:<13}{}\n",
        "app", "files", "reads", "writes", "first", "last", "verdict"
    ));
    for (app, w) in &rows {
        let verdict = if w.flagged > 0 {
            p.red(&format!("flagged ×{}", commas(w.flagged)))
        } else if label.is_some() {
            p.paint(114, "expected")
        } else {
            p.dim("·")
        };
        let via = w.via.iter().max_by_key(|(_, n)| **n).map(|(v, _)| format!("  via {v}")).unwrap_or_default();
        o += &format!(
            "{}{:>6}{:>8}{:>8}  {:<13}{:<13}{verdict}{}\n",
            p.paint(app_color(app), &pad(app, 19)),
            commas(w.files.len() as u64),
            commas(w.reads),
            commas(w.writes),
            sys::short_when(w.first),
            sys::short_when(w.last),
            p.dim(&via),
        );
    }

    // Busiest files, and which apps touched each.
    type Touches<'a> = (u64, Vec<(&'a str, Op, u64)>);
    let mut files: BTreeMap<&str, Touches> = BTreeMap::new();
    for h in &hits {
        let f = files.entry(&h.path).or_default();
        f.0 += h.count;
        f.1.push((&h.app, h.op, h.count));
    }
    let mut files: Vec<_> = files.into_iter().collect();
    files.sort_by(|x, y| y.1 .0.cmp(&x.1 .0).then(x.0.cmp(y.0)));
    o += &p.dim("\nfiles\n");
    for (path, (n, by)) in files.iter().take(a.limit) {
        let rel = path.strip_prefix(target).map(|r| r.trim_start_matches('/')).filter(|r| !r.is_empty());
        let name = rel.map(str::to_string).unwrap_or_else(|| shorten(path, &p.home));
        let apps: Vec<String> = by
            .iter()
            .take(4)
            .map(|(app, op, c)| format!("{} {}×{}", p.paint(app_color(app), app), p.paint(op_color(*op), op.label()), commas(*c)))
            .collect();
        o += &format!("  {:<44}{:>7}  {}\n", fit_left(&name, 42), commas(*n), apps.join(p.dim(" · ").as_str()));
    }
    if files.len() > a.limit {
        o += &p.dim(&format!("  … {} more files (--limit)\n", files.len() - a.limit));
    }
    Ok(o)
}

/// Exact name (any case) first, else the one app whose name contains it.
fn pick_app(conn: &rusqlite::Connection, since: f64, query: &str) -> Result<String, String> {
    let all = history::apps(conn, since).map_err(|e| e.to_string())?;
    let q = query.to_lowercase();
    if let Some((name, _)) = all.iter().find(|(n, _)| n.to_lowercase() == q) {
        return Ok(name.clone());
    }
    let found: Vec<&String> = all.iter().map(|(n, _)| n).filter(|n| n.to_lowercase().contains(&q)).collect();
    match found.as_slice() {
        [one] => Ok((*one).clone()),
        [] => {
            let names: Vec<&str> = all.iter().take(12).map(|(n, _)| n.as_str()).collect();
            Err(format!("no app matching \"{query}\" in that time; seen: {}", if names.is_empty() { "none".into() } else { names.join(", ") }))
        }
        many => Err(format!(
            "\"{query}\" matches {}: {}; be more specific",
            many.len(),
            many.iter().take(8).map(|s| s.as_str()).collect::<Vec<_>>().join(", ")
        )),
    }
}

fn app(conn: &rusqlite::Connection, a: &Args, p: &Printer, query: &str) -> R {
    let name = pick_app(conn, a.since, query)?;
    let hits = history::hits(conn, &Scope { since: a.since, app: Some(name.clone()), ..Default::default() })?;
    let total: u64 = hits.iter().map(|h| h.count).sum();
    let files: HashSet<&str> = hits.iter().map(|h| h.path.as_str()).collect();
    let first = hits.iter().map(|h| h.first).fold(f64::MAX, f64::min);
    let last = hits.iter().map(|h| h.last).fold(0.0, f64::max);
    let mut o = format!(
        "\n{} {}\n",
        p.paint(app_color(&name), &p.bold(&format!("── {name}"))),
        p.dim(&format!(
            "· {} · {} events · {} files · {} → {}",
            a.since_label,
            commas(total),
            commas(files.len() as u64),
            sys::short_when(first),
            sys::short_when(last)
        ))
    );
    if let Some(c) = history::costs(conn, a.since, Some(&name))?.get(&name) {
        o += &format!(
            "  {} {}  {} {}  {} {}\n",
            p.dim("CPU"),
            usage::cpu_time(c.cpu_us),
            p.dim("disk read"),
            usage::bytes(c.read),
            p.dim("written"),
            usage::bytes(c.written)
        );
    }

    // How it got there: the process chains, busiest first.
    let mut chains: HashMap<&str, (u64, u64)> = HashMap::new();
    for h in &hits {
        let c = chains.entry(if h.via.is_empty() { "(itself)" } else { &h.via }).or_default();
        c.0 += h.count;
        if h.sensitive.is_some() {
            c.1 += h.count;
        }
    }
    let mut chains: Vec<_> = chains.into_iter().collect();
    chains.sort_by(|x, y| y.1 .0.cmp(&x.1 .0).then(x.0.cmp(y.0)));
    o += &p.dim("\nprocesses (the chain each event came through)\n");
    for (via, (n, s)) in chains.iter().take(a.limit) {
        let warn = if *s > 0 { p.red(&format!("  ⚠ {}", commas(*s))) } else { String::new() };
        o += &format!("  {:<44}{:>8}{warn}\n", fit(via, 42), commas(*n));
    }

    // Folders, reads vs writes.
    let mut dirs: HashMap<String, (u64, u64)> = HashMap::new();
    for h in &hits {
        let d = dirs.entry(parent(&h.path, &p.home)).or_default();
        if matches!(h.op, Op::Read | Op::List) {
            d.0 += h.count;
        } else {
            d.1 += h.count;
        }
    }
    let mut dirs: Vec<_> = dirs.into_iter().collect();
    dirs.sort_by(|x, y| (y.1 .0 + y.1 .1).cmp(&(x.1 .0 + x.1 .1)).then(x.0.cmp(&y.0)));
    o += &p.dim(&format!("\n{:<62}{:>8}{:>8}\n", "folders", "reads", "writes"));
    for (dir, (r, w)) in dirs.iter().take(a.limit) {
        o += &format!(
            "  {:<60}{:>8}{}\n",
            fit_left(dir, 58),
            commas(*r),
            if *w > 0 { p.paint(215, &format!("{:>8}", commas(*w))) } else { p.dim(&format!("{:>8}", 0)) }
        );
    }
    if dirs.len() > a.limit {
        o += &p.dim(&format!("  … {} more folders (--limit)\n", dirs.len() - a.limit));
    }

    // What it changed.
    let mut changed: Vec<&Hit> = hits.iter().filter(|h| !matches!(h.op, Op::Read | Op::List)).collect();
    changed.sort_by(|x, y| y.last.total_cmp(&x.last));
    if !changed.is_empty() {
        o += &p.dim(&format!("\nchanged ({} files, newest first)\n", commas(changed.len() as u64)));
        for h in changed.iter().take(a.limit) {
            let mut path = shorten(&h.path, &p.home);
            if let Some(d) = &h.dest {
                path = format!("{path} → {}", shorten(d, &p.home));
            }
            o += &format!(
                "  {}  {:<70}{}\n",
                op_cell(p, h.op),
                fit_left(&path, 68),
                p.dim(&format!("×{} · {}", commas(h.count), sys::short_when(h.last)))
            );
        }
        if changed.len() > a.limit {
            o += &p.dim(&format!("  … {} more (--limit)\n", changed.len() - a.limit));
        }
    }

    let mut sens: Vec<&Hit> = hits.iter().filter(|h| h.sensitive.is_some()).collect();
    if !sens.is_empty() {
        sens.sort_by(|x, y| y.last.total_cmp(&x.last));
        o += &p.red(&format!("\nsensitive ({})\n", sens.len()));
        o += &sensitive_lines(p, &sens, &p.home, a.limit, false);
    }
    Ok(o)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn since_values() {
        assert_eq!(parse_since("90s"), Some(90.0));
        assert_eq!(parse_since("30m"), Some(1800.0));
        assert_eq!(parse_since("2h"), Some(7200.0));
        assert_eq!(parse_since("1.5h"), Some(5400.0));
        assert_eq!(parse_since("7d"), Some(604800.0));
        assert_eq!(parse_since("all"), Some(f64::INFINITY));
        assert_eq!(parse_since("2x"), None);
        assert_eq!(parse_since("h"), None);
    }

    #[test]
    fn resolves_paths() {
        assert_eq!(resolve("~/.nope-filemag", "/Users/x"), "/Users/x/.nope-filemag");
        assert_eq!(resolve("/nope-filemag/a/", "/Users/x"), "/nope-filemag/a");
        assert_eq!(resolve("/", "/Users/x"), "/");
    }
}
