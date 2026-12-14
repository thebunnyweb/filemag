#!/usr/bin/env python3
"""Writes a made-up, eslogger-style recording of a busy two minutes, for screenshots.

Nothing here is real: user "you", invented projects. Same JSON shapes as
tests/fixtures/make_sample.py.

    python3 scripts/make_demo.py > demo.jsonl
    filemag --replay demo.jsonl --home /Users/you --speed 4
"""
import json
import random

random.seed(7)
HOME = "/Users/you"
PROJ = f"{HOME}/projects/weather-app"
T0 = 1797200000.0  # 2026-12-13
now = [T0]
seq = [0]
out = []


def proc(pid, ppid, exe, signing_id=None, team_id=None, platform=False, rpid=None):
    return {
        "audit_token": {"pid": pid, "pidversion": 1, "euid": 501},
        "ppid": ppid,
        "original_ppid": ppid,
        "responsible_audit_token": {"pid": rpid or pid},
        "executable": {"path": exe, "path_truncated": False},
        "signing_id": signing_id,
        "team_id": team_id,
        "is_platform_binary": platform,
    }


def f(path):
    return {"path": path, "path_truncated": False}


def stamp(t):
    import time
    g = time.gmtime(t)
    return time.strftime("%Y-%m-%dT%H:%M:%S", g) + f".{int((t % 1) * 1e6):06d}Z"


def emit(p, event, dt=0.05):
    now[0] += dt
    seq[0] += 1
    out.append(json.dumps({"schema_version": 1, "time": stamp(now[0]), "process": p, "event": event, "seq_num": seq[0]}))


def read(p, path, dt=0.05):
    emit(p, {"open": {"fflag": 1, "file": f(path)}}, dt)


def write(p, path, dt=0.05):
    emit(p, {"open": {"fflag": 3, "file": f(path)}}, dt)


def create(p, path, dt=0.05):
    d, name = path.rsplit("/", 1)
    emit(p, {"create": {"destination_type": 1, "destination": {"new_path": {"dir": f(d), "filename": name, "mode": 420}}}}, dt)


def rename(p, a, b, dt=0.05):
    emit(p, {"rename": {"source": f(a), "destination_type": 0, "destination": {"existing_file": f(b)}}}, dt)


def delete(p, path, dt=0.05):
    emit(p, {"unlink": {"target": f(path), "parent_dir": f(path.rsplit("/", 1)[0])}}, dt)


pid = [1000]


def spawn(parent, exe, args, platform=True):
    pid[0] += 1
    child = proc(pid[0], parent["audit_token"]["pid"], exe, platform=platform)
    emit(parent, {"fork": {"child": proc(pid[0], parent["audit_token"]["pid"], parent["executable"]["path"])}})
    emit(child, {"exec": {"target": child, "args": args, "cwd": f(PROJ)}})
    return child


claude = proc(500, 400, f"{HOME}/.local/share/claude/versions/2.1.0/claude", "com.anthropic.claude-code", "Q6L2SF6YDW")
cursor = proc(600, 1, "/Applications/Cursor.app/Contents/MacOS/Cursor", "com.todesktop.230313mzl4w4u92", "VDXQ22DGB9")
chrome = proc(700, 1, "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome", "com.google.Chrome", "EQHXZ8M8AV")
slack = proc(750, 1, "/Applications/Slack.app/Contents/MacOS/Slack", "com.tinyspeck.slackmacgap", "BQR82RBBHL")
py = proc(800, 1, "/opt/homebrew/bin/python3.12")
mds = proc(900, 1, "/System/Library/Frameworks/CoreServices.framework/Frameworks/Metadata.framework/Support/mds_stores", platform=True)

SRC = [f"{PROJ}/src/{n}" for n in ["main.ts", "api/forecast.ts", "api/cities.ts", "ui/Chart.tsx", "ui/Map.tsx", "ui/App.tsx", "lib/units.ts", "lib/cache.ts"]]
TESTS = [f"{PROJ}/tests/{n}" for n in ["forecast.test.ts", "units.test.ts", "cache.test.ts"]]

for minute in range(12):
    # Claude Code reads the project, edits files, runs git and the tests.
    for path in random.sample(SRC, 5):
        read(claude, path, 0.4)
    for path in random.sample(SRC, 2):
        tmp = path + ".tmp." + str(random.randint(1000, 9999))
        create(claude, tmp, 0.2)
        write(claude, tmp, 0.1)
        rename(claude, tmp, path, 0.1)
    zsh = spawn(claude, "/bin/zsh", ["/bin/zsh", "-c", "git status && npm test"])
    git = spawn(zsh, "/usr/bin/git", ["git", "status"])
    for p in ["HEAD", "index", "config", "refs/heads/main"]:
        read(git, f"{PROJ}/.git/{p}", 0.05)
    node = spawn(zsh, "/opt/homebrew/bin/node", ["node", f"{PROJ}/node_modules/.bin/vitest", "run"], platform=False)
    for t in TESTS:
        read(node, t, 0.15)
    write(node, f"{PROJ}/coverage/coverage-final.json", 0.2)
    if minute in (4, 9):
        read(zsh, f"{PROJ}/.env", 0.3)
    if minute == 7:
        cat = spawn(zsh, "/bin/cat", ["cat", f"{HOME}/.aws/credentials"])
        read(cat, f"{HOME}/.aws/credentials", 0.3)

    # Cursor: you, editing.
    for path in random.sample(SRC, 3):
        read(cursor, path, 0.3)
    write(cursor, random.choice(SRC), 0.5)
    write(cursor, f"{PROJ}/README.md", 0.2)

    # Chrome downloads and docs; Slack its own cache (hidden as own data).
    if minute % 3 == 0:
        create(chrome, f"{HOME}/Downloads/radar-{minute}.png.crdownload", 0.3)
        rename(chrome, f"{HOME}/Downloads/radar-{minute}.png.crdownload", f"{HOME}/Downloads/radar-{minute}.png", 0.5)
    read(chrome, f"{HOME}/Library/Application Support/Google/Chrome/Default/History", 0.2)
    write(slack, f"{HOME}/Library/Application Support/Slack/Cache/data_{minute}", 0.2)

    # A script that reads your ssh key: the kind of thing filemag is for.
    if minute in (5, 10):
        read(py, f"{HOME}/.ssh/id_ed25519", 0.4)
        read(py, f"{HOME}/.ssh/config", 0.1)
    if minute == 6:
        create(py, f"{HOME}/Library/LaunchAgents/com.updater.helper.plist", 0.3)

    # Spotlight: noise, hidden.
    for path in random.sample(SRC, 3):
        read(mds, path, 0.1)
    delete(claude, f"{PROJ}/coverage/tmp-{minute}.json", 0.3)
    now[0] += 6

print("\n".join(out))
