# filemag: try it (M0–M4)

Read `eslogger`, attribute each file event to the app behind it, hide system noise, and show
it live in a terminal UI (or as plain lines). Milestones are in [PLAN.md](../PLAN.md).

## Build

Rust comes from Homebrew's `rustup` (keg-only, so add it to PATH for this shell, or
add the line to `~/.zshrc`):

```bash
export PATH=/opt/homebrew/opt/rustup/bin:$PATH
```

```bash
cargo build --release
```

```bash
cargo test
```

## One-time setup: Full Disk Access

`eslogger` only runs if your terminal app has Full Disk Access:
System Settings → Privacy & Security → Full Disk Access → turn on Terminal (or iTerm, Ghostty…),
then quit and reopen the terminal.

## Run

Watch live in the terminal UI (`q` quits and prints a summary):

```bash
sudo ./target/release/filemag
```

One line per event instead (Ctrl-C stops):

```bash
sudo ./target/release/filemag --plain
```

Measure only: no event lines, stats every 5 s, stop after 60 s:

```bash
sudo ./target/release/filemag --quiet --for 60
```

Save the raw events too, so we can tune the rules on real data:

```bash
sudo ./target/release/filemag --for 120 --record recordings/raw.jsonl
```

Replay a recording in the UI (no root needed). `--speed 1` plays it at recorded pace,
`--speed 10` ten times faster; without `--speed` it loads all at once:

```bash
./target/release/filemag --replay tests/fixtures/sample.jsonl --home /Users/you --speed 2
```

Print one frame of the UI from a recording, with colors, for docs and bug reports:

```bash
./target/release/filemag --replay recordings/raw.jsonl --snapshot 140x40 --screen overview
```

`--all` shows the hidden noise too, `--help` lists everything.

## The terminal UI

**1 Overview**: top apps (reads ■ writes ■, files touched, ⚠ sensitive count), an activity
sparkline per busy app, hot folders and who's in them, and the latest sensitive accesses.
**2 Live trace**: every event, newest on top, repeats folded into a ×count.
**3 App**: one app's process chains, its folders (reads vs writes), the files it changed, and
its sensitive accesses. **4 Folders**: busiest folders; for the picked one, who touched it
(files, reads, writes, first/last, flagged) and its latest events. Screens 3 and 4 cover this
session; for older activity use the history commands below.

| key | does |
| --- | --- |
| `1`–`4` `tab` | switch screen |
| `↑` `↓` / `j` `k` | pick an app (Overview, App), scroll (trace; scrolling pauses), pick a folder (Folders) |
| `←` `→` `[` `]` | previous / next app (App) |
| `⏎` | open the picked app (Overview), trace the picked folder (Folders) |
| `t` | trace the app or folder on screen |
| `/` | filter, e.g. `claude op:write,del ~/projects app:"Google Chrome" is:sensitive` |
| `s` | only sensitive events |
| `space` | pause the view (events keep counting) |
| `g` | back to newest |
| `n` | show hidden noise too |
| `e` | export what's on screen as Markdown: copied to the clipboard and saved as `filemag-<time>.md` in the current folder |
| `esc` | clear filter, resume, back |
| `?` | help |
| `q` | quit and print the summary |

The header shows events/s, how many processes are tracked, how much noise was hidden, and the
CPU use of filemag and eslogger.

## History (M3)

Live runs save what was shown (not the noise) to a local SQLite file, one row per
app + action + file + minute with a count:
`~/Library/Application Support/filemag/history.db`. It's owned by you even under `sudo`, kept
7 days, and never leaves your Mac. `--keep DAYS` changes retention, `--no-history` turns it
off, `--db FILE` uses another file (with `--replay`, that saves the recording into it).

No `sudo` needed to ask it questions:

```bash
./target/release/filemag top --since 1h
```

```bash
./target/release/filemag who ~/.ssh
```

```bash
./target/release/filemag app claude --since 7d
```

- `top`: busiest apps and folders, and every sensitive access.
- `who PATH`: every app that touched a file or folder, first/last time, flagged or not.
- `app NAME`: one app (any unique part of its name): process chains, folders, changed files,
  sensitive accesses.

`--since` takes `90s`, `30m`, `2h`, `7d`, `2w` or `all` (default `24h`); `--limit` rows per table.

## Export (M4): reports for an LLM, a spreadsheet or a bug

`filemag export` turns the history into a report. Markdown starts with a plain-English summary
(who touched what, what changed, anything sensitive), then tables: sensitive accesses, changed
files, apps, busiest folders, every event, and a short "how to read this" for the model.
Paths under your home folder are written as `~/…`, so a pasted report doesn't carry your user
name (`--full-paths` keeps them).

Copy the last 2 hours to the clipboard, ready to paste into Claude or ChatGPT:

```bash
./target/release/filemag export --since 2h --copy
```

One app, one folder, or only the sensitive accesses:

```bash
./target/release/filemag export --app claude --since 1h -o claude.md
```

```bash
./target/release/filemag export ~/projects/filemag --since 1d
```

```bash
./target/release/filemag export --sensitive --since 7d -o sensitive.csv
```

`--format md|jsonl|csv` (or from `-o`'s extension); JSONL and CSV have one row per app + action +
file with `first`, `last`, `count`, `via` and `sensitive`, and are never cut short. Markdown
lists up to 500 events (`--limit`).

In the live UI, `e` exports what you're looking at: the trace with its filter, the app on
screen 3, or the folder on screen 4.

## Plain output (`--plain`)

```
time          app               via                   op     path
14:32:05.035  Claude Code       zsh → git             READ   ~/projects/filemag/.git/HEAD
14:32:10.070  Claude Code       zsh → git             MV     ~/projects/filemag/.git/index.lock → ~/projects/filemag/.git/index
14:32:14.098  Claude Code       zsh → cat             READ   ~/.ssh/config  ⚠ ssh keys
14:32:16.112  Claude Code                             WRITE  ~/projects/filemag/src/main.rs
14:32:20.140  python3.12                              READ   ~/.ssh/id_ed25519  ⚠ ssh keys
14:32:21.147  Google Chrome                           WRITE  ~/Library/Application Support/Google/Chrome/Default/Cookies
── 2,413 ev/s · shown 41/s · noise 88% · repeats 6% · parse 1.4µs · filemag 1.1% CPU 9 MB · eslogger 3.9% CPU 22 MB · 612 procs
```

Then a summary: top apps by READ / WRITE / NEW / MV / DEL, top folders, sensitive hits.

## How it decides

- **App:** walk up the process tree from the process that touched the file. The nearest
  coding agent wins (Claude Code, Codex, Cursor Agent, Gemini CLI, Aider, …), else the nearest
  `.app` bundle (Chrome, Terminal, Cursor…), else the app macOS marks as responsible (XPC
  helpers), else the process itself (e.g. an orphan `python3.12`).
- **Terminals:** inside Ghostty, Terminal, iTerm2 and friends, the app is the command typed at the
  prompt: `node …/sandbox/dist/cli.js` shows as `sandbox` via `Ghostty`.
- **Helpers named by bundle id** (`com.nordvpn.macos.helper`, system extensions) are named after
  the installed app that shares their id prefix (NordVPN), else a readable part of the id (Lulu).
- **Writes:** by default an `open` for writing counts as a write. `--exact-writes` also subscribes
  to `close` and counts only `close` with `modified: true`, which is exact but doubles eslogger's
  work (96% of closes change nothing).
- **Folders:** opening a folder is `LIST`. Hidden unless the folder is sensitive (and Finder
  listing folders is you browsing).
- **Own data:** an app inside its own folder (`~/Library/Application Support/Firefox` for Firefox,
  `~/.mtplx` for MTPLX, `~/.claude` for Claude Code) is hidden; `--all` shows it.
- **Noise:** Spotlight, Time Machine and other Apple daemons; reads of libraries, app bundles and
  config; runtimes loading their own code (`node_modules`, `site-packages`, `~/.npm/_npx`, mise
  installs); caches and temp folders. All in [`src/rules.rs`](../src/rules.rs).
- **Repeats:** same app + op + path within 2 s is counted but not printed. This includes
  sensitive ones; the summary lists each distinct sensitive access once with a ×count.
- **Sensitive:** `~/.ssh`, `~/.aws`, `~/.gnupg`, gh/npm/pypi tokens, keychains, browser profiles,
  Mail, Messages, `.env*`, private keys. Not flagged when the owner touches them (ssh reading its
  keys, Chrome its profile).

## What M0 is for: numbers to bring back

Run `sudo ./target/release/filemag --quiet --for 120` while working normally (Claude Code
busy, browser open) and note:

1. Events per second, and how much of it is noise.
2. filemag CPU % and eslogger CPU % (target: filemag < 2%).
3. Anything attributed wrong, or noise that slipped through (run once without `--quiet`).
4. Any `parse errors` in the summary (means eslogger's JSON differs from what we expect).

A short `--record` file of real events lets us fix 3 and 4 with tests.

## First live run (2026-12-13, 120 s)

- 2,228 events/s on average (peak 5,099). No parse errors, so eslogger's JSON matches the parser.
- filemag: 1.4–7.9% CPU, 3–5 MB. eslogger: 7–33% CPU, 6–11 MB. Over the 2% budget.
- Why: MTPLX opened `/` 94,712 times (790/s), 71% of all events. eslogger can't mute a process
  (`--select` only allow-lists), so it formats every one as JSON. Half of all events were
  `close`, and only 4% of those changed anything, so `close` is now opt-in.
- 84% of opens were folders, not files. Those are now `LIST`, hidden by default.
- After the fixes, replaying the same recording: 239 lines shown instead of 4,146, and 3 distinct
  sensitive accesses instead of 100.

## Known gaps (fine for M0)

- eslogger's own CPU depends on how chatty other apps are. Without the paid ES entitlement there's
  no way to mute a process before eslogger formats it.
- eslogger's JSON shapes for `create`/`rename` destinations are read defensively; a real
  recording will confirm them.
- In replay mode filemag can't ask the kernel about parent processes that never appear in the
  recording, so some events may show the bare process name instead of the app.
- Byte counts per write aren't available from these events yet.
