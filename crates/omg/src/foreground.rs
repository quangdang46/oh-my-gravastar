//! `omg runtime foreground --config <file>` — foreground-app lighting
//! profiles (issue #11, docs/foreground-profiles.md).
//!
//! Polls the OS for the frontmost application (Windows
//! `GetForegroundWindow`, Linux X11 `_NET_ACTIVE_WINDOW`, macOS System
//! Events — see `omg-foreground`), matches its executable basename
//! **exactly** against the config's profiles, and streams the matched
//! effect composition / Rhai script as cmd-8 frames through the same
//! snapshot/restore pump as every other stream. Switching is
//! debounced: a candidate must stay foreground for `hold_ms` before
//! it takes over, so alt-tabbing through an app never flashes its
//! profile. An unmatched app falls back to the config's `default`
//! effect, or — with no default — to a black pause (frames are
//! suppressed while unchanged, so pausing costs no wire traffic);
//! the pre-session lighting is restored on exit either way.
//!
//! Wayland is explicitly unsupported (no portable foreground query;
//! XWayland would only see X11 windows and silently mislead), as is
//! any platform without a provider: the command exits 3 with a clear
//! message instead of guessing. Windows/X11 detection is
//! code-verified + unit-tested logic only — not live-verified in the
//! development VM (docs/foreground-profiles.md).

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::kb916_music::{self, StopRequest, StreamOpen};
use crate::{print_json, Cli, Yes};

const LEDS: usize = 126;
const MAX_PROFILES: usize = 64;

/// One effect reference: exactly one of `composition` / `script`,
/// resolved relative to the config file's directory.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EffectRef {
    #[serde(default)]
    composition: Option<String>,
    #[serde(default)]
    script: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProfileDoc {
    #[serde(default)]
    name: Option<String>,
    exe: String,
    #[serde(default)]
    composition: Option<String>,
    #[serde(default)]
    script: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ForegroundDoc {
    schema: u32,
    #[serde(default = "default_poll_ms")]
    poll_ms: u64,
    #[serde(default = "default_hold_ms")]
    hold_ms: u64,
    #[serde(default = "default_fps")]
    fps: f64,
    #[serde(default)]
    default: Option<EffectRef>,
    #[serde(default)]
    profiles: Vec<ProfileDoc>,
}

fn default_poll_ms() -> u64 {
    250
}
fn default_hold_ms() -> u64 {
    500
}
fn default_fps() -> f64 {
    10.0
}

/// A loaded, sample-validated effect.
enum LoadedEffect {
    Composition(Box<omg_music::Composition>),
    Script(Box<omg_music::EffectScript>),
}

impl LoadedEffect {
    fn describe(&self) -> Value {
        match self {
            LoadedEffect::Composition(c) => {
                json!({ "kind": "composition", "name": c.name, "leds": c.leds })
            }
            LoadedEffect::Script(s) => json!({
                "kind": "script",
                "entry": match s.kind() {
                    omg_music::ScriptKind::Frame => "frame",
                    omg_music::ScriptKind::Key => "key",
                },
            }),
        }
    }

    fn sample(&self, t: f64, geometry: &[omg_music::KeyPoint]) -> Result<Vec<omg_music::Rgb>> {
        match self {
            LoadedEffect::Composition(c) => c.sample_output(t, geometry),
            LoadedEffect::Script(s) => s.sample(t, geometry),
        }
    }
}

struct Profile {
    name: String,
    exe: String,
    effect: LoadedEffect,
}

/// A validated foreground config with every referenced effect loaded.
pub(crate) struct ForegroundConfig {
    poll_ms: u64,
    hold_ms: u64,
    fps: f64,
    default: Option<LoadedEffect>,
    profiles: Vec<Profile>,
}

impl ForegroundConfig {
    fn plan(&self, platform: &str) -> Value {
        json!({
            "kind": "omg.runtime.foreground.plan",
            "started": false,
            "approval_required": true,
            "writes": true,
            "target": "khub916 wired keyboard (K1 Pro family), cmd-8 frame stream",
            "platform": platform,
            "poll_ms": self.poll_ms,
            "hold_ms": self.hold_ms,
            "fps": self.fps,
            "default": self.default.as_ref().map(|d| d.describe()),
            "no_match": if self.default.is_some() { "default effect" } else { "black pause (restored on exit)" },
            "profiles": self.profiles.iter().map(|p| json!({
                "name": p.name, "exe": p.exe, "effect": p.effect.describe(),
            })).collect::<Vec<_>>(),
        })
    }

    /// Exact-exe match → profile index; `None` = default/pause.
    fn profile_for(&self, exe: &str) -> Option<usize> {
        self.profiles
            .iter()
            .position(|p| omg_foreground::exe_matches(&p.exe, exe))
    }
}

fn load_effect(
    base: &Path,
    composition: &Option<String>,
    script: &Option<String>,
    what: &str,
) -> Result<LoadedEffect> {
    let resolve = |rel: &str| -> PathBuf {
        let p = Path::new(rel);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            base.join(p)
        }
    };
    let effect = match (composition, script) {
        (Some(rel), None) => {
            let path = resolve(rel);
            let text = std::fs::read_to_string(&path).map_err(|e| {
                anyhow!("{what}: cannot read composition '{}': {e}", path.display())
            })?;
            let comp = omg_music::Composition::from_json(&text)
                .map_err(|e| anyhow!("{what}: composition '{}': {e:#}", path.display()))?;
            if comp.leds != LEDS {
                bail!(
                    "{what}: composition '{}' declares {} leds; foreground needs {LEDS}",
                    path.display(),
                    comp.leds
                );
            }
            LoadedEffect::Composition(Box::new(comp))
        }
        (None, Some(rel)) => {
            let path = resolve(rel);
            let text = std::fs::read_to_string(&path)
                .map_err(|e| anyhow!("{what}: cannot read script '{}': {e}", path.display()))?;
            let script = omg_music::EffectScript::compile(&text)
                .map_err(|e| anyhow!("{what}: script '{}': {e:#}", path.display()))?;
            LoadedEffect::Script(Box::new(script))
        }
        (Some(_), Some(_)) => {
            bail!("{what}: set exactly one of 'composition' or 'script', not both")
        }
        (None, None) => bail!("{what}: set one of 'composition' or 'script'"),
    };
    // Prove the frame path offline before any device access.
    effect
        .sample(0.0, &omg_music::grid_geometry(LEDS))
        .map_err(|e| anyhow!("{what}: effect does not sample cleanly: {e:#}"))?;
    Ok(effect)
}

/// Parse + validate a foreground config document. `base` is the
/// directory effect references resolve against.
pub(crate) fn parse_config(text: &str, base: &Path) -> Result<ForegroundConfig> {
    let doc: ForegroundDoc =
        serde_json::from_str(text).map_err(|e| anyhow!("invalid foreground config JSON: {e}"))?;
    if doc.schema != 1 {
        bail!("foreground config schema must be 1, got {}", doc.schema);
    }
    if !(50..=5000).contains(&doc.poll_ms) {
        bail!("poll_ms must be 50..=5000, got {}", doc.poll_ms);
    }
    if doc.hold_ms > 10_000 {
        bail!("hold_ms must be 0..=10000, got {}", doc.hold_ms);
    }
    crate::kb916_light::validate_cmd8_fps(doc.fps)?;
    if doc.profiles.len() > MAX_PROFILES {
        bail!(
            "at most {MAX_PROFILES} profiles, got {}",
            doc.profiles.len()
        );
    }
    if doc.profiles.is_empty() && doc.default.is_none() {
        bail!("foreground config needs at least one profile or a default effect");
    }
    let default = match &doc.default {
        Some(r) => Some(load_effect(base, &r.composition, &r.script, "default")?),
        None => None,
    };
    let mut profiles = Vec::with_capacity(doc.profiles.len());
    for (i, p) in doc.profiles.iter().enumerate() {
        omg_foreground::validate_exe_rule(&p.exe)
            .map_err(|e| anyhow!("profiles[{i}].exe: {e:#}"))?;
        if profiles
            .iter()
            .any(|q: &Profile| omg_foreground::exe_matches(&q.exe, &p.exe))
        {
            bail!(
                "profiles[{i}].exe '{}' duplicates an earlier profile",
                p.exe
            );
        }
        let name = p
            .name
            .clone()
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| p.exe.clone());
        let effect = load_effect(base, &p.composition, &p.script, &format!("profiles[{i}]"))?;
        profiles.push(Profile {
            name,
            exe: p.exe.clone(),
            effect,
        });
    }
    Ok(ForegroundConfig {
        poll_ms: doc.poll_ms,
        hold_ms: doc.hold_ms,
        fps: doc.fps,
        default,
        profiles,
    })
}

fn load_config(path: &str) -> Result<ForegroundConfig> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| anyhow!("cannot read foreground config '{path}': {e}"))?;
    let base = Path::new(path)
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    parse_config(&text, &base)
}

/// What the stream is currently showing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Selection {
    Profile(usize),
    Default,
    /// No match and no default: black pause.
    Pause,
}

#[derive(Default)]
struct ForegroundStats {
    switches: Vec<Value>,
    poll_errors: u64,
    last_exe: Option<String>,
}

/// `omg runtime foreground --config <file> [--duration N] [--yes]`.
pub(crate) fn cmd(
    cli: &Cli,
    config_path: &str,
    duration: Option<f64>,
    yes: &Yes,
) -> Result<ExitCode> {
    crate::kb916_light::validate_duration(duration)?;
    let config = load_config(config_path)?;

    // Platform gate first: Wayland / no provider is exit 3 with a
    // clear reason, never a silent no-op stream.
    let platform = match omg_foreground::support() {
        Ok(p) => format!("{p:?}"),
        Err(reason) => {
            if cli.json {
                print_json(&json!({
                    "error": { "code": "unsupported", "message": reason }
                }))?;
            } else {
                eprintln!("error: {reason}");
            }
            return Ok(ExitCode::from(3));
        }
    };

    let plan = config.plan(&platform);
    if !yes.yes {
        if cli.json {
            print_json(&plan)?;
        } else {
            println!("foreground plan (nothing sent — re-run with --yes to start):");
            println!(
                "  {}",
                serde_json::to_string_pretty(&plan).unwrap_or_default()
            );
        }
        return Ok(ExitCode::SUCCESS);
    }

    let mut provider = omg_foreground::ForegroundProvider::new()?;
    let (lock, stop_file, stop_token) = crate::runtime::foreground_lock(plan)?;
    let outcome = run_session(
        cli,
        &config,
        &mut provider,
        duration,
        &stop_file,
        &stop_token,
    );
    crate::runtime::write_last_outcome("foreground", &outcome);
    drop(lock);
    outcome.map(|(code, _)| code)
}

fn run_session(
    cli: &Cli,
    config: &ForegroundConfig,
    provider: &mut omg_foreground::ForegroundProvider,
    duration: Option<f64>,
    stop_file: &Path,
    stop_token: &str,
) -> Result<(ExitCode, Value)> {
    let mut stream = match kb916_music::open_stream(cli)? {
        StreamOpen::Ready(s) => s,
        StreamOpen::Exit(code) => return Ok((code, Value::Null)),
    };
    let geometry = kb916_music::mixer_geometry(stream.keymap().as_deref());
    if !cli.json {
        println!(
            "foreground profiles: {} profile(s), poll {} ms, hold {} ms, {} fps (Ctrl-C to stop and restore)…",
            config.profiles.len(),
            config.poll_ms,
            config.hold_ms,
            config.fps
        );
    }

    let stats = Arc::new(Mutex::new(ForegroundStats::default()));
    let stats_out = stats.clone();
    let started = Instant::now();
    let poll_every = Duration::from_millis(config.poll_ms);
    let mut last_poll: Option<Instant> = None;
    let mut debouncer = omg_foreground::Debouncer::<Selection>::new(config.hold_ms);
    let mut current = Selection::Pause;

    let outcome = stream.pump_fallible(
        config.fps,
        duration,
        Some(StopRequest {
            path: stop_file,
            token: stop_token,
        }),
        move |t, _dt| {
            // Poll the foreground app on its own cadence, not per frame.
            if last_poll.is_none_or(|p| p.elapsed() >= poll_every) {
                last_poll = Some(Instant::now());
                match provider.poll() {
                    Ok(app) => {
                        let exe = app.map(|a| a.exe);
                        let candidate = match exe.as_deref() {
                            Some(exe) => match config.profile_for(exe) {
                                Some(i) => Selection::Profile(i),
                                None if config.default.is_some() => Selection::Default,
                                None => Selection::Pause,
                            },
                            None if config.default.is_some() => Selection::Default,
                            None => Selection::Pause,
                        };
                        let now_ms = started.elapsed().as_millis() as u64;
                        if let Some(switched) = debouncer.observe(Some(candidate), now_ms) {
                            current = switched.unwrap_or(Selection::Pause);
                            if let Ok(mut s) = stats.lock() {
                                s.last_exe = exe.clone();
                                if s.switches.len() < 256 {
                                    s.switches.push(json!({
                                        "profile": match current {
                                            Selection::Profile(i) => {
                                                json!(config.profiles[i].name)
                                            }
                                            Selection::Default => json!("default"),
                                            Selection::Pause => Value::Null,
                                        },
                                        "exe": exe,
                                        "at_s": t,
                                    }));
                                }
                            }
                            if !cli.json {
                                match current {
                                    Selection::Profile(i) => println!(
                                        "foreground: {} -> profile '{}'",
                                        exe.as_deref().unwrap_or("?"),
                                        config.profiles[i].name
                                    ),
                                    Selection::Default => println!(
                                        "foreground: {} -> default",
                                        exe.as_deref().unwrap_or("(none)")
                                    ),
                                    Selection::Pause => println!(
                                        "foreground: {} -> pause (no match, no default)",
                                        exe.as_deref().unwrap_or("(none)")
                                    ),
                                }
                            }
                        }
                    }
                    Err(e) => {
                        // Transient OS query failure: keep the current
                        // profile and retry next poll; never guess.
                        if let Ok(mut s) = stats.lock() {
                            s.poll_errors += 1;
                        }
                        if !cli.json {
                            eprintln!("foreground query failed (retrying): {e:#}");
                        }
                    }
                }
            }

            let frame = match current {
                Selection::Profile(i) => config.profiles[i].effect.sample(t as f64, &geometry),
                Selection::Default => match &config.default {
                    Some(d) => d.sample(t as f64, &geometry),
                    None => Ok(vec![omg_music::Rgb::BLACK; LEDS]),
                },
                Selection::Pause => Ok(vec![omg_music::Rgb::BLACK; LEDS]),
            }
            .map_err(|e| format!("foreground effect error: {e:#}"))?;
            let packed = omg_music::pack_frame(&frame, frame.len(), false);
            packed
                .try_into()
                .map_err(|_| "foreground frame has wrong byte length".to_string())
        },
    );

    let (switches, poll_errors, last_exe) = stats_out
        .lock()
        .map(|s| (s.switches.clone(), s.poll_errors, s.last_exe.clone()))
        .unwrap_or_default();
    let report = json!({
        "device": stream.device,
        "event": "foreground_done",
        "frames_sent": outcome.sent,
        "frames_suppressed": outcome.suppressed,
        "frames_flash_limited": outcome.flash_limited,
        "elapsed_s": outcome.elapsed_s,
        "stopped_by": outcome.stopped_by,
        "stream_error": outcome.stream_error,
        "switches": switches,
        "poll_errors": poll_errors,
        "last_exe": last_exe,
        "restore": outcome.restore_steps,
        "restored": outcome.restored,
    });
    if cli.json {
        print_json(&report)?;
    } else {
        println!(
            "foreground done: {} frames in {:.1}s ({})",
            outcome.sent, outcome.elapsed_s, outcome.stopped_by
        );
        for s in &outcome.restore_steps {
            if let Some(line) = kb916_music::restore_step_text(s) {
                println!("{line}");
            }
        }
    }
    if let Some(e) = &outcome.stream_error {
        bail!("foreground stream failed: {e}");
    }
    if !outcome.restored {
        bail!("lighting restore failed — check `omg kb916 light get` and re-apply");
    }
    Ok((ExitCode::SUCCESS, report))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("omg-fg-test-{}-{tag}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    const SCRIPT: &str =
        "fn frame(t, leds) { let f = []; for i in 0..leds { f.push(color(0, 255, 0)); } f }";

    #[test]
    fn config_parses_profiles_default_and_exact_match() {
        let dir = temp_dir("ok");
        std::fs::write(dir.join("a.rhai"), SCRIPT).unwrap();
        std::fs::write(
            dir.join("b.json"),
            include_str!("../../../examples/effect-composition.json"),
        )
        .unwrap();
        let cfg = parse_config(
            r#"{"schema":1,"poll_ms":100,"hold_ms":0,"fps":10,
                "default":{"script":"a.rhai"},
                "profiles":[{"name":"game","exe":"game.exe","composition":"b.json"},
                            {"exe":"code","script":"a.rhai"}]}"#,
            &dir,
        )
        .unwrap();
        assert_eq!(cfg.profile_for("game.exe"), Some(0));
        assert_eq!(cfg.profile_for("GAME.EXE"), Some(0));
        assert_eq!(cfg.profile_for("code"), Some(1));
        // Exact match only: no substring matching.
        assert_eq!(cfg.profile_for("code-insiders"), None);
        assert_eq!(cfg.profile_for("mygame.exe"), None);
        assert!(cfg.default.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn config_rejects_bad_documents() {
        let dir = temp_dir("bad");
        std::fs::write(dir.join("a.rhai"), SCRIPT).unwrap();
        for (doc, why) in [
            (r#"{"schema":2,"profiles":[]}"#, "schema"),
            (r#"{"schema":1}"#, "empty"),
            (
                r#"{"schema":1,"poll_ms":10,"default":{"script":"a.rhai"}}"#,
                "poll range",
            ),
            (
                r#"{"schema":1,"fps":60,"default":{"script":"a.rhai"}}"#,
                "fps cap",
            ),
            (
                r#"{"schema":1,"profiles":[{"exe":"a/b","script":"a.rhai"}]}"#,
                "exe separator",
            ),
            (
                r#"{"schema":1,"profiles":[{"exe":"x","script":"a.rhai","composition":"a.rhai"}]}"#,
                "both refs",
            ),
            (r#"{"schema":1,"profiles":[{"exe":"x"}]}"#, "no ref"),
            (
                r#"{"schema":1,"profiles":[{"exe":"x","script":"missing.rhai"}]}"#,
                "missing file",
            ),
            (
                r#"{"schema":1,"profiles":[{"exe":"x","script":"a.rhai"},{"exe":"X","script":"a.rhai"}]}"#,
                "duplicate exe",
            ),
            (
                r#"{"schema":1,"bogus":1,"default":{"script":"a.rhai"}}"#,
                "unknown field",
            ),
        ] {
            assert!(parse_config(doc, &dir).is_err(), "{why}: {doc}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
