//! Linux: process info, CPU and disk use, all from /proc.

use std::fs;

/// The executable behind a process ("/usr/bin/git").
pub fn proc_path(pid: i32) -> Option<String> {
    let p = fs::read_link(format!("/proc/{pid}/exe")).ok()?;
    let s = p.to_string_lossy();
    // An executable replaced on disk (an upgrade) reads "… (deleted)".
    Some(s.strip_suffix(" (deleted)").unwrap_or(&s).to_string())
}

pub fn proc_ppid(pid: i32) -> Option<i32> {
    stat_fields(pid)?.get(1)?.parse().ok()
}

/// A process's arguments, from /proc/PID/cmdline.
pub fn proc_args(pid: i32) -> Vec<String> {
    let Ok(buf) = fs::read(format!("/proc/{pid}/cmdline")) else { return Vec::new() };
    parse_cmdline(&buf)
}

/// A process's working folder.
pub fn proc_cwd(pid: i32) -> Option<String> {
    Some(fs::read_link(format!("/proc/{pid}/cwd")).ok()?.to_string_lossy().into_owned())
}

/// NUL-separated, usually with a trailing NUL.
fn parse_cmdline(buf: &[u8]) -> Vec<String> {
    let buf = buf.strip_suffix(&[0]).unwrap_or(buf);
    if buf.is_empty() {
        return Vec::new();
    }
    buf.split(|&b| b == 0).map(|s| String::from_utf8_lossy(s).into_owned()).collect()
}

/// /proc/PID/stat after the command name (which may hold spaces and
/// parentheses): [state, ppid, pgrp, …]. Field n of the man page is index n - 3.
fn stat_fields(pid: i32) -> Option<Vec<String>> {
    let s = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    parse_stat(&s)
}

fn parse_stat(s: &str) -> Option<Vec<String>> {
    let rest = &s[s.rfind(')')? + 1..];
    Some(rest.split_whitespace().map(str::to_owned).collect())
}

fn clock_ticks() -> u64 {
    static T: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *T.get_or_init(|| (unsafe { libc::sysconf(libc::_SC_CLK_TCK) }).max(1) as u64)
}

/// utime + stime, in nanoseconds.
fn cpu_ns(fields: &[String]) -> Option<u64> {
    // utime and stime are fields 14 and 15.
    let user: u64 = fields.get(11)?.parse().ok()?;
    let system: u64 = fields.get(12)?.parse().ok()?;
    Some((user + system) * 1_000_000_000 / clock_ticks())
}

/// (total CPU time in nanoseconds, resident memory in bytes) for a process.
pub fn task_usage(pid: i32) -> Option<(u64, u64)> {
    let cpu = cpu_ns(&stat_fields(pid)?)?;
    let statm = fs::read_to_string(format!("/proc/{pid}/statm")).ok()?;
    let pages: u64 = statm.split_whitespace().nth(1)?.parse().ok()?;
    let page = (unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).max(1) as u64;
    Some((cpu, pages * page))
}

/// A process's lifetime (CPU nanoseconds, disk bytes read, disk bytes written).
/// /proc/PID/io of other users' processes needs root.
pub fn pid_rusage(pid: i32) -> Option<(u64, u64, u64)> {
    let cpu = cpu_ns(&stat_fields(pid)?)?;
    let io = fs::read_to_string(format!("/proc/{pid}/io")).ok()?;
    let (read, written) = parse_io(&io)?;
    Some((cpu, read, written))
}

/// read_bytes and write_bytes: what reached the storage layer, like macOS's diskio counters.
fn parse_io(s: &str) -> Option<(u64, u64)> {
    let field = |k: &str| s.lines().find_map(|l| l.strip_prefix(k)?.trim().parse::<u64>().ok());
    Some((field("read_bytes:")?, field("write_bytes:")?))
}

/// Every running process id.
pub fn all_pids() -> Vec<i32> {
    let Ok(dir) = fs::read_dir("/proc") else { return Vec::new() };
    dir.flatten().filter_map(|e| e.file_name().to_str()?.parse::<i32>().ok()).filter(|p| *p > 0).collect()
}

/// macOS learns app names from installed bundles; Linux names apps from
/// their executables instead (see rules::linux_app).
pub fn installed_app_ids() -> Vec<(String, String)> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cmdline_layout() {
        assert_eq!(parse_cmdline(b"zsh\0-l\0"), vec!["zsh", "-l"]);
        assert_eq!(parse_cmdline(b"node\0cli.js"), vec!["node", "cli.js"]);
        assert!(parse_cmdline(b"").is_empty());
    }

    #[test]
    fn stat_with_odd_names() {
        let f = parse_stat("1234 (tmux: server) S 1 1234 1234 0 -1 4194560 1 0 0 0 7 3 0 0 20 0").unwrap();
        assert_eq!(f[0], "S");
        assert_eq!(f[1], "1");
        assert_eq!((f[11].as_str(), f[12].as_str()), ("7", "3"));
    }

    #[test]
    fn io_counters() {
        let io = "rchar: 9\nwchar: 8\nsyscr: 1\nsyscw: 1\nread_bytes: 4096\nwrite_bytes: 12288\ncancelled_write_bytes: 0\n";
        assert_eq!(parse_io(io), Some((4096, 12288)));
    }
}
