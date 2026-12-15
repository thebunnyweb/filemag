//! Screen 3 (one app) and screen 4 (one folder), built from this session's events.

use std::collections::HashMap;

use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use super::view::{app_style, pad, pad_left, panel, pill, sparkline, st, DIM, FG, GREEN, READ_C, RED, SEL_BG, WRITE_C, YEL};
use super::{Shared, Ui};
use crate::event::Op;
use crate::live::folder_of;
use crate::output::{commas, shorten};
use crate::usage;

fn is_read(op: Op) -> bool {
    matches!(op, Op::Read | Op::List)
}

pub fn app_view(f: &mut Frame, area: Rect, s: &Shared, ui: &mut Ui) {
    let apps = s.live.top_apps();
    ui.app_sel = ui.app_sel.min(apps.len().saturating_sub(1));
    let Some((name, stat)) = apps.get(ui.app_sel) else {
        f.render_widget(Paragraph::new(Line::styled("  no apps yet", st(DIM))), area);
        return;
    };
    let rows: Vec<_> = s.live.rows.iter().filter(|r| &r.app == *name).collect();
    let home = &s.live.home;
    let [procs, folders, changed] =
        Layout::horizontal([Constraint::Percentage(30), Constraint::Percentage(35), Constraint::Min(0)]).areas(area);

    // How it got there.
    let mut chains: HashMap<&str, (u64, u64)> = HashMap::new();
    for r in &rows {
        let c = chains.entry(if r.via.is_empty() { "(itself)" } else { &r.via }).or_default();
        c.0 += r.count as u64;
        if r.sensitive.is_some() {
            c.1 += r.count as u64;
        }
    }
    let mut chains: Vec<_> = chains.into_iter().collect();
    chains.sort_by(|a, b| b.1 .0.cmp(&a.1 .0).then(a.0.cmp(b.0)));
    let title = format!("{} · {} events · {} files", name, commas(stat.total()), commas(stat.files.len() as u64));
    let block = panel("Processes", &title, false);
    let inner = block.inner(procs);
    f.render_widget(block, procs);
    let w = inner.width as usize;
    let mut lines = vec![Line::from(Span::styled(name.to_string(), app_style(name).add_modifier(Modifier::BOLD)))];
    // What it cost: CPU now and in total, disk, and a minute of CPU.
    if let Some(c) = s.live.costs.get(*name) {
        lines.push(Line::from(vec![
            Span::styled("cpu ", st(DIM)),
            Span::styled(format!("{:.0}%", c.cpu_now()), st(FG)),
            Span::styled(format!(" now · {} total", usage::cpu_time(c.total.cpu_us)), st(DIM)),
        ]));
        lines.push(Line::from(vec![
            Span::styled("disk ", st(DIM)),
            Span::styled(format!("read {}", usage::bytes(c.total.read)), st(READ_C)),
            Span::styled(" · ", st(DIM)),
            Span::styled(format!("wrote {}", usage::bytes(c.total.written)), st(WRITE_C)),
        ]));
        let spark: Vec<u32> = c.cpu.last(w.min(60)).collect();
        lines.push(Line::from(sparkline(&spark, YEL)));
    }
    for (via, (n, sens)) in chains.iter().take(inner.height as usize) {
        let mut spans = vec![
            Span::styled(pad(&format!("└ {via}"), w.saturating_sub(9)), st(FG)),
            Span::styled(format!("{:>7}", commas(*n)), st(DIM)),
        ];
        if *sens > 0 {
            spans.push(Span::styled(" ⚠", st(RED)));
        }
        lines.push(Line::from(spans));
    }
    f.render_widget(Paragraph::new(lines), inner);

    // Folders: reads ■ writes ■.
    let mut dirs: HashMap<String, (u64, u64, bool)> = HashMap::new();
    for r in &rows {
        let d = dirs.entry(folder_of(&r.path, r.op, home)).or_default();
        if is_read(r.op) { d.0 += r.count as u64 } else { d.1 += r.count as u64 }
        d.2 |= r.sensitive.is_some();
    }
    let mut dirs: Vec<_> = dirs.into_iter().collect();
    dirs.sort_by(|a, b| (b.1 .0 + b.1 .1).cmp(&(a.1 .0 + a.1 .1)).then(a.0.cmp(&b.0)));
    let block = panel("Folders", "reads ■ writes ■", false);
    let inner = block.inner(folders);
    f.render_widget(block, folders);
    let w = inner.width as usize;
    let bar_w = (w / 3).max(4);
    let max = dirs.first().map(|(_, d)| d.0 + d.1).unwrap_or(1).max(1);
    let mut lines = Vec::new();
    for (dir, (r, wr, sens)) in dirs.iter().take(inner.height as usize) {
        let rl = ((*r as f64 / max as f64) * bar_w as f64).ceil() as usize;
        let wl = ((*wr as f64 / max as f64) * bar_w as f64).ceil() as usize;
        lines.push(Line::from(vec![
            Span::styled(pad_left(dir, w.saturating_sub(bar_w + 1)) + " ", st(if *sens { RED } else { FG })),
            Span::styled("█".repeat(rl.min(bar_w)), st(READ_C)),
            Span::styled("█".repeat(wl.min(bar_w.saturating_sub(rl))), st(WRITE_C)),
        ]));
    }
    f.render_widget(Paragraph::new(lines), inner);

    // What it changed, then what was sensitive.
    let block = panel("Changed files", "write · new · mv · del", false);
    let inner = block.inner(changed);
    f.render_widget(block, changed);
    let w = inner.width as usize;
    let mut lines = Vec::new();
    for r in rows.iter().rev().filter(|r| !is_read(r.op)).take(inner.height as usize / 2 + 2) {
        let mut path = shorten(&r.path, home);
        if let Some(d) = &r.dest {
            path = format!("{path} → {}", shorten(d, home));
        }
        let n = if r.count > 1 { format!(" ×{}", r.count) } else { String::new() };
        lines.push(Line::from(vec![
            pill(r.op),
            Span::raw(" "),
            Span::styled(pad_left(&path, w.saturating_sub(7 + n.len())), st(FG)),
            Span::styled(n, st(DIM)),
        ]));
    }
    if lines.is_empty() {
        lines.push(Line::styled("read-only so far", st(GREEN)));
    }
    let sens: Vec<_> = rows.iter().filter(|r| r.sensitive.is_some()).collect();
    if !sens.is_empty() {
        lines.push(Line::raw(""));
        lines.push(Line::styled("sensitive:", st(RED)));
        for r in sens.iter().rev() {
            lines.push(Line::styled(
                pad_left(&format!("{}  ⚠ {}", shorten(&r.path, home), r.sensitive.unwrap_or("")), w),
                st(RED),
            ));
        }
    }
    f.render_widget(Paragraph::new(lines), inner);
}

pub fn folder_view(f: &mut Frame, area: Rect, s: &Shared, ui: &mut Ui) {
    let folders = s.live.top_folders();
    ui.folder_sel = ui.folder_sel.min(folders.len().saturating_sub(1));
    let [list, detail] = Layout::horizontal([Constraint::Percentage(38), Constraint::Min(0)]).areas(area);

    let block = panel("Folders", "↑↓ pick", false);
    let inner = block.inner(list);
    f.render_widget(block, list);
    let w = inner.width as usize;
    let rows_room = inner.height as usize;
    let start = ui.folder_sel.saturating_sub(rows_room.saturating_sub(1));
    let mut lines = Vec::new();
    for (i, (dir, fs)) in folders.iter().enumerate().skip(start).take(rows_room) {
        let mut line = Line::from(vec![
            Span::styled(pad_left(dir, w.saturating_sub(8)), st(if fs.sensitive { RED } else { FG })),
            Span::styled(format!("{:>8}", commas(fs.total)), st(DIM)),
        ]);
        if i == ui.folder_sel {
            line = line.style(Style::new().bg(SEL_BG));
        }
        lines.push(line);
    }
    f.render_widget(Paragraph::new(lines), inner);

    let Some((dir, fs)) = folders.get(ui.folder_sel) else { return };
    let home = &s.live.home;
    let rows: Vec<_> = s.live.rows.iter().filter(|r| &folder_of(&r.path, r.op, home) == *dir).collect();
    struct Who {
        files: usize,
        reads: u64,
        writes: u64,
        flagged: u64,
        first: String,
        last: String,
    }
    let mut by: HashMap<&str, (Who, std::collections::HashSet<&str>)> = HashMap::new();
    for r in &rows {
        let (w, files) = by.entry(&r.app).or_insert_with(|| {
            (Who { files: 0, reads: 0, writes: 0, flagged: 0, first: r.time.clone(), last: r.time.clone() }, Default::default())
        });
        files.insert(&r.path);
        w.files = files.len();
        if is_read(r.op) { w.reads += r.count as u64 } else { w.writes += r.count as u64 }
        if r.sensitive.is_some() {
            w.flagged += r.count as u64;
        }
        w.last.clone_from(&r.time);
    }
    let mut by: Vec<_> = by.into_iter().collect();
    by.sort_by(|a, b| b.1 .0.flagged.cmp(&a.1 .0.flagged).then((b.1 .0.reads + b.1 .0.writes).cmp(&(a.1 .0.reads + a.1 .0.writes))));

    let note = format!("{} · {} events", dir, commas(fs.total));
    let block = panel("Who touched it", &note, fs.sensitive);
    let inner = block.inner(detail);
    f.render_widget(block, detail);
    let mut lines = vec![Line::styled(
        format!("{}{:>6}{:>8}{:>8}  {:<9}{:<9}{}", pad("app", 20), "files", "reads", "writes", "first", "last", "verdict"),
        st(DIM),
    )];
    for (app, (w, _)) in &by {
        let verdict = if w.flagged > 0 {
            Span::styled(format!("flagged ×{}", w.flagged), st(RED).add_modifier(Modifier::BOLD))
        } else {
            Span::styled("·", st(DIM))
        };
        lines.push(Line::from(vec![
            Span::styled(pad(app, 20), app_style(app)),
            Span::styled(format!("{:>6}{:>8}{:>8}  ", w.files, commas(w.reads), commas(w.writes)), st(FG)),
            Span::styled(format!("{:<9}{:<9}", w.first.get(..8).unwrap_or(""), w.last.get(..8).unwrap_or("")), st(DIM)),
            verdict,
        ]));
    }
    lines.push(Line::raw(""));
    lines.push(Line::styled("latest", st(DIM)));
    let room = (inner.height as usize).saturating_sub(lines.len());
    for r in rows.iter().rev().take(room) {
        let name = r.path.rsplit('/').next().unwrap_or(&r.path);
        lines.push(Line::from(vec![
            Span::styled(format!("{} ", r.time.get(..8).unwrap_or("")), st(DIM)),
            pill(r.op),
            Span::raw(" "),
            Span::styled(pad(name, 30) + " ", st(if r.sensitive.is_some() { RED } else { FG })),
            Span::styled(r.app.clone(), app_style(&r.app)),
        ]));
    }
    f.render_widget(Paragraph::new(lines), inner);
}
