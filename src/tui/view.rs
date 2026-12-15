//! Drawing. Everything is plain lines of styled spans laid out by hand, so
//! columns line up like a terminal table should.

use ratatui::buffer::Buffer;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph};
use ratatui::Frame;

use super::{Screen, Shared, Source, Ui};
use crate::event::Op;
use crate::sys;
use crate::live::{AppStat, Row};
use crate::output::{app_color, commas, fit, fit_left, op_color, shorten};

pub(super) const DIM: Color = Color::Indexed(244);
pub(super) const FAINT: Color = Color::Indexed(238);
pub(super) const BORDER: Color = Color::Indexed(240);
pub(super) const HOT_BORDER: Color = Color::Indexed(88);
pub(super) const FG: Color = Color::Indexed(252);
pub(super) const RED: Color = Color::Indexed(203);
pub(super) const YEL: Color = Color::Indexed(179);
pub(super) const GREEN: Color = Color::Indexed(114);
pub(super) const ACCENT: Color = Color::Indexed(173);
pub(super) const READ_C: Color = Color::Indexed(75);
pub(super) const WRITE_C: Color = Color::Indexed(215);
pub(super) const SEL_BG: Color = Color::Indexed(236);
const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

pub(super) fn st(c: Color) -> Style {
    Style::new().fg(c)
}

pub(super) fn app_style(app: &str) -> Style {
    st(Color::Indexed(app_color(app)))
}

/// Fit to `w` columns and pad with spaces.
pub(super) fn pad(s: &str, w: usize) -> String {
    format!("{:<w$}", fit(s, w))
}

pub(super) fn pad_left(s: &str, w: usize) -> String {
    format!("{:<w$}", fit_left(s, w))
}

pub(super) fn pill(op: Op) -> Span<'static> {
    Span::styled(
        format!("{:^5}", op.label()),
        Style::new().fg(Color::Indexed(16)).bg(Color::Indexed(op_color(op))).add_modifier(Modifier::BOLD),
    )
}

pub(super) fn panel<'a>(title: &'a str, note: &'a str, hot: bool) -> Block<'a> {
    let title_style = if hot { st(RED).add_modifier(Modifier::BOLD) } else { st(FG).add_modifier(Modifier::BOLD) };
    let mut t = vec![Span::styled(format!(" {title} "), title_style)];
    if !note.is_empty() {
        t.push(Span::styled(format!("{note} "), st(DIM)));
    }
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(st(if hot { HOT_BORDER } else { BORDER }))
        .title(Line::from(t))
}

pub fn draw(f: &mut Frame, s: &Shared, ui: &mut Ui) {
    let [head, body, foot] =
        Layout::vertical([Constraint::Length(1), Constraint::Min(0), Constraint::Length(1)]).areas(f.area());
    header(f, head, s, ui);
    match ui.screen {
        Screen::Overview => overview(f, body, s, ui),
        Screen::Trace => trace(f, body, s, ui),
        Screen::App => super::detail::app_view(f, body, s, ui),
        Screen::Folders => super::detail::folder_view(f, body, s, ui),
    }
    footer(f, foot, ui);
    if ui.help {
        help(f, f.area());
    }
}

fn header(f: &mut Frame, area: Rect, s: &Shared, ui: &Ui) {
    let mut left = vec![
        Span::styled(" filemag ", Style::new().fg(Color::Indexed(16)).bg(ACCENT).add_modifier(Modifier::BOLD)),
        Span::raw(" "),
    ];
    for (scr, name) in [
        (Screen::Overview, "1 overview"),
        (Screen::Trace, "2 trace"),
        (Screen::App, "3 app"),
        (Screen::Folders, "4 folders"),
    ] {
        let style = if ui.screen == scr { Style::new().fg(FG).bg(SEL_BG) } else { st(DIM) };
        left.push(Span::styled(format!(" {name} "), style));
    }
    f.render_widget(Paragraph::new(Line::from(left)), area);

    let mut right = Vec::new();
    match (ui.source, s.done) {
        (Source::Eslogger, false) => {
            right.push(Span::styled("● ", st(GREEN)));
            right.push(Span::styled(format!("live · {}", sys::SOURCE), st(FG)));
        }
        (Source::Eslogger, true) => right.push(Span::styled(format!("■ {} stopped", sys::SOURCE), st(RED))),
        (Source::Daemon, false) => {
            right.push(Span::styled("● ", st(GREEN)));
            right.push(Span::styled("live · recorder", st(FG)));
        }
        (Source::Daemon, true) => right.push(Span::styled("■ recorder stopped", st(RED))),
        (Source::Replay, false) => {
            right.push(Span::styled("▶ ", st(GREEN)));
            right.push(Span::styled("replay", st(FG)));
        }
        (Source::Replay, true) => right.push(Span::styled("■ replay done", st(DIM))),
    }
    if ui.paused.is_some() {
        right.push(Span::styled("  ‖ paused", st(YEL)));
    }
    if ui.show_noise {
        right.push(Span::styled("  noise shown", st(YEL)));
    }
    let t = &s.pipe.totals;
    let mut stats = format!(
        "  {} ev/s · {} procs · noise hidden {}",
        commas(ui.stats.events_per_sec),
        s.pipe.engine.table.len(),
        commas(t.noise)
    );
    if let Some(c) = ui.stats.my_cpu {
        stats += &format!(" · cpu {c:.1}%");
    }
    if let Some(c) = ui.stats.es_cpu {
        stats += &format!(" · {} {c:.1}%", sys::SOURCE);
    }
    if let (Source::Daemon, Some((own, secs))) = (ui.source, s.live.own_now) {
        stats += &format!(" · recorder {:.1}%", own.cpu_pct(secs));
    }
    right.push(Span::styled(stats, st(DIM)));
    right.push(Span::styled(format!("  {} ", &crate::sys::local_clock()[..8]), st(DIM)));
    f.render_widget(Paragraph::new(Line::from(right)).alignment(Alignment::Right), area);
}

fn footer(f: &mut Frame, area: Rect, ui: &Ui) {
    if let Some((msg, at)) = &ui.notice {
        if at.elapsed().as_secs() < 5 {
            let line = Line::from(vec![Span::styled(" ✓ ", st(GREEN).add_modifier(Modifier::BOLD)), Span::styled(msg.clone(), st(FG))]);
            f.render_widget(Paragraph::new(line), area);
            return;
        }
    }
    let keys: &[(&str, &str)] = if ui.editing {
        &[("type", "filter"), ("⏎", "done"), ("esc", "clear"), ("^u", "erase")]
    } else {
        match ui.screen {
            Screen::Overview => &[
                ("1-4", "screens"),
                ("↑↓", "pick app"),
                ("⏎", "open app"),
                ("/", "filter"),
                ("s", "sensitive"),
                ("n", "noise"),
                ("space", "pause"),
                ("e", "export"),
                ("?", "help"),
                ("q", "quit"),
            ],
            Screen::Trace => &[
                ("/", "filter"),
                ("space", "pause"),
                ("↑↓ pgup/dn", "scroll"),
                ("g", "newest"),
                ("s", "sensitive"),
                ("n", "noise"),
                ("e", "export"),
                ("esc", "clear/back"),
                ("?", "help"),
                ("q", "quit"),
            ],
            Screen::App => &[
                ("↑↓ ←→", "other app"),
                ("t", "trace this app"),
                ("e", "export"),
                ("1-4", "screens"),
                ("esc", "back"),
                ("?", "help"),
                ("q", "quit"),
            ],
            Screen::Folders => &[
                ("↑↓", "pick folder"),
                ("⏎ t", "trace folder"),
                ("e", "export"),
                ("1-4", "screens"),
                ("esc", "back"),
                ("?", "help"),
                ("q", "quit"),
            ],
        }
    };
    let mut spans = vec![Span::raw(" ")];
    for (k, d) in keys {
        spans.push(Span::styled(*k, st(FG).add_modifier(Modifier::BOLD)));
        spans.push(Span::styled(format!(" {d}  "), st(DIM)));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

// ───────────────────────────── Overview ─────────────────────────────

fn overview(f: &mut Frame, area: Rect, s: &Shared, ui: &mut Ui) {
    let [top, bottom] = Layout::vertical([Constraint::Percentage(55), Constraint::Min(0)]).areas(area);
    let [apps, activity] = Layout::horizontal([Constraint::Percentage(57), Constraint::Min(0)]).areas(top);
    let [folders, sensitive] = Layout::horizontal([Constraint::Percentage(57), Constraint::Min(0)]).areas(bottom);
    top_apps(f, apps, s, ui);
    activity_panel(f, activity, s, ui);
    hot_folders(f, folders, s);
    sensitive_panel(f, sensitive, s);
}

fn top_apps(f: &mut Frame, area: Rect, s: &Shared, ui: &mut Ui) {
    let apps = s.live.top_apps();
    ui.app_sel = ui.app_sel.min(apps.len().saturating_sub(1));
    let note = format!("{} apps · reads ■ writes ■", apps.len());
    let block = panel("Top apps", &note, false);
    let inner = block.inner(area);
    f.render_widget(block, area);
    if inner.height < 2 || inner.width < 30 {
        return;
    }

    let w = inner.width as usize;
    let name_w = 18usize.min(w / 4);
    // CPU and disk columns when there are usage samples and room for them.
    let costs = !s.live.costs.is_empty() && w >= 64;
    let cost_w = if costs { 6 + 9 } else { 0 };
    let fixed = 2 + name_w + 1 + 8 + 8 + 7 + 4 + cost_w;
    let bar_w = w.saturating_sub(fixed).max(4);
    let max = apps.first().map(|(_, a)| a.total()).unwrap_or(1).max(1);

    let cost_head = if costs { format!("{:>6}{:>9}", "cpu", "disk") } else { String::new() };
    let mut lines = vec![Line::styled(
        format!(
            "  {}{}{:>8}{:>8}{:>7}{:>4}{cost_head}",
            pad("app", name_w + 1),
            pad("activity", bar_w),
            "reads",
            "writes",
            "files",
            "⚠"
        ),
        st(DIM),
    )];
    let rows = inner.height as usize - 1;
    let start = ui.app_sel.saturating_sub(rows.saturating_sub(1));
    for (i, (name, a)) in apps.iter().enumerate().skip(start).take(rows) {
        let total = a.total();
        let filled = ((total as f64 / max as f64) * bar_w as f64).ceil() as usize;
        let reads = ((a.reads() as f64 / max as f64) * bar_w as f64).round() as usize;
        let (reads, writes) = (reads.min(filled), filled.saturating_sub(reads.min(filled)));
        let warn = if a.sensitive > 0 {
            Span::styled(format!("{:>4}", a.sensitive), st(RED).add_modifier(Modifier::BOLD))
        } else {
            Span::styled(format!("{:>4}", "·"), st(FAINT))
        };
        let mut line = Line::from(vec![
            Span::styled("◆ ", app_style(name)),
            Span::styled(pad(name, name_w), app_style(name)),
            Span::raw(" "),
            Span::styled("█".repeat(reads), st(READ_C)),
            Span::styled("█".repeat(writes), st(WRITE_C)),
            Span::styled("░".repeat(bar_w.saturating_sub(reads + writes)), st(FAINT)),
            Span::styled(format!("{:>8}", commas(a.reads())), st(FG)),
            Span::styled(format!("{:>8}", commas(a.writes())), st(if a.writes() > 0 { WRITE_C } else { DIM })),
            Span::styled(format!("{:>7}", commas(a.files.len() as u64)), st(DIM)),
            warn,
        ]);
        if costs {
            line.spans.extend(cost_spans(s.live.costs.get(*name)));
        }
        if i == ui.app_sel && ui.screen == Screen::Overview {
            line = line.style(Style::new().bg(SEL_BG));
        }
        lines.push(line);
    }
    if apps.is_empty() {
        lines.push(Line::styled("  waiting for file events…", st(DIM)));
    }
    f.render_widget(Paragraph::new(lines), inner);
}

/// "cpu" (now, % of one core) and "disk" (read + written since start).
pub(super) fn cost_spans(c: Option<&crate::live::AppCost>) -> [Span<'static>; 2] {
    let Some(c) = c else {
        return [Span::styled(format!("{:>6}", "·"), st(FAINT)), Span::styled(format!("{:>9}", "·"), st(FAINT))];
    };
    let cpu = c.cpu_now();
    let cpu_s = if cpu >= 0.05 { format!("{cpu:>5.0}%") } else { format!("{:>6}", "·") };
    let cpu_c = if cpu >= 80.0 { RED } else if cpu >= 20.0 { YEL } else if cpu >= 0.05 { FG } else { FAINT };
    let disk = c.total.disk();
    let disk_c = if c.disk_now() > 0.0 { WRITE_C } else if disk > 0 { DIM } else { FAINT };
    let disk_s = if disk > 0 { crate::usage::bytes(disk) } else { "·".into() };
    [Span::styled(cpu_s, st(cpu_c)), Span::styled(format!("{disk_s:>9}"), st(disk_c))]
}

pub(super) fn sparkline(values: &[u32], color: Color) -> Vec<Span<'static>> {
    let max = values.iter().copied().max().unwrap_or(0).max(1) as f64;
    values
        .iter()
        .map(|&v| {
            if v == 0 {
                Span::styled("▁", st(FAINT))
            } else {
                let level = ((v as f64 / max) * 7.0).round() as usize;
                Span::styled(BARS[level.min(7)].to_string(), st(color))
            }
        })
        .collect()
}

fn activity_panel(f: &mut Frame, area: Rect, s: &Shared, ui: &Ui) {
    let inner_w = area.width.saturating_sub(2) as usize;
    let label_w = 11usize;
    let num_w = 7usize;
    let spark_w = inner_w.saturating_sub(label_w + num_w + 1).max(1);
    let live = ui.source != Source::Replay;
    let note = if live { format!("events/s · last {spark_w}s") } else { format!("events · last {spark_w}s of recording") };
    let block = panel("Activity", &note, false);
    let inner = block.inner(area);
    f.render_widget(block, area);
    if inner.height == 0 {
        return;
    }

    // Busiest apps over the visible window, not all time.
    let mut recent: Vec<(&String, &AppStat, u64)> = s
        .live
        .apps
        .iter()
        .map(|(n, a)| (n, a, a.history.last(spark_w).map(u64::from).sum::<u64>()))
        .filter(|(_, _, n)| *n > 0)
        .collect();
    recent.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(b.0)));
    let room = (inner.height as usize).saturating_sub(3);

    let number = |h: &crate::live::History| -> u64 {
        if live {
            h.rate() as u64
        } else {
            h.last(spark_w).map(u64::from).sum()
        }
    };
    let mut lines = Vec::new();
    for (name, a, _) in recent.iter().take(room.saturating_sub(1)) {
        let vals: Vec<u32> = a.history.last(spark_w).collect();
        let mut spans = vec![Span::styled(pad(name, label_w - 1) + " ", app_style(name))];
        spans.extend(sparkline(&vals, Color::Indexed(app_color(name))));
        spans.push(Span::styled(format!("{:>num_w$}", commas(number(&a.history))), st(FG)));
        lines.push(Line::from(spans));
    }
    let vals: Vec<u32> = s.live.all.last(spark_w).collect();
    let mut spans = vec![Span::styled(pad("all", label_w), st(DIM))];
    spans.extend(sparkline(&vals, GREEN));
    spans.push(Span::styled(format!("{:>num_w$}", commas(number(&s.live.all))), st(FG).add_modifier(Modifier::BOLD)));
    lines.push(Line::from(spans));
    lines.push(Line::raw(""));

    let ops = s.live.op_totals();
    let sum: u64 = ops.iter().sum();
    let mut spans = vec![Span::styled(pad("ops", label_w), st(DIM))];
    for op in Op::ALL {
        let n = ops[op.index()];
        if n == 0 {
            continue;
        }
        spans.push(pill(op));
        spans.push(Span::styled(format!(" {:.0}% ", n as f64 * 100.0 / sum.max(1) as f64), st(FG)));
    }
    if sum == 0 {
        spans.push(Span::styled("none yet", st(DIM)));
    }
    lines.push(Line::from(spans));
    f.render_widget(Paragraph::new(lines), inner);
}

fn hot_folders(f: &mut Frame, area: Rect, s: &Shared) {
    let block = panel("Hot folders", "who's in them", false);
    let inner = block.inner(area);
    f.render_widget(block, area);
    if inner.height < 2 {
        return;
    }
    let w = inner.width as usize;
    // "by": a bar up to bar_w long, then the busiest app's name.
    let bar_w = 12usize.min(w / 6).max(3);
    let name_w = 12usize.min(w / 6);
    let folder_w = w.saturating_sub(2 + 8 + 2 + bar_w + 1 + name_w);
    let folders = s.live.top_folders();
    let max = folders.first().map(|(_, f)| f.total).unwrap_or(1).max(1);

    let mut lines =
        vec![Line::styled(format!("  {}{:>8}  {}", pad("folder", folder_w), "events", "by"), st(DIM))];
    for (dir, fs) in folders.iter().take(inner.height as usize - 1) {
        let name_style = if fs.sensitive { st(RED) } else { st(FG) };
        let mut spans = vec![
            Span::raw("  "),
            Span::styled(pad_left(dir, folder_w), name_style),
            Span::styled(format!("{:>8}", commas(fs.total)), st(DIM)),
            Span::raw("  "),
        ];
        // A bar as long as this folder's share of the busiest one, split by app.
        let len = ((fs.total as f64 / max as f64) * bar_w as f64).ceil().max(1.0) as usize;
        let mut by: Vec<_> = fs.by_app.iter().collect();
        by.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
        let mut used = 0;
        for (i, (app, n)) in by.iter().enumerate() {
            let part = if i + 1 == by.len() {
                len - used
            } else {
                ((**n as f64 / fs.total as f64) * len as f64).round() as usize
            };
            let part = part.min(len - used);
            if part > 0 {
                spans.push(Span::styled("█".repeat(part), app_style(app)));
                used += part;
            }
            if used >= len {
                break;
            }
        }
        spans.push(Span::raw(" ".repeat(bar_w.saturating_sub(used) + 1)));
        if let Some((top, _)) = by.first() {
            spans.push(Span::styled(fit(top, name_w), st(DIM)));
        }
        lines.push(Line::from(spans));
    }
    if folders.is_empty() {
        lines.push(Line::styled("  nothing yet", st(DIM)));
    }
    f.render_widget(Paragraph::new(lines), inner);
}

fn sensitive_panel(f: &mut Frame, area: Rect, s: &Shared) {
    let rows = &s.live.sensitive;
    let note = if rows.is_empty() { String::new() } else { format!("{} · s to list", rows.len()) };
    let block = panel("⚠ Sensitive", &note, !rows.is_empty());
    let inner = block.inner(area);
    f.render_widget(block, area);
    if rows.is_empty() {
        let lines = vec![
            Line::from(vec![Span::styled("✓ ", st(GREEN)), Span::styled("nothing sensitive touched", st(FG))]),
            Line::styled("  ~/.ssh, ~/.aws, keychains, tokens, .env, browser profiles", st(DIM)),
        ];
        f.render_widget(Paragraph::new(lines), inner);
        return;
    }
    let w = inner.width as usize;
    let mut lines = Vec::new();
    for r in rows.iter().rev().take(inner.height as usize / 2) {
        let path_w = w.saturating_sub(9 + 15 + 6 + 7);
        let mut l1 = vec![
            Span::styled(format!("{} ", r.time.get(..8).unwrap_or(&r.time)), st(YEL)),
            Span::styled(pad(&r.app, 14) + " ", app_style(&r.app)),
            pill(r.op),
            Span::raw(" "),
            Span::styled(pad_left(&shorten(&r.path, &s.live.home), path_w), st(RED)),
        ];
        if r.count > 1 {
            l1.push(Span::styled(format!(" ×{}", r.count), st(YEL)));
        }
        lines.push(Line::from(l1));
        let via = if r.via.is_empty() { String::new() } else { format!("via {} · ", r.via) };
        lines.push(Line::styled(
            fit(&format!("         {via}pid {} · {}", r.pid, r.sensitive.unwrap_or("")), w),
            st(DIM),
        ));
    }
    f.render_widget(Paragraph::new(lines), inner);
}

// ───────────────────────────── Trace ─────────────────────────────

fn trace(f: &mut Frame, area: Rect, s: &Shared, ui: &mut Ui) {
    let [filter_area, table_area] = Layout::vertical([Constraint::Length(3), Constraint::Min(0)]).areas(area);

    let visible = |r: &&Row| ui.paused.is_none_or(|p| r.seq <= p) && ui.filter.matches(r);
    let matching: Vec<&Row> = s.live.rows.iter().rev().filter(visible).collect();

    // Filter box.
    let block = panel("Filter", "", ui.editing);
    let block = if ui.editing { block.border_style(st(ACCENT)) } else { block };
    let inner = block.inner(filter_area);
    f.render_widget(block, filter_area);
    let mut spans = vec![Span::styled("❯ ", st(ACCENT))];
    if ui.filter_text.is_empty() && !ui.editing {
        spans.push(Span::styled(
            "press / and type: claude  op:write,del  ~/.ssh  app:\"Google Chrome\"  is:sensitive",
            st(DIM),
        ));
    } else {
        spans.push(Span::styled(ui.filter_text.clone(), st(FG)));
        if ui.editing {
            spans.push(Span::styled("▌", st(ACCENT)));
        }
    }
    f.render_widget(Paragraph::new(Line::from(spans)), inner);
    let count = format!("{} of {} events ", commas(matching.len() as u64), commas(s.live.rows.len() as u64));
    f.render_widget(Paragraph::new(Line::styled(count, st(DIM))).alignment(Alignment::Right), inner);

    // Table.
    let note = if ui.paused.is_some() { "paused · space to resume" } else { "newest on top" };
    let mut block = panel("Events", note, false);
    let inner = block.inner(table_area);
    let rows_room = (inner.height as usize).saturating_sub(1);
    ui.page = rows_room.max(1);
    ui.scroll = ui.scroll.min(matching.len().saturating_sub(1));
    let below = matching.len().saturating_sub(ui.scroll + rows_room);
    if below > 0 {
        block = block.title_bottom(Line::styled(format!(" ▼ {} more · pgdn ", commas(below as u64)), st(DIM)));
    }
    f.render_widget(block, table_area);
    if inner.height < 2 {
        return;
    }

    let w = inner.width as usize;
    let (time_w, app_w, via_w, n_w) = (12, 16, 18, 6);
    let path_w = w.saturating_sub(time_w + 2 + app_w + 2 + via_w + 2 + 5 + 2 + n_w);
    let mut lines = vec![Line::styled(
        format!(
            "{}  {}  {}  {:<5}  {}{:>n_w$}",
            pad("time", time_w),
            pad("app", app_w),
            pad("via", via_w),
            "op",
            pad("path", path_w),
            "×"
        ),
        st(DIM),
    )];
    for r in matching.iter().skip(ui.scroll).take(rows_room) {
        let home = &s.live.home;
        let mut path = shorten(&r.path, home);
        if let Some(d) = &r.dest {
            path = format!("{path} → {}", shorten(d, home));
        }
        let tail = r.sensitive.map(|l| format!("  ⚠ {l}")).unwrap_or_default();
        let path_room = path_w.saturating_sub(tail.chars().count());
        let path_style = if r.sensitive.is_some() { st(RED) } else { st(FG) };
        let count = if r.count > 1 { format!("×{}", r.count) } else { String::new() };
        lines.push(Line::from(vec![
            Span::styled(pad(&r.time, time_w) + "  ", st(DIM)),
            Span::styled(pad(&r.app, app_w) + "  ", app_style(&r.app)),
            Span::styled(pad(&r.via, via_w) + "  ", st(DIM)),
            pill(r.op),
            Span::raw("  "),
            Span::styled(pad_left(&path, path_room), path_style),
            Span::styled(tail, st(RED).add_modifier(Modifier::BOLD)),
            Span::styled(format!("{count:>n_w$}"), st(YEL)),
        ]));
    }
    if matching.is_empty() {
        let msg = if s.live.rows.is_empty() { "  waiting for file events…" } else { "  nothing matches the filter" };
        lines.push(Line::styled(msg, st(DIM)));
    }
    f.render_widget(Paragraph::new(lines), inner);
}

// ───────────────────────────── Help ─────────────────────────────

fn help(f: &mut Frame, area: Rect) {
    let w = 66.min(area.width);
    let h = 24.min(area.height);
    let r = Rect { x: area.x + (area.width - w) / 2, y: area.y + (area.height - h) / 2, width: w, height: h };
    f.render_widget(Clear, r);
    let k = |key: &str, what: &str| {
        Line::from(vec![Span::styled(format!("  {key:<12}"), st(FG).add_modifier(Modifier::BOLD)), Span::styled(what.to_string(), st(DIM))])
    };
    let lines = vec![
        Line::raw(""),
        k("1 2 3 4 tab", "overview · trace · app · folders"),
        k("↑ ↓  j k", "pick an app or folder / scroll events"),
        k("⏎", "open the app / trace the folder"),
        k("t", "trace this app or folder"),
        k("/", "filter (live trace)"),
        k("s", "only sensitive events"),
        k("space", "pause (events keep counting)"),
        k("g", "jump to newest"),
        k("n", "show hidden noise too"),
        k("e", "export what's on screen (Markdown, clipboard)"),
        k("esc", "clear filter · resume · back"),
        k("q", "quit and print a summary"),
        Line::raw(""),
        Line::styled("  filter terms (all must match):", st(FG)),
        k("claude", "app, via or path contains it"),
        k("~/.ssh", "path under a folder"),
        k("op:w,new,del", "read write new mv del link list"),
        k("app:\"Name\"", "app name contains it"),
        k("is:sensitive", "flagged events only (or !)"),
        Line::raw(""),
        Line::styled("  any key to close", st(DIM)),
    ];
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(st(ACCENT))
        .title(Span::styled(" help ", st(ACCENT).add_modifier(Modifier::BOLD)));
    f.render_widget(Paragraph::new(lines).block(block), r);
}

// ───────────────────────────── Snapshots ─────────────────────────────

/// A rendered buffer as text with 256-color ANSI codes.
pub fn to_ansi(buf: &Buffer) -> String {
    let mut out = String::new();
    let area = buf.area;
    for y in area.top()..area.bottom() {
        let mut last: Option<Style> = None;
        for x in area.left()..area.right() {
            let cell = &buf[(x, y)];
            let style = Style::new().fg(cell.fg).bg(cell.bg).add_modifier(cell.modifier);
            if last != Some(style) {
                out += "\x1b[0m";
                if let Some(n) = color_code(cell.fg) {
                    out += &format!("\x1b[38;5;{n}m");
                }
                if let Some(n) = color_code(cell.bg) {
                    out += &format!("\x1b[48;5;{n}m");
                }
                if cell.modifier.contains(Modifier::BOLD) {
                    out += "\x1b[1m";
                }
                last = Some(style);
            }
            out += cell.symbol();
        }
        out += "\x1b[0m\n";
    }
    out
}

fn color_code(c: Color) -> Option<u8> {
    match c {
        Color::Indexed(n) => Some(n),
        Color::Black => Some(0),
        Color::Red => Some(1),
        Color::Green => Some(2),
        Color::Yellow => Some(3),
        Color::Blue => Some(4),
        Color::Magenta => Some(5),
        Color::Cyan => Some(6),
        Color::Gray => Some(7),
        Color::DarkGray => Some(8),
        Color::White => Some(15),
        _ => None,
    }
}
