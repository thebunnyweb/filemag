//! Linux: file and process events from the kernel, as eslogger-shaped JSON lines.
//!
//! Three sources, each read by its own thread, merged into one line stream:
//!
//! - fanotify, classic mode, marked on every real filesystem: `FAN_CLOSE_NOWRITE`
//!   (READ, or LIST for a folder: it was opened only to read) and `FAN_CLOSE_WRITE`
//!   (WRITE: it was opened to write). Close events carry the open mode, which
//!   `FAN_OPEN` doesn't; the cost is that a file shows up when it's closed.
//! - fanotify, name-reporting mode (`FAN_REPORT_DFID_NAME`): `FAN_CREATE`,
//!   `FAN_DELETE` and `FAN_RENAME` (Linux 5.17+; older kernels pair
//!   `FAN_MOVED_FROM` with `FAN_MOVED_TO`).
//! - the netlink process connector: fork, exec and exit, so the engine can build
//!   the same process tree it builds from eslogger on macOS.
//!
//! The lines use the subset of eslogger's JSON that `event::Parser` reads, so
//! everything after this (engine, UI, history, recordings, the recorder's
//! socket) is the same on both systems. All of it needs root.

use std::collections::HashMap;
use std::ffi::CString;
use std::io::BufRead;
use std::os::fd::RawFd;
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::sys;

/// Filesystems with no files people work with.
const SKIP_FS: &[&str] = &[
    "proc", "sysfs", "cgroup", "cgroup2", "devpts", "devtmpfs", "mqueue", "securityfs", "pstore", "bpf",
    "tracefs", "debugfs", "configfs", "fusectl", "hugetlbfs", "autofs", "binfmt_misc", "efivarfs",
    "rpc_pipefs", "nsfs", "squashfs", "ramfs", "selinuxfs", "fuse.gvfsd-fuse", "fuse.portal",
];

/// What a process looks like in an event line.
#[derive(Clone, Default)]
struct Proc {
    ppid: i32,
    exe: String,
    /// When it exited. Its last file events are read by another thread and may
    /// come later, so it's remembered for a while.
    dead: Option<Instant>,
}

/// How long an exited process is remembered, and how many before a cleanup.
const KEEP_DEAD: Duration = Duration::from_secs(10);
const CLEAN_ABOVE: usize = 4096;

type Procs = Arc<Mutex<HashMap<i32, Proc>>>;

/// Start collecting. Returns the line stream and a note for the log
/// (which filesystems are watched).
pub fn start() -> Result<(Box<dyn BufRead + Send>, String), String> {
    if !sys::is_root() {
        return Err("watching needs root (fanotify): sudo filemag".into());
    }
    let (tx, rx) = std::sync::mpsc::sync_channel::<String>(65_536);
    let procs: Procs = Arc::new(Mutex::new(HashMap::new()));
    let mounts = mounts();

    let opens = unsafe { libc::fanotify_init(libc::FAN_CLASS_NOTIF | libc::FAN_CLOEXEC, (libc::O_RDONLY | libc::O_LARGEFILE) as u32) };
    if opens < 0 {
        return Err(format!("fanotify_init failed: {} (needs Linux 5.1+ and root)", std::io::Error::last_os_error()));
    }
    let names = unsafe {
        libc::fanotify_init(libc::FAN_CLASS_NOTIF | libc::FAN_CLOEXEC | libc::FAN_REPORT_DFID_NAME, libc::O_RDONLY as u32)
    };

    let mut watched = Vec::new();
    let mut by_fsid: HashMap<[i32; 2], RawFd> = HashMap::new();
    let mut rename_event = true;
    for (dir, fstype) in &mounts {
        let Ok(cdir) = CString::new(dir.as_str()) else { continue };
        let mfd = unsafe { libc::open(cdir.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC) };
        if mfd < 0 {
            continue;
        }
        let Some(fsid) = fsid_of(mfd) else {
            unsafe { libc::close(mfd) };
            continue;
        };
        if by_fsid.contains_key(&fsid) {
            unsafe { libc::close(mfd) };
            continue; // a bind mount of a filesystem already marked
        }
        let open_mask = libc::FAN_CLOSE_NOWRITE | libc::FAN_CLOSE_WRITE | libc::FAN_ONDIR;
        let marked = mark(opens, libc::FAN_MARK_FILESYSTEM, open_mask, &cdir) || mark(opens, libc::FAN_MARK_MOUNT, open_mask, &cdir);
        if !marked {
            unsafe { libc::close(mfd) };
            continue;
        }
        let mut how = "reads, writes";
        if names >= 0 {
            let base = libc::FAN_CREATE | libc::FAN_DELETE | libc::FAN_ONDIR;
            let ok = (rename_event && mark(names, libc::FAN_MARK_FILESYSTEM, base | libc::FAN_RENAME, &cdir)) || {
                let ok = mark(names, libc::FAN_MARK_FILESYSTEM, base | libc::FAN_MOVED_FROM | libc::FAN_MOVED_TO, &cdir);
                if ok {
                    rename_event = false;
                }
                ok
            };
            if ok {
                how = "reads, writes, creates, deletes, renames";
            }
        }
        by_fsid.insert(fsid, mfd);
        watched.push(format!("{dir} ({fstype}: {how})"));
    }
    if watched.is_empty() {
        return Err("fanotify couldn't watch any filesystem".into());
    }

    let (t, p) = (tx.clone(), Arc::clone(&procs));
    std::thread::spawn(move || read_opens(opens, t, p));
    if names >= 0 {
        let (t, p) = (tx.clone(), Arc::clone(&procs));
        std::thread::spawn(move || read_names(names, by_fsid, t, p));
    }
    match proc_connector() {
        Ok(sock) => {
            let (t, p) = (tx.clone(), Arc::clone(&procs));
            std::thread::spawn(move || read_procs(sock, t, p));
        }
        Err(e) => watched.push(format!("no process events ({e}): apps are named from /proc")),
    }
    drop(tx);
    let note = format!("fanotify watching {}", watched.join(", "));
    Ok((crate::usage::lines_reader(rx), note))
}

fn mark(fd: RawFd, kind: u32, mask: u64, path: &CString) -> bool {
    unsafe { libc::fanotify_mark(fd, libc::FAN_MARK_ADD | kind, mask, libc::AT_FDCWD, path.as_ptr()) == 0 }
}

/// Real filesystems from /proc/self/mounts, root first.
fn mounts() -> Vec<(String, String)> {
    let text = std::fs::read_to_string("/proc/self/mounts").unwrap_or_default();
    let mut out: Vec<(String, String)> = text
        .lines()
        .filter_map(|l| {
            let mut f = l.split_whitespace();
            let (_dev, dir, fstype) = (f.next()?, f.next()?, f.next()?);
            Some((unescape_mount(dir), fstype.to_string()))
        })
        .filter(|(dir, fstype)| {
            !SKIP_FS.contains(&fstype.as_str())
                // tmpfs holds /run and /dev/shm too; only /tmp is where people put files.
                && (fstype != "tmpfs" || dir == "/tmp")
                && !dir.starts_with("/proc")
                && !dir.starts_with("/sys")
                && !dir.starts_with("/snap/")
        })
        .collect();
    out.sort_by_key(|(d, _)| (d != "/", d.len()));
    out
}

/// /proc/self/mounts writes spaces and friends as \040-style octal.
fn unescape_mount(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 3 < b.len() && b[i + 1..i + 4].iter().all(|c| (b'0'..=b'7').contains(c)) {
            out.push((b[i + 1] - b'0') * 64 + (b[i + 2] - b'0') * 8 + (b[i + 3] - b'0'));
            i += 4;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn fsid_of(fd: RawFd) -> Option<[i32; 2]> {
    let mut st: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstatfs(fd, &mut st) } != 0 {
        return None;
    }
    // fsid_t is two ints; libc keeps them private, so read its bytes.
    let raw: [i32; 2] = unsafe { std::mem::transmute_copy(&st.f_fsid) };
    Some(raw)
}

// ───────────────────────────── event lines ─────────────────────────────

fn utc_now() -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let secs = now.as_secs() as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::gmtime_r(&secs, &mut tm) };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:06}Z",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec,
        now.subsec_micros()
    )
}

fn proc_json(pid: i32, p: &Proc) -> Value {
    json!({ "audit_token": { "pid": pid }, "ppid": p.ppid, "executable": { "path": p.exe } })
}

/// The process behind a pid: from the table the process events keep, else /proc.
fn proc_of(procs: &Procs, pid: i32) -> Proc {
    let mut t = procs.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(p) = t.get(&pid) {
        return p.clone();
    }
    let p = Proc { ppid: sys::proc_ppid(pid).unwrap_or(0), exe: sys::proc_path(pid).unwrap_or_default(), dead: None };
    if !p.exe.is_empty() {
        t.insert(pid, p.clone());
    }
    p
}

fn line(procs: &Procs, pid: i32, event: Value) -> String {
    let p = proc_of(procs, pid);
    json!({ "time": utc_now(), "process": proc_json(pid, &p), "event": event }).to_string()
}

pub fn file_line(pid: i32, exe: &str, ppid: i32, event: Value) -> String {
    json!({ "time": utc_now(), "process": proc_json(pid, &Proc { ppid, exe: exe.into(), dead: None }), "event": event }).to_string()
}

fn new_path(dir: &str, name: &str) -> Value {
    json!({ "new_path": { "dir": { "path": dir }, "filename": name } })
}

// ───────────────────────────── fanotify: reads and writes ─────────────────────────────

/// Event header: event_len u32, vers u8, reserved u8, metadata_len u16, mask u64, fd i32, pid i32.
struct Meta {
    len: usize,
    meta_len: usize,
    mask: u64,
    fd: i32,
    pid: i32,
}

fn meta_at(buf: &[u8]) -> Option<Meta> {
    if buf.len() < 24 {
        return None;
    }
    let u32_at = |i: usize| u32::from_ne_bytes(buf[i..i + 4].try_into().unwrap());
    Some(Meta {
        len: u32_at(0) as usize,
        meta_len: u16::from_ne_bytes([buf[6], buf[7]]) as usize,
        mask: u64::from_ne_bytes(buf[8..16].try_into().unwrap()),
        fd: u32_at(16) as i32,
        pid: u32_at(20) as i32,
    })
}

fn fd_path(fd: RawFd) -> Option<String> {
    let p = std::fs::read_link(format!("/proc/self/fd/{fd}")).ok()?;
    let s = p.to_string_lossy().into_owned();
    // Unlinked files and anonymous memory aren't paths people know.
    (s.starts_with('/') && !s.ends_with(" (deleted)")).then_some(s)
}

fn read_events(fd: RawFd, mut each: impl FnMut(&Meta, &[u8]) -> bool) {
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
        if n < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return;
        }
        let mut off = 0usize;
        let n = n as usize;
        while off < n {
            let Some(m) = meta_at(&buf[off..n]) else { break };
            if m.len < 24 || off + m.len > n {
                break;
            }
            let keep_going = each(&m, &buf[off..off + m.len]);
            if m.fd >= 0 {
                unsafe { libc::close(m.fd) };
            }
            if !keep_going {
                return;
            }
            off += m.len;
        }
    }
}

fn read_opens(fd: RawFd, tx: SyncSender<String>, procs: Procs) {
    let me = std::process::id() as i32;
    read_events(fd, |m, _| {
        if m.pid == me || m.fd < 0 {
            return true;
        }
        let Some(path) = fd_path(m.fd) else { return true };
        let ev = if m.mask & libc::FAN_CLOSE_WRITE != 0 {
            json!({ "write": { "target": { "path": path } } })
        } else if m.mask & libc::FAN_CLOSE_NOWRITE != 0 {
            let dir = m.mask & libc::FAN_ONDIR != 0;
            let mode = if dir { 0o040755 } else { 0o100644 };
            json!({ "open": { "fflag": 1, "file": { "path": path, "stat": { "st_mode": mode } } } })
        } else {
            return true;
        };
        tx.send(line(&procs, m.pid, ev)).is_ok()
    });
}

// ───────────────────────────── fanotify: creates, deletes, renames ─────────────────────────────

/// A (dir handle, name) info record: header (type u8, pad u8, len u16),
/// fsid (2 × i32), file_handle (bytes u32, type i32, handle), then the name.
struct DirName<'a> {
    kind: u8,
    fsid: [i32; 2],
    handle: &'a [u8],
    name: String,
}

fn dir_names(ev: &[u8], meta_len: usize) -> Vec<DirName<'_>> {
    let mut out = Vec::new();
    let mut off = meta_len;
    while off + 4 <= ev.len() {
        let kind = ev[off];
        let len = u16::from_ne_bytes([ev[off + 2], ev[off + 3]]) as usize;
        if len < 4 || off + len > ev.len() {
            break;
        }
        let rec = &ev[off..off + len];
        if rec.len() >= 20 {
            let fsid = [i32::from_ne_bytes(rec[4..8].try_into().unwrap()), i32::from_ne_bytes(rec[8..12].try_into().unwrap())];
            let hbytes = u32::from_ne_bytes(rec[12..16].try_into().unwrap()) as usize;
            let handle_end = 20 + hbytes;
            if handle_end <= rec.len() {
                let name_raw = &rec[handle_end..];
                let name = name_raw.split(|&b| b == 0).next().unwrap_or(&[]);
                out.push(DirName { kind, fsid, handle: &rec[12..handle_end], name: String::from_utf8_lossy(name).into_owned() });
            }
        }
        off += len;
    }
    out
}

/// The folder a file handle stands for, opened through its filesystem's mount.
fn handle_path(mounts: &HashMap<[i32; 2], RawFd>, fsid: [i32; 2], handle: &[u8]) -> Option<String> {
    let mfd = *mounts.get(&fsid)?;
    // file_handle is { u32 bytes, i32 type, u8 data[] }: copy it to aligned memory.
    let mut h: Vec<u64> = vec![0; handle.len().div_ceil(8) + 1];
    unsafe { std::ptr::copy_nonoverlapping(handle.as_ptr(), h.as_mut_ptr() as *mut u8, handle.len()) };
    let fd = unsafe { libc::open_by_handle_at(mfd, h.as_mut_ptr() as *mut libc::file_handle, libc::O_PATH | libc::O_CLOEXEC) };
    if fd < 0 {
        return None;
    }
    let p = fd_path(fd);
    unsafe { libc::close(fd) };
    p
}

fn join(dir: &str, name: &str) -> String {
    if name.is_empty() || name == "." {
        dir.to_string()
    } else if dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}/{name}")
    }
}

fn read_names(fd: RawFd, mounts: HashMap<[i32; 2], RawFd>, tx: SyncSender<String>, procs: Procs) {
    let me = std::process::id() as i32;
    // Kernels without FAN_RENAME report the two halves of a move separately.
    let mut moved_from: Option<(i32, String)> = None;
    read_events(fd, |m, ev| {
        if m.pid == me {
            return true;
        }
        let recs = dir_names(ev, m.meta_len);
        let path_of = |r: &DirName| handle_path(&mounts, r.fsid, r.handle).map(|d| (d, r.name.clone()));
        let out = if m.mask & libc::FAN_RENAME != 0 {
            let old = recs.iter().find(|r| r.kind == libc::FAN_EVENT_INFO_TYPE_OLD_DFID_NAME).and_then(path_of);
            let new = recs.iter().find(|r| r.kind == libc::FAN_EVENT_INFO_TYPE_NEW_DFID_NAME).and_then(path_of);
            match (old, new) {
                (Some((od, on)), Some((nd, nn))) => {
                    Some(json!({ "rename": { "source": { "path": join(&od, &on) }, "destination": new_path(&nd, &nn) } }))
                }
                _ => None,
            }
        } else {
            let Some((dir, name)) = recs.iter().find(|r| r.kind == libc::FAN_EVENT_INFO_TYPE_DFID_NAME).and_then(path_of) else {
                return true;
            };
            if m.mask & libc::FAN_MOVED_FROM != 0 {
                moved_from = Some((m.pid, join(&dir, &name)));
                None
            } else if m.mask & libc::FAN_MOVED_TO != 0 {
                match moved_from.take() {
                    Some((pid, src)) if pid == m.pid => {
                        Some(json!({ "rename": { "source": { "path": src }, "destination": new_path(&dir, &name) } }))
                    }
                    _ => Some(json!({ "create": { "destination": new_path(&dir, &name) } })),
                }
            } else if m.mask & libc::FAN_CREATE != 0 {
                Some(json!({ "create": { "destination": new_path(&dir, &name) } }))
            } else if m.mask & libc::FAN_DELETE != 0 {
                Some(json!({ "unlink": { "target": { "path": join(&dir, &name) } } }))
            } else {
                None
            }
        };
        match out {
            Some(ev) => tx.send(line(&procs, m.pid, ev)).is_ok(),
            None => true,
        }
    });
}

// ───────────────────────────── process events ─────────────────────────────

const NETLINK_CONNECTOR: i32 = 11;
const CN_IDX_PROC: u32 = 1;
const CN_VAL_PROC: u32 = 1;
const PROC_CN_MCAST_LISTEN: u32 = 1;
const PROC_EVENT_FORK: u32 = 0x1;
const PROC_EVENT_EXEC: u32 = 0x2;
const PROC_EVENT_EXIT: u32 = 0x8000_0000;
const NLMSG_HDR: usize = 16;
const CN_MSG: usize = 20;

fn proc_connector() -> Result<RawFd, String> {
    let sock = unsafe { libc::socket(libc::AF_NETLINK, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, NETLINK_CONNECTOR) };
    if sock < 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let mut addr: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    addr.nl_family = libc::AF_NETLINK as u16;
    addr.nl_groups = CN_IDX_PROC;
    addr.nl_pid = std::process::id();
    let r = unsafe {
        libc::bind(sock, &addr as *const _ as *const libc::sockaddr, std::mem::size_of::<libc::sockaddr_nl>() as u32)
    };
    if r != 0 {
        let e = std::io::Error::last_os_error().to_string();
        unsafe { libc::close(sock) };
        return Err(e);
    }
    // nlmsghdr + cn_msg + the op.
    let total = NLMSG_HDR + CN_MSG + 4;
    let mut msg = Vec::with_capacity(total);
    msg.extend_from_slice(&(total as u32).to_ne_bytes());
    msg.extend_from_slice(&(libc::NLMSG_DONE as u16).to_ne_bytes());
    msg.extend_from_slice(&0u16.to_ne_bytes());
    msg.extend_from_slice(&0u32.to_ne_bytes());
    msg.extend_from_slice(&std::process::id().to_ne_bytes());
    msg.extend_from_slice(&CN_IDX_PROC.to_ne_bytes());
    msg.extend_from_slice(&CN_VAL_PROC.to_ne_bytes());
    msg.extend_from_slice(&0u32.to_ne_bytes()); // seq
    msg.extend_from_slice(&0u32.to_ne_bytes()); // ack
    msg.extend_from_slice(&4u16.to_ne_bytes()); // len
    msg.extend_from_slice(&0u16.to_ne_bytes()); // flags
    msg.extend_from_slice(&PROC_CN_MCAST_LISTEN.to_ne_bytes());
    let sent = unsafe { libc::send(sock, msg.as_ptr() as *const libc::c_void, msg.len(), 0) };
    if sent < 0 {
        let e = std::io::Error::last_os_error().to_string();
        unsafe { libc::close(sock) };
        return Err(e);
    }
    Ok(sock)
}

/// One process event: (what, pid, tgid, other pid, other tgid).
fn proc_event(buf: &[u8]) -> Option<(u32, [i32; 4])> {
    let ev = buf.get(NLMSG_HDR + CN_MSG..)?;
    let what = u32::from_ne_bytes(ev.get(0..4)?.try_into().ok()?);
    let data = ev.get(16..)?;
    let i = |k: usize| data.get(k * 4..k * 4 + 4).map(|b| i32::from_ne_bytes(b.try_into().unwrap())).unwrap_or(0);
    Some((what, [i(0), i(1), i(2), i(3)]))
}

fn read_procs(sock: RawFd, tx: SyncSender<String>, procs: Procs) {
    let me = std::process::id() as i32;
    let mut buf = vec![0u8; 8192];
    loop {
        let n = unsafe { libc::recv(sock, buf.as_mut_ptr() as *mut libc::c_void, buf.len(), 0) };
        if n < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return;
        }
        let Some((what, d)) = proc_event(&buf[..n as usize]) else { continue };
        let out = match what {
            // parent pid, parent tgid, child pid, child tgid. Threads share a tgid: skip them.
            PROC_EVENT_FORK if d[2] == d[3] && d[1] != me => {
                let (parent, child) = (d[1], d[2]);
                let p = proc_of(&procs, parent);
                let c = Proc { ppid: parent, exe: p.exe.clone(), dead: None };
                procs.lock().unwrap_or_else(|e| e.into_inner()).insert(child, c.clone());
                Some(line(&procs, parent, json!({ "fork": { "child": proc_json(child, &c) } })))
            }
            // process pid, process tgid.
            PROC_EVENT_EXEC if d[0] == d[1] => {
                let pid = d[0];
                let old = proc_of(&procs, pid);
                // Already gone: its parent's name is better than none.
                let exe = sys::proc_path(pid).unwrap_or_else(|| old.exe.clone());
                let ppid = sys::proc_ppid(pid).unwrap_or(old.ppid);
                let target = Proc { ppid, exe, dead: None };
                procs.lock().unwrap_or_else(|e| e.into_inner()).insert(pid, target.clone());
                let args = sys::proc_args(pid);
                let cwd = sys::proc_cwd(pid).unwrap_or_default();
                Some(file_line(
                    pid,
                    &old.exe,
                    old.ppid,
                    json!({ "exec": { "target": proc_json(pid, &target), "args": args, "cwd": { "path": cwd } } }),
                ))
            }
            // process pid, process tgid, exit code, exit signal (parent ids follow).
            PROC_EVENT_EXIT if d[0] == d[1] => {
                let pid = d[0];
                let s = line(&procs, pid, json!({ "exit": { "stat": d[2] } }));
                let mut t = procs.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(p) = t.get_mut(&pid) {
                    p.dead = Some(Instant::now());
                }
                if t.len() > CLEAN_ABOVE {
                    t.retain(|_, p| p.dead.is_none_or(|d| d.elapsed() < KEEP_DEAD));
                }
                Some(s)
            }
            _ => None,
        };
        if let Some(s) = out {
            if tx.send(s).is_err() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{parse_line, Kind, Op};

    #[test]
    fn lines_parse_like_eslogger() {
        let l = file_line(42, "/usr/bin/git", 7, json!({ "write": { "target": { "path": "/home/me/p/a" } } }));
        let e = parse_line(&l).unwrap();
        assert_eq!((e.proc_.pid, e.proc_.ppid, e.proc_.exe.as_str()), (42, 7, "/usr/bin/git"));
        assert_eq!(e.kind, Kind::File { op: Op::Write, path: "/home/me/p/a".into(), dest: None });
        assert!(e.time.as_deref().is_some_and(|t| t.ends_with('Z') && t.len() == 27), "{:?}", e.time);

        let dir = json!({ "open": { "fflag": 1, "file": { "path": "/home/me", "stat": { "st_mode": 0o040755 } } } });
        assert_eq!(parse_line(&file_line(1, "/bin/ls", 0, dir)).unwrap().kind, Kind::File { op: Op::List, path: "/home/me".into(), dest: None });

        let mv = json!({ "rename": { "source": { "path": "/p/a.tmp" }, "destination": new_path("/p", "a") } });
        assert_eq!(
            parse_line(&file_line(1, "/bin/mv", 0, mv)).unwrap().kind,
            Kind::File { op: Op::Rename, path: "/p/a.tmp".into(), dest: Some("/p/a".into()) }
        );
        let new = json!({ "create": { "destination": new_path("/p", "b") } });
        assert_eq!(parse_line(&file_line(1, "/bin/touch", 0, new)).unwrap().kind, Kind::File { op: Op::Create, path: "/p/b".into(), dest: None });
    }

    #[test]
    fn mount_names() {
        assert_eq!(unescape_mount("/media/me/My\\040Disk"), "/media/me/My Disk");
        assert_eq!(join("/", "etc"), "/etc");
        assert_eq!(join("/home/me", ""), "/home/me");
    }

    #[test]
    fn dir_name_records() {
        // header(type 2, pad, len) + fsid + handle(bytes 8, type 1, 8 bytes) + "a.txt\0" padded
        let mut rec = vec![2u8, 0, 0, 0];
        rec.extend_from_slice(&5i32.to_ne_bytes());
        rec.extend_from_slice(&6i32.to_ne_bytes());
        rec.extend_from_slice(&8u32.to_ne_bytes());
        rec.extend_from_slice(&1i32.to_ne_bytes());
        rec.extend_from_slice(&[9u8; 8]);
        rec.extend_from_slice(b"a.txt\0\0\0");
        let len = rec.len() as u16;
        rec[2..4].copy_from_slice(&len.to_ne_bytes());
        let mut ev = vec![0u8; 24];
        ev.extend_from_slice(&rec);
        let d = dir_names(&ev, 24);
        assert_eq!(d.len(), 1);
        assert_eq!((d[0].kind, d[0].fsid, d[0].name.as_str(), d[0].handle.len()), (2, [5, 6], "a.txt", 16));
    }

    /// Needs root and a real kernel: `sudo -E cargo test -- --ignored sees_file_events`
    #[test]
    #[ignore]
    fn sees_file_events() {
        use std::io::Write;
        let (mut lines, note) = start().expect("collector starts");
        println!("{note}");
        let dir = std::env::temp_dir().join(format!("filemag-collect-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.txt");
        let b = dir.join("b.txt");
        // A child process does the work: the collector skips its own pid. The pauses
        // matter: an event's path is looked up when it's read, so a file renamed
        // right away shows its new name.
        let script = format!(
            "echo hi > {a}; sleep 0.2; cat {a} > /dev/null; sleep 0.2; mv {a} {b}; sleep 0.2; rm {b}",
            a = a.display(),
            b = b.display()
        );
        std::thread::sleep(std::time::Duration::from_millis(300));
        let status = std::process::Command::new("/bin/sh").args(["-c", &script]).status().unwrap();
        assert!(status.success());
        let (a, b) = (a.to_string_lossy().into_owned(), b.to_string_lossy().into_owned());
        let mut seen = std::collections::HashSet::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut buf = String::new();
        while std::time::Instant::now() < deadline && seen.len() < 5 {
            buf.clear();
            if lines.read_line(&mut buf).unwrap_or(0) == 0 {
                break;
            }
            let Ok(e) = parse_line(buf.trim_end()) else { continue };
            if let Kind::File { op, path, dest } = &e.kind {
                let tag = match (op, path.as_str(), dest.as_deref()) {
                    (Op::Create, p, _) if p == a => "create",
                    (Op::Write, p, _) if p == a => "write",
                    (Op::Read, p, _) if p == a => "read",
                    (Op::Rename, p, Some(d)) if p == a && d == b => "rename",
                    (Op::Delete, p, _) if p == b => "delete",
                    _ => continue,
                };
                assert!(!e.proc_.exe.is_empty(), "no process for {buf}");
                seen.insert(tag);
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::io::stdout().flush();
        for want in ["create", "write", "read", "rename", "delete"] {
            assert!(seen.contains(want), "missing {want}; saw {seen:?}");
        }
    }
}

