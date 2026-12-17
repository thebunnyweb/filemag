//! Plain rules (no guessing): which process is an AI agent, which events are
//! system noise, and which paths are sensitive.

use crate::event::Op;

pub fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Is this process a known coding agent? Checked from the acting process up
/// through its parents, so `rg` started by Claude Code counts as Claude Code.
pub fn agent_name(exe: &str, args: &[String]) -> Option<&'static str> {
    let base = basename(exe);
    let by_name = match base {
        "claude" => Some("Claude Code"),
        "codex" => Some("Codex"),
        "cursor-agent" => Some("Cursor Agent"),
        "gemini" => Some("Gemini CLI"),
        "aider" => Some("Aider"),
        "opencode" => Some("opencode"),
        "goose" => Some("Goose"),
        "amp" => Some("Amp"),
        _ => None,
    };
    if by_name.is_some() {
        return by_name;
    }
    // Agents started as scripts: `node …/claude`, `python -m aider`, …
    let is_runtime = matches!(base, "node" | "bun" | "deno" | "python" | "python3") || base.starts_with("python3.");
    if is_runtime {
        for a in args.iter().skip(1).take(3) {
            let s = a.as_str();
            let b = basename(s);
            if s.contains("@anthropic-ai/claude-code") || b == "claude" {
                return Some("Claude Code");
            }
            if s.contains("@openai/codex") || b == "codex" {
                return Some("Codex");
            }
            if s.contains("gemini-cli") || b == "gemini" {
                return Some("Gemini CLI");
            }
            if b == "aider" {
                return Some("Aider");
            }
        }
    }
    None
}

/// The outermost `.app` bundle in a path:
/// "/Applications/Claude.app/Contents/Frameworks/Claude Helper.app/…" -> "Claude".
/// On Linux, apps have no bundles: see [`linux_app`].
pub fn app_bundle(exe: &str) -> Option<&str> {
    if let Some(i) = exe.find(".app/") {
        let start = exe[..i].rfind('/').map(|j| j + 1).unwrap_or(0);
        return Some(&exe[start..i]);
    }
    if cfg!(target_os = "linux") {
        linux_app(exe)
    } else {
        None
    }
}

/// A Linux app's name from where it's installed: a terminal by its program
/// name, else the folder it lives in: /usr/lib/firefox/firefox -> "firefox",
/// /opt/google/chrome/chrome -> "chrome", /usr/share/code/code -> "code",
/// /snap/spotify/… -> "spotify".
pub fn linux_app(exe: &str) -> Option<&str> {
    let base = basename(exe);
    if TERMINALS.contains(&base) {
        return Some(base);
    }
    // Folders under /usr/lib and /usr/share that hold libraries, not apps.
    const NOT_APPS: &[&str] = &[
        "systemd", "jvm", "x86_64-linux-gnu", "aarch64-linux-gnu", "gcc", "llvm", "python3", "python3.12",
        "node_modules", "dbus-1.0", "polkit-1", "udisks2", "gvfs", "gnome-settings-daemon", "tracker3",
        "evolution-data-server", "xorg", "xdg-desktop-portal", "at-spi2-core", "bluetooth", "cups", "snapd",
        "apt", "dpkg", "git-core", "openssh", "ibus", "fwupd", "colord", "packagekit", "NetworkManager",
        // Package managers' own folders in /opt: name what they run, not them.
        "homebrew", "local", "bin", "conda", "miniconda3", "anaconda3", "miniforge3", "rocm", "cuda",
    ];
    const VENDORS: &[&str] = &["google", "microsoft", "brave.com", "jetbrains", "vivaldi"];
    for root in ["/opt/", "/snap/", "/usr/lib/", "/usr/lib64/", "/usr/share/", "/usr/local/lib/"] {
        let Some(rest) = exe.strip_prefix(root) else { continue };
        let mut parts = rest.split('/');
        let mut dir = parts.next()?;
        if VENDORS.contains(&dir) {
            dir = parts.next()?;
        }
        let under = parts.next().is_some(); // a folder, not a file right in root
        let libish = dir.starts_with("python") || dir.starts_with("perl") || dir.starts_with("ruby") || dir.starts_with("lib");
        if under && !dir.is_empty() && !NOT_APPS.contains(&dir) && !libish {
            return Some(dir);
        }
        return None;
    }
    None
}

/// Terminal apps. What runs inside them is named by the command, not the
/// terminal: "sandbox via Ghostty", not "Ghostty".
const TERMINALS: &[&str] = &[
    "Ghostty", "Terminal", "iTerm", "iTerm2", "WezTerm", "Alacritty", "kitty", "Warp", "Hyper", "Tabby", "Rio",
    // Linux, by program name.
    "gnome-terminal-server", "konsole", "xterm", "uxterm", "alacritty", "wezterm-gui", "ghostty", "foot",
    "tilix", "terminator", "xfce4-terminal", "kgx", "ptyxis", "lxterminal", "mate-terminal", "qterminal",
    "urxvt", "st", "warp-terminal", "tabby", "rio", "contour", "cool-retro-term",
];

const SHELLS: &[&str] = &["zsh", "bash", "sh", "fish", "nu", "dash", "tcsh", "csh", "ksh", "-zsh", "-bash"];

pub fn is_terminal(app: &str) -> bool {
    TERMINALS.contains(&app)
}

pub fn is_shell(name: &str) -> bool {
    SHELLS.contains(&name)
}

fn is_runtime(base: &str) -> bool {
    matches!(base, "node" | "bun" | "deno" | "python" | "python3" | "ruby" | "perl" | "tsx" | "ts-node")
        || base.starts_with("python3.")
}

/// A short name for a command: the program, or for `node`/`python` the
/// script it runs. `node …/sandbox/dist/cli.js` -> "sandbox",
/// `node …/.bin/mcp-server-filesystem` -> "mcp-server-filesystem",
/// `python3 -m http.server` -> "http.server".
pub fn command_name(exe: &str, args: &[String]) -> String {
    let base = basename(exe);
    if is_runtime(base) {
        let mut it = args.iter().skip(1);
        while let Some(a) = it.next() {
            if a == "-m" {
                if let Some(m) = it.next() {
                    return m.clone();
                }
            }
            if a.starts_with('-') {
                continue;
            }
            return script_label(a);
        }
    }
    base.to_string()
}

fn script_label(script: &str) -> String {
    const GENERIC: &[&str] = &["cli", "index", "main", "__main__", "app", "server", "run", "start", "bin"];
    const SKIP_DIRS: &[&str] = &["dist", "bin", "lib", "src", "build", "out", ".bin", "node_modules", "esm", "cjs"];
    let mut parts = script.trim_end_matches('/').rsplit('/');
    let file = parts.next().unwrap_or(script);
    let stem = file.split('.').next().filter(|s| !s.is_empty()).unwrap_or(file);
    if !GENERIC.contains(&stem) {
        return stem.to_string();
    }
    parts.find(|d| !d.is_empty() && !SKIP_DIRS.contains(d)).unwrap_or(stem).to_string()
}

/// Processes named by a bundle id: system extensions and privileged helpers
/// ("com.objective-see.lulu.extension").
pub fn bundle_id_exe(exe: &str) -> Option<&str> {
    let base = basename(exe);
    let tld = ["com.", "org.", "io.", "net.", "dev.", "app.", "me.", "co."];
    let looks_like_id = base.matches('.').count() >= 2 && tld.iter().any(|t| base.starts_with(t));
    let installed = exe.starts_with("/Library/SystemExtensions/") || exe.starts_with("/Library/PrivilegedHelperTools/");
    (looks_like_id || installed).then_some(base)
}

/// A readable name from a bundle id, when no installed app shares its
/// prefix: "com.objective-see.lulu.extension" -> "Lulu".
pub fn pretty_bundle_id(id: &str) -> String {
    const GENERIC: &[&str] = &[
        "com", "org", "io", "net", "dev", "app", "me", "co", "macos", "mac", "osx", "helper", "extension",
        "systemextension", "daemon", "agent", "service", "xpc", "privhelper", "launcher", "shield",
    ];
    let pick = id.split('.').skip(1).filter(|p| !GENERIC.contains(&p.to_ascii_lowercase().as_str())).last();
    let p = pick.unwrap_or(id);
    let mut c = p.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => id.to_string(),
    }
}

/// How many leading dot-separated parts two bundle ids share.
pub fn shared_id_parts(a: &str, b: &str) -> usize {
    a.split('.').zip(b.split('.')).take_while(|(x, y)| x.eq_ignore_ascii_case(y)).count()
}

/// System daemons that read and write files all day (Spotlight, Time Machine, …).
const NOISE_PROCS: &[&str] = &[
    "mds", "mds_stores", "mdworker", "mdworker_shared", "mdsync", "mdbulkimport", "corespotlightd",
    "fseventsd", "backupd", "backupd-helper", "cfprefsd", "distnoted", "logd", "syslogd", "notifyd",
    "opendirectoryd", "trustd", "secinitd", "containermanagerd", "lsd", "coreservicesd", "launchd",
    "runningboardd", "tccd", "syspolicyd", "XprotectService", "softwareupdated", "mediaanalysisd",
    "photoanalysisd", "bird", "cloudd", "nsurlsessiond", "revisiond", "diskarbitrationd",
    "UserEventAgent", "kernel_task", "filecoordinationd", "iconservicesagent", "iconservicesd",
    "apfsd", "systemstats", "powerd", "symptomsd", "analyticsd", "rapportd", "sharingd", "locationd",
    "ReportCrash", "deleted", "spindump", "sandboxd", "amfid", "securityd", "configd", "mDNSResponder",
    // Linux
    "systemd", "systemd-journald", "systemd-udevd", "systemd-logind", "systemd-resolved", "systemd-oomd",
    "systemd-timesyncd", "systemd-networkd", "systemd-userdbd", "systemd-tmpfiles", "dbus-daemon",
    "dbus-broker", "dbus-broker-launch", "udisksd", "polkitd", "NetworkManager", "ModemManager",
    "wpa_supplicant", "accounts-daemon", "rsyslogd", "cron", "crond", "anacron", "irqbalance", "thermald",
    "upowerd", "fwupd", "colord", "avahi-daemon", "cupsd", "cups-browsed", "packagekitd", "snapd",
    "tracker-miner-fs-3", "tracker-extract-3", "baloo_file", "baloo_file_extractor", "localsearch-3",
    "gvfsd", "gvfsd-fuse", "gvfsd-metadata", "gvfs-udisks2-volume-monitor", "xdg-document-portal",
    "xdg-desktop-portal", "xdg-permission-store", "pipewire", "wireplumber", "pipewire-pulse", "pulseaudio",
    "at-spi2-registryd", "at-spi-bus-launcher", "ibus-daemon", "fprintd", "bluetoothd", "unattended-upgr",
    "kworker", "ksoftirqd", "auditd", "chronyd", "ntpd", "sshd", "agetty", "login", "containerd",
];

/// Where Apple's own background processes live. (Not /System/Applications:
/// Terminal, Preview, Notes are user apps.)
const SYSTEM_PREFIXES: &[&str] = &[
    "/System/Library/",
    "/usr/libexec/",
    "/usr/sbin/",
    "/sbin/",
    "/Library/Apple/",
    "/System/iOSSupport/",
];

/// System-located apps people care about.
const SYSTEM_KEEP: &[&str] = &["Finder"];

/// Is the app (the thing we attributed the event to) a system background process?
pub fn is_noise_app(app_exe: &str, app_name: &str) -> bool {
    if SYSTEM_KEEP.contains(&app_name) || is_terminal(app_name) {
        return false;
    }
    NOISE_PROCS.contains(&basename(app_exe)) || SYSTEM_PREFIXES.iter().any(|p| app_exe.starts_with(p))
}

/// Paths that are noise whatever the operation.
const NOISE_ANY: &[&str] = &[
    "/dev/",
    "/System/",
    "/private/var/db/",
    "/private/var/folders/",
    "/var/folders/",
    "/private/var/run/",
    "/private/var/vm/",
    "/Library/Caches/",
    "/.vol/",
    // Linux
    "/proc/",
    "/sys/",
    "/run/",
    "/var/cache/",
    "/var/lib/systemd/",
    "/var/log/journal/",
    "/var/lib/apt/lists/",
    "/var/lib/dpkg/",
    "/var/lib/flatpak/",
    "/snap/",
];

/// Paths where reads are noise (loading libraries, app resources, config) but
/// writes are still worth seeing.
const NOISE_READS: &[&str] = &[
    "/usr/lib/",
    "/usr/share/",
    "/usr/libexec/",
    "/Library/Apple/",
    "/Library/Frameworks/",
    "/Library/Preferences/",
    "/private/etc/",
    "/etc/",
    "/opt/homebrew/Cellar/",
    "/opt/homebrew/lib/",
    "/opt/homebrew/opt/",
    "/usr/local/Cellar/",
    "/usr/local/lib/",
    "/Applications/",
    "/bin/",
    "/sbin/",
    "/usr/bin/",
    // Linux
    "/lib/",
    "/lib64/",
    "/usr/lib64/",
    "/usr/local/share/",
    "/usr/sbin/",
    "/nix/store/",
    "/var/lib/snapd/",
];

/// Reads under these, anywhere, are a runtime loading its own code
/// (node_modules, Python packages, installed toolchains).
const RUNTIME_READS: &[&str] = &[
    "/node_modules/",
    "/site-packages/",
    "/__pycache__/",
    "/node-compile-cache/",
    "/.npm/_npx/",
    "/.npm/_cacache/",
    "/.local/share/mise/installs/",
    "/.nvm/versions/",
    "/.pyenv/versions/",
    "/.rustup/toolchains/",
    "/.cargo/registry/",
    "/.bun/install/",
    "/.volta/tools/",
    "/.asdf/installs/",
];

const HOME_NOISE_ANY: &[&str] = &[
    "/Library/Caches/",
    "/Library/Logs/",
    "/Library/Saved Application State/",
    "/Library/HTTPStorages/",
    "/Library/WebKit/",
    // Linux
    "/.cache/",
    "/.local/share/recently-used.xbel",
    "/.local/share/gvfs-metadata/",
    "/.local/state/wireplumber/",
];

const HOME_NOISE_READS: &[&str] = &[
    "/Library/Preferences/",
    "/Library/Fonts/",
    // Linux
    "/.local/share/fonts/",
    "/.fonts/",
    "/.local/share/icons/",
    "/.icons/",
    "/.config/fontconfig/",
    "/.config/dconf/",
    "/.config/gtk-3.0/",
    "/.config/gtk-4.0/",
    "/.local/share/mime/",
];

pub fn is_noise_path(path: &str, op: Op, home: &str) -> bool {
    if path == "/" || path.ends_with("/.DS_Store") {
        return true;
    }
    if NOISE_ANY.iter().any(|p| path.starts_with(p)) {
        return true;
    }
    let reading = matches!(op, Op::Read | Op::List);
    if reading && NOISE_READS.iter().any(|p| path.starts_with(p)) {
        return true;
    }
    // Linux apps installed in /opt load their own files from there.
    if reading && cfg!(target_os = "linux") && path.starts_with("/opt/") {
        return true;
    }
    if reading && RUNTIME_READS.iter().any(|p| path.contains(p)) {
        return true;
    }
    if let Some(rest) = path.strip_prefix(home) {
        if HOME_NOISE_ANY.iter().any(|p| rest.starts_with(p)) {
            return true;
        }
        if reading && HOME_NOISE_READS.iter().any(|p| rest.starts_with(p)) {
            return true;
        }
    }
    false
}

/// An app working in its own data folder (~/Library/Application Support/Firefox
/// for Firefox, ~/.mtplx for MTPLX, ~/.claude for Claude Code). Hidden by
/// default: it's the app's own business, not access to yours.
pub fn is_own_data(path: &str, app: &str, home: &str) -> bool {
    let Some(rest) = path.strip_prefix(home) else { return false };
    let under = |dir: &str| rest == dir || rest.strip_prefix(dir).is_some_and(|r| r.starts_with('/'));
    let support = |name: &str| under(&format!("/Library/Application Support/{name}"));
    let dot = app.to_ascii_lowercase().replace(' ', "");
    let alias = match app {
        "Claude Code" => under("/.claude") || rest.starts_with("/.claude.json"),
        "Visual Studio Code" | "code" => support("Code") || under("/.vscode") || under("/.config/Code"),
        "Cursor" | "cursor" => under("/.cursor") || under("/.config/Cursor"),
        "Google Chrome" => support("Google/Chrome"),
        "chrome" => under("/.config/google-chrome"),
        "firefox" | "thunderbird" => under("/.mozilla") || under("/.thunderbird") || under("/snap/firefox"),
        "Codex" => under("/.codex"),
        "Gemini CLI" => under("/.gemini"),
        _ => false,
    };
    alias || support(app) || under(&format!("/.{dot}")) || under(&format!("/.local/share/{dot}")) || under(&format!("/.config/{dot}"))
}

/// Folders and files under your home that hold secrets or private data.
const SENSITIVE_HOME: &[(&str, &str)] = &[
    ("/.ssh/", "ssh keys"),
    ("/.aws/", "aws credentials"),
    ("/.gnupg/", "gpg keys"),
    ("/.config/gh/", "github token"),
    ("/.kube/", "kubernetes config"),
    ("/.docker/config.json", "docker credentials"),
    ("/.netrc", "netrc"),
    ("/.npmrc", "npm token"),
    ("/.pypirc", "pypi token"),
    ("/.git-credentials", "git credentials"),
    ("/Library/Keychains/", "keychain"),
    ("/Library/Cookies/", "cookies"),
    ("/Library/Messages/", "messages"),
    ("/Library/Mail/", "mail"),
    ("/Library/Application Support/Google/Chrome/", "chrome profile"),
    ("/Library/Application Support/Firefox/", "firefox profile"),
    ("/Library/Safari/", "safari data"),
    // Linux
    ("/.mozilla/firefox/", "firefox profile"),
    ("/.config/google-chrome/", "chrome profile"),
    ("/.config/chromium/", "chromium profile"),
    ("/.config/BraveSoftware/", "brave profile"),
    ("/.local/share/keyrings/", "keyring"),
    ("/.password-store/", "pass store"),
    ("/.thunderbird/", "mail"),
];

/// System-wide places that hold secrets, outside any home folder. Apple's
/// own daemons (securityd, opendirectoryd, …) are hidden as noise anyway, so
/// what's left is third-party apps and your own commands.
const SENSITIVE_SYSTEM: &[(&str, &str)] = &[
    ("/Library/Keychains/", "system keychain"),
    ("/private/var/db/dslocal/nodes/Default/users/", "user accounts"),
    ("/private/var/db/sudo/", "sudo state"),
    ("/private/etc/sudoers", "sudoers"),
    ("/private/etc/master.passwd", "password hashes"),
    // Linux
    ("/etc/shadow", "password hashes"),
    ("/etc/gshadow", "group passwords"),
    ("/etc/sudoers", "sudoers"),
    ("/etc/ssh/ssh_host_", "ssh host keys"),
    ("/var/lib/sudo/", "sudo state"),
    ("/root/.ssh/", "root's ssh keys"),
];

/// Why a path is sensitive, if it is.
pub fn sensitive(path: &str, home: &str) -> Option<&'static str> {
    if let Some((_, label)) = SENSITIVE_SYSTEM.iter().find(|(p, _)| path.starts_with(p)) {
        return Some(label);
    }
    if let Some(rest) = path.strip_prefix(home) {
        if let Some((_, label)) = SENSITIVE_HOME.iter().find(|(p, _)| rest.starts_with(p)) {
            return Some(label);
        }
    }
    let base = basename(path);
    if base == ".env" || base.starts_with(".env.") {
        return Some("env file");
    }
    if base.starts_with("id_rsa") || base.starts_with("id_ed25519") || base.starts_with("id_ecdsa") {
        return Some("private key");
    }
    if base.ends_with(".pem") || base.ends_with(".p12") || base.ends_with(".key") {
        return Some("private key");
    }
    None
}

/// Some apps are supposed to touch their own sensitive data (ssh reads ssh
/// keys, Chrome reads its profile). Those aren't flagged.
pub fn expected_sensitive(label: &str, app: &str, actor: &str) -> bool {
    match label {
        "ssh keys" | "private key" => matches!(actor, "ssh" | "ssh-agent" | "ssh-add" | "ssh-keygen"),
        "chrome profile" => app == "Google Chrome",
        "firefox profile" => app == "Firefox",
        "safari data" | "cookies" => app == "Safari",
        "mail" => app == "Mail",
        "messages" => app == "Messages",
        "keychain" | "system keychain" => matches!(actor, "securityd" | "secd" | "security" | "trustd"),
        "sudoers" | "sudo state" => actor == "sudo",
        "user accounts" | "password hashes" => matches!(actor, "opendirectoryd" | "DirectoryService" | "login" | "su" | "sudo"),
        "github token" => actor == "gh",
        "aws credentials" => actor == "aws",
        "docker credentials" => matches!(actor, "docker" | "com.docker.backend"),
        "kubernetes config" => actor == "kubectl",
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agents() {
        assert_eq!(agent_name("/Users/x/.local/share/claude/versions/2.1.0/claude", &[]), Some("Claude Code"));
        assert_eq!(
            agent_name("/Users/x/Library/Application Support/Claude/claude-code/a/claude.app/Contents/MacOS/claude", &[]),
            Some("Claude Code")
        );
        let args = vec!["node".to_string(), "/opt/homebrew/lib/node_modules/@anthropic-ai/claude-code/cli.js".to_string()];
        assert_eq!(agent_name("/opt/homebrew/bin/node", &args), Some("Claude Code"));
        assert_eq!(agent_name("/Applications/Claude.app/Contents/MacOS/Claude", &[]), None);
        assert_eq!(agent_name("/usr/bin/git", &[]), None);
    }

    #[test]
    fn command_names() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let node = "/Users/x/.local/share/mise/installs/node/26/bin/node";
        assert_eq!(command_name(node, &a(&["node", "/Users/x/projects/mokalabs/packages/sandbox/dist/cli.js", "mock"])), "sandbox");
        assert_eq!(command_name(node, &a(&["node", "/Users/x/.npm/_npx/a3/node_modules/.bin/mcp-server-filesystem"])), "mcp-server-filesystem");
        assert_eq!(command_name(node, &a(&["node", "--version"])), "node");
        assert_eq!(command_name("/usr/bin/python3", &a(&["python3", "-m", "http.server"])), "http.server");
        assert_eq!(command_name("/opt/homebrew/bin/starship", &a(&["starship", "prompt"])), "starship");
    }

    #[test]
    fn bundle_ids() {
        let ext = "/Library/SystemExtensions/D9/com.objective-see.lulu.extension.systemextension/Contents/MacOS/com.objective-see.lulu.extension";
        assert_eq!(bundle_id_exe(ext), Some("com.objective-see.lulu.extension"));
        assert_eq!(bundle_id_exe("/bin/zsh"), None);
        assert_eq!(pretty_bundle_id("com.objective-see.lulu.extension"), "Lulu");
        assert_eq!(pretty_bundle_id("dev.orbstack.OrbStack.privhelper"), "OrbStack");
        assert_eq!(shared_id_parts("com.nordvpn.macos.helper", "com.nordvpn.macos"), 3);
    }

    #[test]
    fn system_sensitive_paths() {
        let h = "/Users/x";
        assert_eq!(sensitive("/Library/Keychains/System.keychain", h), Some("system keychain"));
        assert_eq!(sensitive("/private/etc/sudoers", h), Some("sudoers"));
        assert_eq!(sensitive("/private/var/db/dslocal/nodes/Default/users/x.plist", h), Some("user accounts"));
        assert_eq!(sensitive("/Library/Preferences/com.apple.x.plist", h), None);
        assert!(expected_sensitive("system keychain", "anything", "securityd"));
        assert!(!expected_sensitive("system keychain", "NordVPN", "com.nordvpn.macos.Shield"));
        assert!(expected_sensitive("sudoers", "zsh", "sudo"));
        assert!(expected_sensitive("password hashes", "MTPLX", "sudo"));
        assert_eq!(sensitive("/private/var/root/Library/Caches/x", h), None, "root daemons' own home");
    }

    #[test]
    fn own_data() {
        let h = "/Users/x";
        assert!(is_own_data("/Users/x/Library/Application Support/Firefox/Profiles/a/x.sqlite", "Firefox", h));
        assert!(is_own_data("/Users/x/.mtplx/logs/a.jsonl", "MTPLX", h));
        assert!(is_own_data("/Users/x/.claude/projects/a.jsonl", "Claude Code", h));
        assert!(!is_own_data("/Users/x/.claude/projects/a.jsonl", "Cursor", h));
        assert!(!is_own_data("/Users/x/Library/Application Support/Firefox2/a", "Firefox", h));
        assert!(is_own_data("/home/x/.config/Code/User/settings.json", "code", "/home/x"));
        assert!(is_own_data("/home/x/.mozilla/firefox/p/places.sqlite", "firefox", "/home/x"));
    }

    #[test]
    fn bundles() {
        assert_eq!(app_bundle("/Applications/Claude.app/Contents/Frameworks/Claude Helper.app/Contents/MacOS/x"), Some("Claude"));
        assert_eq!(app_bundle("/Applications/Visual Studio Code.app/Contents/MacOS/Electron"), Some("Visual Studio Code"));
        assert_eq!(app_bundle("/bin/zsh"), None);
    }

    #[test]
    fn noise() {
        let mds = "/System/Library/Frameworks/CoreServices.framework/Frameworks/Metadata.framework/Support/mds_stores";
        assert!(is_noise_app(mds, "mds_stores"));
        assert!(!is_noise_app("/System/Library/CoreServices/Finder.app/Contents/MacOS/Finder", "Finder"));
        assert!(!is_noise_app("/System/Applications/Utilities/Terminal.app/Contents/MacOS/Terminal", "Terminal"));
        assert!(is_noise_path("/usr/lib/libSystem.B.dylib", Op::Read, "/Users/x"));
        assert!(!is_noise_path("/Applications/Foo.app/Contents/Info.plist", Op::Write, "/Users/x"));
        assert!(is_noise_path("/Users/x/Library/Caches/foo", Op::Write, "/Users/x"));
        assert!(!is_noise_path("/Users/x/projects/a.rs", Op::Read, "/Users/x"));
    }

    #[test]
    fn sensitive_paths() {
        assert_eq!(sensitive("/Users/x/.ssh/config", "/Users/x"), Some("ssh keys"));
        assert_eq!(sensitive("/Users/x/projects/app/.env.local", "/Users/x"), Some("env file"));
        assert_eq!(sensitive("/Users/x/projects/app/src/main.rs", "/Users/x"), None);
        assert!(expected_sensitive("ssh keys", "Terminal", "ssh"));
        assert!(!expected_sensitive("ssh keys", "Claude Code", "cat"));
    }

    #[test]
    fn linux_apps_by_folder() {
        assert_eq!(linux_app("/usr/lib/firefox/firefox"), Some("firefox"));
        assert_eq!(linux_app("/opt/google/chrome/chrome"), Some("chrome"));
        assert_eq!(linux_app("/usr/share/code/code"), Some("code"));
        assert_eq!(linux_app("/snap/spotify/80/usr/share/spotify/spotify"), Some("spotify"));
        assert_eq!(linux_app("/usr/libexec/gnome-terminal-server"), Some("gnome-terminal-server"));
        assert_eq!(linux_app("/usr/bin/kitty"), Some("kitty"));
        assert_eq!(linux_app("/usr/lib/systemd/systemd-journald"), None);
        assert_eq!(linux_app("/usr/lib/python3/dist-packages/x"), None);
        assert_eq!(linux_app("/usr/bin/git"), None);
        assert_eq!(linux_app("/opt/homebrew/bin/python3.12"), None);
        assert_eq!(linux_app("/opt/miniconda3/bin/python3"), None);
        assert!(is_noise_app("/usr/lib/systemd/systemd-udevd", "systemd-udevd"));
        assert!(!is_noise_app("/usr/libexec/gnome-terminal-server", "gnome-terminal-server"));
        assert_eq!(sensitive("/etc/shadow", "/home/x"), Some("password hashes"));
        assert_eq!(sensitive("/home/x/.local/share/keyrings/login.keyring", "/home/x"), Some("keyring"));
        assert!(is_noise_path("/home/x/.cache/thumbnails/a.png", Op::Write, "/home/x"));
        assert!(is_noise_path("/proc/self/stat", Op::Read, "/home/x"));
    }
}
