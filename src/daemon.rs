//! The background recorder and the socket the UI reads from.
//!
//! `filemag daemon` runs as root under launchd (macOS) or systemd (Linux): it starts
//! the collector (eslogger, or fanotify on Linux), saves history,
//! and copies every raw event line to whoever is connected to the socket. The UI
//! connects as you, with no sudo, and runs its own engine on the same lines, so
//! everything (noise toggle, filters, attribution) works the same as a direct run.
//!
//! The first line a client gets is a hello: `{"filemag":{"version":…,"pids":[…]}}`,
//! the daemon's own processes, which the client leaves out like its own.

use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const SOCKET: &str = "/var/run/filemag.sock";
/// The group of people who can use sudo may watch: `admin` on macOS,
/// `sudo` or `wheel` on Linux. None: root only.
fn watchers_gid() -> Option<u32> {
    if cfg!(target_os = "macos") {
        return Some(80);
    }
    ["sudo", "wheel", "admin"].iter().find_map(|g| {
        let name = std::ffi::CString::new(*g).ok()?;
        let gr = unsafe { libc::getgrnam(name.as_ptr()) };
        (!gr.is_null()).then(|| unsafe { (*gr).gr_gid })
    })
}
/// Lines a slow client may fall behind before it's dropped.
const BACKLOG: usize = 50_000;

pub struct Hello {
    pub version: String,
    pub pids: Vec<i32>,
}

pub fn hello_line(pids: &[i32]) -> String {
    serde_json::json!({ "filemag": { "version": env!("CARGO_PKG_VERSION"), "pids": pids } }).to_string()
}

pub fn parse_hello(line: &str) -> Option<Hello> {
    let v: serde_json::Value = serde_json::from_str(line).ok()?;
    let h = v.get("filemag")?;
    Some(Hello {
        version: h.get("version")?.as_str()?.to_string(),
        pids: h.get("pids")?.as_array()?.iter().filter_map(|p| p.as_i64()).map(|p| p as i32).collect(),
    })
}

/// Clients connected to the socket; each has its own writer thread and queue.
#[derive(Clone)]
pub struct Broadcast {
    clients: Arc<Mutex<Vec<SyncSender<Arc<str>>>>>,
}

impl Broadcast {
    /// Listen on `path` (replacing a stale socket). Only root and admins can connect.
    pub fn listen(path: &str, hello: String) -> io::Result<Broadcast> {
        if Path::new(path).exists() {
            if UnixStream::connect(path).is_ok() {
                return Err(io::Error::new(io::ErrorKind::AddrInUse, format!("another filemag daemon is serving {path}")));
            }
            std::fs::remove_file(path)?;
        }
        let listener = UnixListener::bind(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o660))?;
        if crate::sys::is_root() {
            std::os::unix::fs::chown(path, Some(0), Some(watchers_gid().unwrap_or(0)))?;
        }
        let b = Broadcast { clients: Arc::new(Mutex::new(Vec::new())) };
        let clients = Arc::clone(&b.clients);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (tx, rx) = sync_channel(BACKLOG);
                let hello = hello.clone();
                std::thread::spawn(move || serve(stream, rx, hello));
                clients.lock().unwrap_or_else(|e| e.into_inner()).push(tx);
            }
        });
        Ok(b)
    }

    /// Queue a line for every client; a client that's gone or far behind is dropped.
    pub fn send(&self, line: &str) {
        let mut clients = self.clients.lock().unwrap_or_else(|e| e.into_inner());
        if clients.is_empty() {
            return;
        }
        let line: Arc<str> = Arc::from(line);
        clients.retain(|tx| match tx.try_send(Arc::clone(&line)) {
            Ok(()) => true,
            Err(TrySendError::Full(_)) => {
                eprintln!("filemag daemon: a client fell {BACKLOG} events behind; disconnected it");
                false
            }
            Err(TrySendError::Disconnected(_)) => false,
        });
    }

    pub fn clients(&self) -> usize {
        self.clients.lock().map(|c| c.len()).unwrap_or(0)
    }
}

fn serve(stream: UnixStream, rx: Receiver<Arc<str>>, hello: String) {
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let mut out = BufWriter::with_capacity(1 << 16, stream);
    if writeln!(out, "{hello}").and_then(|_| out.flush()).is_err() {
        return;
    }
    while let Ok(line) = rx.recv() {
        if writeln!(out, "{line}").is_err() {
            return;
        }
        // Flush when caught up, so a quiet Mac still shows events at once.
        let mut more = true;
        while more {
            match rx.try_recv() {
                Ok(l) => {
                    if writeln!(out, "{l}").is_err() {
                        return;
                    }
                }
                Err(_) => more = false,
            }
        }
        if out.flush().is_err() {
            return;
        }
    }
}

/// Connect to a running daemon: its hello and the event lines after it.
pub fn connect(path: &str) -> Option<(Hello, Box<dyn BufRead + Send>)> {
    let stream = UnixStream::connect(path).ok()?;
    let mut reader = BufReader::with_capacity(1 << 20, stream);
    let mut first = String::new();
    let _ = reader.get_ref().set_read_timeout(Some(Duration::from_secs(3)));
    reader.read_line(&mut first).ok()?;
    let hello = parse_hello(first.trim_end())?;
    let _ = reader.get_ref().set_read_timeout(None);
    Some((hello, Box::new(reader)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hello_round_trip() {
        let h = parse_hello(&hello_line(&[12, 34])).unwrap();
        assert_eq!(h.pids, vec![12, 34]);
        assert_eq!(h.version, env!("CARGO_PKG_VERSION"));
        assert!(parse_hello(r#"{"event":{}}"#).is_none());
    }

    #[test]
    fn clients_get_hello_then_lines() {
        let dir = std::env::temp_dir().join(format!("filemag-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s.sock").display().to_string();
        let b = Broadcast::listen(&path, hello_line(&[7])).unwrap();
        let (hello, mut lines) = connect(&path).unwrap();
        assert_eq!(hello.pids, vec![7]);
        // The listener registers the client just after accepting it.
        for _ in 0..100 {
            if b.clients() == 1 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        b.send("one");
        b.send("two");
        let mut got = String::new();
        lines.read_line(&mut got).unwrap();
        lines.read_line(&mut got).unwrap();
        assert_eq!(got, "one\ntwo\n");
        // A second daemon on the same socket is refused.
        assert!(Broadcast::listen(&path, hello_line(&[])).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
