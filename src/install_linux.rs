//! `sudo filemag install | uninstall`, `filemag status` on Linux: the background
//! recorder as a systemd service.
//!
//! Linux has no Full Disk Access or code-signing step: root may use fanotify.
//! The service runs a root-owned copy, `/usr/local/libexec/filemagd`, so root
//! never runs a file that you (or malware running as you) could replace.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::daemon;
use crate::history;
use crate::output::commas;
use crate::sys;

pub const LABEL: &str = "filemag";
pub const HELPER: &str = "/usr/local/libexec/filemagd";
pub const UNIT: &str = "/etc/systemd/system/filemag.service";

fn cmd(program: &str, args: &[&str]) -> Result<String, String> {
    let out = Command::new(program).args(args).output().map_err(|e| format!("can't run {program}: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(format!("{program} {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim()))
    }
}

/// The systemd unit: starts at boot, restarts after a crash, for one user's home.
pub fn unit(user: &str, uid: u32, gid: u32, home: &str, keep_days: u64) -> String {
    format!(
        "# Written by `sudo filemag install`; removed by `sudo filemag uninstall`.\n\
         [Unit]\n\
         Description=filemag background recorder (which app touches which file)\n\
         After=local-fs.target\n\
         \n\
         [Service]\n\
         ExecStart={HELPER} daemon --keep {keep_days}\n\
         Environment=SUDO_USER={user} SUDO_UID={uid} SUDO_GID={gid} HOME={home}\n\
         Restart=always\n\
         RestartSec=30\n\
         Nice=5\n\
         \n\
         [Install]\n\
         WantedBy=multi-user.target\n"
    )
}

fn sudo_user() -> Result<(String, u32, u32), String> {
    let id = |k: &str| std::env::var(k).ok().and_then(|v| v.parse::<u32>().ok());
    match (std::env::var("SUDO_USER"), id("SUDO_UID"), id("SUDO_GID")) {
        (Ok(u), Some(uid), Some(gid)) if uid != 0 => Ok((u, uid, gid)),
        _ => Err("run this with sudo from your own account: sudo filemag install".into()),
    }
}

fn need_root(what: &str) -> Result<(), String> {
    if sys::is_root() {
        Ok(())
    } else {
        Err(format!("{what} needs root: sudo filemag {what}"))
    }
}

fn has_systemd() -> bool {
    Path::new("/run/systemd/system").is_dir()
}

pub fn install(args: &[String]) -> Result<(), String> {
    let mut keep = history::DEFAULT_KEEP_DAYS;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--keep" => keep = it.next().and_then(|v| v.parse().ok()).ok_or("--keep needs a number of days")?,
            "-h" | "--help" => {
                println!(
                    "sudo filemag install [--keep DAYS]\n\n\
                     Installs the background recorder: copies filemag to {HELPER} and starts it as\n\
                     the systemd service {LABEL}. Run it again after every upgrade."
                );
                return Ok(());
            }
            other => return Err(format!("unknown option {other} (try sudo filemag install --help)")),
        }
    }
    need_root("install")?;
    if !has_systemd() {
        return Err("the background recorder needs systemd; without it, run `sudo filemag` to watch".into());
    }
    let (user, uid, gid) = sudo_user()?;
    let home = sys::user_home();
    let say = |s: &str| println!("  {s}");
    println!("filemag: installing the background recorder");

    let me = std::env::current_exe().and_then(|p| p.canonicalize()).map_err(|e| e.to_string())?;
    let tmp = PathBuf::from(format!("{HELPER}.new"));
    std::fs::create_dir_all("/usr/local/libexec").map_err(|e| e.to_string())?;
    std::fs::copy(if me == Path::new(HELPER) { Path::new(HELPER) } else { me.as_path() }, &tmp)
        .map_err(|e| format!("can't copy to {}: {e}", tmp.display()))?;
    {
        use std::os::unix::fs::PermissionsExt;
        std::os::unix::fs::chown(&tmp, Some(0), Some(0)).map_err(|e| e.to_string())?;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
    }
    let _ = cmd("systemctl", &["stop", LABEL]);
    std::fs::rename(&tmp, HELPER).map_err(|e| format!("can't replace {HELPER}: {e}"))?;
    say(&format!("✓ {HELPER} (owned by root)"));

    std::fs::write(UNIT, unit(&user, uid, gid, &home, keep)).map_err(|e| format!("can't write {UNIT}: {e}"))?;
    cmd("systemctl", &["daemon-reload"])?;
    cmd("systemctl", &["enable", "--now", LABEL])?;
    say(&format!("✓ {UNIT} (starts at boot, history kept {keep} days)"));

    for _ in 0..30 {
        if let Some((hello, _)) = daemon::connect(daemon::SOCKET) {
            say(&format!("✓ recording (version {})", hello.version));
            println!("\ndone. Watch live without sudo:  filemag\nCheck on it any time:          filemag status");
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    println!("\nthe service didn't start recording; see: journalctl -u {LABEL} -n 20");
    Ok(())
}

pub fn uninstall(args: &[String]) -> Result<(), String> {
    let purge = args.iter().any(|a| a == "--purge");
    if let Some(a) = args.iter().find(|a| *a != "--purge") {
        return Err(format!("unknown option {a} (sudo filemag uninstall [--purge])"));
    }
    need_root("uninstall")?;
    println!("filemag: removing the background recorder");
    let _ = cmd("systemctl", &["disable", "--now", LABEL]);
    let mut gone = Vec::new();
    for p in [UNIT, HELPER, daemon::SOCKET] {
        if std::fs::remove_file(p).is_ok() {
            gone.push(p.to_string());
        }
    }
    let _ = cmd("systemctl", &["daemon-reload"]);
    if purge {
        if let Some(d) = history::default_path(&sys::user_home()).parent() {
            if std::fs::remove_dir_all(d).is_ok() {
                gone.push(format!("{} (history)", d.display()));
            }
        }
    }
    for g in &gone {
        println!("  ✓ removed {g}");
    }
    if gone.is_empty() {
        println!("  nothing was installed");
    }
    if !purge {
        println!("  history kept at {} (--purge removes it)", history::default_path(&sys::user_home()).display());
    }
    Ok(())
}

fn last_log_lines(n: usize) -> Vec<String> {
    let n = n.to_string();
    cmd("journalctl", &["-u", LABEL, "-n", &n, "--no-pager", "-o", "cat"])
        .map(|s| s.lines().map(str::to_string).filter(|l| !l.starts_with("-- ")).collect())
        .unwrap_or_default()
}

pub fn status(args: &[String]) -> Result<(), String> {
    if let Some(a) = args.first() {
        return Err(format!("unknown option {a} (filemag status takes none)"));
    }
    let ok = |s: &str| println!("  ✓ {s}");
    let no = |s: &str| println!("  ✗ {s}");
    println!("filemag {}", env!("CARGO_PKG_VERSION"));
    let installed = Path::new(UNIT).exists() && Path::new(HELPER).exists();
    if installed {
        ok(&format!("{HELPER}, systemd service {LABEL}"));
    } else {
        no("background recorder not installed (sudo filemag install)");
    }
    match daemon::connect(daemon::SOCKET) {
        Some((hello, _)) => {
            let note = if hello.version != env!("CARGO_PKG_VERSION") {
                format!(" (version {}; run sudo filemag install to update)", hello.version)
            } else {
                String::new()
            };
            ok(&format!("recording, pids {:?}{note}", hello.pids));
        }
        None if installed => no(&format!("not running right now (journalctl -u {LABEL})")),
        None => {}
    }
    let db = history::default_path(&sys::user_home());
    match history::open_read(&db) {
        Ok(Some(conn)) => {
            let size = std::fs::metadata(&db).map(|m| m.len()).unwrap_or(0);
            match (history::oldest(&conn).ok().flatten(), history::newest(&conn).ok().flatten()) {
                (Some(o), Some(n)) => ok(&format!(
                    "history {} → {}, {} KB, {}",
                    sys::short_when(o),
                    sys::short_when(n),
                    commas(size / 1024),
                    db.display()
                )),
                _ => ok(&format!("history empty so far, {}", db.display())),
            }
        }
        _ => no(&format!("no history yet at {}", db.display())),
    }
    if installed {
        let log = last_log_lines(3);
        if !log.is_empty() {
            println!("\nlast lines of journalctl -u {LABEL}:");
            for l in log {
                println!("  {l}");
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_runs_the_root_copy_for_one_user() {
        let u = unit("me", 1000, 1000, "/home/me", 7);
        assert!(u.contains(&format!("ExecStart={HELPER} daemon --keep 7")));
        assert!(u.contains("SUDO_USER=me SUDO_UID=1000 SUDO_GID=1000 HOME=/home/me"));
        assert!(u.contains("WantedBy=multi-user.target"));
    }
}
