//! Reports to paste into an LLM, a spreadsheet or a bug: Markdown (summary first), JSONL, CSV.
//!
//! The same input either way: grouped events (`Hit`) from the history, or the live
//! session's rows. Paths under the home folder become `~/…` unless `full_paths`,
//! so a pasted report doesn't carry your user name.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use crate::event::Op;
use crate::history::Hit;
use crate::live::Row;
use crate::output::{commas, fit_left, shorten};
use crate::sys;
use crate::usage::{self, Cost};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Markdown,
    Jsonl,
    Csv,
}

impl Format {
    pub fn named(s: &str) -> Option<Format> {
        match s.to_ascii_lowercase().as_str() {
            "md" | "markdown" => Some(Format::Markdown),
            "jsonl" | "json" | "ndjson" => Some(Format::Jsonl),
            "csv" => Some(Format::Csv),
            _ => None,
        }
    }

    /// From a file name's extension.
    pub fn of_path(path: &str) -> Option<Format> {
        Format::named(path.rsplit_once('.')?.1)
    }
}

pub struct Report {
    /// What this covers, e.g. `Claude Code` or `~/projects/filemag`; empty for everything.
    pub scope: String,
    /// e.g. "last 2h".
    pub range: String,
    pub home: String,
    pub full_paths: bool,
    /// Most event rows in Markdown (the other formats have them all).
    pub max_rows: usize,
    /// CPU and disk per app over the same period; empty if not recorded.
    pub costs: HashMap<String, Cost>,
}

/// A live row as a hit, so the UI exports through the same code.
pub fn hit_of_row(r: &Row) -> Hit {
    Hit {
        app: r.app.clone(),
        op: r.op,
        path: r.path.clone(),
        dest: r.dest.clone(),
        via: r.via.clone(),
        sensitive: r.sensitive.map(str::to_string),
        count: r.count as u64,
        first: r.first,
        last: r.last,
    }
}

/// Live rows grouped like the history groups them: one hit per app + op + path.
pub fn hits_of_rows<'a>(rows: impl IntoIterator<Item = &'a Row>) -> Vec<Hit> {
    let mut by: HashMap<(&str, Op, &str), Hit> = HashMap::new();
    for r in rows {
        by.entry((&r.app, r.op, &r.path))
            .and_modify(|h| {
                h.count += r.count as u64;
                h.first = h.first.min(r.first);
                h.last = h.last.max(r.last);
                if h.dest.is_none() {
                    h.dest.clone_from(&r.dest);
                }
            })
            .or_insert_with(|| hit_of_row(r));
    }
    by.into_values().collect()
}

pub fn render(hits: &[Hit], fmt: Format, rep: &Report) -> String {
    let mut hits: Vec<&Hit> = hits.iter().collect();
    hits.sort_by(|a, b| a.first.total_cmp(&b.first).then(a.app.cmp(&b.app)).then(a.path.cmp(&b.path)));
    match fmt {
        Format::Markdown => markdown(&hits, rep),
        Format::Jsonl => jsonl(&hits, rep),
        Format::Csv => csv(&hits, rep),
    }
}

fn show(path: &str, rep: &Report) -> String {
    if rep.full_paths { path.to_string() } else { shorten(path, &rep.home) }
}

fn is_read(op: Op) -> bool {
    matches!(op, Op::Read | Op::List)
}

// ───────────────────────────── JSONL / CSV ─────────────────────────────

const COLUMNS: [&str; 9] = ["first", "last", "app", "op", "path", "dest", "via", "count", "sensitive"];

fn jsonl(hits: &[&Hit], rep: &Report) -> String {
    let mut o = String::new();
    for h in hits {
        let q = |v: &str| serde_json::Value::from(v).to_string();
        let opt = |v: Option<String>| v.map(|v| q(&v)).unwrap_or_else(|| "null".into());
        let _ = writeln!(
            o,
            r#"{{"first":{},"last":{},"app":{},"op":"{}","path":{},"dest":{},"via":{},"count":{},"sensitive":{}}}"#,
            q(&sys::iso_local(h.first)),
            q(&sys::iso_local(h.last)),
            q(&h.app),
            h.op.label(),
            q(&show(&h.path, rep)),
            opt(h.dest.as_deref().map(|d| show(d, rep))),
            q(&h.via),
            h.count,
            opt(h.sensitive.clone()),
        );
    }
    o
}

fn csv_cell(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s.to_string() }
}

fn csv(hits: &[&Hit], rep: &Report) -> String {
    let mut o = COLUMNS.join(",") + "\n";
    for h in hits {
        let cells = [
            sys::iso_local(h.first),
            sys::iso_local(h.last),
            h.app.clone(),
            h.op.label().to_string(),
            show(&h.path, rep),
            h.dest.as_deref().map(|d| show(d, rep)).unwrap_or_default(),
            h.via.clone(),
            h.count.to_string(),
            h.sensitive.clone().unwrap_or_default(),
        ];
        o += &cells.iter().map(|c| csv_cell(c)).collect::<Vec<_>>().join(",");
        o.push('\n');
    }
    o
}

// ───────────────────────────── Markdown ─────────────────────────────

/// Safe inside a Markdown table cell.
fn cell(s: &str) -> String {
    s.replace('|', "\\|").replace('\n', " ")
}

fn code(s: &str) -> String {
    format!("`{}`", cell(s).replace('`', "'"))
}

fn when(epoch: f64) -> String {
    sys::iso_local(epoch).get(..19).unwrap_or_default().replace('T', " ")
}

fn files_n(n: usize) -> String {
    if n == 1 { "1 file".into() } else { format!("{} files", commas(n as u64)) }
}

fn parent(path: &str) -> &str {
    match path.rfind('/') {
        Some(0) => "/",
        Some(i) => &path[..i],
        None => path,
    }
}

#[derive(Default)]
struct AppSum<'a> {
    ops: [u64; 7],
    files: HashSet<&'a str>,
    read: HashSet<&'a str>,
    changed: HashSet<&'a str>,
    dirs: HashMap<&'a str, u64>,
    sensitive: u64,
    first: f64,
    last: f64,
}

fn markdown(hits: &[&Hit], rep: &Report) -> String {
    let total: u64 = hits.iter().map(|h| h.count).sum();
    let files: HashSet<&str> = hits.iter().map(|h| h.path.as_str()).collect();
    let mut apps: HashMap<&str, AppSum> = HashMap::new();
    for h in hits {
        let a = apps.entry(&h.app).or_insert_with(|| AppSum { first: f64::MAX, ..Default::default() });
        a.ops[h.op.index()] += h.count;
        a.files.insert(&h.path);
        if is_read(h.op) {
            a.read.insert(&h.path);
        } else {
            a.changed.insert(&h.path);
            *a.dirs.entry(parent(&h.path)).or_default() += h.count;
        }
        if h.sensitive.is_some() {
            a.sensitive += h.count;
        }
        a.first = a.first.min(h.first);
        a.last = a.last.max(h.last);
    }
    let mut apps: Vec<_> = apps.into_iter().collect();
    apps.sort_by(|x, y| y.1.ops.iter().sum::<u64>().cmp(&x.1.ops.iter().sum()).then(x.0.cmp(y.0)));
    let first = hits.iter().map(|h| h.first).fold(f64::MAX, f64::min);
    let last = hits.iter().map(|h| h.last).fold(0.0, f64::max);

    let mut o = String::new();
    let title = if rep.scope.is_empty() { "file activity".to_string() } else { rep.scope.clone() };
    let _ = writeln!(o, "# filemag report: {}\n", cell(&title));
    if hits.is_empty() {
        let _ = writeln!(o, "{}: nothing recorded.", rep.range);
        return o;
    }
    let _ = writeln!(
        o,
        "{} ({} → {}) · {} events · {} · {}\n",
        rep.range,
        when(first),
        when(last),
        commas(total),
        if apps.len() == 1 { "1 app".to_string() } else { format!("{} apps", apps.len()) },
        files_n(files.len())
    );
    o += "Recorded on this Mac by filemag from the macOS Endpoint Security event stream. System \
          daemons, library loads and each app's own data folder are left out. Each row groups \
          the same app, action and file; `count` is how many times it happened.\n";

    // ── Summary
    o += "\n## Summary\n\n";
    let sens: Vec<&&Hit> = hits.iter().filter(|h| h.sensitive.is_some()).collect();
    if sens.is_empty() {
        o += "- No sensitive files (keys, tokens, keychains, browser profiles, mail) were touched.\n";
    } else {
        let who: HashSet<&str> = sens.iter().map(|h| h.app.as_str()).collect();
        let mut who: Vec<&str> = who.into_iter().collect();
        who.sort();
        let _ = writeln!(
            o,
            "- ⚠ **{} sensitive access{}** ({} total) by {}: see *Sensitive* below.",
            sens.len(),
            if sens.len() == 1 { "" } else { "es" },
            commas(sens.iter().map(|h| h.count).sum()),
            who.iter().map(|a| format!("**{a}**")).collect::<Vec<_>>().join(", ")
        );
    }
    for (name, a) in apps.iter().take(8) {
        let n = |op: Op| a.ops[op.index()];
        let mut did = vec![format!("read {}", files_n(a.read.len()))];
        let mut changes = Vec::new();
        for (op, word) in [(Op::Write, "wrote"), (Op::Create, "created"), (Op::Rename, "renamed"), (Op::Delete, "deleted"), (Op::Link, "linked")] {
            if n(op) > 0 {
                changes.push(format!("{word} {}", commas(n(op))));
            }
        }
        if changes.is_empty() {
            did.push("changed nothing".into());
        } else {
            let top = a.dirs.iter().max_by(|x, y| x.1.cmp(y.1).then(y.0.cmp(x.0))).map(|(d, _)| *d).unwrap_or("");
            did.push(format!("changed {} ({}), mostly in {}", files_n(a.changed.len()), changes.join(", "), code(&fit_left(&show(top, rep), 70))));
        }
        if a.sensitive > 0 {
            did.push(format!("{} sensitive", commas(a.sensitive)));
        }
        if let Some(c) = rep.costs.get(*name).filter(|c| !c.is_zero()) {
            did.push(format!(
                "CPU {}, disk read {}, wrote {}",
                usage::cpu_time(c.cpu_us),
                usage::bytes(c.read),
                usage::bytes(c.written)
            ));
        }
        let _ = writeln!(o, "- **{}**: {} events; {}.", cell(name), commas(a.ops.iter().sum()), did.join("; "));
    }
    if apps.len() > 8 {
        let _ = writeln!(o, "- … and {} more apps (see *Apps*).", apps.len() - 8);
    }

    // ── Sensitive
    if !sens.is_empty() {
        o += "\n## Sensitive\n\n| app | op | path | what | count | last | via |\n|---|---|---|---|--:|---|---|\n";
        let mut sens = sens.clone();
        sens.sort_by(|x, y| y.last.total_cmp(&x.last));
        for h in sens {
            let _ = writeln!(
                o,
                "| {} | {} | {} | {} | {} | {} | {} |",
                cell(&h.app),
                h.op.label(),
                code(&show(&h.path, rep)),
                cell(h.sensitive.as_deref().unwrap_or("")),
                commas(h.count),
                when(h.last),
                cell(&h.via)
            );
        }
    }

    // ── Changed files
    let changed: Vec<&&Hit> = hits.iter().filter(|h| !is_read(h.op)).collect();
    if !changed.is_empty() {
        o += "\n## Changed files\n\n| app | op | path | count | last |\n|---|---|---|--:|---|\n";
        for h in changed.iter().take(rep.max_rows) {
            let mut path = code(&show(&h.path, rep));
            if let Some(d) = &h.dest {
                path += &format!(" → {}", code(&show(d, rep)));
            }
            let _ = writeln!(o, "| {} | {} | {} | {} | {} |", cell(&h.app), h.op.label(), path, commas(h.count), when(h.last));
        }
        if changed.len() > rep.max_rows {
            let _ = writeln!(o, "\n… {} more changed files (use JSONL or CSV for all).", changed.len() - rep.max_rows);
        }
    }

    // ── Apps
    let costs = !rep.costs.is_empty();
    o += "\n## Apps\n\n| app | events | READ | WRITE | NEW | MV | DEL | LINK | LIST | files | ⚠ | first | last |";
    o += if costs { " CPU | disk read | disk written |\n" } else { "\n" };
    o += "|---|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|---|---|";
    o += if costs { "--:|--:|--:|\n" } else { "\n" };
    for (name, a) in &apps {
        let _ = write!(o, "| {} | {} |", cell(name), commas(a.ops.iter().sum()));
        for op in Op::ALL {
            let _ = write!(o, " {} |", commas(a.ops[op.index()]));
        }
        let _ = write!(o, " {} | {} | {} | {} |", commas(a.files.len() as u64), commas(a.sensitive), when(a.first), when(a.last));
        if costs {
            let c = rep.costs.get(*name).copied().unwrap_or_default();
            let _ = write!(o, " {} | {} | {} |", usage::cpu_time(c.cpu_us), usage::bytes(c.read), usage::bytes(c.written));
        }
        o.push('\n');
    }

    // ── Folders
    let mut dirs: HashMap<&str, (u64, HashMap<&str, u64>)> = HashMap::new();
    for h in hits {
        let d = dirs.entry(parent(&h.path)).or_default();
        d.0 += h.count;
        *d.1.entry(&h.app).or_default() += h.count;
    }
    let mut dirs: Vec<_> = dirs.into_iter().collect();
    dirs.sort_by(|x, y| y.1 .0.cmp(&x.1 .0).then(x.0.cmp(y.0)));
    o += "\n## Busiest folders\n\n| folder | events | apps |\n|---|--:|---|\n";
    for (dir, (n, by)) in dirs.iter().take(15) {
        let mut by: Vec<_> = by.iter().collect();
        by.sort_by(|x, y| y.1.cmp(x.1).then(x.0.cmp(y.0)));
        let who: Vec<String> = by.iter().take(4).map(|(a, c)| format!("{} ×{}", cell(a), commas(**c))).collect();
        let _ = writeln!(o, "| {} | {} | {} |", code(&show(dir, rep)), commas(*n), who.join(", "));
    }

    // ── Events
    let _ = writeln!(o, "\n## Events\n\n{} rows, oldest first.\n", commas(hits.len() as u64));
    o += "| first | app | op | path | count | via |\n|---|---|---|---|--:|---|\n";
    for h in hits.iter().take(rep.max_rows) {
        let mut path = code(&show(&h.path, rep));
        if let Some(d) = &h.dest {
            path += &format!(" → {}", code(&show(d, rep)));
        }
        if let Some(s) = &h.sensitive {
            path += &format!(" ⚠ {}", cell(s));
        }
        let _ = writeln!(o, "| {} | {} | {} | {} | {} | {} |", when(h.first), cell(&h.app), h.op.label(), path, commas(h.count), cell(&h.via));
    }
    if hits.len() > rep.max_rows {
        let _ = writeln!(o, "\n… {} more rows (raise --limit, or use JSONL or CSV for all).", commas((hits.len() - rep.max_rows) as u64));
    }

    o += "\n## How to read this\n\n\
- **app**: the app responsible: the nearest coding agent (Claude Code, Codex, Cursor…), else the \
`.app` bundle, else the command typed in a terminal, else the process.\n\
- **via**: the process chain from that app down to the process that touched the file.\n\
- **op**: READ (opened to read), WRITE (opened to write), NEW (created), MV (renamed, `→` new \
name), DEL (deleted), LINK (hard link), LIST (listed a folder).\n\
- **count**: how many times the same app did the same thing to the same file in that period.\n\
- **⚠**: a sensitive path (keys, tokens, keychains, browser profiles, mail, `.env`), not counting \
the app that owns it.\n\
- **CPU, disk read, disk written**: what the app's processes used over the whole period (CPU \
time, bytes from and to disk), sampled once a second; not split per file.\n\
- Times are local.\n";
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(app: &str, op: Op, path: &str, count: u64, first: f64, sensitive: Option<&str>) -> Hit {
        Hit {
            app: app.into(),
            op,
            path: path.into(),
            dest: None,
            via: "zsh → cat".into(),
            sensitive: sensitive.map(str::to_string),
            count,
            first,
            last: first + 5.0,
        }
    }

    fn sample() -> Vec<Hit> {
        vec![
            hit("Claude Code", Op::Write, "/Users/me/p/src/main.rs", 3, 2000.0, None),
            hit("Claude Code", Op::Read, "/Users/me/p/a|b.rs", 1, 1000.0, None),
            hit("python3", Op::Read, "/Users/me/.ssh/id_ed25519", 2, 1500.0, Some("ssh keys")),
        ]
    }

    fn rep() -> Report {
        Report {
            scope: String::new(),
            range: "last 1h".into(),
            home: "/Users/me".into(),
            full_paths: false,
            max_rows: 500,
            costs: HashMap::new(),
        }
    }

    #[test]
    fn markdown_has_summary_and_hides_home() {
        let md = render(&sample(), Format::Markdown, &rep());
        assert!(md.starts_with("# filemag report: file activity"));
        assert!(md.contains("⚠ **1 sensitive access** (2 total) by **python3**"));
        assert!(md.contains("- **Claude Code**: 4 events; read 1 file; changed 1 file (wrote 3), mostly in `~/p/src`."));
        assert!(md.contains("`~/p/a\\|b.rs`"));
        assert!(!md.contains("/Users/me"));
        // Events oldest first.
        let events = &md[md.find("## Events").unwrap()..];
        let a = events.find("| READ | `~/p/a").unwrap();
        let b = events.find("| READ | `~/.ssh").unwrap();
        assert!(a < b);
    }

    #[test]
    fn jsonl_and_csv_rows() {
        let j = render(&sample(), Format::Jsonl, &rep());
        let first: serde_json::Value = serde_json::from_str(j.lines().next().unwrap()).unwrap();
        assert_eq!(first["path"], "~/p/a|b.rs");
        assert!(j.starts_with(r#"{"first":""#));
        assert_eq!(first["op"], "READ");
        assert_eq!(j.lines().count(), 3);

        let c = render(&sample(), Format::Csv, &Report { full_paths: true, ..rep() });
        let lines: Vec<&str> = c.lines().collect();
        assert_eq!(lines[0], "first,last,app,op,path,dest,via,count,sensitive");
        assert!(lines[2].contains(",python3,READ,/Users/me/.ssh/id_ed25519,,zsh → cat,2,ssh keys"));
        assert_eq!(csv_cell("a,\"b\""), "\"a,\"\"b\"\"\"");
    }

    #[test]
    fn formats_by_name_and_extension() {
        assert_eq!(Format::of_path("out/report.MD"), Some(Format::Markdown));
        assert_eq!(Format::of_path("x.jsonl"), Some(Format::Jsonl));
        assert_eq!(Format::of_path("x.csv"), Some(Format::Csv));
        assert_eq!(Format::of_path("x"), None);
    }
}
