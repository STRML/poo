use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// "1 item", "3 items".
pub fn plural(n: u64, one: &str) -> String {
    format!("{} {}{}", n, one, if n == 1 { "" } else { "s" })
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// Folders only Full Disk Access can list, in the order they are tried. macOS 27 no longer
/// has the per-user TCC folder, so the ones after it carry the check there.
pub const FULL_DISK_ACCESS_PROBES: [&str; 4] =
    ["Library/Application Support/com.apple.TCC", "Library/Safari", "Library/Mail", "Library/Messages"];

/// Whether this process has Full Disk Access: the first probe folder that exists decides,
/// since the grant covers all of them at once. Never prompts.
pub fn has_full_disk_access() -> bool {
    full_disk_access_in(&home())
}

fn full_disk_access_in(home: &Path) -> bool {
    for rel in FULL_DISK_ACCESS_PROBES {
        match std::fs::read_dir(home.join(rel)) {
            Ok(_) => return true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return false,
        }
    }
    false
}

#[cfg(test)]
#[test]
fn full_disk_access_skips_missing_probe_folders() {
    let home = std::env::temp_dir().join(format!("poo-fda-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    assert!(!full_disk_access_in(&home));
    // No TCC folder (macOS 27), but a readable Safari folder still answers.
    std::fs::create_dir_all(home.join("Library/Safari")).unwrap();
    assert!(full_disk_access_in(&home));
    std::fs::remove_dir_all(&home).unwrap();
}

/// The per-user cache folder macOS keeps next to $TMPDIR (/var/folders/../C).
pub fn darwin_user_cache_dir() -> Option<PathBuf> {
    let tmp = std::env::var("TMPDIR").ok()?;
    let t = PathBuf::from(tmp.trim_end_matches('/'));
    if t.file_name()? != "T" {
        return None;
    }
    let c = t.parent()?.join("C");
    c.is_dir().then_some(c)
}

/// Expands `~`, `$HOME`, `$TMPDIR` and `$DARWIN_USER_CACHE_DIR` at the start of a path.
pub fn expand(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("$DARWIN_USER_CACHE_DIR") {
        if let Some(c) = darwin_user_cache_dir() {
            return PathBuf::from(format!("{}{}", c.display(), rest));
        }
        return PathBuf::from("/nonexistent-darwin-user-cache-dir");
    }
    let tmp = std::env::var("TMPDIR").unwrap_or_else(|_| "/tmp".into());
    let tmp = tmp.trim_end_matches('/').to_string();
    if path == "~" {
        return home();
    }
    if let Some(rest) = path.strip_prefix("~/") {
        return home().join(rest);
    }
    if let Some(rest) = path.strip_prefix("$HOME") {
        return PathBuf::from(format!("{}{}", home().display(), rest));
    }
    if let Some(rest) = path.strip_prefix("$TMPDIR") {
        return PathBuf::from(format!("{}{}", tmp, rest));
    }
    PathBuf::from(path)
}

/// Shortens a path for display by replacing the home prefix with `~`.
pub fn tilde(path: &Path) -> String {
    let h = home();
    if let Ok(rest) = path.strip_prefix(&h) {
        if rest.as_os_str().is_empty() {
            return "~".into();
        }
        return format!("~/{}", rest.display());
    }
    path.display().to_string()
}

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn system_time_secs(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Decimal units, matching Finder and `df -H`.
pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1000.0 && i < UNITS.len() - 1 {
        v /= 1000.0;
        i += 1;
    }
    if i == 0 {
        format!("{} B", n)
    } else if v >= 100.0 {
        format!("{:.0} {}", v, UNITS[i])
    } else if v >= 10.0 {
        format!("{:.1} {}", v, UNITS[i])
    } else {
        format!("{:.2} {}", v, UNITS[i])
    }
}

/// Parses sizes like `20G`, `1.5GB`, `500M`, `2048` (bytes).
pub fn parse_bytes(s: &str) -> Option<u64> {
    let s = s.trim().to_ascii_uppercase().replace(' ', "");
    let (num, unit): (String, String) = s.chars().partition(|c| c.is_ascii_digit() || *c == '.');
    let n: f64 = num.parse().ok()?;
    let mult: f64 = match unit.trim_end_matches('B').trim_end_matches('I') {
        "" => 1.0,
        "K" => 1e3,
        "M" => 1e6,
        "G" => 1e9,
        "T" => 1e12,
        _ => return None,
    };
    Some((n * mult) as u64)
}

/// What to type instead of a bad size.
pub const SIZE_HINT: &str = "try 20G or 500M";

/// A size a person or agent typed (`poo free 20G`, `--min 500M`). A bare number is refused:
/// `20` would be read as 20 bytes, which nobody means.
pub fn parse_size(s: &str) -> std::result::Result<u64, String> {
    let t = s.trim();
    if !t.is_empty() && t.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return Err(format!("`{}` needs a unit", t));
    }
    parse_bytes(t).ok_or_else(|| format!("`{}` is not a size", t))
}

pub fn age(secs: i64) -> String {
    let d = (now() - secs).max(0);
    if d < 60 {
        "just now".into()
    } else if d < 3600 {
        format!("{}m ago", d / 60)
    } else if d < 86400 {
        format!("{}h ago", d / 3600)
    } else if d < 86400 * 60 {
        format!("{}d ago", d / 86400)
    } else if d < 86400 * 730 {
        format!("{}mo ago", d / (86400 * 30))
    } else {
        format!("{}y ago", d / (86400 * 365))
    }
}

/// A rough duration: 40 minutes, 5 hours, 3 days.
pub fn span(d: i64) -> String {
    let d = d.max(0);
    let (n, unit) = if d < 3600 { ((d / 60).max(1), "minute") } else if d < 2 * 86400 { (d / 3600, "hour") } else { (d / 86400, "day") };
    format!("{} {}{}", n, unit, if n == 1 { "" } else { "s" })
}

/// A short duration: 45s, 3m, 2h 5m.
pub fn ago_secs(d: i64) -> String {
    let d = d.max(0);
    if d < 60 {
        format!("{}s", d)
    } else if d < 3600 {
        format!("{}m", d / 60)
    } else {
        format!("{}h {}m", d / 3600, (d % 3600) / 60)
    }
}

pub fn days_since(secs: i64) -> i64 {
    ((now() - secs).max(0)) / 86400
}

/// RFC 3339 UTC timestamp without external crates.
pub fn iso8601(secs: i64) -> String {
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        y,
        m,
        d,
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

pub fn short_hash(s: &str) -> String {
    let digest = Sha256::digest(s.as_bytes());
    digest[..6].iter().map(|b| format!("{:02x}", b)).collect()
}

pub fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data).iter().map(|b| format!("{:02x}", b)).collect()
}

pub fn is_tty(fd: i32) -> bool {
    unsafe { libc::isatty(fd) == 1 }
}

/// Color for human output: off when NO_COLOR is set to anything non-empty (no-color.org),
/// for TERM=dumb, and when stdout is not a terminal unless CLICOLOR_FORCE asks for it.
pub fn color_enabled() -> bool {
    if no_color() {
        return false;
    }
    let forced = std::env::var("CLICOLOR_FORCE").is_ok_and(|v| !v.is_empty() && v != "0");
    forced || is_tty(1)
}

pub fn no_color() -> bool {
    std::env::var("NO_COLOR").is_ok_and(|v| !v.is_empty()) || std::env::var("TERM").is_ok_and(|t| t == "dumb")
}

/// Runs a command with a timeout and returns stdout on success.
pub fn run_capture(cmd: &[&str], timeout_secs: u64) -> Option<String> {
    run_capture_bytes(cmd, timeout_secs).map(|out| String::from_utf8_lossy(&out).into_owned())
}

pub(crate) fn run_capture_bytes(cmd: &[&str], timeout_secs: u64) -> Option<Vec<u8>> {
    let (status, out) = run_capture_with_status(cmd, timeout_secs)?;
    status.success().then_some(out)
}

pub(crate) fn run_capture_with_status(
    cmd: &[&str],
    timeout_secs: u64,
) -> Option<(std::process::ExitStatus, Vec<u8>)> {
    capture_status(cmd, timeout_secs, false)
}

/// Like run_capture_with_status, but treats diagnostics as an incomplete answer.
pub(crate) fn run_capture_quiet_status(
    cmd: &[&str],
    timeout_secs: u64,
) -> Option<(std::process::ExitStatus, Vec<u8>)> {
    capture_status(cmd, timeout_secs, true)
}

fn capture_status(
    cmd: &[&str],
    timeout_secs: u64,
    require_quiet: bool,
) -> Option<(std::process::ExitStatus, Vec<u8>)> {
    use std::io::Read;
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    // Its own process group, so a timeout also stops what it started.
    let mut child = Command::new(cmd.first()?)
        .args(&cmd[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(if require_quiet { Stdio::piped() } else { Stdio::null() })
        .process_group(0)
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let stderr = child.stderr.take().map(|mut stderr| std::thread::spawn(move || {
        std::io::copy(&mut stderr, &mut std::io::sink()).is_ok_and(|bytes| bytes == 0)
    }));
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let read = stdout.read_to_end(&mut buf).is_ok();
        let quiet = stderr.is_none_or(|thread| thread.join().unwrap_or(false));
        let _ = tx.send((read && quiet).then_some(buf));
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs);
    match wait_until(&mut child, deadline) {
        Waited::Exited(status) => finish_reading(&child, &rx, deadline).map(|out| (status, out)),
        Waited::TimedOut | Waited::Failed(_) => None,
    }
}

enum Waited {
    Exited(std::process::ExitStatus),
    /// Past the deadline: its process group was killed and it was reaped.
    TimedOut,
    Failed(String),
}

/// Waits for `child` to exit, or kills its process group at `deadline`. Returns the moment it
/// exits instead of polling on a timer (a git call takes a few ms; a 20 ms poll tripled it).
/// A helper thread blocks in waitid(WNOWAIT), which sees the exit without reaping: the pid
/// stays the child's until `child.wait()` here, so killing its group on a timeout can never
/// hit a process that reused the number.
fn wait_until(child: &mut std::process::Child, deadline: std::time::Instant) -> Waited {
    let pid = child.id();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        loop {
            let r = unsafe { libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, libc::WEXITED | libc::WNOWAIT) };
            if r == 0 {
                let _ = tx.send(true);
                return;
            }
            if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
                let _ = tx.send(false);
                return;
            }
        }
    });
    let left = deadline.saturating_duration_since(std::time::Instant::now());
    match rx.recv_timeout(left) {
        Ok(true) => {}
        // waitid itself failed: watch with try_wait instead, so the deadline still holds.
        Ok(false) => loop {
            match child.try_wait() {
                Ok(Some(status)) => return Waited::Exited(status),
                Ok(None) if std::time::Instant::now() < deadline => std::thread::sleep(std::time::Duration::from_millis(5)),
                Ok(None) => {
                    stop_group(child);
                    return Waited::TimedOut;
                }
                Err(e) => {
                    stop_group(child);
                    return Waited::Failed(e.to_string());
                }
            }
        },
        Err(_) => {
            // Still running (unreaped, so the group id is still its own): stop all of it.
            stop_group(child);
            let _ = rx.recv_timeout(std::time::Duration::from_secs(1));
            return Waited::TimedOut;
        }
    }
    match child.wait() {
        Ok(status) => Waited::Exited(status),
        Err(e) => {
            stop_group(child);
            Waited::Failed(e.to_string())
        }
    }
}

/// Kills a child spawned with `process_group(0)` and everything left in its group.
fn stop_group(child: &mut std::process::Child) {
    unsafe { libc::killpg(child.id() as libc::pid_t, libc::SIGKILL) };
    let _ = child.kill();
    let _ = child.wait();
}

/// Waits for a reader thread after the child exited. Something it started may still hold
/// the pipe open: past the deadline, that is killed (the group outlives its exited leader
/// while members remain) and whatever was read so far is kept.
fn finish_reading<T>(child: &std::process::Child, rx: &std::sync::mpsc::Receiver<T>, deadline: std::time::Instant) -> T
where
    T: Default,
{
    let left = deadline.saturating_duration_since(std::time::Instant::now());
    if let Ok(v) = rx.recv_timeout(left) {
        return v;
    }
    unsafe { libc::killpg(child.id() as libc::pid_t, libc::SIGKILL) };
    rx.recv_timeout(std::time::Duration::from_millis(500)).unwrap_or_default()
}

/// The answer of a probe or guard command. Anything but a clean yes means skip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Probe {
    /// Exited 0.
    Yes,
    /// Ran and said no (non-zero exit), with what it printed.
    No(String),
    /// Could not tell: missing tool, spawn error or timeout.
    Unknown(String),
}

/// Runs a probe with a timeout, optionally feeding stdin. Never through a shell.
pub fn run_probe(argv: &[String], stdin: Option<&[u8]>, timeout_secs: u64) -> Probe {
    use std::io::{Read, Write};
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    let Some(bin) = argv.first() else { return Probe::Unknown("empty command".into()) };
    let spawned = Command::new(bin)
        .args(&argv[1..])
        .stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn();
    let mut child = match spawned {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Probe::Unknown(format!("`{}` is not installed", bin)),
        Err(e) => return Probe::Unknown(format!("`{}` did not start: {}", bin, e)),
    };
    if let (Some(data), Some(mut s)) = (stdin, child.stdin.take()) {
        let data = data.to_vec();
        std::thread::spawn(move || {
            let _ = s.write_all(&data);
        });
    }
    fn drain<R: Read + Send + 'static>(r: Option<R>) -> std::thread::JoinHandle<String> {
        std::thread::spawn(move || {
            let mut s = String::new();
            if let Some(mut r) = r {
                let _ = r.read_to_string(&mut s);
            }
            s
        })
    }
    let out = drain(child.stdout.take());
    let err = drain(child.stderr.take());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (a, b) = (out.join().unwrap_or_default(), err.join().unwrap_or_default());
        let _ = tx.send(if a.trim().is_empty() { b } else { a });
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs.max(1));
    match wait_until(&mut child, deadline) {
        Waited::Exited(status) => {
            let text = finish_reading(&child, &rx, deadline);
            let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").chars().take(300).collect::<String>();
            if status.success() { Probe::Yes } else { Probe::No(line) }
        }
        Waited::TimedOut => Probe::Unknown(format!("`{}` did not answer within {}s", argv.join(" "), timeout_secs.max(1))),
        Waited::Failed(e) => Probe::Unknown(e),
    }
}

pub fn which(bin: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let p = dir.join(bin);
        if p.is_file() {
            return Some(p);
        }
    }
    for extra in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"] {
        let p = Path::new(extra).join(bin);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sizes() {
        assert_eq!(parse_bytes("20G"), Some(20_000_000_000));
        assert_eq!(parse_bytes("1.5gb"), Some(1_500_000_000));
        assert_eq!(parse_bytes("500 MB"), Some(500_000_000));
        assert_eq!(parse_bytes("12"), Some(12));
        assert_eq!(parse_bytes("x"), None);
    }

    #[test]
    fn formats_sizes() {
        assert_eq!(bytes(999), "999 B");
        assert_eq!(bytes(1_500_000), "1.50 MB");
        assert_eq!(bytes(25_300_000_000), "25.3 GB");
    }

    /// A grandchild that keeps stdout open must not hang the caller past its timeout,
    /// and what the command printed before exiting is kept.
    #[test]
    fn capture_does_not_wait_for_a_grandchild_holding_stdout() {
        let t0 = std::time::Instant::now();
        let out = run_capture(&["/bin/sh", "-c", "echo hi; sleep 30 &"], 1);
        assert!(t0.elapsed() < std::time::Duration::from_secs(5), "took {:?}", t0.elapsed());
        assert_eq!(out.as_deref(), Some("hi\n"));
        let t0 = std::time::Instant::now();
        let p = run_probe(&["/bin/sh".into(), "-c".into(), "echo yes; sleep 30 &".into()], None, 1);
        assert!(t0.elapsed() < std::time::Duration::from_secs(5), "took {:?}", t0.elapsed());
        assert_eq!(p, Probe::Yes);
    }

    /// A timeout kills the whole group, not only the direct child.
    #[test]
    fn quick_commands_return_without_waiting_for_a_poll() {
        // A 20 ms poll made 50 runs of `true` take at least a second.
        let t = std::time::Instant::now();
        for _ in 0..50 {
            assert_eq!(run_probe(&["/usr/bin/true".into()], None, 5), Probe::Yes);
            assert!(run_capture(&["/bin/echo", "x"], 5).is_some());
        }
        assert!(t.elapsed() < std::time::Duration::from_millis(900), "{:?}", t.elapsed());
        assert_eq!(run_probe(&["/usr/bin/false".into()], None, 5), Probe::No(String::new()));
    }

    #[test]
    fn timeout_kills_grandchildren() {
        let dir = std::env::temp_dir().join(format!("poo-util-pg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pidf = dir.join("pid");
        let script = format!("sleep 60 & echo $! > '{}'; wait", pidf.display());
        let t0 = std::time::Instant::now();
        assert_eq!(run_capture(&["/bin/sh", "-c", &script], 1), None);
        assert!(t0.elapsed() < std::time::Duration::from_secs(5));
        let pid: i32 = std::fs::read_to_string(&pidf).unwrap().trim().parse().unwrap();
        let gone = (0..50).any(|_| {
            let alive = unsafe { libc::kill(pid, 0) } == 0;
            if alive {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            !alive
        });
        assert!(gone, "grandchild {pid} still running");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn iso() {
        assert_eq!(iso8601(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso8601(1_700_000_000), "2023-11-14T22:13:20Z");
    }
}
