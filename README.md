# filemag

**See which app touches which file on your Mac.** A terminal monitor for file activity: what
Claude Code, Cursor, your browser or a stray script reads, writes, creates, renames and
deletes, as it happens. It flags the sensitive files (keys, tokens, keychains, `.env`) and
keeps a week of history you can question or export for an LLM.

![filemag cycling through its screens: overview, live trace, one app, folders, sensitive accesses](docs/img/filemag.svg)

<sub>Made-up demo data (`scripts/make_demo.py`). Your own Mac looks busier.</sub>

- **Live:** top apps by reads and writes, activity per app, hot folders, and every event with the
  process chain behind it (`Claude Code → zsh → git`).
- **Who did it:** events are credited to the app you'd recognise, not `node` or `zsh`. That's the
  nearest coding agent, else the `.app`, else the command you typed in your terminal.
- **Sensitive files:** `~/.ssh`, `~/.aws`, keychains, browser profiles, Mail, tokens, `.env`,
  private keys. Not flagged when the owner touches them (ssh reading its own keys is fine).
- **Quiet by default:** Spotlight, Time Machine, library loads and each app's own data folder
  are hidden (`n` shows them).
- **What it costs:** CPU and disk bytes per app, next to its file events, so "Claude Code
  changed 37 files" comes with "and wrote 204 MB at 40% CPU". filemag's own overhead is in the
  header.
- **History:** `filemag top`, `filemag who ~/.ssh` and `filemag app claude` answer questions
  about the last 7 days.
- **Export:** `filemag export --since 2h --copy` gives a Markdown report that starts with a
  plain-English summary, ready to paste into an LLM. JSONL and CSV are there too.

Website and guide: **[thebunnyweb.github.io/filemag](https://thebunnyweb.github.io/filemag/)**

## Install

### macOS

You need macOS 13 or later.

```bash
brew trust --tap thebunnyweb/tap
brew install thebunnyweb/tap/filemag
```

Homebrew 7 and later only install from taps you trust, which is what the first line does
(older versions don't have `brew trust`: skip it). It's one universal binary for Apple silicon and Intel, built by GitHub Actions from the tagged
source. Upgrade with `brew upgrade filemag`, then run `sudo filemag install` again if you use the
background recorder.

Or build it yourself with [Rust](https://rustup.rs) (`brew install rustup`):

```bash
git clone https://github.com/thebunnyweb/filemag && cd filemag && cargo install --path .
```

### Linux (experimental)

Linux support is new and hasn't been tested on real machines yet: expect rough edges, and
please [open an issue](https://github.com/thebunnyweb/filemag/issues) with what you see.
You need Linux 5.17 or later (Ubuntu 22.04+, Fedora 36+, Debian 12+) and root. Each
[release](https://github.com/thebunnyweb/filemag/releases) has x86_64 and arm64 binaries:

```bash
curl -fsSL https://github.com/thebunnyweb/filemag/releases/latest/download/filemag-linux-$(uname -m).tar.gz | tar -xz filemag && sudo install filemag /usr/local/bin/
```

Or build it with [Rust](https://rustup.rs) and a C compiler (`build-essential` or `gcc`):
`cargo install --path .` in a clone.

Then `sudo filemag` watches live, and `sudo filemag install` sets up
the background recorder as a systemd service (`filemag.service`), so plain `filemag` works as
you after that. History goes to `~/.local/share/filemag/`. Everything below works the same on
both systems, with these differences:

- **Events come from fanotify** (file reads, writes, creates, deletes, renames on every real
  filesystem) and the kernel's process connector (exec, fork, exit). No Full Disk Access step.
- **A read or write shows up when the file is closed**, because that's when the kernel tells
  which it was. A file renamed or deleted straight after may show its new name or be missed. A WRITE always means the file was opened for writing.
- **Apps are named by where they're installed** (`/usr/lib/firefox/…` is `firefox`,
  `/opt/google/chrome/…` is `chrome`), since Linux has no `.app` bundles. Commands in a
  terminal are named after the command, as on macOS.

## Try it without root

Replay a made-up recording:

```bash
python3 scripts/make_demo.py > demo.jsonl
```

```bash
filemag --replay demo.jsonl --home /Users/you --speed 4
```

## Watch your Mac

filemag reads Apple's Endpoint Security events through `/usr/bin/eslogger`, which needs root and
Full Disk Access. There are two ways to give it that.

**Quick: with sudo each time.** First give your terminal app (Terminal, iTerm, Ghostty…) Full
Disk Access in System Settings → Privacy & Security → Full Disk Access, and reopen it. Then:

```bash
sudo filemag
```

**Better: install the background recorder once.** It records history even while the UI is
closed, and then `filemag` runs as you, without sudo:

```bash
sudo filemag install
```

It shows you how to give the recorder Full Disk Access (once). After that:

```bash
filemag
```

```bash
filemag status
```

Run `sudo filemag install` again after every upgrade.

### Keys

| key | does |
| --- | --- |
| `1`–`4`, `tab` | overview · live trace · one app · folders |
| `↑` `↓` | pick an app or folder, scroll the trace |
| `⏎` | open the picked app (overview), trace the picked folder (folders) |
| `/` | filter: `claude op:write,del ~/projects app:"Google Chrome" is:sensitive` |
| `s` | only sensitive events |
| `space` | pause (events keep counting) |
| `n` | show hidden noise |
| `e` | export what's on screen as Markdown (clipboard and a file) |
| `?` | help |
| `q` | quit and print a summary |

## Ask the history

No sudo needed:

```bash
filemag top --since 1h
```

```bash
filemag who ~/.ssh --since 7d
```

```bash
filemag app claude --since 2h
```

```bash
filemag export --app claude --since 2h --copy
```

`export` writes Markdown (summary first), JSONL or CSV (`--format`, or from `-o`'s extension).
You can narrow it to a folder (`filemag export ~/projects/x`) or to sensitive accesses only
(`--sensitive`). Paths in your home folder are written as `~/…`, so your username stays out of
a pasted report.

## Privacy

- **Nothing leaves your Mac.** filemag has no network code, no telemetry, no accounts and no
  update checks.
- **History** is a SQLite file at `~/Library/Application Support/filemag/history.db`, owned by
  you. It keeps one row per app, action, file and minute (with a count) for 7 days
  (`--keep DAYS`). It only holds what filemag shows, not the hidden noise.
- **CPU and disk use** per app is sampled once a second from the kernel's per-process counters
  and saved per minute alongside the events.
- `--no-history` turns history off for a run. `sudo filemag uninstall --purge` deletes it.

## How the recorder keeps Full Disk Access without a paid Apple account

macOS ties Full Disk Access to a program's code signature. A self-built binary is "ad-hoc"
signed, so every rebuild looks like a new program and the permission is lost.
`sudo filemag install` works around this:

1. It makes a self-signed certificate for code signing only, on your Mac. The certificate is kept
   in its own keychain file, readable only by root
   (`/Library/Application Support/filemag/signing.keychain-db`). It's not added to your login or
   System keychain, and it isn't trusted for anything else.
2. It copies filemag to root-owned `/Library/PrivilegedHelperTools/filemagd` and signs it there.
   That way root never runs a file that you, or malware running as you, could replace.
3. It starts it as a LaunchDaemon (`/Library/LaunchDaemons/dev.filemag.daemon.plist`). The recorder
   runs eslogger, saves history, and streams events to `/var/run/filemag.sock`. Only root and
   admins can read the socket.

The same certificate signs every upgrade, so macOS sees the same program and keeps the
permission.

## Remove it

```bash
sudo filemag uninstall
```

This removes the recorder, its certificate and its log, and keeps your history unless you add
`--purge`. On macOS, remove `filemagd` from the Full Disk Access list by hand.

## Limits

- **Linux is experimental:** built and type-checked, not yet tested on real machines. Kernels before 5.17 show a rename as
  a pair of events only when both halves arrive together.
- **Watch-only.** Blocking a file open needs Apple's paid Endpoint Security entitlement.
- **Process tree:** filemag sees exec, fork and exit, but a process that started before filemag
  may show under its own name until it does something.
- **Write detection (macOS):** a WRITE means a file was opened for writing. `--exact-writes`
  counts only real changes, at about twice the eslogger CPU.
- **CPU and disk per app** are sampled once a second, so a process that starts and exits between
  two samples isn't counted. Disk bytes are what reached the disk, not cache hits.
- **eslogger's CPU use** (macOS) depends on how busy your Mac is. eslogger can't filter by process before
  formatting events.

## Hacking on it

```bash
cargo test
```

The rules for what's noise, what's sensitive and who gets credited are in
[`src/rules.rs`](src/rules.rs). `docs/` has more detail ([usage notes](docs/M0-spike.md)) and
[PLAN.md](PLAN.md) has the design. To make the screenshot above:

```bash
python3 scripts/make_demo.py > /tmp/demo.jsonl
for s in overview trace app folders; do filemag --replay /tmp/demo.jsonl --home /Users/you --snapshot 120x34 --screen $s > /tmp/$s.ansi; done
python3 scripts/ansi2svg.py docs/img/filemag.svg /tmp/overview.ansi /tmp/trace.ansi /tmp/app.ansi /tmp/folders.ansi
```

## License

MIT. A hobby project: free, no paid tier, no donations.
