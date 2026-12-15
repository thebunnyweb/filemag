//! What each app's file activity costs: CPU time and disk bytes.
//!
//! A sampler thread reads every process's lifetime counters once a second
//! and writes the change as one line into the same stream as eslogger's
//! events, so recordings, replays and the recorder's socket carry it:
//!
//! `{"filemag":{"usage":{"t":1765650000.5,"secs":1.0,"pids":[[812,41000,0,4096],…]}}}`
//!
//! Each entry is `[pid, cpu µs, bytes read, bytes written]` since the
//! previous sample. Whoever reads the stream credits pids to apps with its
//! own process table, like file events.

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::sys;

/// How often the sampler reads the counters.
pub const EVERY: Duration = Duration::from_secs(1);
const PREFIX: &str = r#"{"filemag":{"usage":"#;

/// CPU time and disk bytes, summed over any number of processes or samples.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Cost {
    pub cpu_us: u64,
    pub read: u64,
    pub written: u64,
}

impl Cost {
    pub fn add(&mut self, o: &Cost) {
        self.cpu_us += o.cpu_us;
        self.read += o.read;
        self.written += o.written;
    }

    pub fn is_zero(&self) -> bool {
        *self == Cost::default()
    }

    pub fn disk(&self) -> u64 {
        self.read + self.written
    }

    /// CPU as a percentage of one core over `secs`.
    pub fn cpu_pct(&self, secs: f64) -> f64 {
        self.cpu_us as f64 / (secs.max(0.001) * 1e6) * 100.0
    }
}

/// One sample: what each process used since the previous one.
#[derive(Debug, Clone, PartialEq)]
pub struct Sample {
    pub epoch: f64,
    pub secs: f64,
    pub pids: Vec<(i32, Cost)>,
}

impl Sample {
    pub fn line(&self) -> String {
        let pids: Vec<Value> =
            self.pids.iter().map(|(p, c)| serde_json::json!([p, c.cpu_us, c.read, c.written])).collect();
        let body = serde_json::json!({ "t": self.epoch, "secs": self.secs, "pids": pids });
        format!("{PREFIX}{body}}}}}")
    }

    /// None if the line isn't a usage sample.
    pub fn parse(line: &str) -> Option<Sample> {
        if !line.starts_with(PREFIX) {
            return None;
        }
        let v: Value = serde_json::from_str(line).ok()?;
        let u = v.get("filemag")?.get("usage")?;
        let n = |x: &Value| x.as_u64().unwrap_or(0);
        let pids = u
            .get("pids")?
            .as_array()?
            .iter()
            .filter_map(|e| {
                let a = e.as_array()?;
                let pid = a.first()?.as_i64()? as i32;
                Some((pid, Cost { cpu_us: n(a.get(1)?), read: n(a.get(2)?), written: n(a.get(3)?) }))
            })
            .collect();
        Some(Sample { epoch: u.get("t")?.as_f64()?, secs: u.get("secs")?.as_f64()?, pids })
    }
}

/// Keeps each process's last counters so a sample is the difference.
#[derive(Default)]
pub struct Sampler {
    last: HashMap<i32, (u64, u64, u64)>,
    primed: bool,
    at: Option<Instant>,
}

impl Sampler {
    /// Read every process. The first call only takes a baseline: what ran
    /// before filemag started isn't counted.
    pub fn sample(&mut self) -> Option<Sample> {
        let now = Instant::now();
        let mut next = HashMap::with_capacity(self.last.len() + 64);
        let mut pids = Vec::new();
        for pid in sys::all_pids() {
            let Some(cur) = sys::pid_rusage(pid) else { continue };
            // A process we haven't seen is new since the last sample, so all
            // of its use so far happened in this window.
            let (c0, r0, w0) = self.last.get(&pid).copied().unwrap_or((0, 0, 0));
            let (c0, r0, w0) = if self.primed { (c0, r0, w0) } else { cur };
            let d = Cost {
                cpu_us: cur.0.saturating_sub(c0) / 1000,
                read: cur.1.saturating_sub(r0),
                written: cur.2.saturating_sub(w0),
            };
            if !d.is_zero() {
                pids.push((pid, d));
            }
            next.insert(pid, cur);
        }
        self.last = next;
        let secs = self.at.map(|t| now.duration_since(t).as_secs_f64()).unwrap_or(0.0);
        self.at = Some(now);
        if !self.primed {
            self.primed = true;
            return None;
        }
        Some(Sample { epoch: sys::epoch_now(), secs, pids })
    }
}

/// eslogger's lines with a usage line added every second. Ends when
/// `events` ends.
pub fn with_samples(events: Box<dyn BufRead + Send>) -> Box<dyn BufRead + Send> {
    let (tx, rx) = mpsc::sync_channel::<String>(65_536);
    let done = Arc::new(AtomicBool::new(false));

    let (etx, edone) = (tx.clone(), Arc::clone(&done));
    std::thread::spawn(move || {
        for line in events.lines() {
            let Ok(line) = line else { break };
            if etx.send(line).is_err() {
                break;
            }
        }
        edone.store(true, Ordering::SeqCst);
    });

    std::thread::spawn(move || sample_loop(tx, done));
    lines_reader(rx)
}

/// Lines sent on a channel, read as one stream; ends when every sender is gone.
pub fn lines_reader(rx: Receiver<String>) -> Box<dyn BufRead + Send> {
    Box::new(BufReader::with_capacity(1 << 20, Lines { rx, buf: Vec::new(), pos: 0 }))
}

fn sample_loop(tx: SyncSender<String>, done: Arc<AtomicBool>) {
    let mut s = Sampler::default();
    s.sample();
    while !done.load(Ordering::SeqCst) {
        std::thread::sleep(EVERY);
        if let Some(sample) = s.sample() {
            if tx.send(sample.line()).is_err() {
                return;
            }
        }
    }
}

/// Lines from a channel, read back as bytes.
struct Lines {
    rx: Receiver<String>,
    buf: Vec<u8>,
    pos: usize,
}

impl Read for Lines {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.buf.len() {
            let Ok(line) = self.rx.recv() else { return Ok(0) };
            self.buf = line.into_bytes();
            self.buf.push(b'\n');
            self.pos = 0;
        }
        let n = out.len().min(self.buf.len() - self.pos);
        out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

/// "1.2 GB", "340 MB", "12 KB", "0".
pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if n == 0 {
        return "0".into();
    }
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1000.0 && u < UNITS.len() - 1 {
        v /= 1000.0;
        u += 1;
    }
    if u == 0 || v >= 100.0 {
        format!("{v:.0} {}", UNITS[u])
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}

/// CPU time: "0.4s", "12s", "3m 05s", "1h 02m".
pub fn cpu_time(us: u64) -> String {
    let s = us as f64 / 1e6;
    if s < 10.0 {
        format!("{s:.1}s")
    } else if s < 60.0 {
        format!("{s:.0}s")
    } else if s < 3600.0 {
        format!("{}m {:02}s", (s / 60.0) as u64, (s % 60.0) as u64)
    } else {
        format!("{}h {:02}m", (s / 3600.0) as u64, ((s % 3600.0) / 60.0) as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_round_trip() {
        let s = Sample {
            epoch: 1765650000.5,
            secs: 1.002,
            pids: vec![(812, Cost { cpu_us: 41_000, read: 0, written: 4096 }), (90, Cost { cpu_us: 7, read: 1, written: 2 })],
        };
        let line = s.line();
        assert!(line.starts_with(PREFIX), "{line}");
        assert_eq!(Sample::parse(&line), Some(s));
        assert_eq!(Sample::parse(r#"{"filemag":{"version":"0.1.0","pids":[1]}}"#), None);
        assert_eq!(Sample::parse(r#"{"event":{}}"#), None);
    }

    #[test]
    fn formats() {
        assert_eq!(bytes(0), "0");
        assert_eq!(bytes(999), "999 B");
        assert_eq!(bytes(12_300), "12.3 KB");
        assert_eq!(bytes(340_000_000), "340 MB");
        assert_eq!(cpu_time(400_000), "0.4s");
        assert_eq!(cpu_time(185_000_000), "3m 05s");
        assert_eq!(Cost { cpu_us: 500_000, read: 0, written: 0 }.cpu_pct(1.0), 50.0);
    }

    /// cargo test --release -- --ignored --nocapture sample_cost
    #[test]
    #[ignore]
    fn sample_cost() {
        let mut s = Sampler::default();
        s.sample();
        let t = Instant::now();
        let n = 20;
        let mut seen = 0;
        for _ in 0..n {
            seen = s.sample().map(|x| x.pids.len()).unwrap_or(0);
        }
        let per = t.elapsed().as_secs_f64() / n as f64 * 1000.0;
        let all = sys::all_pids().len();
        println!("one sample: {per:.2} ms over {all} processes ({seen} changed) = {:.2}% of one core at 1/s", per / 10.0);
    }

    #[test]
    fn sampler_sees_this_process() {
        let mut s = Sampler::default();
        assert!(s.sample().is_none(), "first call is the baseline");
        let t = Instant::now();
        let mut x = 0u64;
        while t.elapsed() < Duration::from_millis(60) {
            x = x.wrapping_mul(31).wrapping_add(7);
        }
        std::hint::black_box(x);
        let got = s.sample().expect("second call samples");
        let me = std::process::id() as i32;
        let mine = got.pids.iter().find(|(p, _)| *p == me).map(|(_, c)| c.cpu_us).unwrap_or(0);
        assert!(mine >= 30_000, "expected ≥30 ms of CPU for this test, got {mine} µs");
    }
}
