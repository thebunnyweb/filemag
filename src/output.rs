//! Formatting: one coloured line per event, the stats line, and the summary.

use std::collections::HashMap;

use crate::engine::Shown;
use crate::event::Op;
use crate::usage::{self, Cost};

const R: &str = "\x1b[0m";
const DIM: &str = "\x1b[2m";
const BOLD: &str = "\x1b[1m";
const RED: &str = "\x1b[38;5;203m";

fn fg(n: u8) -> String {
    format!("\x1b[38;5;{n}m")
}

pub fn app_color(app: &str) -> u8 {
    match app {
        "Claude Code" | "Claude" => 173,
        "Cursor" | "Cursor Agent" => 75,
        "Codex" => 252,
        "Google Chrome" => 114,
        _ => {
            const PALETTE: [u8; 9] = [117, 150, 179, 177, 80, 210, 147, 186, 109];
            let h = app.bytes().fold(5381u32, |h, b| h.wrapping_mul(33) ^ b as u32);
            PALETTE[h as usize % PALETTE.len()]
        }
    }
}

pub fn op_color(op: Op) -> u8 {
    match op {
        Op::Read => 75,
        Op::Write => 215,
        Op::Create => 114,
        Op::Rename => 177,
        Op::Delete => 203,
        Op::Link => 186,
        Op::List => 244,
    }
}

/// Cut the end off: "Google Chrome Helper" -> "Google Chrome H…".
pub fn fit(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        return s.to_string();
    }
    let mut out: String = s.chars().take(n.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Cut the start off, keeping the file name: "…/src/main.rs".
pub fn fit_left(s: &str, n: usize) -> String {
    let len = s.chars().count();
    if len <= n {
        return s.to_string();
    }
    let tail: String = s.chars().skip(len - n.saturating_sub(1)).collect();
    format!("…{tail}")
}

pub fn shorten(path: &str, home: &str) -> String {
    match path.strip_prefix(home) {
        Some(rest) if home.len() > 1 && (rest.is_empty() || rest.starts_with('/')) => format!("~{rest}"),
        _ => path.to_string(),
    }
}

/// 1234567 -> "1,234,567"
pub fn commas(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub struct Printer {
    pub color: bool,
    pub width: usize,
    pub home: String,
}

const APP_W: usize = 16;
const VIA_W: usize = 20;
const FIXED_W: usize = 12 + 2 + APP_W + 2 + VIA_W + 2 + 5 + 2;

impl Printer {
    pub fn line(&self, time: &str, s: &Shown) -> String {
        let app = fit(&s.attr.app, APP_W);
        let via = fit(&s.attr.via.join(" → "), VIA_W);
        let mut path = shorten(&s.path, &self.home);
        if let Some(d) = &s.dest {
            path = format!("{path} → {}", shorten(d, &self.home));
        }
        let tail = s.sensitive.map(|l| format!("  ⚠ {l}")).unwrap_or_default();
        let room = self.width.saturating_sub(FIXED_W + tail.chars().count()).max(24);
        let path = fit_left(&path, room);
        let op = s.op.label();
        if !self.color {
            return format!("{time:<12}  {app:<APP_W$}  {via:<VIA_W$}  {op:<5}  {path}{tail}");
        }
        let path_color = if s.sensitive.is_some() { RED } else { "" };
        format!(
            "{DIM}{time:<12}{R}  {}{app:<APP_W$}{R}  {DIM}{via:<VIA_W$}{R}  {}{op:<5}{R}  {path_color}{path}{R}{RED}{BOLD}{tail}{R}",
            fg(app_color(&s.attr.app)),
            fg(op_color(s.op)),
        )
    }

    pub fn dim(&self, s: &str) -> String {
        if self.color { format!("{DIM}{s}{R}") } else { s.to_string() }
    }

    pub fn bold(&self, s: &str) -> String {
        if self.color { format!("{BOLD}{s}{R}") } else { s.to_string() }
    }

    pub fn red(&self, s: &str) -> String {
        if self.color { format!("{RED}{s}{R}") } else { s.to_string() }
    }

    /// Any 256-color.
    pub fn paint(&self, color: u8, s: &str) -> String {
        if self.color { format!("{}{s}{R}", fg(color)) } else { s.to_string() }
    }

    pub fn app(&self, name: &str, padded: &str) -> String {
        if self.color { format!("{}{padded}{R}", fg(app_color(name))) } else { padded.to_string() }
    }
}

/// Counters for the end-of-run summary.
#[derive(Default)]
pub struct Totals {
    pub lines: u64,
    pub parsed: u64,
    pub shown: u64,
    pub repeats: u64,
    pub noise: u64,
    pub proc_events: u64,
    pub skipped: u64,
    pub own: u64,
    pub errors: u64,
    pub first_error: Option<String>,
    pub parse_ns: u64,
    pub apps: HashMap<String, AppTotals>,
    pub folders: HashMap<String, u64>,
    /// First line of each distinct sensitive access, and how often it happened.
    pub sensitive: Vec<(String, u64)>,
    sensitive_at: HashMap<(String, Op, String), usize>,
    /// Usage samples seen, the seconds they cover, and what they credited.
    pub samples: u64,
    pub sampled_secs: f64,
    pub costs: HashMap<String, Cost>,
    pub own_cost: Cost,
}

#[derive(Default, Clone)]
pub struct AppTotals {
    pub ops: [u64; 7],
    pub sensitive: u64,
}

impl AppTotals {
    pub fn total(&self) -> u64 {
        self.ops.iter().sum()
    }
}

impl Totals {
    /// Count a sensitive access; the first of each app+op+path keeps its line.
    pub fn add_sensitive(&mut self, s: &Shown, line: impl FnOnce() -> String) {
        let key = (s.attr.app.clone(), s.op, s.path.clone());
        if let Some(&i) = self.sensitive_at.get(&key) {
            self.sensitive[i].1 += 1;
        } else if self.sensitive.len() < 500 {
            self.sensitive_at.insert(key, self.sensitive.len());
            self.sensitive.push((line(), 1));
        }
    }

    pub fn count(&mut self, s: &Shown, home: &str) {
        let a = self.apps.entry(s.attr.app.clone()).or_default();
        a.ops[s.op.index()] += 1;
        if s.sensitive.is_some() {
            a.sensitive += 1;
        }
        let dir = match s.path.rfind('/') {
            Some(0) => "/".to_string(),
            Some(i) => shorten(&s.path[..i], home),
            None => s.path.clone(),
        };
        *self.folders.entry(dir).or_default() += 1;
    }

    pub fn summary(&self, p: &Printer, secs: f64) -> String {
        let mut o = String::new();
        let rate = self.lines as f64 / secs.max(0.001);
        let noise_pct = pct(self.noise, self.noise + self.shown + self.repeats);
        let parse_us = self.parse_ns as f64 / self.parsed.max(1) as f64 / 1000.0;
        o += &format!(
            "\n{} {:.0}s · {} events ({}/s) · shown {} · repeats folded {} · noise hidden {} ({noise_pct:.0}%) · parse {parse_us:.1}µs/event\n",
            p.bold("── filemag summary ·"),
            secs,
            commas(self.lines),
            commas(rate as u64),
            commas(self.shown),
            commas(self.repeats),
            commas(self.noise),
        );

        let mut apps: Vec<_> = self.apps.iter().collect();
        apps.sort_by(|a, b| b.1.total().cmp(&a.1.total()).then(a.0.cmp(b.0)));
        if !apps.is_empty() {
            let costs = self.samples > 0;
            let cost_head = if costs { format!("{:>9}{:>10}{:>10}", "CPU", "disk read", "written") } else { String::new() };
            o += &p.dim(&format!(
                "\n{:<22}{:>9}{:>8}{:>8}{:>7}{:>6}{:>6}{:>6}{:>7}{:>4}{cost_head}\n",
                "app", "total", "READ", "WRITE", "NEW", "MV", "DEL", "LINK", "LIST", "⚠"
            ));
            for (name, t) in apps.iter().take(15) {
                let padded = format!("{:<22}", fit(name, 21));
                let warn = if t.sensitive > 0 { p.red(&format!("{:>4}", t.sensitive)) } else { format!("{:>4}", "") };
                let cost = match (costs, self.costs.get(*name)) {
                    (false, _) => String::new(),
                    (true, None) => format!("{:>9}{:>10}{:>10}", "–", "–", "–"),
                    (true, Some(c)) => format!(
                        "{:>9}{:>10}{:>10}",
                        usage::cpu_time(c.cpu_us),
                        usage::bytes(c.read),
                        usage::bytes(c.written)
                    ),
                };
                o += &format!(
                    "{}{:>9}{:>8}{:>8}{:>7}{:>6}{:>6}{:>6}{:>7}{warn}{cost}\n",
                    p.app(name, &padded),
                    commas(t.total()),
                    commas(t.ops[0]),
                    commas(t.ops[1]),
                    commas(t.ops[2]),
                    commas(t.ops[3]),
                    commas(t.ops[4]),
                    commas(t.ops[5]),
                    commas(t.ops[6]),
                );
            }
            if apps.len() > 15 {
                o += &p.dim(&format!("… {} more apps\n", apps.len() - 15));
            }
        }
        if self.samples > 0 && self.sampled_secs > 0.0 && !self.own_cost.is_zero() {
            o += &p.dim(&format!(
                "filemag's own cost: {:.1}% CPU on average ({} over {:.0}s), {} written\n",
                self.own_cost.cpu_pct(self.sampled_secs),
                usage::cpu_time(self.own_cost.cpu_us),
                self.sampled_secs,
                usage::bytes(self.own_cost.written),
            ));
        }

        let mut folders: Vec<_> = self.folders.iter().collect();
        folders.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
        if !folders.is_empty() {
            o += &p.dim("\ntop folders\n");
            for (dir, n) in folders.iter().take(10) {
                o += &format!("  {:<60}{:>8}\n", fit_left(dir, 58), commas(**n));
            }
        }

        if !self.sensitive.is_empty() {
            let total: u64 = self.sensitive.iter().map(|(_, n)| n).sum();
            o += &p.red(&format!("\nsensitive ({} distinct, {} total)\n", self.sensitive.len(), commas(total)));
            for (l, n) in self.sensitive.iter().take(20) {
                let times = if *n > 1 { p.dim(&format!("  ×{n}")) } else { String::new() };
                o += &format!("  {l}{times}\n");
            }
            if self.sensitive.len() > 20 {
                o += &p.dim(&format!("  … {} more\n", self.sensitive.len() - 20));
            }
        }

        if self.errors > 0 {
            o += &p.red(&format!(
                "\nparse errors: {} (first: {})\n",
                self.errors,
                self.first_error.as_deref().unwrap_or("?")
            ));
        }
        o
    }
}

pub fn pct(part: u64, whole: u64) -> f64 {
    if whole == 0 { 0.0 } else { part as f64 * 100.0 / whole as f64 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers() {
        assert_eq!(commas(1234567), "1,234,567");
        assert_eq!(commas(12), "12");
        assert_eq!(fit("Google Chrome Helper", 8), "Google …");
        assert_eq!(fit_left("/a/b/c/main.rs", 9), "…/main.rs");
        assert_eq!(shorten("/Users/you/x", "/Users/you"), "~/x");
        assert_eq!(shorten("/Users/youth/x", "/Users/you"), "/Users/youth/x");
    }
}
