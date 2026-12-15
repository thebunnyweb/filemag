# Changelog

What changed in each version. `scripts/release.sh` needs a section for the version it
releases, and the release workflow uses that section as the GitHub release notes.

## [Unreleased]

- What each app costs: CPU and disk bytes per app next to its file events, in the UI (Overview
  columns, App screen sparkline), the end-of-run summary, history (`top`, `app`) and Markdown
  exports. Sampled once a second from the kernel's per-process counters; the recorder streams
  the samples to the UI. filemag's own overhead in the header.
- `filemag --version`.
- Linux (5.17+): the same UI, history and exports, from fanotify and the kernel's process
  connector. `sudo filemag install` sets up a systemd service. x86_64 and arm64 binaries on each
  release; CI runs the tests on Ubuntu, including a real fanotify test as root.

## [0.1.0] - 2026-12-14

First release.

- Live terminal UI: overview, trace, app and folder screens; filter, pause, help.
- Who touched what: agents, apps, terminal commands, background services, with noise hidden.
- Sensitive paths (SSH keys, keychains, browser data, shell config) stand out.
- Plain and quiet modes, recordings and replays.
- History kept on this Mac for 7 days, with `filemag top`, `who`, `app`.
- `filemag export` and the `e` key: Markdown for LLMs, JSONL, CSV.
- Background recorder: `sudo filemag install` once, then `filemag` without sudo. Signed with a
  certificate made on your Mac, so Full Disk Access survives upgrades.
- `filemag status`, `sudo filemag uninstall`.
