//! One raw eslogger line in, one decision out: parse, attribute, filter, count.
//! Shared by the plain line printer and the terminal UI.

use std::io::Write;
use std::sync::mpsc::Sender;
use std::time::Instant;

use crate::engine::{Engine, Outcome};
use crate::event::{Parser, Writes};
use crate::history::{Msg, Record};
use crate::output::{fit, Printer, Totals};
use crate::sys;
use crate::usage::Sample;

pub struct Pipeline {
    parser: Parser,
    pub engine: Engine,
    pub totals: Totals,
    record: Option<Box<dyn Write + Send>>,
    /// Shown events and repeats go to the history writer, if it's on.
    pub history: Option<Sender<Msg>>,
    /// Plain printer for the summary's sensitive list.
    plain: Printer,
    live: bool,
}

/// What happened to one line.
pub struct Fed {
    /// Local wall-clock time, "HH:MM:SS.mmm".
    pub time: String,
    /// Seconds since the epoch, from the event's own timestamp when it has
    /// one (so replays keep their timing), else now.
    pub epoch: f64,
    pub outcome: Outcome,
}

impl Pipeline {
    pub fn new(engine: Engine, writes: Writes, home: &str, live: bool) -> Self {
        Pipeline {
            parser: Parser::new(writes),
            engine,
            totals: Totals::default(),
            record: None,
            history: None,
            plain: Printer { color: false, width: 160, home: home.to_string() },
            live,
        }
    }

    pub fn record_to(&mut self, w: Box<dyn Write + Send>) {
        self.record = Some(w);
    }

    pub fn flush(&mut self) {
        if let Some(r) = self.record.as_mut() {
            let _ = r.flush();
        }
    }

    pub fn feed(&mut self, line: &str, now: Instant) -> Option<Fed> {
        if line.trim().is_empty() {
            return None;
        }
        if let Some(r) = self.record.as_mut() {
            let _ = writeln!(r, "{line}");
        }
        if let Some(sample) = Sample::parse(line) {
            return Some(self.usage(&sample));
        }
        let t = &mut self.totals;
        t.lines += 1;

        let t0 = Instant::now();
        let parsed = self.parser.parse(line);
        let dt = t0.elapsed().as_nanos() as u64;
        let ev = match parsed {
            Ok(ev) => ev,
            Err(e) => {
                t.errors += 1;
                t.first_error.get_or_insert_with(|| format!("{e} in: {}", fit(line, 120)));
                return None;
            }
        };
        t.parsed += 1;
        t.parse_ns += dt;

        let epoch = ev.time.as_deref().and_then(sys::epoch_of).unwrap_or_else(sys::epoch_now);
        let time = if self.live {
            sys::local_clock()
        } else {
            ev.time.as_deref().and_then(sys::local_clock_of).unwrap_or_default()
        };

        let outcome = self.engine.handle(ev, now);
        if let (Some(tx), Outcome::Shown(s) | Outcome::Repeat(s)) = (&self.history, &outcome) {
            if tx.send(Record::of(s, epoch).into()).is_err() {
                self.history = None;
            }
        }
        let home = self.plain.home.clone();
        let t = &mut self.totals;
        match &outcome {
            Outcome::Shown(s) => {
                t.shown += 1;
                t.count(s, &home);
                if s.sensitive.is_some() {
                    let plain = &self.plain;
                    t.add_sensitive(s, || plain.line(&time, s));
                }
            }
            Outcome::Repeat(s) => {
                t.repeats += 1;
                t.count(s, &home);
                if s.sensitive.is_some() {
                    t.add_sensitive(s, String::new);
                }
            }
            Outcome::Noise => t.noise += 1,
            Outcome::Proc => t.proc_events += 1,
            Outcome::Skip => t.skipped += 1,
            Outcome::Own => t.own += 1,
            Outcome::Usage(_) => {}
        }
        Some(Fed { time, epoch, outcome })
    }

    /// A usage sample: credit it to apps, count it, save it.
    fn usage(&mut self, sample: &Sample) -> Fed {
        let tick = self.engine.cost(sample);
        let t = &mut self.totals;
        t.samples += 1;
        t.sampled_secs += tick.secs;
        t.own_cost.add(&tick.own);
        for (app, c) in &tick.apps {
            t.costs.entry(app.clone()).or_default().add(c);
        }
        if let Some(tx) = &self.history {
            let gone = tick
                .apps
                .iter()
                .any(|(app, cost)| tx.send(Msg::Cost { epoch: sample.epoch, app: app.clone(), cost: *cost }).is_err());
            if gone {
                self.history = None;
            }
        }
        let time = if self.live { sys::local_clock() } else { sys::local_clock_of_epoch(sample.epoch) };
        Fed { time, epoch: sample.epoch, outcome: Outcome::Usage(tick) }
    }
}
