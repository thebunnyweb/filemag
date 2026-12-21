//! `sudo filemag install | uninstall`, `filemag status`: the background recorder.
//!
//! eslogger needs Full Disk Access, and macOS ties that permission to the code
//! signature of the program asking. A plain build is "ad-hoc" signed, so every
//! upgrade looks like a new program and the permission is lost. Without a paid
//! Apple account, the fix is a code-signing certificate made on this Mac:
//!
//! - once: a self-signed certificate (code signing only) in its own keychain file,
//!   `/Library/Application Support/filemag/signing.keychain-db`, readable by root only.
//!   Nothing goes into your login or System keychain, and nothing is trusted system-wide.
//! - every install: copy this binary to root-owned `/Library/PrivilegedHelperTools/filemagd`
//!   (never run as root from user-writable Homebrew folders), sign it with that
//!   certificate, and (re)start the LaunchDaemon. Same certificate, same identity:
//!   Full Disk Access survives upgrades.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::daemon;
use crate::history;
use crate::output::commas;
use crate::sys;

pub const LABEL: &str = "dev.filemag.daemon";
pub const HELPER: &str = "/Library/PrivilegedHelperTools/filemagd";
pub const PLIST: &str = "/Library/LaunchDaemons/dev.filemag.daemon.plist";
pub const LOG: &str = "/var/log/filemag.log";
const SUPPORT: &str = "/Library/Application Support/filemag";
const CERT_NAME: &str = "filemag local code signing";
const FDA_URL: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles";

fn keychain(dir: &Path) -> PathBuf {
    dir.join("signing.keychain-db")
}

fn pass_file(dir: &Path) -> PathBuf {
    dir.join("signing.pass")
}

/// Run a command; its stdout, or an error with its stderr.
fn cmd(program: &str, args: &[&str]) -> Result<String, String> {
    let out = Command::new(program).args(args).output().map_err(|e| format!("can't run {program}: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        Err(format!("{program} {} failed: {}", args.first().unwrap_or(&""), err.trim()))
    }
}

fn random_hex(bytes: usize) -> Result<String, String> {
    use std::io::Read;
    let mut buf = vec![0u8; bytes];
    std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut buf)).map_err(|e| e.to_string())?;
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
}

fn write_private(path: &Path, text: &str) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| format!("can't write {}: {e}", path.display()))?;
    f.write_all(text.as_bytes()).map_err(|e| e.to_string())
}

// ───────────────────────────── Signing ─────────────────────────────

/// The signing keychain in `dir`, made on first use. Returns (keychain, password, cert SHA-1).
pub fn signing_identity(dir: &Path) -> Result<(PathBuf, String, String), String> {
    let kc = keychain(dir);
    let pf = pass_file(dir);
    if !(kc.exists() && pf.exists()) {
        make_identity(dir)?;
    }
    let pass = std::fs::read_to_string(&pf).map_err(|e| format!("can't read {}: {e}", pf.display()))?;
    let kcs = kc.to_str().ok_or("odd keychain path")?;
    cmd("/usr/bin/security", &["unlock-keychain", "-p", pass.trim(), kcs])?;
    let sha = identity_sha(kcs)?.ok_or("the signing keychain has no identity; run sudo filemag uninstall, then install again")?;
    Ok((kc, pass.trim().to_string(), sha))
}

/// SHA-1 of our identity in `kc`, as `security find-identity` lists it.
fn identity_sha(kc: &str) -> Result<Option<String>, String> {
    // No -v: a self-signed certificate isn't "valid" (trusted), and doesn't need to be.
    let out = cmd("/usr/bin/security", &["find-identity", "-p", "codesigning", kc])?;
    Ok(out
        .lines()
        .find(|l| l.contains(CERT_NAME))
        .and_then(|l| l.split_whitespace().nth(1))
        .filter(|h| h.len() == 40)
        .map(str::to_string))
}

fn make_identity(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("can't create {}: {e}", dir.display()))?;
    let tmp = dir.join(format!(".make-cert-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir(&tmp).map_err(|e| e.to_string())?;
    let result = (|| {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
        let p = |name: &str| tmp.join(name).display().to_string();
        std::fs::write(
            p("cert.cnf"),
            format!(
                "[req]\ndistinguished_name=dn\nprompt=no\nx509_extensions=ext\n\
                 [dn]\nCN={CERT_NAME}\n\
                 [ext]\nbasicConstraints=critical,CA:false\nkeyUsage=critical,digitalSignature\n\
                 extendedKeyUsage=critical,codeSigning\nsubjectKeyIdentifier=hash\n"
            ),
        )
        .map_err(|e| e.to_string())?;
        // LibreSSL from macOS on purpose: its .p12 files are ones `security import` reads.
        let ssl = "/usr/bin/openssl";
        cmd(ssl, &["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "36500", "-config", &p("cert.cnf"), "-keyout", &p("key.pem"), "-out", &p("cert.pem")])?;
        let p12_pass = random_hex(16)?;
        cmd(ssl, &["pkcs12", "-export", "-inkey", &p("key.pem"), "-in", &p("cert.pem"), "-out", &p("id.p12"), "-passout", &format!("pass:{p12_pass}")])?;

        let kc_pass = random_hex(24)?;
        let kc = keychain(dir);
        let kcs = kc.to_str().ok_or("odd keychain path")?;
        let _ = std::fs::remove_file(&kc);
        // create-keychain also adds the new keychain to the search list; put the list back.
        let before = search_list();
        let made = cmd("/usr/bin/security", &["create-keychain", "-p", &kc_pass, kcs]);
        if let Some(list) = before {
            let mut args = vec!["list-keychains", "-d", "user", "-s"];
            args.extend(list.iter().map(String::as_str));
            let _ = cmd("/usr/bin/security", &args);
        }
        made?;
        cmd("/usr/bin/security", &["set-keychain-settings", kcs])?; // never auto-lock
        cmd("/usr/bin/security", &["unlock-keychain", "-p", &kc_pass, kcs])?;
        cmd("/usr/bin/security", &["import", &p("id.p12"), "-k", kcs, "-f", "pkcs12", "-P", &p12_pass, "-T", "/usr/bin/codesign"])?;
        // Let codesign use the key without a password dialog.
        cmd("/usr/bin/security", &["set-key-partition-list", "-S", "apple-tool:,apple:,codesign:", "-s", "-k", &kc_pass, kcs])?;
        write_private(&pass_file(dir), &kc_pass)
    })();
    let _ = std::fs::remove_dir_all(&tmp);
    result
}

fn search_list() -> Option<Vec<String>> {
    let out = cmd("/usr/bin/security", &["list-keychains", "-d", "user"]).ok()?;
    Some(out.lines().map(|l| l.trim().trim_matches('"').to_string()).filter(|l| !l.is_empty()).collect())
}

/// Sign `file` with the identity in `dir`, as `identifier`.
pub fn sign(file: &Path, dir: &Path, identifier: &str) -> Result<(), String> {
    let (kc, _, sha) = signing_identity(dir)?;
    let f = file.to_str().ok_or("odd path")?;
    cmd(
        "/usr/bin/codesign",
        &["--force", "--sign", &sha, "--keychain", kc.to_str().unwrap_or_default(), "--identifier", identifier, "--timestamp=none", f],
    )?;
    Ok(())
}

/// Who signed it: Some("filemag local code signing"), Some("ad-hoc"), or None if unsigned.
pub fn signer(file: &str) -> Option<String> {
    let out = Command::new("/usr/bin/codesign").args(["-dvv", file]).output().ok()?;
    let text = String::from_utf8_lossy(&out.stderr);
    if let Some(a) = text.lines().find_map(|l| l.strip_prefix("Authority=")) {
        return Some(a.to_string());
    }
    text.contains("Signature=adhoc").then(|| "ad-hoc".to_string())
}

// ───────────────────────────── LaunchDaemon ─────────────────────────────

fn xml(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// launchd runs the daemon as root, but on behalf of one person: their home folder
/// (for ~ and sensitive paths) and their ownership of the history file.
pub fn plist(user: &str, uid: u32, gid: u32, home: &str, keep_days: u64) -> String {
    let args = ["daemon".to_string(), "--home".into(), home.into(), "--keep".into(), keep_days.to_string()];
    let args: String = args.iter().map(|a| format!("\n        <string>{}</string>", xml(a))).collect();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{HELPER}</string>{args}
    </array>
    <key>EnvironmentVariables</key>
    <dict>
        <key>SUDO_USER</key>
        <string>{user}</string>
        <key>SUDO_UID</key>
        <string>{uid}</string>
        <key>SUDO_GID</key>
        <string>{gid}</string>
    </dict>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <true/>
    <key>ThrottleInterval</key>
    <integer>30</integer>
    <key>ProcessType</key>
    <string>Background</string>
    <key>LowPriorityIO</key>
    <true/>
    <key>StandardErrorPath</key>
    <string>{LOG}</string>
</dict>
</plist>
"#,
        user = xml(user)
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

fn stop_daemon() {
    let _ = cmd("/bin/launchctl", &["bootout", &format!("system/{LABEL}")]);
}

pub fn install(args: &[String]) -> Result<(), String> {
    let mut keep = history::DEFAULT_KEEP_DAYS;
    let mut adhoc = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--keep" => keep = it.next().and_then(|v| v.parse().ok()).ok_or("--keep needs a number of days")?,
            "--ad-hoc" => adhoc = true,
            "-h" | "--help" => {
                println!(
                    "sudo filemag install [--keep DAYS] [--ad-hoc]\n\n\
                     Installs the background recorder: copies filemag to {HELPER}, signs it with a\n\
                     certificate made on this Mac (so Full Disk Access survives upgrades), and starts it.\n\
                     Run it again after every upgrade. --ad-hoc skips the certificate (Full Disk\n\
                     Access then has to be given again after each upgrade)."
                );
                return Ok(());
            }
            other => return Err(format!("unknown option {other} (try sudo filemag install --help)")),
        }
    }
    need_root("install")?;
    let (user, uid, gid) = sudo_user()?;
    let home = sys::user_home();
    let say = |s: &str| println!("  {s}");
    println!("filemag: installing the background recorder");

    // 1. A root-owned copy: launchd must never run a file that you (or malware as you) can replace.
    let me = std::env::current_exe().and_then(|p| p.canonicalize()).map_err(|e| e.to_string())?;
    let tmp = PathBuf::from(format!("{HELPER}.new"));
    std::fs::create_dir_all("/Library/PrivilegedHelperTools").map_err(|e| e.to_string())?;
    if me != Path::new(HELPER) {
        std::fs::copy(&me, &tmp).map_err(|e| format!("can't copy to {}: {e}", tmp.display()))?;
    } else {
        std::fs::copy(HELPER, &tmp).map_err(|e| e.to_string())?;
    }
    {
        use std::os::unix::fs::PermissionsExt;
        std::os::unix::fs::chown(&tmp, Some(0), Some(0)).map_err(|e| e.to_string())?;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
    }

    // 2. Sign it with this Mac's certificate.
    let signed = if adhoc {
        cmd("/usr/bin/codesign", &["--force", "--sign", "-", "--identifier", LABEL, tmp.to_str().unwrap_or_default()]).map(|_| false)
    } else {
        match sign(&tmp, Path::new(SUPPORT), LABEL) {
            Ok(()) => Ok(true),
            Err(e) => {
                say(&format!("couldn't sign with a local certificate ({e}); using ad-hoc signing"));
                cmd("/usr/bin/codesign", &["--force", "--sign", "-", "--identifier", LABEL, tmp.to_str().unwrap_or_default()]).map(|_| false)
            }
        }
    }?;
    stop_daemon();
    std::fs::rename(&tmp, HELPER).map_err(|e| format!("can't replace {HELPER}: {e}"))?;
    say(&format!("✓ {HELPER} ({})", if signed { "signed with this Mac's filemag certificate" } else { "ad-hoc signed" }));

    // 3. The LaunchDaemon.
    std::fs::write(PLIST, plist(&user, uid, gid, &home, keep)).map_err(|e| format!("can't write {PLIST}: {e}"))?;
    cmd("/bin/launchctl", &["bootstrap", "system", PLIST])?;
    say(&format!("✓ {PLIST} (starts at boot, history kept {keep} days)"));

    // 4. Running, or waiting for Full Disk Access?
    for _ in 0..30 {
        if let Some((hello, _)) = daemon::connect(daemon::SOCKET) {
            say(&format!("✓ recording (version {})", hello.version));
            println!("\ndone. Watch live without sudo:  filemag\nCheck on it any time:          filemag status");
            return Ok(());
        }
        if last_log_lines(5).iter().any(|l| l.contains("Full Disk Access")) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    println!(
        "\none more step: give the recorder Full Disk Access (once; it survives upgrades{}).\n\
         \n  1. System Settings is opening at Privacy & Security → Full Disk Access.\n\
         \x20 2. Click +, press ⌘⇧G, paste {HELPER} and click Open\n\
         \x20    (or drag filemagd from the Finder window that just opened into the list).\n\
         \x20 3. Make sure its switch is on.\n\
         \nThe recorder retries every 30 seconds; `filemag status` shows when it's recording.",
        if signed { "" } else { ", but not with ad-hoc signing" }
    );
    let uid_s = uid.to_string();
    let _ = cmd("/bin/launchctl", &["asuser", &uid_s, "/usr/bin/sudo", "-u", &user, "/usr/bin/open", FDA_URL]);
    let _ = cmd("/bin/launchctl", &["asuser", &uid_s, "/usr/bin/sudo", "-u", &user, "/usr/bin/open", "-R", HELPER]);
    Ok(())
}

pub fn uninstall(args: &[String]) -> Result<(), String> {
    let purge = args.iter().any(|a| a == "--purge");
    if let Some(a) = args.iter().find(|a| *a != "--purge") {
        return Err(format!("unknown option {a} (sudo filemag uninstall [--purge])"));
    }
    need_root("uninstall")?;
    println!("filemag: removing the background recorder");
    stop_daemon();
    let mut gone = Vec::new();
    for p in [PLIST, HELPER, daemon::SOCKET, LOG] {
        if std::fs::remove_file(p).is_ok() {
            gone.push(p.to_string());
        }
    }
    if std::fs::remove_dir_all(SUPPORT).is_ok() {
        gone.push(format!("{SUPPORT} (the signing certificate)"));
    }
    if purge {
        let dir = history::default_path(&sys::user_home());
        if let Some(d) = dir.parent() {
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
    println!("\nlast step, by hand: System Settings → Privacy & Security → Full Disk Access → select filemagd → −");
    Ok(())
}

/// The recorder's log is cut back to its last lines once it passes the first size.
const LOG_MAX: u64 = 1024 * 1024;
const LOG_KEEP: u64 = 128 * 1024;

/// Keep the log small: without Full Disk Access the recorder fails, and logs it,
/// every 30 seconds. Called when the recorder starts, before anything else writes.
/// Does nothing unless our stderr is the log (launchd set it up).
pub fn cap_log() {
    use std::os::unix::fs::MetadataExt;
    let mut err: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(2, &mut err) } != 0 {
        return;
    }
    if !std::fs::metadata(LOG).is_ok_and(|m| m.ino() == err.st_ino && m.dev() == err.st_dev as u64) {
        return;
    }
    // Append mode, so writes after the cut land at the new end of the file.
    unsafe {
        let flags = libc::fcntl(2, libc::F_GETFL);
        libc::fcntl(2, libc::F_SETFL, flags | libc::O_APPEND);
    }
    let _ = trim_file(Path::new(LOG), LOG_MAX, LOG_KEEP);
}

/// If `path` is over `max` bytes, keep only whole lines from its last `keep`.
/// The same file is rewritten in place, since another process has it open.
fn trim_file(path: &Path, max: u64, keep: u64) -> std::io::Result<bool> {
    use std::io::{Read, Seek, SeekFrom, Write};
    let mut f = std::fs::OpenOptions::new().read(true).write(true).open(path)?;
    let len = f.metadata()?.len();
    if len <= max {
        return Ok(false);
    }
    f.seek(SeekFrom::Start(len.saturating_sub(keep)))?;
    let mut tail = Vec::new();
    f.read_to_end(&mut tail)?;
    let start = tail.iter().position(|&b| b == b'\n').map_or(0, |i| i + 1);
    f.set_len(0)?;
    f.seek(SeekFrom::Start(0))?;
    f.write_all(&tail[start..])?;
    Ok(true)
}

fn last_log_lines(n: usize) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(LOG) else { return Vec::new() };
    let lines: Vec<String> = text.lines().map(str::to_string).collect();
    lines[lines.len().saturating_sub(n)..].to_vec()
}

pub fn status(args: &[String]) -> Result<(), String> {
    if let Some(a) = args.first() {
        return Err(format!("unknown option {a} (filemag status takes none)"));
    }
    let ok = |s: &str| println!("  ✓ {s}");
    let no = |s: &str| println!("  ✗ {s}");
    println!("filemag {}", env!("CARGO_PKG_VERSION"));
    let installed = Path::new(PLIST).exists() && Path::new(HELPER).exists();
    if !installed {
        no("background recorder not installed (sudo filemag install)");
    } else {
        match signer(HELPER).as_deref() {
            Some(CERT_NAME) => ok(&format!("{HELPER}, signed with this Mac's certificate")),
            Some(other) => ok(&format!("{HELPER}, signed: {other} (Full Disk Access resets on upgrade)")),
            None => no(&format!("{HELPER} is not signed (sudo filemag install)")),
        }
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
        None if installed => {
            if last_log_lines(5).iter().any(|l| l.contains("Full Disk Access")) {
                no(&format!("waiting for Full Disk Access for {HELPER}"));
            } else {
                no("not running right now (see the log below)");
            }
        }
        None => {}
    }
    let db = history::default_path(&sys::user_home());
    match history::open_read(&db) {
        Ok(Some(conn)) => {
            let size = std::fs::metadata(&db).map(|m| m.len()).unwrap_or(0);
            let newest = history::newest(&conn).ok().flatten();
            let oldest = history::oldest(&conn).ok().flatten();
            match (oldest, newest) {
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
    let log = last_log_lines(3);
    if !log.is_empty() {
        println!("\nlast lines of {LOG}:");
        for l in log {
            println!("  {l}");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Makes a certificate and signs a copy of a binary, all in a temp folder.
    /// `cargo test -- --ignored signs_with_a_local_certificate`
    #[test]
    #[ignore]
    fn signs_with_a_local_certificate() {
        let before = search_list();
        let dir = std::env::temp_dir().join(format!("filemag-sign-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("filemagd");
        std::fs::copy(std::env::current_exe().unwrap(), &bin).unwrap();
        sign(&bin, &dir, LABEL).unwrap();
        // Signing again reuses the same certificate.
        let (_, _, sha1) = signing_identity(&dir).unwrap();
        sign(&bin, &dir, LABEL).unwrap();
        let (_, _, sha2) = signing_identity(&dir).unwrap();
        assert_eq!(sha1, sha2);
        assert_eq!(signer(bin.to_str().unwrap()).as_deref(), Some(CERT_NAME));
        let req = Command::new("/usr/bin/codesign").args(["-d", "-r-", bin.to_str().unwrap()]).output().unwrap();
        let req = String::from_utf8_lossy(&req.stdout).into_owned() + &String::from_utf8_lossy(&req.stderr);
        assert!(req.contains(&format!("identifier \"{LABEL}\"")), "{req}");
        assert!(req.contains("certificate leaf = H\"") || req.contains("certificate root = H\""), "{req}");
        println!("{req}");
        assert_eq!(search_list(), before, "the keychain search list changed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn log_keeps_its_last_lines() {
        use std::io::Write;
        let p = std::env::temp_dir().join(format!("filemag-log-{}", std::process::id()));
        let lines: String = (0..1000).map(|i| format!("line {i:04}\n")).collect();
        std::fs::write(&p, &lines).unwrap();
        // Another handle in append mode, like the recorder's stderr.
        let mut open = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
        assert!(!trim_file(&p, 10_000, 95).unwrap(), "exactly the limit is fine");
        assert!(trim_file(&p, 9_999, 95).unwrap());
        writeln!(open, "after").unwrap();
        let got = std::fs::read_to_string(&p).unwrap();
        assert!(got.starts_with("line 0991\n") && got.ends_with("line 0999\nafter\n"), "{got}");
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn plist_runs_the_root_copy_for_one_user() {
        let p = plist("me & you", 501, 20, "/Users/me", 7);
        assert!(p.contains(&format!("<string>{HELPER}</string>\n        <string>daemon</string>")));
        assert!(p.contains("<string>me &amp; you</string>"));
        assert!(p.contains("<key>SUDO_UID</key>\n        <string>501</string>"));
        assert!(p.contains("<string>--keep</string>\n        <string>7</string>"));
    }
}
