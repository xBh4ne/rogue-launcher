// SPDX-License-Identifier: GPL-3.0-or-later

use std::path::{Path, PathBuf};

/// Returns the current unix timestamp in seconds.
pub fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or_default()
}

/// Stable 64 bit FNV-1a hash, rendered as 16 hex characters.
///
/// Used for game ids and cache file names. Unlike `DefaultHasher` the output
/// never changes between builds, which keeps library ids stable.
pub fn fnv1a_hex(value: &str) -> String {
    fnv1a_bytes(value.as_bytes())
}

/// Byte-wise variant used to name cached uploads by their content.
pub fn fnv1a_bytes(value: &[u8]) -> String {
    format!("{:016x}", fnv1a_update(FNV_OFFSET, value))
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Folds more bytes into a running FNV-1a hash (start from [`FNV_OFFSET`]
/// via `fnv1a_update` on an empty slice's seed). Exposed through
/// [`fnv1a_seed`] so callers can hash incrementally without joining strings.
pub fn fnv1a_update(mut hash: u64, value: &[u8]) -> u64 {
    for byte in value {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

/// Starting hash for [`fnv1a_update`] chains.
pub fn fnv1a_seed() -> u64 {
    FNV_OFFSET
}

/// `(modified nanoseconds, length)` fingerprint of a file, used by the JSON
/// caches to notice writes from other instances without re-reading them.
pub(crate) fn file_stamp(path: &Path) -> Option<(u64, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(0);
    Some((modified, meta.len()))
}

/// Makes a value safe for file names, WINEPREFIX paths and umu GAMEIDs.
pub fn slugify(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut last_dash = false;
    for ch in value.chars() {
        let mapped = if ch.is_ascii_alphanumeric() || ch == '.' || ch == '_' {
            Some(ch.to_ascii_lowercase())
        } else if ch.is_whitespace() || ch == '-' || ch == ':' || ch == '/' || ch == '\\' {
            Some('-')
        } else {
            None
        };
        match mapped {
            Some('-') => {
                if !last_dash && !out.is_empty() {
                    out.push('-');
                    last_dash = true;
                }
            }
            Some(ch) => {
                out.push(ch);
                last_dash = false;
            }
            None => {}
        }
    }
    while out.ends_with('-') || out.ends_with('.') {
        out.pop();
    }
    out.truncate(80);
    if out.is_empty() {
        "game".to_string()
    } else {
        out
    }
}

/// Turns a folder name into a human readable game name.
pub fn prettify_name(value: &str) -> String {
    let trimmed = value.trim();
    let replaced = trimmed.replace(['_', '+'], " ");
    let mut out = String::with_capacity(replaced.len());
    let mut previous_space = false;
    for ch in replaced.chars() {
        if ch.is_whitespace() {
            if !previous_space && !out.is_empty() {
                out.push(' ');
            }
            previous_space = true;
        } else {
            out.push(ch);
            previous_space = false;
        }
    }
    out.trim().to_string()
}

/// Finds an executable in `PATH`.
pub fn which(binary: &str) -> Option<PathBuf> {
    let candidate = Path::new(binary);
    if candidate.components().count() > 1 {
        return candidate.is_file().then(|| candidate.to_path_buf());
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(binary))
        .find(|path| is_executable(path))
}

#[cfg(unix)]
pub fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.is_file()
        && std::fs::metadata(path)
            .map(|m| m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
}

#[cfg(not(unix))]
pub fn is_executable(path: &Path) -> bool {
    path.is_file()
}

/// Minimal percent encoding for URL query values (RFC 3986 unreserved set).
pub fn url_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(*byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Checks whether a process with this exact name is currently running.
/// Reads `/proc` directly to avoid depending on `pgrep`.
pub fn process_running(name: &str) -> bool {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return false;
    };
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(pid) = file_name
            .to_str()
            .filter(|name| !name.is_empty() && name.bytes().all(|byte| byte.is_ascii_digit()))
        else {
            continue;
        };
        let comm = entry.path().join("comm");
        if let Ok(content) = std::fs::read_to_string(comm)
            && content.trim() == name
        {
            let _ = pid;
            return true;
        }
    }
    false
}

/// True while a process id exists (used to track launched games).
pub fn pid_alive(pid: u32) -> bool {
    // A zombie still has a /proc entry until its parent reaps it, but it is no
    // longer a running game. Treat it as terminated.
    matches!(process_state(pid), Some(ProcessState::Alive))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessState {
    Alive,
    Zombie,
}

/// Reads the process state from `/proc/<pid>/stat`. `None` means the process
/// is gone. A zombie is a process in the middle of terminating.
pub fn process_state(pid: u32) -> Option<ProcessState> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let after_paren = stat.rsplit(')').next()?;
    match after_paren.trim().chars().next()? {
        'Z' => Some(ProcessState::Zombie),
        _ => Some(ProcessState::Alive),
    }
}

/// Canonical form of `path` used to detect running processes.
///
/// Returned once per game when a launch is tracked, so the one second poll
/// does not canonicalize the same directory on every tick.
#[derive(Debug, Clone)]
pub struct ProcessRoot {
    path: PathBuf,
    unix: Vec<u8>,
    windows: Vec<u8>,
}

impl ProcessRoot {
    pub fn new(root: &Path) -> Self {
        let path = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        let unix = path.display().to_string().replace('\\', "/").into_bytes();
        let windows = unix
            .iter()
            .map(|byte| if *byte == b'/' { b'\\' } else { *byte })
            .collect();
        Self {
            path,
            unix,
            windows,
        }
    }
}

/// True while any process on the system has its executable or command line
/// under `root`. Used to detect a game that was started through a launcher
/// (Steam/Epic) whose top-level process is not the game itself.
pub fn process_running_under(root: &Path) -> bool {
    process_running_under_root(&ProcessRoot::new(root))
}

/// Same as [`process_running_under`] with a precomputed root. Scans `/proc`
/// without allocating per process: command lines are matched on raw bytes.
pub fn process_running_under_root(root: &ProcessRoot) -> bool {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return false;
    };
    let own_pid = std::process::id();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(|name| name.parse::<u32>().ok()) else {
            continue;
        };
        if pid == own_pid {
            continue;
        }
        if matches!(process_state(pid), Some(ProcessState::Zombie)) {
            continue;
        }
        let dir = entry.path();
        if let Ok(exe) = std::fs::read_link(dir.join("exe"))
            && exe.starts_with(&root.path)
        {
            return true;
        }
        if let Ok(cmd) = std::fs::read(dir.join("cmdline"))
            && (contains_bytes(&cmd, &root.unix) || contains_bytes(&cmd, &root.windows))
        {
            return true;
        }
    }
    false
}

/// True while any process command line contains `marker`. Used for launchers
/// whose game runs outside the known install root (e.g. Steam's
/// `AppId=<id>` reaper) or when only the executable path is known.
pub fn process_running_with_marker(marker: &str) -> bool {
    if marker.is_empty() {
        return false;
    }
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return false;
    };
    let own_pid = std::process::id();
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        if pid == own_pid {
            continue;
        }
        if matches!(process_state(pid), Some(ProcessState::Zombie)) {
            continue;
        }
        if let Ok(cmd) = std::fs::read(entry.path().join("cmdline"))
            && command_contains_marker(&cmd, marker)
        {
            return true;
        }
    }
    false
}

/// `AppId=1234` must not match another game's `AppId=12345`: the reaper
/// argument is a full NUL-delimited argument, so compare it exactly. Executable
/// markers still use a substring because wrappers may keep the path inside a
/// longer argument.
fn command_contains_marker(cmd: &[u8], marker: &str) -> bool {
    if marker.starts_with("AppId=") {
        cmd.split(|byte| *byte == 0)
            .any(|arg| arg == marker.as_bytes())
    } else {
        contains_bytes(cmd, marker.as_bytes())
    }
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty()
        && haystack.len() >= needle.len()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv_hash_is_stable() {
        assert_eq!(fnv1a_hex("rogue-launcher"), "b7e61602e5b755b0");
    }

    #[test]
    fn slugifies() {
        assert_eq!(slugify("steam:105600"), "steam-105600");
        assert_eq!(slugify("Epic: 9773AA1 #1"), "epic-9773aa1-1");
        assert_eq!(slugify("///"), "game");
    }

    #[test]
    fn prettifies_names() {
        assert_eq!(prettify_name("Among_Us"), "Among Us");
        assert_eq!(
            prettify_name("  Ori   and  the  Blind  Forest "),
            "Ori and the Blind Forest"
        );
    }

    #[test]
    fn reports_process_state() {
        assert_eq!(process_state(std::process::id()), Some(ProcessState::Alive));
        assert_eq!(process_state(u32::MAX), None);
    }

    #[test]
    fn process_root_does_not_match_unrelated_directories() {
        let dir = tempfile::tempdir().unwrap();
        let root = ProcessRoot::new(dir.path());
        assert!(!process_running_under_root(&root));
    }

    #[test]
    fn app_id_marker_matches_a_complete_argument_only() {
        let cmd = b"/usr/bin/steam\0-applaunch\0AppId=12345\0";
        assert!(!command_contains_marker(cmd, "AppId=1234"));
        assert!(command_contains_marker(cmd, "AppId=12345"));
    }

    #[test]
    fn finds_a_process_by_command_line_marker() {
        use std::time::{Duration, Instant};

        let marker = format!("rogue-launcher-marker-test-{}", std::process::id());
        // `:` keeps the shell itself alive after `sleep`, so the marker stays
        // in its command line (dash would otherwise exec the last command).
        let mut child = std::process::Command::new("sh")
            .args(["-c", "sleep 5; :", "sh", &marker])
            .spawn()
            .expect("spawn marker process");
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && !process_running_with_marker(&marker) {
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(process_running_with_marker(&marker));
        let _ = child.kill();
        let _ = child.wait();
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && process_running_with_marker(&marker) {
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(!process_running_with_marker(&marker));
    }
}
