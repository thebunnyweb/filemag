//! Small system calls: terminal size, clock, users. Process info, CPU and
//! disk use come from the per-OS module (`sys_macos.rs`, `sys_linux.rs`).

use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(target_os = "linux")]
#[path = "sys_linux.rs"]
mod os;
#[cfg(target_os = "macos")]
#[path = "sys_macos.rs"]
mod os;
pub use os::*;

/// What the live events come from, for labels.
pub const SOURCE: &str = if cfg!(target_os = "macos") { "eslogger" } else { "fanotify" };

pub fn is_root() -> bool {
    unsafe { libc::geteuid() == 0 }
}

pub fn stdout_is_tty() -> bool {
    unsafe { libc::isatty(1) == 1 }
}

pub fn term_width() -> usize {
    if let Some(w) = std::env::var("COLUMNS").ok().and_then(|c| c.parse().ok()) {
        return w;
    }
    let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
    let ok = unsafe { libc::ioctl(1, libc::TIOCGWINSZ, &mut ws) } == 0;
    if ok && ws.ws_col > 0 {
        ws.ws_col as usize
    } else {
        140
    }
}

/// Home folder of the person who ran filemag, even under sudo.
pub fn user_home() -> String {
    if let Some(h) = std::env::var("SUDO_USER").ok().and_then(|u| home_of(&u)) {
        return h;
    }
    std::env::var("HOME").unwrap_or_else(|_| "/".into())
}

/// A user's home folder from the password database.
pub fn home_of(user: &str) -> Option<String> {
    let name = std::ffi::CString::new(user).ok()?;
    let pw = unsafe { libc::getpwnam(name.as_ptr()) };
    if pw.is_null() {
        return None;
    }
    let dir = unsafe { std::ffi::CStr::from_ptr((*pw).pw_dir) }.to_string_lossy().into_owned();
    std::path::Path::new(&dir).is_dir().then_some(dir)
}

/// Local wall-clock time as "HH:MM:SS.mmm".
pub fn local_clock() -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    clock(now.as_secs() as libc::time_t, now.subsec_millis())
}

/// Seconds since the epoch as local HH:MM:SS.mmm.
pub fn local_clock_of_epoch(epoch: f64) -> String {
    let e = epoch.max(0.0);
    clock(e as libc::time_t, ((e.fract()) * 1000.0) as u32)
}

/// eslogger's UTC timestamp ("2026-12-13T02:54:48.655123Z") as local HH:MM:SS.mmm.
pub fn local_clock_of(utc: &str) -> Option<String> {
    let (secs, ms) = parse_utc(utc)?;
    Some(clock(secs, ms))
}

/// eslogger's UTC timestamp as seconds since the epoch.
pub fn epoch_of(utc: &str) -> Option<f64> {
    let (secs, ms) = parse_utc(utc)?;
    Some(secs as f64 + ms as f64 / 1000.0)
}

pub fn epoch_now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs_f64()
}

fn parse_utc(utc: &str) -> Option<(libc::time_t, u32)> {
    let num = |r: std::ops::Range<usize>| utc.get(r)?.parse::<i32>().ok();
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = num(0..4)? - 1900;
    tm.tm_mon = num(5..7)? - 1;
    tm.tm_mday = num(8..10)?;
    tm.tm_hour = num(11..13)?;
    tm.tm_min = num(14..16)?;
    tm.tm_sec = num(17..19)?;
    let ms = num(20..23).unwrap_or(0) as u32;
    Some((unsafe { libc::timegm(&mut tm) }, ms))
}

/// "21:54" if `epoch` is today (local time), else "Dec 13 21:54".
pub fn short_when(epoch: f64) -> String {
    let tm = local_tm(epoch as libc::time_t);
    let today = local_tm(epoch_now() as libc::time_t);
    let hm = format!("{:02}:{:02}", tm.tm_hour, tm.tm_min);
    if (tm.tm_year, tm.tm_yday) == (today.tm_year, today.tm_yday) {
        return hm;
    }
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    format!("{} {} {hm}", MONTHS[tm.tm_mon.clamp(0, 11) as usize], tm.tm_mday)
}

/// "2026-12-14T21:55:03+01:00" in local time.
pub fn iso_local(epoch: f64) -> String {
    let tm = local_tm(epoch as libc::time_t);
    let off = tm.tm_gmtoff / 60;
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}{}{:02}:{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec,
        if off < 0 { '-' } else { '+' },
        off.abs() / 60,
        off.abs() % 60
    )
}

/// "20261214-215503", for file names.
pub fn stamp_local(epoch: f64) -> String {
    let tm = local_tm(epoch as libc::time_t);
    format!("{:04}{:02}{:02}-{:02}{:02}{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec)
}

fn local_tm(secs: libc::time_t) -> libc::tm {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&secs, &mut tm) };
    tm
}

fn clock(secs: libc::time_t, ms: u32) -> String {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&secs, &mut tm) };
    format!("{:02}:{:02}:{:02}.{:03}", tm.tm_hour, tm.tm_min, tm.tm_sec, ms)
}

/// Under sudo, hand files and folders filemag created back to the real user,
/// so they can read and delete them without root.
pub fn give_to_sudo_user(paths: &[std::path::PathBuf]) {
    let id = |k: &str| std::env::var(k).ok().and_then(|v| v.parse::<u32>().ok());
    let (Some(uid), Some(gid)) = (id("SUDO_UID"), id("SUDO_GID")) else { return };
    for p in paths {
        let _ = std::os::unix::fs::chown(p, Some(uid), Some(gid));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_times() {
        assert_eq!(epoch_of("1970-01-01T00:01:05.250000Z"), Some(65.25));
        assert_eq!(epoch_of("2026-12-14T02:54:25.021321344Z").map(|e| e as i64), Some(1797216865));
        assert_eq!(epoch_of("garbage"), None);
    }

    #[test]
    fn own_process_info() {
        let me = std::process::id() as i32;
        assert!(proc_path(me).is_some());
        assert!(proc_ppid(me).unwrap_or(0) > 0);
        assert!(!proc_args(me).is_empty());
        // Linux counts CPU time in 10 ms ticks, so work until one shows.
        let start = std::time::Instant::now();
        let (mut cpu, mut rss) = (0, 0);
        while cpu == 0 && start.elapsed().as_secs() < 5 {
            (cpu, rss) = task_usage(me).expect("task info");
        }
        assert!(cpu > 0 && rss > 0);
        assert_eq!(local_clock().len(), 12);
    }
}
