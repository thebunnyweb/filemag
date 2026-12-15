//! macOS: process info from libproc and sysctl, CPU and disk use, installed apps.

pub fn proc_path(pid: i32) -> Option<String> {
    let mut buf = vec![0u8; 4096];
    let n = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr() as *mut libc::c_void, buf.len() as u32) };
    if n <= 0 {
        return None;
    }
    buf.truncate(n as usize);
    String::from_utf8(buf).ok()
}

pub fn proc_ppid(pid: i32) -> Option<i32> {
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as i32;
    let n = unsafe {
        libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, &mut info as *mut _ as *mut libc::c_void, size)
    };
    (n == size).then_some(info.pbi_ppid as i32)
}

/// A process's arguments, read from the kernel (KERN_PROCARGS2).
pub fn proc_args(pid: i32) -> Vec<String> {
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    let mut size: libc::size_t = 0;
    let r = unsafe { libc::sysctl(mib.as_mut_ptr(), 3, std::ptr::null_mut(), &mut size, std::ptr::null_mut(), 0) };
    if r != 0 || size < 4 {
        return Vec::new();
    }
    let mut buf = vec![0u8; size];
    let r = unsafe {
        libc::sysctl(mib.as_mut_ptr(), 3, buf.as_mut_ptr() as *mut libc::c_void, &mut size, std::ptr::null_mut(), 0)
    };
    if r != 0 {
        return Vec::new();
    }
    buf.truncate(size);
    parse_procargs(&buf)
}

/// Layout: argc (i32), exec path, NUL padding, then argc NUL-separated args.
fn parse_procargs(buf: &[u8]) -> Vec<String> {
    if buf.len() < 4 {
        return Vec::new();
    }
    let argc = i32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]).max(0) as usize;
    let rest = &buf[4..];
    let Some(end_of_path) = rest.iter().position(|&b| b == 0) else { return Vec::new() };
    let rest = &rest[end_of_path..];
    let Some(start) = rest.iter().position(|&b| b != 0) else { return Vec::new() };
    rest[start..].split(|&b| b == 0).take(argc).map(|s| String::from_utf8_lossy(s).into_owned()).collect()
}

#[repr(C)]
struct Timebase {
    numer: u32,
    denom: u32,
}

extern "C" {
    fn mach_timebase_info(info: *mut Timebase) -> i32;
}

/// Mach time units to nanoseconds (they differ on Apple silicon).
pub fn ticks_to_ns(ticks: u64) -> u64 {
    static TB: std::sync::OnceLock<(u32, u32)> = std::sync::OnceLock::new();
    let (numer, denom) = *TB.get_or_init(|| {
        let mut tb = Timebase { numer: 1, denom: 1 };
        unsafe { mach_timebase_info(&mut tb) };
        (tb.numer, tb.denom.max(1))
    });
    (ticks as u128 * numer as u128 / denom as u128) as u64
}

/// (total CPU time in nanoseconds, resident memory in bytes) for a process.
pub fn task_usage(pid: i32) -> Option<(u64, u64)> {
    let mut info: libc::proc_taskinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_taskinfo>() as i32;
    let n = unsafe {
        libc::proc_pidinfo(pid, libc::PROC_PIDTASKINFO, 0, &mut info as *mut _ as *mut libc::c_void, size)
    };
    if n != size {
        return None;
    }
    Some((ticks_to_ns(info.pti_total_user + info.pti_total_system), info.pti_resident_size))
}

/// A process's lifetime (CPU nanoseconds, disk bytes read, disk bytes written).
/// Other users' processes need root.
pub fn pid_rusage(pid: i32) -> Option<(u64, u64, u64)> {
    let mut ri: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
    let r = unsafe {
        libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V2, &mut ri as *mut _ as *mut libc::rusage_info_t)
    };
    if r != 0 {
        return None;
    }
    // Like proc_taskinfo, these are Mach time units, not nanoseconds.
    let cpu = ticks_to_ns(ri.ri_user_time + ri.ri_system_time);
    Some((cpu, ri.ri_diskio_bytesread, ri.ri_diskio_byteswritten))
}

/// Every running process id.
pub fn all_pids() -> Vec<i32> {
    let n = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    if n <= 0 {
        return Vec::new();
    }
    // Room for processes that start between the two calls.
    let mut buf = vec![0i32; n as usize + 64];
    let bytes = (buf.len() * std::mem::size_of::<i32>()) as i32;
    let got = unsafe { libc::proc_listallpids(buf.as_mut_ptr() as *mut libc::c_void, bytes) };
    buf.truncate(got.max(0) as usize);
    buf.retain(|p| *p > 0);
    buf
}

/// Bundle ids of installed apps, from /Applications/*.app/Contents/Info.plist.
/// Only XML plists are read (most are); binary ones are skipped, and those
/// apps are learned from their running processes instead.
pub fn installed_app_ids() -> Vec<(String, String)> {
    let mut out = Vec::new();
    for root in ["/Applications", "/Applications/Utilities"] {
        let Ok(dir) = std::fs::read_dir(root) else { continue };
        for entry in dir.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(app) = name.strip_suffix(".app") else { continue };
            let Ok(text) = std::fs::read_to_string(entry.path().join("Contents/Info.plist")) else { continue };
            if let Some(id) = plist_string(&text, "CFBundleIdentifier") {
                out.push((id, app.to_string()));
            }
        }
    }
    out
}

fn plist_string(xml: &str, key: &str) -> Option<String> {
    let after = &xml[xml.find(&format!("<key>{key}</key>"))?..];
    let start = after.find("<string>")? + "<string>".len();
    let end = after[start..].find("</string>")?;
    Some(after[start..start + end].trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plist_ids() {
        let x = "<dict>\n\t<key>CFBundleName</key>\n\t<string>LuLu</string>\n\t<key>CFBundleIdentifier</key>\n\t<string>com.objective-see.lulu.app</string>\n</dict>";
        assert_eq!(plist_string(x, "CFBundleIdentifier").as_deref(), Some("com.objective-see.lulu.app"));
        assert_eq!(plist_string(x, "Nope"), None);
    }

    #[test]
    fn procargs_layout() {
        let mut buf = 2i32.to_ne_bytes().to_vec();
        buf.extend_from_slice(b"/bin/zsh\0\0\0zsh\0-l\0PATH=/bin\0");
        assert_eq!(parse_procargs(&buf), vec!["zsh", "-l"]);
    }
}
