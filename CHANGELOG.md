# Changelog

What changed in each version. `scripts/release.sh` needs a section for the version it
releases, and the release workflow uses that section as the GitHub release notes.

## [Unreleased]

## [0.1.1] - 2026-12-21

- History takes about a third of the space (158 MB down to 57 MB for a busy week): two
  indexes no query needed are gone. Existing history shrinks by itself the first time the
  new version records.
- The recorder's log (`/var/log/filemag.log`) is kept under about 1 MB. It used to grow without
  limit while the recorder waited for Full Disk Access.
- `filemag top | head` no longer ends with a "Broken pipe" error.
- Install docs: `brew trust --tap thebunnyweb/tap`, which Homebrew 7 needs.

## [0.1.0] - 2026-12-14

First release.

- What each app costs: CPU and disk bytes per app next to its file events, in the UI (Overview
  columns, App screen sparkline), the end-of-run summary, history (`top`, `app`) and Markdown
  exports. Sampled once a second from the kernel's per-process counters; the recorder streams
  the samples to the UI. filemag's own overhead in the header.
- `filemag --version`.
- Live terminal UI: overview, trace, app and folder screens; filter, pause, help.
- Who touched what: agents, apps, terminal commands, background services, with noise hidden.
- Sensitive paths (SSH keys, keychains, browser data, shell config) stand out.
- Plain and quiet modes, recordings and replays.
- History kept on this Mac for 7 days, with `filemag top`, `who`, `app`.
- `filemag export` and the `e` key: Markdown for LLMs, JSONL, CSV.
- Background recorder: `sudo filemag install` once, then `filemag` without sudo. Signed with a
  certificate made on your Mac, so Full Disk Access survives upgrades.
- `filemag status`, `sudo filemag uninstall`.
- Linux (5.17+), experimental and not yet tested on real machines: the same UI, history and
  exports, from fanotify and the kernel's process connector. `sudo filemag install` sets up a
  systemd service. x86_64 and arm64 binaries, built and tested by CI as root.
