//! A live table of processes (pid -> parent, executable, args) built from
//! exec/fork/exit events, used to answer "which app really did this?".

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::event::ProcInfo;
use crate::rules::{
    agent_name, app_bundle, basename, bundle_id_exe, command_name, is_shell, is_terminal, pretty_bundle_id,
    shared_id_parts,
};

#[derive(Debug, Clone)]
pub struct Proc {
    pub ppid: i32,
    pub rpid: Option<i32>,
    pub exe: String,
    pub args: Vec<String>,
    pub cwd: Option<String>,
    dead_at: Option<Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppKind {
    /// A coding agent (Claude Code, Codex, …) found in the parent chain.
    Agent,
    /// A macOS app bundle (Chrome, Cursor, Terminal, …).
    Bundle,
    /// A command typed in a terminal, named by what it runs.
    Command,
    /// Neither: the process itself (e.g. an orphan `python3`).
    Bare,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Attribution {
    pub app: String,
    pub kind: AppKind,
    pub app_pid: i32,
    pub app_exe: String,
    /// Processes between the app and the actor, outermost first: ["zsh", "git"].
    pub via: Vec<String>,
    /// Working directory of the agent, when we saw it start.
    pub cwd: Option<String>,
}

pub struct ProcTable {
    map: HashMap<i32, Proc>,
    /// Ask the kernel about processes we haven't seen (live mode only).
    lookup: bool,
    /// Bundle id -> app name, from installed apps and running app processes.
    /// Names helpers like "com.nordvpn.macos.helper" after their app.
    app_ids: HashMap<String, String>,
}

const MAX_DEPTH: usize = 32;
const KEEP_DEAD: Duration = Duration::from_secs(30);

impl ProcTable {
    pub fn new(lookup: bool) -> Self {
        ProcTable { map: HashMap::new(), lookup, app_ids: HashMap::new() }
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn exe_of(&self, pid: i32) -> Option<&str> {
        self.map.get(&pid).map(|p| p.exe.as_str())
    }

    /// Every event carries its process; keep the table current from it.
    pub fn add_app_id(&mut self, id: &str, app: &str) {
        if !id.is_empty() && !self.app_ids.contains_key(id) {
            self.app_ids.insert(id.to_string(), app.to_string());
        }
    }

    /// The app whose bundle id shares the most leading parts (at least 3)
    /// with `id`: "com.nordvpn.macos.helper" -> NordVPN (com.nordvpn.macos).
    fn app_for_id(&self, id: &str) -> Option<&str> {
        self.app_ids
            .iter()
            .map(|(k, v)| (shared_id_parts(k, id), v))
            .filter(|(n, _)| *n >= 3)
            .max_by_key(|(n, _)| *n)
            .map(|(_, v)| v.as_str())
    }

    pub fn observe(&mut self, p: &ProcInfo) {
        // An app's main executable carries its bundle id as signing id.
        if let (Some(id), Some(app)) = (p.signing_id.as_deref(), app_bundle(&p.exe)) {
            if p.exe.matches(".app/").count() == 1 && !self.app_ids.contains_key(id) {
                self.app_ids.insert(id.to_string(), app.to_string());
            }
        }
        let e = self.map.entry(p.pid).or_insert_with(|| Proc {
            ppid: p.ppid,
            rpid: p.rpid,
            exe: p.exe.clone(),
            args: Vec::new(),
            cwd: None,
            dead_at: None,
        });
        if !p.exe.is_empty() && e.exe != p.exe {
            e.exe = p.exe.clone();
            e.args.clear();
        }
        if p.ppid > 0 {
            e.ppid = p.ppid;
        }
        if p.rpid.is_some() {
            e.rpid = p.rpid;
        }
    }

    pub fn on_exec(&mut self, target: &ProcInfo, args: Vec<String>, cwd: Option<String>) {
        let old_cwd = self.map.get(&target.pid).and_then(|p| p.cwd.clone());
        self.map.insert(
            target.pid,
            Proc {
                ppid: target.ppid,
                rpid: target.rpid,
                exe: target.exe.clone(),
                args,
                cwd: cwd.or(old_cwd),
                dead_at: None,
            },
        );
    }

    pub fn on_fork(&mut self, parent: i32, child: &ProcInfo) {
        let (args, cwd) = match self.map.get(&parent) {
            Some(p) => (p.args.clone(), p.cwd.clone()),
            None => (Vec::new(), None),
        };
        self.map.insert(
            child.pid,
            Proc { ppid: parent, rpid: child.rpid, exe: child.exe.clone(), args, cwd, dead_at: None },
        );
    }

    /// Keep exited processes for a little while: their children may still be
    /// running and need the chain.
    pub fn on_exit(&mut self, pid: i32) {
        if let Some(p) = self.map.get_mut(&pid) {
            p.dead_at = Some(Instant::now());
        }
    }

    pub fn purge(&mut self, now: Instant) {
        self.map.retain(|_, p| p.dead_at.is_none_or(|t| now.duration_since(t) < KEEP_DEAD));
    }

    fn ensure(&mut self, pid: i32) {
        if !self.lookup || self.map.contains_key(&pid) {
            return;
        }
        if let Some(exe) = crate::sys::proc_path(pid) {
            let ppid = crate::sys::proc_ppid(pid).unwrap_or(0);
            let args = crate::sys::proc_args(pid);
            self.map.insert(pid, Proc { ppid, rpid: None, exe, args, cwd: None, dead_at: None });
        }
    }

    /// Walk up from `pid`: the nearest coding agent wins; otherwise the
    /// nearest app bundle; otherwise the responsible process; otherwise the
    /// process itself.
    pub fn attribute(&mut self, pid: i32) -> Attribution {
        let mut chain: Vec<(i32, String)> = Vec::new(); // actor first
        let mut bundle: Option<(i32, String, String)> = None;
        let mut cwd: Option<String> = None;
        let mut cur = pid;
        for _ in 0..MAX_DEPTH {
            if cur <= 1 {
                break;
            }
            self.ensure(cur);
            let Some(p) = self.map.get(&cur) else { break };
            if cwd.is_none() {
                cwd = p.cwd.clone();
            }
            if let Some(agent) = agent_name(&p.exe, &p.args) {
                return Attribution {
                    app: agent.to_string(),
                    kind: AppKind::Agent,
                    app_pid: cur,
                    app_exe: p.exe.clone(),
                    via: outermost_first(&chain),
                    cwd: p.cwd.clone().or(cwd),
                };
            }
            if bundle.is_none() {
                if let Some(b) = app_bundle(&p.exe) {
                    bundle = Some((cur, b.to_string(), p.exe.clone()));
                }
            }
            chain.push((cur, basename(&p.exe).to_string()));
            if p.ppid == cur {
                break;
            }
            cur = p.ppid;
        }

        if let Some((bpid, name, exe)) = bundle {
            let below: Vec<_> = chain.iter().take_while(|(p, _)| *p != bpid).cloned().collect();
            if is_terminal(&name) {
                if let Some(a) = self.in_terminal(&name, &below, cwd.clone()) {
                    return a;
                }
            }
            return Attribution { app: name, kind: AppKind::Bundle, app_pid: bpid, app_exe: exe, via: outermost_first(&below), cwd };
        }

        // XPC services and helpers: macOS knows which app they work for.
        let rpid = self.map.get(&pid).and_then(|p| p.rpid).filter(|r| *r != pid && *r > 1);
        if let Some(r) = rpid {
            self.ensure(r);
            if let Some(rp) = self.map.get(&r) {
                let via = outermost_first(&chain);
                if let Some(agent) = agent_name(&rp.exe, &rp.args) {
                    return Attribution { app: agent.into(), kind: AppKind::Agent, app_pid: r, app_exe: rp.exe.clone(), via, cwd };
                }
                if let Some(b) = app_bundle(&rp.exe) {
                    return Attribution { app: b.into(), kind: AppKind::Bundle, app_pid: r, app_exe: rp.exe.clone(), via, cwd };
                }
            }
        }

        let (app, app_exe) = match self.map.get(&pid) {
            Some(p) => (basename(&p.exe).to_string(), p.exe.clone()),
            None => (format!("pid {pid}"), String::new()),
        };
        if let Some(id) = bundle_id_exe(&app_exe) {
            let name = self.app_for_id(id).map(str::to_owned).unwrap_or_else(|| pretty_bundle_id(id));
            let parents: Vec<_> = chain.iter().skip(1).cloned().collect();
            return Attribution { app: name, kind: AppKind::Bundle, app_pid: pid, app_exe, via: outermost_first(&parents), cwd };
        }
        // For a bare process, `via` shows its parents (if any) so "python3"
        // under "zsh" reads as "zsh" in the via column.
        let parents: Vec<_> = chain.iter().skip(1).cloned().collect();
        Attribution { app, kind: AppKind::Bare, app_pid: pid, app_exe, via: outermost_first(&parents), cwd }
    }
}

impl ProcTable {
    /// Inside a terminal, the app is the command typed at the shell prompt:
    /// Ghostty → login → zsh → node cli.js → git  gives  app "sandbox", via
    /// "Ghostty → git". `below` is actor first, stopping before the terminal.
    fn in_terminal(&self, terminal: &str, below: &[(i32, String)], cwd: Option<String>) -> Option<Attribution> {
        let outer: Vec<_> = below.iter().rev().collect();
        let sh = outer.iter().position(|(_, n)| is_shell(n))?;
        let mut via = vec![terminal.to_string()];
        let Some((cpid, _)) = outer.get(sh + 1) else {
            // The shell itself (reading its own config, history, …).
            let (spid, sname) = outer[sh];
            let exe = self.map.get(spid).map(|p| p.exe.clone()).unwrap_or_default();
            return Some(Attribution { app: sname.clone(), kind: AppKind::Command, app_pid: *spid, app_exe: exe, via, cwd });
        };
        let p = self.map.get(cpid)?;
        via.extend(outer[sh + 2..].iter().map(|(_, n)| n.clone()));
        Some(Attribution {
            app: command_name(&p.exe, &p.args),
            kind: AppKind::Command,
            app_pid: *cpid,
            app_exe: p.exe.clone(),
            via,
            cwd: p.cwd.clone().or(cwd),
        })
    }
}

fn outermost_first(chain: &[(i32, String)]) -> Vec<String> {
    chain.iter().rev().map(|(_, n)| n.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(pid: i32, ppid: i32, exe: &str) -> ProcInfo {
        ProcInfo { pid, ppid, exe: exe.into(), ..Default::default() }
    }

    #[test]
    fn tool_under_agent_counts_as_agent() {
        let mut t = ProcTable::new(false);
        t.observe(&p(400, 1, "/Applications/Claude.app/Contents/MacOS/Claude"));
        t.observe(&p(500, 400, "/Users/x/.local/share/claude/versions/2.1.0/claude"));
        t.on_fork(500, &p(501, 500, "/Users/x/.local/share/claude/versions/2.1.0/claude"));
        t.on_exec(&p(501, 500, "/bin/zsh"), vec!["zsh".into()], Some("/Users/x/proj".into()));
        t.on_fork(501, &p(502, 501, "/bin/zsh"));
        t.on_exec(&p(502, 501, "/usr/bin/git"), vec!["git".into(), "status".into()], None);

        let a = t.attribute(502);
        assert_eq!(a.app, "Claude Code");
        assert_eq!(a.kind, AppKind::Agent);
        assert_eq!(a.via, vec!["zsh", "git"]);
        assert_eq!(a.cwd.as_deref(), Some("/Users/x/proj"));

        let a = t.attribute(500);
        assert_eq!(a.app, "Claude Code");
        assert!(a.via.is_empty());
    }

    #[test]
    fn helper_counts_as_its_app() {
        let mut t = ProcTable::new(false);
        t.observe(&p(800, 1, "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"));
        t.observe(&p(801, 800, "/Applications/Google Chrome.app/Contents/Frameworks/X.framework/Helpers/Google Chrome Helper.app/Contents/MacOS/Google Chrome Helper"));
        let a = t.attribute(801);
        assert_eq!(a.app, "Google Chrome");
        assert_eq!(a.kind, AppKind::Bundle);
    }

    #[test]
    fn command_in_terminal_is_named_by_command() {
        let mut t = ProcTable::new(false);
        t.observe(&p(910, 1, "/System/Applications/Utilities/Terminal.app/Contents/MacOS/Terminal"));
        t.observe(&p(911, 910, "/usr/bin/login"));
        t.observe(&p(912, 911, "/bin/zsh"));
        t.observe(&p(913, 912, "/usr/bin/ssh"));
        let a = t.attribute(913);
        assert_eq!(a.app, "ssh");
        assert_eq!(a.kind, AppKind::Command);
        assert_eq!(a.via, vec!["Terminal"]);
        // The shell itself is named by the shell.
        assert_eq!(t.attribute(912).app, "zsh");
    }

    #[test]
    fn node_script_in_terminal_and_its_children() {
        let mut t = ProcTable::new(false);
        t.observe(&p(10, 1, "/Applications/Ghostty.app/Contents/MacOS/ghostty"));
        t.observe(&p(11, 10, "/usr/bin/login"));
        t.observe(&p(12, 11, "/bin/zsh"));
        let node = p(13, 12, "/Users/x/.local/share/mise/installs/node/26/bin/node");
        let args = vec!["node".to_string(), "/Users/x/projects/moka/packages/sandbox/dist/cli.js".to_string()];
        t.on_exec(&node, args, None);
        t.observe(&p(14, 13, "/usr/bin/git"));
        let a = t.attribute(14);
        assert_eq!(a.app, "sandbox");
        assert_eq!(a.via, vec!["Ghostty", "git"]);
    }

    #[test]
    fn helper_named_by_bundle_id_gets_app_name() {
        let mut t = ProcTable::new(false);
        t.add_app_id("com.nordvpn.macos", "NordVPN");
        t.observe(&p(50, 1, "/Library/PrivilegedHelperTools/com.nordvpn.macos.helper"));
        assert_eq!(t.attribute(50).app, "NordVPN");
        t.observe(&p(51, 1, "/Library/SystemExtensions/D9/com.objective-see.lulu.extension.systemextension/Contents/MacOS/com.objective-see.lulu.extension"));
        assert_eq!(t.attribute(51).app, "Lulu");
        t.add_app_id("com.objective-see.lulu.app", "LuLu");
        assert_eq!(t.attribute(51).app, "LuLu");
    }

    #[test]
    fn orphan_is_bare() {
        let mut t = ProcTable::new(false);
        t.observe(&p(700, 1, "/opt/homebrew/bin/python3.12"));
        let a = t.attribute(700);
        assert_eq!(a.app, "python3.12");
        assert_eq!(a.kind, AppKind::Bare);
    }

    #[test]
    fn responsible_process_names_xpc_helpers() {
        let mut t = ProcTable::new(false);
        t.observe(&p(800, 1, "/Applications/Safari.app/Contents/MacOS/Safari"));
        let mut x = p(820, 1, "/System/Library/Frameworks/WebKit.framework/XPCServices/com.apple.WebKit.Networking.xpc/Contents/MacOS/com.apple.WebKit.Networking");
        x.rpid = Some(800);
        t.observe(&x);
        assert_eq!(t.attribute(820).app, "Safari");
    }

    #[test]
    fn dead_processes_are_purged_later() {
        let mut t = ProcTable::new(false);
        t.observe(&p(10, 1, "/bin/cat"));
        t.on_exit(10);
        t.purge(Instant::now());
        assert_eq!(t.len(), 1);
        t.purge(Instant::now() + KEEP_DEAD + Duration::from_secs(1));
        assert!(t.is_empty());
    }
}
