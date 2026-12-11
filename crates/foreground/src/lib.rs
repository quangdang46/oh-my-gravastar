//! Foreground (frontmost / active-window) application detection, used to
//! switch profiles per application.
//!
//! # Platform support
//!
//! - **Windows**: `GetForegroundWindow` → owning process →
//!   `QueryFullProcessImageNameW`, reduced to the executable basename
//!   (e.g. `game.exe`).
//! - **Linux / X11**: EWMH `_NET_ACTIVE_WINDOW` on the root window, then
//!   `_NET_WM_PID` → `/proc/<pid>/exe` basename (e.g. `code`), falling back
//!   to the `WM_CLASS` class (else instance) when the pid/exe route fails.
//! - **macOS**: `osascript` asking System Events for the frontmost process
//!   name (the app name, e.g. `Code`), same as the existing `watch` code.
//! - **Linux / Wayland**: explicitly **unsupported**. Wayland deliberately
//!   gives ordinary clients no way to learn the focused window of other
//!   clients, and there is no portable protocol for it, so
//!   [`ForegroundProvider::new`] fails early with a clear message instead of
//!   silently never matching. Linux with no `DISPLAY` is likewise
//!   unsupported, as is every other OS.
//!
//! # Verification level
//!
//! Synthetic/unit-tested only. The pure logic (platform classification, exe
//! matching/normalization, debounce) is covered by unit tests. The Windows
//! and X11 backends are **live-unverified in this VM** (no Windows host, no
//! X server): they are written against the documented `windows` 0.62 /
//! `x11rb` 0.13 APIs and compile-checked where the toolchain allows, but
//! have not been exercised against a real desktop. Do not claim otherwise.
//!
//! # Matching semantics
//!
//! Rules are bare executable basenames (no path separators — see
//! [`validate_exe_rule`]) and match the foreground app's basename
//! **exactly, case-insensitively** (see [`exe_matches`]). Substring matches
//! are deliberately not supported: a rule `code` must not fire for
//! `code-insiders`.

use anyhow::{bail, Context, Result};

/// The foreground application, identified by executable basename
/// (e.g. `game.exe` on Windows, `code` on Linux) or, on macOS, the
/// frontmost process/app name (e.g. `Code`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ForegroundApp {
    /// Executable basename / app name; never a full path.
    pub exe: String,
}

/// A platform this crate can detect the foreground app on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Platform {
    /// Windows, via `GetForegroundWindow`.
    Windows,
    /// Linux under X11 (EWMH `_NET_ACTIVE_WINDOW`).
    LinuxX11,
    /// macOS, via System Events (`osascript`).
    MacOs,
}

/// Pure platform classification, split out for tests.
///
/// `os` is a [`std::env::consts::OS`]-style name; `wayland` / `display`
/// say whether `WAYLAND_DISPLAY` / `DISPLAY` are set (non-empty). On Linux,
/// Wayland wins over X11: even if `DISPLAY` is also set (XWayland), the
/// focused native-Wayland window would be invisible to us, so reporting
/// X11 support would silently miss most focus changes.
pub fn classify_platform(os: &str, wayland: bool, display: bool) -> Result<Platform, String> {
    match os {
        "windows" => Ok(Platform::Windows),
        "macos" => Ok(Platform::MacOs),
        "linux" => {
            if wayland {
                Err(
                    "foreground detection is unsupported on Wayland: Wayland does not \
                     expose the focused window of other clients to ordinary programs, \
                     and there is no portable protocol for it (XWayland windows alone \
                     would silently miss native-Wayland focus changes). Run under an \
                     X11 session to use per-app profiles."
                        .to_string(),
                )
            } else if display {
                Ok(Platform::LinuxX11)
            } else {
                Err(
                    "foreground detection is unsupported on Linux without a display: \
                     neither DISPLAY (X11) nor WAYLAND_DISPLAY is set"
                        .to_string(),
                )
            }
        }
        other => Err(format!(
            "foreground detection is unsupported on '{other}' \
             (supported: Windows, Linux/X11, macOS; Linux/Wayland is unsupported)"
        )),
    }
}

/// Classify the current process's platform from the OS and environment.
pub fn support() -> Result<Platform, String> {
    let set = |name: &str| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    classify_platform(std::env::consts::OS, set("WAYLAND_DISPLAY"), set("DISPLAY"))
}

/// Reduce a path (or bare name) to its executable basename.
///
/// Handles both `/` and `\` separators regardless of host OS (a Windows
/// path may be normalized on any platform), trailing separators, and the
/// ` (deleted)` suffix Linux appends to `/proc/<pid>/exe` for a replaced
/// binary. Returns an empty string for empty / separator-only input.
pub fn normalize_exe(path: &str) -> String {
    let trimmed = path.trim();
    let trimmed = trimmed.strip_suffix(" (deleted)").unwrap_or(trimmed);
    let trimmed = trimmed.trim_end_matches(['/', '\\']);
    let base = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed).trim();
    // The deleted suffix could also sit after the basename of a path whose
    // final component carried it; the strip above already covered that,
    // but a suffix separated by a trailing separator is handled here.
    base.strip_suffix(" (deleted)")
        .unwrap_or(base)
        .trim()
        .to_string()
}

/// Validate a per-app rule's executable name: it must be a bare basename —
/// non-empty, with no path separators (`/` or `\`). Anything else would
/// never match (matching is on basenames), so reject it up front instead
/// of letting a profile silently never fire.
pub fn validate_exe_rule(rule: &str) -> Result<()> {
    if rule.trim().is_empty() {
        bail!("exe rule must not be empty");
    }
    if rule.contains('/') || rule.contains('\\') {
        bail!(
            "exe rule {rule:?} must be a bare executable basename \
             (e.g. \"game.exe\"), not a path"
        );
    }
    if rule.trim() != rule {
        bail!("exe rule {rule:?} must not have leading/trailing whitespace");
    }
    if rule.chars().any(char::is_control) {
        bail!("exe rule {rule:?} must not contain control characters");
    }
    Ok(())
}

/// Does `rule` match the foreground executable `exe`?
///
/// Exact basename match, **case-insensitive** (Windows and macOS app names
/// are effectively case-insensitive, and users write rules by hand).
/// `exe` may be a full path; it is normalized to its basename first.
/// No substring matching: `code` does not match `code-insiders`, and
/// `game` does not match `game.exe` — write the rule as the OS reports it.
pub fn exe_matches(rule: &str, exe: &str) -> bool {
    let rule = normalize_exe(rule);
    let exe = normalize_exe(exe);
    !rule.is_empty() && !exe.is_empty() && rule.to_lowercase() == exe.to_lowercase()
}

/// Debounces foreground-app switches so brief focus flickers (alt-tab
/// through a window, a notification stealing focus) don't thrash profile
/// switches.
///
/// A candidate must be observed **continuously** for at least `hold_ms`
/// before it becomes current; `hold_ms == 0` switches immediately.
/// Observing the current value cancels any pending switch; observing a
/// different candidate restarts the hold timer. `None` (no foreground app
/// / no matching rule) is a real candidate, subject to the same hold.
///
/// The clock is injected (`now_ms` parameters, any monotonic millisecond
/// source) so the logic is deterministic under test. Non-monotonic input
/// (clock going backwards) resets the pending candidate's start time
/// rather than producing a bogus huge/negative elapsed time.
#[derive(Debug, Clone)]
pub struct Debouncer<T: Clone + PartialEq> {
    hold_ms: u64,
    current: Option<T>,
    /// Pending candidate and the `now_ms` at which it was first observed
    /// continuously. The candidate itself is an `Option<T>` because `None`
    /// is a switchable state, distinct from "no pending candidate".
    candidate: Option<(Option<T>, u64)>,
}

impl<T: Clone + PartialEq> Debouncer<T> {
    /// A debouncer with no current value and the given hold time.
    pub fn new(hold_ms: u64) -> Self {
        Self {
            hold_ms,
            current: None,
            candidate: None,
        }
    }

    /// The current (settled) value, if any.
    pub fn current(&self) -> Option<&T> {
        self.current.as_ref()
    }

    /// The configured hold time in milliseconds.
    pub fn hold_ms(&self) -> u64 {
        self.hold_ms
    }

    /// Observe `candidate` at `now_ms`. Returns `Some(new_current)` only
    /// on the observation where a switch happens; otherwise `None`.
    /// Repeated observations of the settled value never re-emit.
    pub fn observe(&mut self, candidate: Option<T>, now_ms: u64) -> Option<Option<T>> {
        if candidate == self.current {
            self.candidate = None;
            return None;
        }
        if self.hold_ms == 0 {
            self.current = candidate.clone();
            self.candidate = None;
            return Some(candidate);
        }
        match &self.candidate {
            Some((pending, since)) if *pending == candidate => {
                if now_ms < *since {
                    // Non-monotonic clock: restart the hold from now
                    // instead of trusting a wrapped/negative elapsed time.
                    self.candidate = Some((candidate, now_ms));
                    None
                } else if now_ms.saturating_sub(*since) >= self.hold_ms {
                    self.current = candidate.clone();
                    self.candidate = None;
                    Some(candidate)
                } else {
                    None
                }
            }
            // New or flipped candidate: (re)start the hold timer.
            _ => {
                self.candidate = Some((candidate, now_ms));
                None
            }
        }
    }
}

/// Polls the OS for the foreground application.
///
/// Construction fails early on unsupported platforms (including Linux
/// Wayland and Linux with no display). On Linux/X11 the X connection is
/// opened once and cached; if a poll fails the connection is dropped and
/// the error returned — the next poll reconnects, so a caller that simply
/// retries on error recovers from an X server restart.
pub struct ForegroundProvider {
    platform: Platform,
    #[cfg(target_os = "linux")]
    x11: Option<X11State>,
}

impl ForegroundProvider {
    /// Create a provider for the current platform, failing early if
    /// foreground detection is unsupported here (see [`support`]).
    /// On Linux/X11 this also opens the X connection, so an unreachable
    /// X server fails here rather than on first poll.
    pub fn new() -> Result<Self> {
        let platform = support().map_err(anyhow::Error::msg)?;
        #[cfg(target_os = "linux")]
        let x11 = match platform {
            Platform::LinuxX11 => Some(X11State::connect()?),
            _ => None,
        };
        Ok(Self {
            platform,
            #[cfg(target_os = "linux")]
            x11,
        })
    }

    /// The platform this provider detects on.
    pub fn platform(&self) -> Platform {
        self.platform
    }

    /// The current foreground app, or `None` when there is no active
    /// window (desktop focused, no frontmost process, …).
    pub fn poll(&mut self) -> Result<Option<ForegroundApp>> {
        match self.platform {
            Platform::Windows => poll_windows(),
            Platform::MacOs => poll_macos(),
            Platform::LinuxX11 => self.poll_x11(),
        }
    }

    #[cfg(target_os = "linux")]
    fn poll_x11(&mut self) -> Result<Option<ForegroundApp>> {
        if self.x11.is_none() {
            self.x11 = Some(X11State::connect()?);
        }
        let state = self.x11.as_ref().expect("x11 state just connected");
        match state.poll() {
            Ok(app) => Ok(app),
            Err(e) => {
                // Drop the (presumably broken) connection; the next poll
                // reconnects. The caller decides whether/how to retry.
                self.x11 = None;
                Err(e)
            }
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn poll_x11(&mut self) -> Result<Option<ForegroundApp>> {
        bail!("foreground detection via X11 is only available on Linux")
    }
}

// ---------------------------------------------------------------- Windows

#[cfg(windows)]
fn poll_windows() -> Result<Option<ForegroundApp>> {
    use windows::core::PWSTR;
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

    /// Closes the process handle on every exit path.
    struct HandleGuard(HANDLE);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            // SAFETY: the handle came from a successful OpenProcess and is
            // owned solely by this guard; it is closed exactly once.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    // SAFETY: all calls below are documented Win32 APIs used with valid
    // arguments: the hwnd comes from GetForegroundWindow, `pid` is a live
    // stack slot, the process handle is owned by HandleGuard for the whole
    // query, and the PWSTR points into a live Vec<u16> whose capacity is
    // passed by pointer and respected by the callee.
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return Ok(None);
        }
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return Ok(None);
        }
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)
            .with_context(|| format!("OpenProcess failed for foreground pid {pid}"))?;
        let guard = HandleGuard(handle);

        let mut buffer = vec![0u16; 1024];
        let mut len = buffer.len() as u32;
        if let Err(first_err) = QueryFullProcessImageNameW(
            guard.0,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut len,
        ) {
            // Grow once: on a too-small buffer `len` receives the required
            // size; fall back to a generous cap if it does not. The cap
            // also bounds a bogus required size.
            let needed = (len as usize).clamp(buffer.len() + 1, 32_768);
            buffer = vec![0u16; needed];
            len = buffer.len() as u32;
            QueryFullProcessImageNameW(
                guard.0,
                PROCESS_NAME_WIN32,
                PWSTR(buffer.as_mut_ptr()),
                &mut len,
            )
            .with_context(|| {
                format!("QueryFullProcessImageNameW failed for foreground pid {pid} ({first_err})")
            })?;
        }
        let len = (len as usize).min(buffer.len());
        let path = String::from_utf16_lossy(&buffer[..len]);
        let exe = normalize_exe(&path);
        if exe.is_empty() {
            Ok(None)
        } else {
            Ok(Some(ForegroundApp { exe }))
        }
    }
}

#[cfg(not(windows))]
fn poll_windows() -> Result<Option<ForegroundApp>> {
    bail!("foreground detection via Win32 is only available on Windows")
}

// ------------------------------------------------------------------ macOS

#[cfg(target_os = "macos")]
fn poll_macos() -> Result<Option<ForegroundApp>> {
    use std::process::Command;

    let out = Command::new("osascript")
        .args([
            "-e",
            "tell application \"System Events\" to get name of first process whose frontmost is true",
        ])
        .output()
        .context("failed to run osascript (is macOS Automation permission granted?)")?;
    if !out.status.success() {
        bail!(
            "osascript failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if name.is_empty() {
        Ok(None)
    } else {
        Ok(Some(ForegroundApp { exe: name }))
    }
}

#[cfg(not(target_os = "macos"))]
fn poll_macos() -> Result<Option<ForegroundApp>> {
    bail!("foreground detection via System Events is only available on macOS")
}

// -------------------------------------------------------------- Linux/X11

#[cfg(target_os = "linux")]
struct X11State {
    conn: x11rb::rust_connection::RustConnection,
    root: u32,
    net_active_window: u32,
    net_wm_pid: u32,
    wm_class: u32,
    // Interned per spec / for completeness of the EWMH property set; the
    // property reads below deliberately request ANY type and validate the
    // reply format instead, since _NET_ACTIVE_WINDOW is typed WINDOW (not
    // CARDINAL) and WM_CLASS is not always STRING.
    #[allow(dead_code)]
    cardinal: u32,
    #[allow(dead_code)]
    utf8_string: u32,
    #[allow(dead_code)]
    string: u32,
}

#[cfg(target_os = "linux")]
impl X11State {
    fn connect() -> Result<Self> {
        use x11rb::connection::Connection;
        use x11rb::protocol::xproto::ConnectionExt;

        let (conn, screen_num) =
            x11rb::connect(None).context("failed to connect to the X server (DISPLAY)")?;
        let root = conn
            .setup()
            .roots
            .get(screen_num)
            .map(|screen| screen.root)
            .context("X server reported no screen for the default display")?;
        let intern = |name: &[u8]| -> Result<u32> {
            Ok(conn
                .intern_atom(false, name)
                .with_context(|| {
                    format!(
                        "intern_atom request failed for {}",
                        String::from_utf8_lossy(name)
                    )
                })?
                .reply()
                .with_context(|| {
                    format!(
                        "intern_atom reply failed for {}",
                        String::from_utf8_lossy(name)
                    )
                })?
                .atom)
        };
        Ok(Self {
            net_active_window: intern(b"_NET_ACTIVE_WINDOW")?,
            net_wm_pid: intern(b"_NET_WM_PID")?,
            wm_class: intern(b"WM_CLASS")?,
            cardinal: intern(b"CARDINAL")?,
            utf8_string: intern(b"UTF8_STRING")?,
            string: intern(b"STRING")?,
            conn,
            root,
        })
    }

    /// Read a property as raw bytes plus its format (8/16/32), or `None`
    /// when the property is absent. `long_length` is in 4-byte units.
    fn property(&self, window: u32, atom: u32, long_length: u32) -> Result<Option<(u8, Vec<u8>)>> {
        use x11rb::protocol::xproto::{AtomEnum, ConnectionExt};

        let reply = self
            .conn
            .get_property(false, window, atom, AtomEnum::ANY, 0, long_length)
            .context("get_property request failed")?
            .reply()
            .context("get_property reply failed")?;
        if reply.format == 0 || reply.value.is_empty() {
            return Ok(None);
        }
        Ok(Some((reply.format, reply.value)))
    }

    /// Read a format-32 single-cardinal property (window id / pid).
    fn property_u32(&self, window: u32, atom: u32) -> Result<Option<u32>> {
        match self.property(window, atom, 1)? {
            Some((32, value)) if value.len() >= 4 => Ok(Some(u32::from_le_bytes([
                value[0], value[1], value[2], value[3],
            ]))),
            _ => Ok(None),
        }
    }

    fn poll(&self) -> Result<Option<ForegroundApp>> {
        let Some(window) = self.property_u32(self.root, self.net_active_window)? else {
            return Ok(None);
        };
        if window == 0 {
            return Ok(None);
        }

        // Preferred: _NET_WM_PID -> /proc/<pid>/exe basename.
        if let Some(pid) = self.property_u32(window, self.net_wm_pid)? {
            if pid != 0 {
                if let Ok(exe_path) = std::fs::read_link(format!("/proc/{pid}/exe")) {
                    let exe = normalize_exe(&exe_path.to_string_lossy());
                    if !exe.is_empty() {
                        return Ok(Some(ForegroundApp { exe }));
                    }
                }
            }
        }

        // Fallback: WM_CLASS is "instance\0class\0"; prefer the class.
        if let Some((8, value)) = self.property(window, self.wm_class, 256)? {
            let mut parts = value.split(|b| *b == 0);
            let instance = parts.next().unwrap_or_default();
            let class = parts.next().unwrap_or_default();
            let chosen = if class.is_empty() { instance } else { class };
            let exe = String::from_utf8_lossy(chosen).trim().to_string();
            if !exe.is_empty() {
                return Ok(Some(ForegroundApp { exe }));
            }
        }

        // A window is active but unidentifiable; report no app rather than
        // guessing.
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ------------------------------------------------ classify_platform

    #[test]
    fn classify_windows_and_macos() {
        assert_eq!(
            classify_platform("windows", false, false),
            Ok(Platform::Windows)
        );
        assert_eq!(
            classify_platform("windows", true, true),
            Ok(Platform::Windows)
        );
        assert_eq!(
            classify_platform("macos", false, false),
            Ok(Platform::MacOs)
        );
    }

    #[test]
    fn classify_linux_x11() {
        assert_eq!(
            classify_platform("linux", false, true),
            Ok(Platform::LinuxX11)
        );
    }

    #[test]
    fn classify_linux_wayland_unsupported_even_with_display() {
        for display in [false, true] {
            let err = classify_platform("linux", true, display).unwrap_err();
            assert!(err.contains("Wayland"), "{err}");
            assert!(err.contains("unsupported"), "{err}");
        }
    }

    #[test]
    fn classify_linux_no_display_unsupported() {
        let err = classify_platform("linux", false, false).unwrap_err();
        assert!(err.contains("DISPLAY"), "{err}");
    }

    #[test]
    fn classify_other_os_unsupported() {
        for os in ["freebsd", "android", "ios", ""] {
            let err = classify_platform(os, false, true).unwrap_err();
            assert!(err.contains("unsupported"), "{os}: {err}");
        }
    }

    // ------------------------------------------------------ normalize_exe

    #[test]
    fn normalize_unix_and_windows_paths() {
        assert_eq!(normalize_exe("/usr/bin/code"), "code");
        assert_eq!(normalize_exe(r"C:\Games\game.exe"), "game.exe");
        assert_eq!(normalize_exe(r"C:/Games\game.exe"), "game.exe");
        assert_eq!(normalize_exe("code"), "code");
        assert_eq!(normalize_exe("/usr/bin/"), "bin");
        assert_eq!(normalize_exe(""), "");
        assert_eq!(normalize_exe("/"), "");
    }

    #[test]
    fn normalize_deleted_suffix() {
        assert_eq!(normalize_exe("/usr/bin/code (deleted)"), "code");
        assert_eq!(normalize_exe("code (deleted)"), "code");
    }

    // ---------------------------------------------------- validate/match

    #[test]
    fn validate_exe_rule_accepts_bare_names() {
        for rule in ["game.exe", "code", "Code", "my app", "a"] {
            assert!(validate_exe_rule(rule).is_ok(), "{rule}");
        }
    }

    #[test]
    fn validate_exe_rule_rejects_empty_and_paths() {
        for rule in [
            "",
            "   ",
            "/usr/bin/code",
            r"C:\game.exe",
            "dir/game",
            r"dir\game",
        ] {
            assert!(validate_exe_rule(rule).is_err(), "{rule:?}");
        }
    }

    #[test]
    fn exe_matches_exact_case_insensitive() {
        assert!(exe_matches("game.exe", "game.exe"));
        assert!(exe_matches("GAME.EXE", "game.exe"));
        assert!(exe_matches("game.exe", r"C:\Games\Game.exe"));
        assert!(exe_matches("code", "/usr/bin/code"));
        assert!(exe_matches("code", "/usr/bin/code (deleted)"));
        assert!(exe_matches("Code", "code"));
    }

    #[test]
    fn exe_matches_no_substring() {
        assert!(!exe_matches("code", "code-insiders"));
        assert!(!exe_matches("code-insiders", "code"));
        assert!(!exe_matches("game", "game.exe"));
        assert!(!exe_matches("game.exe", "game"));
        assert!(!exe_matches("", "code"));
        assert!(!exe_matches("code", ""));
    }

    // --------------------------------------------------------- Debouncer

    fn some(s: &str) -> Option<String> {
        Some(s.to_string())
    }

    #[test]
    fn debounce_hold_zero_is_immediate() {
        let mut d = Debouncer::new(0);
        assert_eq!(d.observe(some("a"), 100), Some(some("a")));
        assert_eq!(d.current().map(String::as_str), Some("a"));
        // Repeated observe after switch does not re-emit.
        assert_eq!(d.observe(some("a"), 200), None);
        assert_eq!(d.observe(None, 300), Some(None));
        assert_eq!(d.current(), None);
        assert_eq!(d.observe(None, 400), None);
    }

    #[test]
    fn debounce_hold_requires_persistence() {
        let mut d = Debouncer::new(500);
        assert_eq!(d.observe(some("a"), 0), None);
        assert_eq!(d.observe(some("a"), 499), None);
        assert_eq!(d.current(), None);
        assert_eq!(d.observe(some("a"), 500), Some(some("a")));
        assert_eq!(d.current().map(String::as_str), Some("a"));
        // No re-emit once settled.
        assert_eq!(d.observe(some("a"), 5_000), None);
    }

    #[test]
    fn debounce_flip_resets_timer() {
        let mut d = Debouncer::new(500);
        assert_eq!(d.observe(some("a"), 0), None);
        assert_eq!(d.observe(some("b"), 400), None);
        // "a" again: timer restarts from here, not from t=0.
        assert_eq!(d.observe(some("a"), 800), None);
        assert_eq!(d.observe(some("a"), 1_299), None);
        assert_eq!(d.observe(some("a"), 1_300), Some(some("a")));
    }

    #[test]
    fn debounce_back_to_current_cancels() {
        let mut d = Debouncer::new(0);
        assert_eq!(d.observe(some("a"), 0), Some(some("a")));
        let mut d = Debouncer::new(500);
        assert_eq!(d.observe(some("a"), 0), None);
        assert_eq!(d.observe(some("a"), 500), Some(some("a")));
        // Pending switch to b, then back to current a: cancelled.
        assert_eq!(d.observe(some("b"), 1_000), None);
        assert_eq!(d.observe(some("a"), 1_200), None);
        // b must now persist a full hold from its new first sighting.
        assert_eq!(d.observe(some("b"), 1_400), None);
        assert_eq!(d.observe(some("b"), 1_899), None);
        assert_eq!(d.observe(some("b"), 1_900), Some(some("b")));
    }

    #[test]
    fn debounce_none_is_a_real_candidate() {
        let mut d = Debouncer::new(500);
        assert_eq!(d.observe(some("a"), 0), None);
        assert_eq!(d.observe(some("a"), 500), Some(some("a")));
        // Losing the foreground app switches only after the hold.
        assert_eq!(d.observe(None, 1_000), None);
        assert_eq!(d.observe(None, 1_499), None);
        assert_eq!(d.observe(None, 1_500), Some(None));
        assert_eq!(d.current(), None);
        assert_eq!(d.observe(None, 9_999), None);
    }

    #[test]
    fn debounce_non_monotonic_clock_resets_hold() {
        let mut d = Debouncer::new(500);
        assert_eq!(d.observe(some("a"), 1_000), None);
        // Clock jumps backwards: no switch, hold restarts from 900.
        assert_eq!(d.observe(some("a"), 900), None);
        assert_eq!(d.observe(some("a"), 1_399), None);
        assert_eq!(d.observe(some("a"), 1_400), Some(some("a")));
    }
}
