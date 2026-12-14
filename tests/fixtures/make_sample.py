#!/usr/bin/env python3
"""Writes sample.jsonl: a small, made-up eslogger-style recording used by the tests.

Shapes follow eslogger's JSON (one Endpoint Security message per line). Only
the fields filemag reads are included. Replace with a real recording
(`sudo filemag --record raw.jsonl`) to test against your own machine.

    python3 tests/fixtures/make_sample.py > tests/fixtures/sample.jsonl
"""
import json

HOME = "/Users/you"
CLAUDE = f"{HOME}/.local/share/claude/versions/2.1.0/claude"
PROJ = f"{HOME}/projects/filemag"
t = [0]


def proc(pid, ppid, exe, signing_id=None, team_id=None, platform=False, rpid=None):
    return {
        "audit_token": {"pid": pid, "pidversion": 1, "euid": 501},
        "ppid": ppid,
        "original_ppid": ppid,
        "responsible_audit_token": {"pid": rpid if rpid else pid},
        "executable": {"path": exe, "path_truncated": False},
        "signing_id": signing_id,
        "team_id": team_id,
        "is_platform_binary": platform,
    }


def f(path):
    return {"path": path, "path_truncated": False}


def msg(p, event):
    t[0] += 1
    return json.dumps({
        "schema_version": 1,
        "time": f"2026-12-13T14:32:{t[0]:02d}.{t[0] * 7:03d}000Z",
        "process": p,
        "event": event,
        "seq_num": t[0],
    })


claude = proc(500, 400, CLAUDE, "com.anthropic.claude-code", "Q6L2SF6YDW")
zsh_pre = proc(501, 500, CLAUDE)
zsh = proc(501, 500, "/bin/zsh", "com.apple.zsh", None, True)
git = proc(502, 501, "/usr/bin/git", "com.apple.git", None, True)
cat = proc(503, 501, "/bin/cat", "com.apple.cat", None, True)
mds = proc(600, 1, "/System/Library/Frameworks/CoreServices.framework/Frameworks/Metadata.framework/Support/mds_stores", platform=True)
py = proc(700, 1, "/opt/homebrew/bin/python3.12")
chrome = proc(800, 1, "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome", "com.google.Chrome", "EQHXZ8M8AV")
chrome_helper = proc(801, 800, "/Applications/Google Chrome.app/Contents/Frameworks/Google Chrome Framework.framework/Versions/1/Helpers/Google Chrome Helper.app/Contents/MacOS/Google Chrome Helper", "com.google.Chrome.helper", "EQHXZ8M8AV", rpid=800)
terminal = proc(910, 1, "/System/Applications/Utilities/Terminal.app/Contents/MacOS/Terminal", "com.apple.Terminal", None, True)
tzsh = proc(911, 910, "/bin/zsh", platform=True)
ssh = proc(912, 911, "/usr/bin/ssh", "com.apple.openssh", None, True)

lines = [
    # Claude Code starts a shell, the shell runs git.
    msg(claude, {"fork": {"child": zsh_pre}}),
    msg(zsh_pre, {"exec": {"target": zsh, "args": ["/bin/zsh", "-c", "git status"], "cwd": f(PROJ)}}),
    msg(zsh, {"fork": {"child": proc(502, 501, "/bin/zsh")}}),
    msg(proc(502, 501, "/bin/zsh"), {"exec": {"target": git, "args": ["git", "status"], "cwd": f(PROJ)}}),
    msg(git, {"open": {"fflag": 1, "file": f(f"{PROJ}/.git/HEAD")}}),
    msg(git, {"open": {"fflag": 1, "file": f(f"{PROJ}/.git/HEAD")}}),  # repeat
    msg(git, {"open": {"fflag": 3, "file": f(f"{PROJ}/.git/index.lock")}}),  # write intent: skipped
    msg(git, {"create": {"destination_type": 1, "destination": {"new_path": {"dir": f(f"{PROJ}/.git"), "filename": "index.lock", "mode": 420}}}}),
    msg(git, {"close": {"modified": True, "target": f(f"{PROJ}/.git/index.lock"), "was_mapped_writable": False}}),
    msg(git, {"rename": {"source": f(f"{PROJ}/.git/index.lock"), "destination_type": 0, "destination": {"existing_file": f(f"{PROJ}/.git/index")}}}),
    msg(git, {"exit": {"stat": 0}}),
    # The shell runs cat on ~/.ssh/config: outside the project, sensitive.
    msg(zsh, {"fork": {"child": proc(503, 501, "/bin/zsh")}}),
    msg(proc(503, 501, "/bin/zsh"), {"exec": {"target": cat, "args": ["cat", f"{HOME}/.ssh/config"], "cwd": f(PROJ)}}),
    msg(cat, {"open": {"fflag": 1, "file": f(f"{HOME}/.ssh/config")}}),
    msg(cat, {"close": {"modified": False, "target": f(f"{HOME}/.ssh/config")}}),
    # Claude Code edits and deletes files itself.
    msg(claude, {"close": {"modified": True, "target": f(f"{PROJ}/src/main.rs")}}),
    msg(claude, {"unlink": {"target": f(f"{PROJ}/mocks/old.html"), "parent_dir": f(f"{PROJ}/mocks")}}),
    msg(claude, {"open": {"fflag": 1, "file": f("/usr/lib/libSystem.B.dylib")}}),  # noise path
    # Spotlight indexing a document: noise.
    msg(mds, {"open": {"fflag": 1, "file": f(f"{HOME}/Documents/report.pdf")}}),
    # An orphan python reading an ssh key: sensitive, unexpected.
    msg(py, {"open": {"fflag": 1, "file": f(f"{HOME}/.ssh/id_ed25519")}}),
    # Chrome writing its own cookies (expected) and a helper reading a download.
    msg(chrome, {"close": {"modified": True, "target": f(f"{HOME}/Library/Application Support/Google/Chrome/Default/Cookies")}}),
    msg(chrome_helper, {"open": {"fflag": 1, "file": f(f"{HOME}/Downloads/invoice.pdf")}}),
    # ssh in Terminal reading its key: expected. (Terminal shows up first; in
    # live mode filemag asks the kernel about parents it hasn't seen.)
    msg(terminal, {"lookup": {"source_dir": f(HOME), "relative_target": "x"}}),
    msg(tzsh, {"exec": {"target": tzsh, "args": ["-zsh"]}}),
    msg(ssh, {"open": {"fflag": 1, "file": f(f"{HOME}/.ssh/id_ed25519")}}),
    # A broken line.
    "this line is not json",
]

print("\n".join(lines))
