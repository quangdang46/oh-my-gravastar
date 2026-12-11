//! Shared local-state helpers: per-user state directory, atomic
//! no-follow writes, unique IDs, and filename sanitisation.
//!
//! State files (runtime marker/lock, plan/config stores, restore
//! snapshots) must never live at a predictable shared-temp path where
//! another local user/process can pre-plant a symlink, and a crash
//! mid-write must never leave a torn file readers then trust.

use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Result};

/// Per-user state directory for `omg` (`$OMG_STATE_DIR` override for
/// tests/agents). Unix: `$XDG_STATE_HOME/omg` or `~/.local/state/omg`;
/// macOS: `~/Library/Application Support/omg`; Windows:
/// `%LOCALAPPDATA%\omg`. Falls back to a user-qualified temp dir only
/// when no home directory is known — never a bare shared name.
pub(crate) fn user_state_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("OMG_STATE_DIR") {
        if !d.is_empty() {
            return PathBuf::from(d);
        }
    }
    #[cfg(windows)]
    {
        if let Some(d) = std::env::var_os("LOCALAPPDATA") {
            return PathBuf::from(d).join("omg");
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join("Library/Application Support/omg");
        }
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        if let Some(d) = std::env::var_os("XDG_STATE_HOME") {
            if !d.is_empty() {
                return PathBuf::from(d).join("omg");
            }
        }
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(".local/state/omg");
        }
    }
    let user = std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_else(|_| "unknown".to_string());
    std::env::temp_dir().join(format!("omg-{}", sanitize_component(&user)))
}

/// Ensure `dir` exists and is a real directory, not a symlink planted
/// to redirect state writes elsewhere.
pub(crate) fn ensure_state_dir(dir: &Path) -> Result<()> {
    match std::fs::symlink_metadata(dir) {
        Ok(md) => {
            if md.file_type().is_symlink() {
                bail!(
                    "state directory {} is a symlink — refusing to follow it",
                    dir.display()
                );
            }
            if !md.is_dir() {
                bail!("state path {} is not a directory", dir.display());
            }
            Ok(())
        }
        Err(_) => {
            std::fs::create_dir_all(dir)?;
            // Re-check after creation (race with a symlink plant).
            let md = std::fs::symlink_metadata(dir)?;
            if md.file_type().is_symlink() || !md.is_dir() {
                bail!("state directory {} is not a real directory", dir.display());
            }
            Ok(())
        }
    }
}

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn random_u64() -> u64 {
    // OS randomness where trivially available; time+pid+counter mix
    // elsewhere. IDs need uniqueness, not cryptographic strength.
    #[cfg(unix)]
    {
        let mut buf = [0u8; 8];
        if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
            use std::io::Read;
            if f.read_exact(&mut buf).is_ok() {
                return u64::from_le_bytes(buf);
            }
        }
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut x = nanos
        ^ ((std::process::id() as u64) << 32)
        ^ COUNTER
            .load(Ordering::Relaxed)
            .wrapping_mul(0x9e37_79b9_7f4a_7c15);
    // xorshift64* finaliser
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    x.wrapping_mul(0x2545_f491_4f6c_dd1d)
}

/// Collision-resistant, filesystem-safe unique id:
/// `<prefix>-<unix-nanos-hex>-<pid>-<counter>-<random-hex>`.
pub(crate) fn unique_id(prefix: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!(
        "{}-{:x}-{}-{}-{:016x}",
        sanitize_component(prefix),
        nanos,
        std::process::id(),
        n,
        random_u64()
    )
}

/// Validate a user-supplied store/plan id: a single safe component.
/// Rejects separators, `..`, leading/trailing/consecutive dots.
pub(crate) fn validate_id(id: &str) -> Result<()> {
    if id.is_empty() || id.len() > 128 {
        bail!("invalid id '{id}': empty or too long");
    }
    if id.starts_with('.') || id.ends_with('.') || id.contains("..") {
        bail!("invalid id '{id}': dot segments are not allowed");
    }
    if !id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        bail!("invalid id '{id}': only [A-Za-z0-9._-] allowed");
    }
    Ok(())
}

/// Filesystem-safe rendering of an arbitrary string as ONE path
/// component: unsafe chars become `_`, leading dots are stripped so
/// the result can never be `.`/`..`/hidden-traversal, length capped,
/// and an FNV-1a suffix keeps distinct inputs that sanitise alike
/// from colliding.
pub(crate) fn sanitize_component(key: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in key.bytes() {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let mut base: String = key
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    while base.starts_with(['.', '_']) && base.len() > 1 {
        // Keep it readable but never dot-led; underscores are safe.
        if base.starts_with('.') {
            base.remove(0);
        } else {
            break;
        }
    }
    if base.is_empty() || base == "." || base == ".." {
        base = "item".to_string();
    }
    base.truncate(80);
    format!("{base}-{hash:08x}")
}

/// Join `name` onto `dir`, refusing anything that is not exactly one
/// normal path component (snapshot-derived names included).
pub(crate) fn safe_join(dir: &Path, name: &str) -> Result<PathBuf> {
    let p = Path::new(name);
    let mut comps = p.components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(c)), None) if c == name && name != "." && name != ".." => {
            Ok(dir.join(name))
        }
        _ => bail!("unsafe file name '{name}': must be a single path component"),
    }
}

/// Atomically write `bytes` to `path`: unique O_EXCL temp file in the
/// same directory, fsync, rename over the target, fsync the directory
/// (unix). Refuses to write through a symlinked target or directory.
pub(crate) fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| anyhow!("path {} has no parent directory", path.display()))?;
    ensure_state_dir(dir)?;
    if let Ok(md) = std::fs::symlink_metadata(path) {
        if md.file_type().is_symlink() {
            bail!("refusing to write through symlink {}", path.display());
        }
    }
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "state".to_string());
    // A few attempts in case of a temp-name collision.
    let mut last_err = None;
    for _ in 0..8 {
        let tmp = dir.join(format!(".{file_name}.tmp-{}", unique_id("w")));
        let mut f = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
        {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                last_err = Some(e);
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        let result = (|| -> Result<()> {
            f.write_all(bytes)?;
            f.sync_all()?;
            drop(f);
            std::fs::rename(&tmp, path)?;
            #[cfg(unix)]
            {
                if let Ok(d) = std::fs::File::open(dir) {
                    let _ = d.sync_all();
                }
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        return result;
    }
    Err(anyhow!(
        "could not create a unique temp file in {}: {}",
        dir.display(),
        last_err.map(|e| e.to_string()).unwrap_or_default()
    ))
}

pub(crate) fn atomic_write_json(path: &Path, v: &serde_json::Value) -> Result<()> {
    atomic_write(path, (serde_json::to_string_pretty(v)? + "\n").as_bytes())
}

/// Is `pid` a live process? Conservative: unknown = alive (never
/// reclaim a lock we cannot prove stale).
pub(crate) fn pid_alive(pid: u64) -> bool {
    if pid == 0 || pid > i32::MAX as u64 {
        return false;
    }
    #[cfg(windows)]
    {
        std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
            .output()
            .map(|o| {
                o.status.success()
                    && String::from_utf8_lossy(&o.stdout).contains(&format!("\"{pid}\""))
            })
            .unwrap_or(true)
    }
    #[cfg(unix)]
    {
        // EPERM = process exists but owned by another user: alive.
        std::process::Command::new("kill")
            .arg("-0")
            .arg(pid.to_string())
            .output()
            .map(|o| {
                o.status.success()
                    || String::from_utf8_lossy(&o.stderr)
                        .to_lowercase()
                        .contains("not permitted")
            })
            .unwrap_or(true)
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = pid;
        true
    }
}

/// Cross-process exclusive lockfile (O_EXCL + ownership token + pid),
/// for serialising read-modify-write / apply critical sections.
/// A pre-existing lock is reclaimed only when its recorded pid is
/// dead AND its content is unchanged on re-read; a live owner's lock
/// is an error naming the holder. Dropping removes only our lock.
pub(crate) struct FileLock {
    path: PathBuf,
    token: String,
    /// Reentrant inner guard (same thread already holds this target):
    /// dropping it must not remove the outer lock.
    reentrant: bool,
}

thread_local! {
    static HELD_LOCKS: std::cell::RefCell<std::collections::HashSet<PathBuf>> =
        std::cell::RefCell::new(std::collections::HashSet::new());
}

impl FileLock {
    pub(crate) fn acquire(dir: &Path, name: &str) -> Result<FileLock> {
        ensure_state_dir(dir)?;
        let path = safe_join(dir, name)?;
        // Reentrancy: plan apply holds the mutation lock while its
        // steps run in-process through the same handlers.
        if HELD_LOCKS.with(|h| h.borrow().contains(&path)) {
            return Ok(FileLock {
                path,
                token: String::new(),
                reentrant: true,
            });
        }
        let token = unique_id("lock");
        for _ in 0..4 {
            if let Ok(md) = std::fs::symlink_metadata(&path) {
                if md.file_type().is_symlink() {
                    bail!(
                        "lock path {} is a symlink — refusing to follow it",
                        path.display()
                    );
                }
            }
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(mut f) => {
                    let doc = serde_json::json!({
                        "pid": std::process::id(), "token": token,
                    });
                    if let Err(e) = f
                        .write_all(doc.to_string().as_bytes())
                        .and_then(|_| f.sync_all())
                    {
                        let _ = std::fs::remove_file(&path);
                        return Err(e.into());
                    }
                    HELD_LOCKS.with(|h| {
                        h.borrow_mut().insert(path.clone());
                    });
                    return Ok(FileLock {
                        path,
                        token,
                        reentrant: false,
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let text = std::fs::read_to_string(&path).unwrap_or_default();
                    let info: serde_json::Value =
                        serde_json::from_str(&text).unwrap_or(serde_json::Value::Null);
                    let pid = info["pid"].as_u64().unwrap_or(0);
                    // Corrupt/empty lock (crash between create and
                    // write): reclaim only when clearly old, so a
                    // just-created lock being written is never stolen.
                    let corrupt_old = info["token"].as_str().is_none()
                        && std::fs::metadata(&path)
                            .and_then(|m| m.modified())
                            .map(|t| t.elapsed().map(|e| e.as_secs() > 30).unwrap_or(false))
                            .unwrap_or(false);
                    if corrupt_old
                        && std::fs::read_to_string(&path).ok().as_deref() == Some(text.as_str())
                    {
                        let _ = std::fs::remove_file(&path);
                        continue;
                    }
                    if pid != 0
                        && !pid_alive(pid)
                        && std::fs::read_to_string(&path).ok().as_deref() == Some(text.as_str())
                    {
                        // Stale owner: remove only the exact file inspected.
                        if let Some(tok) = info["token"].as_str() {
                            remove_lock_if_token(&path, tok);
                            continue;
                        }
                    }
                    bail!(
                        "another omg process (pid {pid}) holds the lock {} —                          concurrent read-modify-write/apply on the same target is refused",
                        path.display()
                    );
                }
                Err(e) => return Err(e.into()),
            }
        }
        bail!("could not acquire lock {}", path.display())
    }
}

fn remove_lock_if_token(path: &Path, token: &str) {
    if let Ok(text) = std::fs::read_to_string(path) {
        if serde_json::from_str::<serde_json::Value>(&text)
            .map(|v| v["token"].as_str() == Some(token))
            .unwrap_or(false)
        {
            let _ = std::fs::remove_file(path);
        }
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        if self.reentrant {
            return;
        }
        HELD_LOCKS.with(|h| {
            h.borrow_mut().remove(&self.path);
        });
        remove_lock_if_token(&self.path, &self.token);
    }
}

/// Lock directory for per-device/per-plan apply locks.
pub(crate) fn locks_dir() -> PathBuf {
    user_state_dir().join("locks")
}

/// Acquire the lock serialising mutations of one target (device path,
/// plan id, …). The key is sanitised to one component with a hash
/// suffix so distinct targets never collide.
pub(crate) fn acquire_target_lock(kind: &str, key: &str) -> Result<FileLock> {
    let name = format!(
        "{}-{}.lock",
        sanitize_component(kind),
        sanitize_component(key)
    );
    FileLock::acquire(&locks_dir(), &name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(unique_id(&format!("omg-state-test-{tag}")));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn unique_ids_are_distinct_and_safe() {
        let ids: std::collections::HashSet<String> = (0..500).map(|_| unique_id("plan")).collect();
        assert_eq!(ids.len(), 500);
        for id in &ids {
            validate_id(id).unwrap();
            assert!(!id.contains(['/', '\\']));
        }
    }

    #[test]
    fn validate_id_rejects_traversal() {
        for bad in [
            "", "..", ".hidden", "a..b", "a/b", "a\\b", "../x", "x.", "a b",
        ] {
            assert!(validate_id(bad).is_err(), "{bad}");
        }
        for good in ["plan-2026-abc", "config_x.y-1", "a"] {
            assert!(validate_id(good).is_ok(), "{good}");
        }
    }

    #[test]
    fn sanitize_component_neutralises_traversal() {
        for key in ["../../etc/passwd", "..", ".", "/dev/hidraw3", "a/b\\c", ""] {
            let s = sanitize_component(key);
            assert!(!s.contains(['/', '\\']), "{key} -> {s}");
            assert!(!s.starts_with('.'), "{key} -> {s}");
            assert_ne!(s, "..");
        }
        // Distinct keys that sanitise alike stay distinct.
        assert_ne!(sanitize_component("a/b"), sanitize_component("a_b"));
    }

    #[test]
    fn safe_join_rejects_multi_component() {
        let d = Path::new("/tmp/x");
        assert!(safe_join(d, "ok.txt").is_ok());
        for bad in ["../x", "a/b", "..", ".", "/abs", "a\\b"] {
            // Backslash is a normal char on unix but a separator on
            // Windows; only assert where it is a separator.
            if bad == "a\\b" && !cfg!(windows) {
                continue;
            }
            assert!(safe_join(d, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn atomic_write_roundtrip_and_no_temp_left() {
        let d = tmpdir("atomic");
        let p = d.join("state.json");
        atomic_write(&p, b"{\"a\":1}").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "{\"a\":1}");
        atomic_write(&p, b"{\"a\":2}").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "{\"a\":2}");
        let left: Vec<_> = std::fs::read_dir(&d)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(left, ["state.json"]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn file_lock_excludes_second_holder_and_releases() {
        let d = tmpdir("lock");
        let a = FileLock::acquire(&d, "x.lock").unwrap();
        // Same-thread re-entry is allowed (plan steps run in-process)
        // and dropping the inner guard keeps the outer lock.
        let inner = FileLock::acquire(&d, "x.lock").unwrap();
        drop(inner);
        // Another thread (like another process) is refused.
        let d2 = d.clone();
        let refused = std::thread::spawn(move || FileLock::acquire(&d2, "x.lock").is_err())
            .join()
            .unwrap();
        assert!(refused, "live lock must refuse other holders");
        drop(a);
        let _b = FileLock::acquire(&d, "x.lock").unwrap();
        // Stale lock (dead pid) is reclaimed.
        let stale = d.join("y.lock");
        std::fs::write(&stale, "{\"pid\": 999999999, \"token\": \"old\"}").unwrap();
        // pid > i32::MAX counts as dead in pid_alive.
        let _c = FileLock::acquire(&d, "y.lock").unwrap();
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(unix)]
    #[test]
    fn atomic_write_refuses_symlink_target_and_dir() {
        let d = tmpdir("symlink");
        let victim = d.join("victim.txt");
        std::fs::write(&victim, "original").unwrap();
        let link = d.join("state.json");
        std::os::unix::fs::symlink(&victim, &link).unwrap();
        assert!(atomic_write(&link, b"pwned").is_err());
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "original");
        // Symlinked directory is refused too.
        let real = d.join("real");
        std::fs::create_dir_all(&real).unwrap();
        let linkdir = d.join("linkdir");
        std::os::unix::fs::symlink(&real, &linkdir).unwrap();
        assert!(atomic_write(&linkdir.join("x.json"), b"{}").is_err());
        let _ = std::fs::remove_dir_all(&d);
    }
}
