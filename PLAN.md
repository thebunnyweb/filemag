# filemag: see which app touches which file

Like LuLu, but for the file system, with a macmon-style terminal dashboard.
Every open, read, write, create, rename and delete on your Mac, labelled with the app
that did it (Claude Code, Cursor, Chrome, a random `python3`…), live in your terminal,
and exportable as a clean report you can paste into any LLM.

Free, open-source (MIT) hobby project. Runs only on your machine, no network calls at all, no accounts, no money involved.

---

## 1. What it answers

- **What is Claude (or any agent) touching right now?** Live, per file, with the exact command (`rg`, `git`, `node`) that did it.
- **Did anything leave its lane?** e.g. Claude Code was started in `~/projects/filemag` but read `~/.ssh/config`.
- **Who touched this folder?** Pick `~/Documents` or `~/.aws` and see every app that read or wrote it, and when.
- **What's noisy?** Top apps by reads/writes/bytes, hot folders, activity over time.
- **Give me the evidence.** Export any slice (an app, a folder, a time window) as Markdown / JSONL / CSV, ready for an LLM.

## 2. Where the data comes from (macOS)

| Source | Needs | Gives us | Use |
|---|---|---|---|
| **`eslogger`** (built in, macOS 13+) | `sudo` + Full Disk Access for the terminal | Apple's Endpoint Security events as JSON: open, close, create, write, rename, unlink, exec, fork, exit, with pid, ppid, signing id, team id, responsible process | **v1 main source.** No Apple entitlement needed: Apple's own binary already has it. |
| `fs_usage` (built in) | `sudo` | syscall-level file I/O with process name | Fallback for older macOS, and byte counts |
| Own **Endpoint Security system extension** | Apple's ES entitlement, which needs a paid Developer Program account + notarized app | The same events, plus **AUTH** events: we can *block* an open | Stretch goal only (see §9) |
| FSEvents | nothing | which paths changed, but *not* which app | Not enough on its own; skip |

Linux later: fanotify / eBPF behind the same event format.

## 3. Making "who did it" actually useful

Raw events say `pid 81234 rg read src/main.rs`. Nobody cares about `rg`. So:

1. **Process tree**: track exec/fork/exit and keep a live pid → parent map.
2. **Attribute to an app**: walk up to the "responsible" process (ES gives the responsible audit token; for CLI tools we walk ppids until we hit a known agent or a `.app`). So `rg` under `node` under `claude` counts as **Claude Code**.
3. **Known apps list** (editable TOML): Claude Code, Claude desktop, Cursor, VS Code, Codex, Chrome, Slack… with colours and icons.
4. **Working dir awareness**: record the cwd an agent started in; anything outside it is flagged "outside project".
5. **Sensitive paths** (editable): `~/.ssh`, `~/.aws`, `~/.config/gh`, `~/Library/Keychains`, browser profiles, `.env*`, `~/Documents`, `~/Desktop`, Photos, Mail. Hits light up red.
6. **Noise control**: Spotlight (`mds*`), `fseventsd`, Time Machine, `cfprefsd`, caches and `/System` are hidden by default (one key to show them). Repeated reads of the same file collapse into one line with a count.

## 4. The terminal app (screens)

Mocks: `mocks/index.html`.

1. **Overview**: top apps (bars, reads vs writes), activity sparkline, hot folders, sensitive-path alerts. Same vibe as macmon.
2. **Live trace**: scrolling event table, filter as you type (`/claude ~/.ssh write`), pause with space.
3. **App view**: one app's process tree, folders it touched, files list, "outside project" flags.
4. **Folder view**: one folder, every app that touched it, timeline.
5. **Export**: pick scope → Markdown/JSONL/CSV file + copy to clipboard.
6. ~~**Rules**: a prompt "python3 wants to read ~/.ssh/id_ed25519: allow / deny / always".~~ Dropped (needs a paid Apple account, see §7).

Keys: `1-5` screens, `/` filter, `enter` drill in, `esc` back, `space` pause, `n` toggle noise, `e` export, `?` help.

## 5. Architecture

```
eslogger / fs_usage ──► collector (parses JSON, privileged, tiny)
                               │  normalized events
                               ▼
                         enricher (process tree, app attribution,
                                   sensitive-path + outside-project flags,
                                   noise filter, dedupe)
                          │                     │
                          ▼                     ▼
                   ring buffer (live UI)   SQLite (history, 7 days default,
                          │                     rollups per minute)
                          ▼                     │
                   TUI (ratatui)  ◄────────────┘
                   CLI: filemag export / query / top
```

- **Language: Rust** + `ratatui` (what macmon uses: fast, one static binary, low overhead).
- Collector runs as root via `sudo filemag --oneshot` or a small LaunchDaemon (`sudo filemag install`) so the UI can run without sudo and history keeps recording when the UI is closed. Details in §9.
- Everything local: SQLite at `~/Library/Application Support/filemag/`, never sent anywhere.
- Budget: < 2% CPU and < 80 MB RAM at 5k events/s.

## 6. CLI

```bash
sudo filemag                          # the dashboard
filemag top --since 1h                # top apps, plain text
filemag who ~/.ssh --since 24h        # who touched this folder
filemag app "Claude Code" --since 2h  # what this app touched
filemag export --app claude --since 2h --format md > claude.md
filemag install / uninstall           # background recorder
```

## 7. Milestones

| # | Ship | Done when |
|---|---|---|
| M0 ✓ | Spike | Parse `eslogger` JSON, print `app  op  path` lines; measure event rate and CPU |
| M1 ✓ | Core engine | Process tree + app attribution + noise filter + sensitive paths, with tests on recorded event logs |
| M2 ✓ | TUI v1 | Overview + Live trace screens, filters, pause |
| M3 ✓ | History | SQLite store, App and Folder views, `top` / `who` / `app` CLI |
| M4 ✓ | Export | Markdown / JSONL / CSV, LLM-ready summary at the top |
| M5 ◐ | Release | LaunchDaemon + local self-signed cert install flow, Homebrew tap + automated releases (tag → universal binary → GitHub release → tap), README + GIF, MIT |
| M6 ◐ | Cost per app | Disk bytes read/written and CPU % per app next to its file events, in the UI, history and exports; filemag's own overhead (filemag + eslogger CPU) in the header. Documented per-process stats only (`proc_pid_rusage`, `proc_pidinfo`), no private APIs, Intel and Apple silicon. Not a system CPU/GPU monitor (see M6 notes) |
| M7 ◐ | Linux (experimental) | fanotify + proc connector collector, same UI, history and exports (see M7 notes) |

**Dropped: Guard.** Blocking a file open before it happens ("python3 wants to read
~/.ssh/id_ed25519: allow / deny") needs Apple's Endpoint Security entitlement, which needs a paid
developer account. That breaks the no-money rule, so it's an idea, not a plan. filemag stays
watch-only.

**M6 notes: what it shows and what it doesn't.**

- **Disk bytes per app.** The recorder (root) reads each process's lifetime disk read/write
  counters and credits the change since the last sample to the same app that file events go to
  (so `node` under Claude Code counts as Claude Code). Built: a sampler thread writes one
  `{"filemag":{"usage":…}}` line a second into the event stream (`src/usage.rs`), so recordings,
  replays and the recorder's socket carry it. Known gap: a process that starts and exits between
  two samples isn't counted (reading it at its exit event is a possible follow-up).
- **CPU % per app.** From the same per-process sample (user + system time), summed per app, as a
  sparkline on the App screen and a column on the Overview.
- **Overhead.** filemag's and eslogger's own CPU and memory in the header, so "low overhead" is
  measured on your Mac, not claimed.
- **History and export.** A `costs` table holds `cpu_us`, `bytes_read` and `bytes_written` per
  app and minute; `top` and `app` show them; the Markdown summary says "wrote 37 files, 120 MB, ~40% CPU
  for 3 min".
- **Sampling cost.** One pass over every process once a second; only processes whose counters
  changed are credited. Measured 0.6 ms a pass (0.06% of a core) as a normal user; target under
  1% as root.
- **Out of scope:** GPU (per-app numbers need private, version-fragile interfaces and aren't about
  files), system-wide CPU/memory/power dashboards, network. Activity Monitor and other tools do
  those; filemag stays about files.

**M7 notes: Linux.** The collector (`src/collect_linux.rs`) turns kernel events into the same
eslogger-shaped JSON lines, so the engine, UI, history, exports, recordings and the recorder's
socket are shared code.

- **Reads and writes:** a fanotify group marked on every real filesystem (`FAN_MARK_FILESYSTEM`,
  falling back to the mount) gets `FAN_CLOSE_NOWRITE` (READ, or LIST for a folder) and
  `FAN_CLOSE_WRITE` (WRITE). Close events say how the file was opened; `FAN_OPEN` doesn't. The
  event's fd gives the path through `/proc/self/fd`.
- **Creates, deletes, renames:** a second group with `FAN_REPORT_DFID_NAME` gets `FAN_CREATE`,
  `FAN_DELETE` and `FAN_RENAME` (5.17+; older kernels pair `FAN_MOVED_FROM`/`FAN_MOVED_TO`).
  The folder comes from `open_by_handle_at` on the event's file handle.
- **Processes:** the netlink process connector (fork, exec, exit), with `/proc` for exe, parent,
  args and cwd. CPU and disk bytes from `/proc/<pid>/stat` and `/proc/<pid>/io`.
- **Skipped filesystems:** proc, sysfs, cgroup, devtmpfs, squashfs (snaps) and every tmpfs but /tmp.
- **Names:** no `.app` bundles, so an app is named by its install folder (`/usr/lib/firefox`,
  `/opt/google/chrome`, `/snap/spotify`); terminals by program name (`gnome-terminal-server`,
  `konsole`, `kitty`, …). Linux system daemons and paths are in the noise lists.
- **Install:** `sudo filemag install` copies the binary to root-owned `/usr/local/libexec/filemagd`
  and writes `filemag.service` (systemd). The socket's group is `sudo` or `wheel`.
- **Tests:** unit tests run everywhere; `sees_file_events` needs root and a real kernel and runs in
  the Linux CI job and before each release.
- **Status:** type-checked and linted for Linux from macOS; not yet run on a real Linux machine.

## 8. Project principles: a hobby, not a product

filemag is a personal, unpaid, open-source hobby project. That shapes every choice below.

- **Free forever, no money anywhere.** No paid tier, no "pro" features, no donations, no GitHub Sponsors, no paid support, no ads, no company or business entity.
- **MIT licence**, all code public on GitHub, issues and PRs welcome.
- **No telemetry, no accounts, no network code.** The app never phones home, not even for update checks.
- **No paid services needed to build, sign or ship it.** Free GitHub Actions and a free Homebrew tap only.
- **Stand on our own.** filemag is a niche tool with its own identity: no "inspired by" lines in the README or site, and no other project's names, logos or look in our branding.
- **Personal time and personal machine only**, kept separate from any day job.

(This is a project rule, not legal advice: for visa specifics, a quick check with an immigration attorney is the safe move.)

## 9. Distribution (no paid Apple account)

**Language: Rust, single static binary.** Not Python: a root process running Python from user-writable `site-packages` is a privilege-escalation risk, `sudo` breaks pipx paths, and it's too slow at thousands of events/s.

**Two parts, so the UI never needs root:**

```
filemag     ← terminal UI, runs as you
   │ unix socket in /var/run/filemag.sock (owner root, group admin, 0660)
filemagd    ← root LaunchDaemon: runs eslogger, process tree, app attribution, SQLite
```

**The Full Disk Access problem, solved without a paid Apple Developer ID:**
`eslogger` only works if the process that starts it has Full Disk Access (FDA), and macOS keys FDA to the binary's code signature.
A normal source build is ad-hoc signed, so every upgrade looks like a new app and FDA is lost.

- `sudo filemag install` creates a **local self-signed code-signing certificate** on your Mac (once, kept in the System keychain), signs `filemagd` with it, copies it to root-owned `/Library/PrivilegedHelperTools/`, installs the LaunchDaemon, and opens the FDA settings page.
- Because the signing identity stays the same on your machine, **FDA survives upgrades**: re-running `sudo filemag install` after `brew upgrade` re-signs with the same local cert.
- The daemon **never runs from `/opt/homebrew/bin`** (user-writable): only the root-owned copy runs as root.
- **Quick try, no install:** `sudo filemag --oneshot` runs everything in one process. You grant FDA to your terminal app (Terminal, iTerm, Ghostty), which is already properly signed, so nothing resets.
- `sudo filemag uninstall` removes the daemon, socket, cert and data, and tells you to remove the FDA entry.

**Channels:**

| When | Channel | Notes |
|---|---|---|
| v1 | **Own Homebrew tap**, `brew install <you>/tap/filemag` | Formula builds from source (Rust), free, no signing account needed |
| v1 | `cargo install filemag` | Same binary, same `sudo filemag install` step |
| v1 | GitHub Releases: source + unsigned prebuilt binaries | For people without Homebrew or Rust; README explains the Gatekeeper "open anyway" step |
| later | Homebrew core | Only if people actually use it; same install flow works |
| later | Linux: AUR, `.deb`, systemd unit | Same split: root collector, user UI |

**Guard mode (blocking) is dropped (decided 2026-12-14).** Blocking opens needs our own Endpoint Security system extension, and Apple only grants that entitlement to paid Developer Program members, plus notarization. Options if we ever want it: (a) skip it and stay watch-only, (b) a "SIP disabled, developer mode only" build for tinkerers, (c) a trusted contributor with their own account signs releases. Decision: **(a)**, watch-only.

## 10. Why a terminal app

Yes, the terminal is the right home for v1:

- **The audience lives there.** People running Claude Code, Codex, Cursor agents are already in a terminal; a split pane with filemag next to the agent is the natural place to watch it.
- **No GUI means no signing, no `.app`, no notarization**: it fits the free-only distribution above.
- **Text is the product.** The whole point is logs you can filter, copy and paste into an LLM; a TUI keeps that one keystroke away. Works over SSH too.
- **Proven feel:** macmon, btop, k9s, lazygit show a TUI can be beautiful and fast.

What a terminal can't do, and how we cover it:

| Gap | Answer |
|---|---|
| Alerts when the TUI is closed | `filemagd` keeps recording; `filemag alerts` shows what you missed; optional macOS notification via `osascript` from a small user-side helper |
| Scripting / other tools | `filemag stream --json` and the `top` / `who` / `app` / `export` CLI |
| Non-terminal people | Not our audience for now; a tiny menu-bar app could come later if ever needed |

## 11. Open questions

1. Name: **filemag**, or something else?
2. History on by default (7 days), or live-only unless you turn it on?
3. Self-signed local cert for the daemon (recommended), or keep v1 to `--oneshot` only (simplest, needs sudo each time)?
