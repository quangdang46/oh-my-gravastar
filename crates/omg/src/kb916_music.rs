//! `omg kb916 light music` — music-reactive cmd-8 frame streaming.
//!
//! Pipeline (omg-music crate): audio source (`--source system|mic`) →
//! windowed FFT bands + beat → spectrum-frame renderer → 378-byte
//! interleaved (default, live-verified) frames → `write_gif_frame` at `--fps`. Same safety contract as
//! `light stream`: `--yes` gate before any device access, profile +
//! cmd-138 light-data snapshot, verified restore on exit/Ctrl-C/error.
//!
//! `--source system` uses WASAPI loopback on Windows and
//! ScreenCaptureKit display-audio capture on macOS (needs Screen
//! Recording permission). `--source mic` uses the default cpal input —
//! useful for testing, but only hears what the mic hears (TWS earbuds
//! leak almost nothing).

use anyhow::{anyhow, bail, Result};
use omg_hid::DeviceInfo;
use omg_music::capture::{open_source, SourceKind};
use omg_music::{
    grid_geometry, pack_frame, parse_layers, preset, Analyzer, Bands, BeatViz, FrameParams,
    KeyPoint, KeyPos, LayerKind, LayerMixer, ModeKind, ModeRenderer, Palette, PulseMode, PulseViz,
    SpectrumViz,
};
use omg_proto_khub916::{KeyValue, Khub916, WriteOutcome};
use serde_json::{json, Value};
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::{kb916_light, kb916_session, print_json, Cli, Yes};

/// FFT window ≈ 46 ms at any rate (nearest power of two, clamped to
/// [512, 8192] — Analyzer requires a power of two ≥ 256).
fn fft_size_for(rate: u32) -> usize {
    let want = rate as f32 * 0.046;
    (2f32.powf(want.log2().round()) as usize).clamp(512, 8192)
}

// ── Slot → physical position mapping ───────────────────────────────────
//
// The 126 colour slots are NOT guaranteed to be in left→right key order.
// The keymap (cmd read, `keymap(0)`) carries a HID usage per slot; we map
// each usage to an approximate ANSI position and normalise to 0..1.
// Unknown usages (Fn, macros, mouse/media) fall back to the slot's linear
// position — good enough for ambient effects, imperfect for waves.
//
// Bare modifiers decode as `usage=0` + modifier bits, with no left/right
// distinction; candidates are consumed in slot order so the first Ctrl
// slot gets the left position, the next the right, etc.

/// (x_units, row) for a HID usage on an ANSI-ish layout. x in key units
/// (0 = left edge), row 0 = function row … 5 = bottom modifier row.
fn usage_cell(usage: u16) -> Option<(f32, u8)> {
    let cell = match usage {
        // Function row.
        0x29 => (0.5, 0),                                 // Esc
        0x3A..=0x3D => (1.5 + (usage - 0x3A) as f32, 0),  // F1–F4
        0x3E..=0x41 => (6.5 + (usage - 0x3E) as f32, 0),  // F5–F8
        0x42..=0x45 => (11.5 + (usage - 0x42) as f32, 0), // F9–F12
        // Number row.
        0x35 => (0.5, 1),                                // `
        0x1E..=0x27 => (1.5 + (usage - 0x1E) as f32, 1), // 1..0
        0x2D => (11.5, 1),                               // -
        0x2E => (12.5, 1),                               // =
        0x2A => (14.3, 1),                               // Backspace
        0x46 => (12.8, 1),                               // PrtSc
        0x47 => (13.8, 1),                               // ScrLk
        0x48 => (14.8, 1),                               // Pause
        // QWERTY row.
        0x2B => (0.75, 2), // Tab
        0x14 => (2.0, 2),  // q
        0x1A => (3.0, 2),  // w
        0x08 => (4.0, 2),  // e
        0x15 => (5.0, 2),  // r
        0x17 => (6.0, 2),  // t
        0x1C => (7.0, 2),  // y
        0x18 => (8.0, 2),  // u
        0x0C => (9.0, 2),  // i
        0x12 => (10.0, 2), // o
        0x13 => (11.0, 2), // p
        0x2F => (12.0, 2), // [
        0x30 => (13.0, 2), // ]
        0x31 => (14.0, 2), // \
        0x28 => (14.6, 2), // Enter
        // Home row.
        0x39 => (0.9, 3),   // Caps
        0x04 => (2.25, 3),  // a
        0x16 => (3.25, 3),  // s
        0x07 => (4.25, 3),  // d
        0x09 => (5.25, 3),  // f
        0x0A => (6.25, 3),  // g
        0x0B => (7.25, 3),  // h
        0x0D => (8.25, 3),  // j
        0x0E => (9.25, 3),  // k
        0x0F => (10.25, 3), // l
        0x33 => (11.25, 3), // ;
        0x34 => (12.25, 3), // '
        // Bottom letter row.
        0x1D => (2.75, 4),  // z
        0x1B => (3.75, 4),  // x
        0x06 => (4.75, 4),  // c
        0x19 => (5.75, 4),  // v
        0x05 => (6.75, 4),  // b
        0x11 => (7.75, 4),  // n
        0x10 => (8.75, 4),  // m
        0x36 => (9.75, 4),  // ,
        0x37 => (10.75, 4), // .
        0x38 => (11.75, 4), // /
        // Navigation cluster (right of main block, left of numpad).
        0x49 => (11.6, 1), // Ins
        0x4A => (12.6, 1), // Home
        0x4B => (13.6, 1), // PgUp
        0x4C => (11.6, 2), // Del
        0x4D => (12.6, 2), // End
        0x4E => (13.6, 2), // PgDn
        0x50 => (11.6, 4), // ←
        0x52 => (12.6, 4), // ↑
        0x4F => (13.6, 4), // →
        0x51 => (12.6, 5), // ↓
        // Bottom row.
        0x2C => (6.4, 5),  // Space
        0x65 => (12.0, 5), // Menu
        // Numpad.
        0x53 => (14.5, 1), // NumLock
        0x57 => (14.0, 1), // KP 7
        0x58 => (15.0, 1), // KP 8
        0x59 => (16.0, 1), // KP 9
        0x54 => (16.4, 2), // KP /
        0x5A => (14.0, 2), // KP 4
        0x5B => (15.0, 2), // KP 5
        0x5C => (16.0, 2), // KP 6
        0x55 => (16.4, 3), // KP *
        0x5D => (14.0, 3), // KP 1
        0x5E => (15.0, 3), // KP 2
        0x5F => (16.0, 3), // KP 3
        0x56 => (16.4, 4), // KP -
        0x60 => (14.5, 4), // KP 0
        0x63 => (15.5, 4), // KP .
        _ => return None,
    };
    Some(cell)
}

/// Modifier-key candidate cells (left, right) consumed in slot order,
/// indexed by ctrl/shift/alt/gui flag position.
const MOD_CELLS: [[(f32, u8); 2]; 4] = [
    [(0.6, 5), (13.2, 5)],  // Ctrl
    [(1.1, 4), (13.6, 4)],  // Shift
    [(2.75, 5), (9.7, 5)],  // Alt
    [(1.75, 5), (10.6, 5)], // GUI/Win
];

/// Build per-slot positions in **key units** for the layer mixer:
/// `(x, row)` where x is 0…16.5 left→right and row 0…5 top→bottom.
/// Falls back to a linear spread for values we cannot place (Fn,
/// macros, empty).
fn key_cells(keymap: &[KeyValue]) -> Vec<(f32, f32)> {
    let n = keymap.len().max(1);
    let mut mod_used = [0usize; MOD_CELLS.len()];
    keymap
        .iter()
        .enumerate()
        .map(|(i, kv)| {
            let cell = match kv {
                KeyValue::Normal {
                    usage,
                    ctrl,
                    shift,
                    alt,
                    gui,
                } => {
                    if *usage != 0 {
                        usage_cell(*usage)
                    } else {
                        // Bare modifier: pick the first set mod's next
                        // unused left/right candidate.
                        let flags = [*ctrl, *shift, *alt, *gui];
                        flags.iter().position(|f| *f).map(|m| {
                            let cells = MOD_CELLS[m];
                            let idx = mod_used[m].min(1);
                            mod_used[m] += 1;
                            cells[idx]
                        })
                    }
                }
                _ => None,
            };
            match cell {
                Some((x, row)) => (x, row as f32),
                None => (i as f32 / (n - 1).max(1) as f32 * 16.5, 3.0),
            }
        })
        .collect()
}

/// Normalised [`KeyPos`] for the legacy visualisers (0..1 both axes).
fn key_positions(keymap: &[KeyValue]) -> Vec<KeyPos> {
    key_cells(keymap)
        .iter()
        .map(|&(x, row)| ((x / 16.5).clamp(0.0, 1.0), (row / 6.0).clamp(0.0, 1.0)))
        .collect()
}

/// Mixer geometry for all 126 colour slots: real positions where the
/// keymap decodes them, grid fallback for the rest. Shared with the
/// `omg runtime` pixel-art session.
pub(crate) fn mixer_geometry(keymap: Option<&[KeyValue]>) -> Vec<KeyPoint> {
    let fallback = grid_geometry(126);
    let cells = keymap.map(key_cells).unwrap_or_default();
    (0..126)
        .map(|i| match cells.get(i) {
            Some(&(x, y)) => KeyPoint { x, y },
            None => fallback[i],
        })
        .collect()
}

/// Unified frame renderer over the visualisers. All variants emit the
/// 378-byte cmd-8 payload; the mixer packs per-slot RGB directly.
enum Viz {
    Spectrum(SpectrumViz),
    Beat(BeatViz),
    Pulse(PulseViz),
    /// Additive layer mixer — `planar` selects the byte order
    /// `pack_frame` writes.
    Mixer {
        mixer: LayerMixer,
        planar: bool,
    },
    /// Single-shader rhythm mode (column fills, chase heads, beam,
    /// pattern) — `planar` selects the byte order `pack_frame` writes.
    Mode {
        mode: ModeRenderer,
        planar: bool,
    },
}

impl Viz {
    fn frame(&mut self, bands: &Bands, t: f32, dt: f32) -> [u8; omg_music::render::FRAME_BYTES] {
        match self {
            Viz::Spectrum(v) => v.frame(bands, t),
            Viz::Beat(v) => v.frame(bands, t),
            Viz::Pulse(v) => v.frame(bands, t),
            Viz::Mixer { mixer, planar } => {
                let colors = mixer.frame(bands, dt);
                let bytes = pack_frame(&colors, 126, *planar);
                let mut out = [0u8; omg_music::render::FRAME_BYTES];
                out.copy_from_slice(&bytes[..omg_music::render::FRAME_BYTES]);
                out
            }
            Viz::Mode { mode, planar } => {
                let colors = mode.frame(bands, dt);
                let bytes = pack_frame(&colors, 126, *planar);
                let mut out = [0u8; omg_music::render::FRAME_BYTES];
                out.copy_from_slice(&bytes[..omg_music::render::FRAME_BYTES]);
                out
            }
        }
    }
}

/// Parameters for a music-reactive session. `kb916 light music` builds
/// this from flags; `omg runtime start` builds it from a session JSON
/// document — one pipeline, two surfaces (spec §3.2/§4.4).
#[derive(Debug, Clone)]
pub(crate) struct MusicArgs {
    pub source: String,
    pub fps: f64,
    pub sensitivity: f32,
    pub brightness: f32,
    pub effect: String,
    pub background: f32,
    pub beat_intensity: f32,
    pub attack: f32,
    pub decay: f32,
    pub pixel_order: String,
    pub engine: String,
    pub palette: String,
    pub speed: f32,
    pub color: Option<String>,
    pub duration: Option<f64>,
}

/// Result of a completed music session: exit code + the machine-readable
/// report (the same document `--json` prints; `Value::Null` when the
/// session never started).
pub(crate) struct MusicRun {
    pub code: ExitCode,
    pub report: Value,
}

/// `omg kb916 light music …` — flag surface over [`run_music`].
pub(crate) fn cmd(cli: &Cli, args: &MusicArgs, yes: &Yes) -> Result<ExitCode> {
    run_music(cli, args, yes, None).map(|r| r.code)
}

/// Shared front half of every cmd-8 frame stream (`light music`,
/// `omg runtime start`): wired khub916 session + lighting snapshot +
/// Ctrl-C flag.
pub(crate) enum StreamOpen {
    Ready(Box<FrameStream>),
    /// Session unavailable (no device / wireless / unsupported) — the
    /// message was already emitted; propagate the exit code.
    Exit(ExitCode),
}

/// A live cmd-8 frame stream: device handle + pre-stream lighting
/// snapshot + stop flag. [`FrameStream::pump`] owns the paced send loop
/// and the verified restore, so every session kind gets the same
/// exit/Ctrl-C safety contract (AGENTS.md incident log).
pub(crate) struct FrameStream {
    pub(crate) device: DeviceInfo,
    kb: Khub916,
    profile_raw: Vec<u8>,
    light_blob: Vec<u8>,
    stop: Arc<AtomicBool>,
    started: Instant,
    flash: Option<crate::flash_limit::FlashLimiter>,
}

/// One restore step report + whether the restore as a whole must be
/// treated as failed. `Ok(verified: false)` is NOT restored (#34): the
/// write was sent but read-back did not confirm it, so callers report
/// `restored: false` and exit 1 instead of claiming success.
pub(crate) fn restore_step(step: &str, result: Result<WriteOutcome>) -> (Value, bool) {
    match result {
        Ok(o) => (
            json!({
                "step": step, "command": o.command, "verified": o.verified,
            }),
            !o.verified,
        ),
        Err(e) => (json!({ "step": step, "error": format!("{e:#}") }), true),
    }
}

/// Human line for one restore step; unverified steps say so explicitly
/// instead of printing nothing.
pub(crate) fn restore_step_text(s: &Value) -> Option<String> {
    match (
        s["step"].as_str(),
        s["verified"].as_bool(),
        s["error"].as_str(),
    ) {
        (Some(step), Some(true), _) => Some(format!("  {step}: verified (cmd {})", s["command"])),
        (Some(step), Some(false), _) => Some(format!(
            "  {step}: NOT verified (cmd {}) — restore not confirmed",
            s["command"]
        )),
        (Some(step), _, Some(err)) => Some(format!("  {step}: FAILED — {err}")),
        _ => None,
    }
}

/// Unchanged-frame suppression for cmd-8 streams (keylux lesson:
/// resending an identical 378-byte frame at full fps fights the key
/// scan for nothing). First frame always sends; identical consecutive
/// frames are skipped; a bounded keepalive resends at least every
/// [`FRAME_KEEPALIVE`] so the device never sits on a stale frame if
/// it dropped one. Restore is unaffected (separate config writes).
pub(crate) const FRAME_KEEPALIVE: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(crate) struct FrameGate {
    last: Option<Vec<u8>>,
    last_sent: Option<Instant>,
    pub suppressed: u64,
}

impl FrameGate {
    pub(crate) fn should_send(&mut self, frame: &[u8], now: Instant) -> bool {
        let unchanged = self.last.as_deref() == Some(frame);
        let keepalive_due = self
            .last_sent
            .is_none_or(|t| now.saturating_duration_since(t) >= FRAME_KEEPALIVE);
        if unchanged && !keepalive_due {
            self.suppressed += 1;
            return false;
        }
        self.last = Some(frame.to_vec());
        self.last_sent = Some(now);
        true
    }
}

/// A token-bound stop request: the file must contain exactly this
/// session's ownership token, so a stale stop file from a previous
/// session can never stop a later one.
#[derive(Clone, Copy)]
pub(crate) struct StopRequest<'a> {
    pub path: &'a Path,
    pub token: &'a str,
}

impl StopRequest<'_> {
    pub(crate) fn requested(&self) -> bool {
        std::fs::read_to_string(self.path)
            .map(|t| t.trim() == self.token)
            .unwrap_or(false)
    }
}

/// Human message from a caught panic payload.
pub(crate) fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        s.to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic".to_string()
    }
}

/// Run `f`, converting a panic into an error string. Frame generation
/// (DSP/render) must never unwind past the lighting restore.
pub(crate) fn catch_panic<T>(what: &str, f: impl FnOnce() -> T) -> std::result::Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
        .map_err(|payload| format!("{what} panicked: {}", panic_message(&*payload)))
}

/// What ended a [`FrameStream::pump`] run and how the restore went.
pub(crate) struct PumpOutcome {
    pub sent: u64,
    pub suppressed: u64,
    pub flash_limited: u64,
    pub elapsed_s: f64,
    /// `"ctrl-c"`, `"stop-request"` (a token-bound stop file appeared) or
    /// `"limit"` (duration exhausted, EOF, or a write error ended it).
    pub stopped_by: &'static str,
    pub stream_error: Option<String>,
    pub restore_steps: Vec<Value>,
    pub restored: bool,
}

pub(crate) fn open_stream(cli: &Cli) -> Result<StreamOpen> {
    let (device, mut kb) = match kb916_session(cli)? {
        Ok(s) => s,
        Err(code) => return Ok(StreamOpen::Exit(code)),
    };

    // Preflight identity gate before snapshot/stream/restore so an
    // unknown model fails cleanly instead of mid-stream.
    kb.ensure_writes_allowed()?;
    // Snapshot lighting state for restore (same contract as `light stream`).
    let profile = kb.profile()?;
    let light_blob = kb.light_color_data()?;
    // §Safety 6: refuse to stream on a short/garbled restore snapshot.
    omg_proto_khub916::light::validate_light_data_base(&light_blob)?;
    if let Some(w) = crate::kb916_light::snapshot_sanity_warning(&profile) {
        eprintln!("warning: {w}");
    }

    let stop = Arc::new(AtomicBool::new(false));
    {
        let flag = stop.clone();
        ctrlc::set_handler(move || flag.store(true, Ordering::SeqCst))
            .map_err(|e| anyhow!("failed to install Ctrl-C handler: {e}"))?;
    }

    Ok(StreamOpen::Ready(Box::new(FrameStream {
        device,
        kb,
        profile_raw: profile.raw,
        light_blob,
        stop,
        started: Instant::now(),
        flash: cli.flash_rate()?.map(crate::flash_limit::FlashLimiter::new),
    })))
}

impl FrameStream {
    /// Layer-0 keymap for colour-slot → physical-position geometry;
    /// `None` when the read fails (callers fall back to grid geometry).
    pub(crate) fn keymap(&mut self) -> Option<Vec<KeyValue>> {
        self.kb.keymap(0).ok()
    }

    /// Pump `frame(t, dt)` at `fps` until Ctrl-C, a token-bound stop file
    /// appearing, `duration` elapsing, or a write error; then restore
    /// the pre-stream lighting (verified writes, reported per step).
    /// `frame` returns the 378-byte cmd-8 payload; `t` is seconds since
    /// the stream opened and `dt` is the frame period.
    pub(crate) fn pump<F>(
        &mut self,
        fps: f64,
        duration: Option<f64>,
        stop: Option<StopRequest>,
        mut frame: F,
    ) -> PumpOutcome
    where
        F: FnMut(f32, f32) -> [u8; omg_music::render::FRAME_BYTES],
    {
        self.pump_fallible(fps, duration, stop, |t, dt| Ok(frame(t, dt)))
    }

    /// [`FrameStream::pump`] for frame sources that can fail at
    /// runtime (Rhai effect scripts, foreground-profile switching): a
    /// closure `Err` stops the stream, is reported as
    /// `stream_error`, and the verified restore still runs — a bad
    /// script frame is never replaced with a guessed/black frame and
    /// silently streamed on.
    pub(crate) fn pump_fallible<F>(
        &mut self,
        fps: f64,
        duration: Option<f64>,
        stop: Option<StopRequest>,
        mut frame: F,
    ) -> PumpOutcome
    where
        F: FnMut(f32, f32) -> std::result::Result<[u8; omg_music::render::FRAME_BYTES], String>,
    {
        // Defence in depth: never feed NaN/inf/huge to from_secs_f64.
        let fps = if fps.is_finite() {
            fps.clamp(1.0, 30.0)
        } else {
            10.0
        };
        let duration = duration
            .filter(|d| d.is_finite() && *d > 0.0 && *d <= crate::kb916_light::MAX_DURATION_SECS);
        let period = Duration::from_secs_f64(1.0 / fps);
        let deadline = duration.map(|d| self.started + Duration::from_secs_f64(d));
        let mut sent: u64 = 0;
        let mut gate = FrameGate::default();
        let mut stream_error: Option<String> = None;
        let mut stopped_by: &'static str = "limit";

        let mut next_tick = Instant::now();
        loop {
            if self.stop.load(Ordering::SeqCst) {
                stopped_by = "ctrl-c";
                break;
            }
            if stop.is_some_and(|r| r.requested()) {
                stopped_by = "stop-request";
                break;
            }
            if deadline.is_some_and(|d| Instant::now() >= d) {
                break;
            }
            let t = self.started.elapsed().as_secs_f32();
            // Panic-safe: a DSP/render panic (or a write panic) is
            // caught here so the restore below always runs.
            // Frame closure runs every tick (DSP integrates dt); only
            // the wire write is gated. Gate state lives outside the
            // panic boundary so a panicking closure cannot mark a
            // frame as sent.
            let generated = catch_panic("frame generation", || frame(t, period.as_secs_f32()));
            let mut f = match generated {
                Ok(Ok(f)) => f,
                Ok(Err(e)) | Err(e) => {
                    stream_error = Some(e);
                    break;
                }
            };
            if let Some(limiter) = &mut self.flash {
                limiter.apply(&mut f, period.as_secs_f32());
            }
            if gate.should_send(&f, Instant::now()) {
                match catch_panic("frame write", || {
                    self.kb.write_gif_frame(&f).map_err(|e| format!("{e:#}"))
                }) {
                    Ok(Ok(())) => sent += 1,
                    Ok(Err(e)) | Err(e) => {
                        stream_error = Some(e);
                        break;
                    }
                }
            }
            let now = Instant::now();
            if now < next_tick {
                std::thread::sleep(next_tick - now);
            }
            next_tick += period;
            if Instant::now() >= next_tick + period {
                next_tick = Instant::now() + period;
            }
        }

        // ── Restore pre-stream lighting (verified writes) ─────────────────
        // Ok(verified: false) counts as restore failure (#34).
        let mut restore_steps: Vec<Value> = Vec::new();
        let mut restore_failed = false;
        for (step, result) in [
            ("restore_profile", self.kb.write_profile(&self.profile_raw)),
            (
                "restore_light_data",
                self.kb.write_light_data(&self.light_blob),
            ),
        ] {
            let (report, failed) = restore_step(step, result);
            restore_failed |= failed;
            restore_steps.push(report);
        }

        PumpOutcome {
            sent,
            suppressed: gate.suppressed,
            flash_limited: self.flash.as_ref().map_or(0, |l| l.limited),
            elapsed_s: self.started.elapsed().as_secs_f64(),
            stopped_by,
            stream_error,
            restore_steps,
            restored: !restore_failed,
        }
    }
}

/// Counters the music frame closure accumulates between pump ticks.
#[derive(Default)]
struct MusicStats {
    analyses: u64,
    beats: u64,
    frames: u64,
    last_bpm: f32,
}

/// Music-reactive session: capture → FFT bands → renderer → cmd-8.
/// `--yes` gate BEFORE any device or audio access (docs/plan.md §2).
pub(crate) fn run_music(
    cli: &Cli,
    args: &MusicArgs,
    yes: &Yes,
    stop: Option<StopRequest>,
) -> Result<MusicRun> {
    if !yes.yes {
        bail!("refusing to write without --yes (docs/plan.md §2: writes are opt-in)");
    }
    let source = args.source.as_str();
    let fps = args.fps;
    let sensitivity = args.sensitivity;
    let brightness = args.brightness;
    let effect = args.effect.as_str();
    let background = args.background;
    let beat_intensity = args.beat_intensity;
    let attack = args.attack;
    let decay = args.decay;
    let pixel_order = args.pixel_order.as_str();
    let engine = args.engine.as_str();
    let palette = args.palette.as_str();
    let speed = args.speed;
    let color = args.color.as_deref();
    let duration = args.duration;
    let kind = match source {
        "system" => SourceKind::System,
        "mic" => SourceKind::Mic,
        other => bail!("unknown source '{other}' (want system|mic)"),
    };
    kb916_light::validate_cmd8_fps(fps)?;
    // Same hardware caution as `light stream`: the vendor paces khub916
    // reports ~200 ms apart; sustained rates far above that are unverified
    // and correlated with a firmware wedge (AGENTS.md incident log).
    if fps > 10.0 {
        eprintln!(
            "warning: fps {fps} is well above the vendor's ~5 pkt/s report \
             cadence; sustained streaming at this rate may wedge the keyboard \
             (AGENTS.md incident log). Consider fps 10 or lower."
        );
    }
    if !(0.1..=10.0).contains(&sensitivity) {
        bail!("sensitivity must be in 0.1..=10.0, got {sensitivity}");
    }
    if !(0.0..=1.0).contains(&brightness) {
        bail!("brightness must be in 0.0..=1.0, got {brightness}");
    }
    if !(0.0..=1.0).contains(&background) {
        bail!("background must be in 0.0..=1.0, got {background}");
    }
    if !(0.0..=2.0).contains(&beat_intensity) {
        bail!("beat_intensity must be in 0.0..=2.0, got {beat_intensity}");
    }
    if !(0.25..=4.0).contains(&attack) || !(0.25..=4.0).contains(&decay) {
        bail!("attack/decay must be in 0.25..=4.0, got {attack}/{decay}");
    }
    if !matches!(pixel_order, "planar" | "interleaved") {
        bail!("unknown pixel_order '{pixel_order}' (want planar|interleaved)");
    }
    if !matches!(engine, "legacy" | "mixer" | "modes") {
        bail!("unknown engine '{engine}' (want legacy|mixer|modes)");
    }
    // `effect` means different things per engine: legacy visualiser
    // names for `legacy`; for `mixer` a preset name or a comma-separated
    // layer list with optional `=level` overrides; for `modes` a rhythm
    // mode name. The default "beat" is a legacy name — for the
    // layer engines it selects their default scene/mode.
    let mut mixer_spec = String::new();
    let mut mode_kind = ModeKind::DynamicSpectrum;
    if engine == "mixer" {
        mixer_spec = if effect == "beat" {
            "spectrum".to_string()
        } else {
            effect.to_string()
        };
    } else if engine == "modes" {
        mode_kind = if effect == "beat" {
            ModeKind::DynamicSpectrum
        } else {
            match ModeKind::parse(effect) {
                Some(m) => m,
                None => bail!(
                    "unknown effect '{effect}' for engine modes \
                     (want {})",
                    ModeKind::ALL
                        .iter()
                        .map(|m| m.name())
                        .collect::<Vec<_>>()
                        .join("|")
                ),
            }
        };
    } else if !matches!(effect, "spectrum" | "beat" | "pulse" | "bass" | "ambient") {
        bail!("unknown effect '{effect}' (want spectrum|beat|pulse|bass|ambient)");
    }
    // Resolve the mixer scene: a preset name wins over a bare layer
    // name; anything with ','/'=' is a layer list.
    let (mixer_layers, preset_palette) = if engine == "mixer" {
        if let Some(p) = preset(&mixer_spec) {
            (
                p.layers.iter().map(|&l| (l, None)).collect::<Vec<_>>(),
                Some(p.palette),
            )
        } else {
            match parse_layers(&mixer_spec) {
                Ok(v) => (v, None),
                Err(e) => bail!(
                    "unknown effect '{mixer_spec}' for engine mixer: {e} \
                     (presets: {}; layers: {}; `name=0.5` sets a level)",
                    omg_music::PRESETS
                        .iter()
                        .map(|p| p.name)
                        .collect::<Vec<_>>()
                        .join(", "),
                    (LayerKind::Solid.name().to_string()
                        + ",breathing,wave,starry,spectrum,ripple,pulse,rain"),
                ),
            }
        }
    } else {
        (Vec::new(), None)
    };
    // `palette`: "auto" keeps the preset's palette (Sunset for raw
    // layer lists, Rainbow for rhythm modes); an explicit name
    // overrides it. Only the layer engines consume a palette —
    // legacy ignores it entirely.
    let mixer_palette = if engine == "legacy" {
        Palette::Sunset
    } else {
        match palette {
            "auto" => preset_palette.unwrap_or(if engine == "modes" {
                Palette::Rainbow
            } else {
                Palette::Sunset
            }),
            other => match Palette::parse(other) {
                Some(p) => p,
                None => bail!(
                    "unknown palette '{other}' \
                     (want auto|rainbow|heat|ocean|sunset|neon|mono)"
                ),
            },
        }
    };
    if engine != "legacy" && !(0.25..=3.0).contains(&speed) {
        bail!("speed must be in 0.25..=3.0 for engine {engine}, got {speed}");
    }
    // --color: #rrggbb → mono override for Palette::Mono.
    let mono_rgb = match color {
        None => omg_music::Rgb {
            r: 1.0,
            g: 1.0,
            b: 1.0,
        },
        Some(hex) => {
            let h = hex.trim_start_matches('#');
            if h.len() != 6 || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
                bail!("--color must be #rrggbb, got '{hex}'");
            }
            let v = u32::from_str_radix(h, 16).unwrap();
            omg_music::Rgb {
                r: ((v >> 16) & 0xFF) as f32 / 255.0,
                g: ((v >> 8) & 0xFF) as f32 / 255.0,
                b: (v & 0xFF) as f32 / 255.0,
            }
        }
    };
    crate::kb916_light::validate_duration(duration)?;

    // Open audio first: a permission/denied error should surface before we
    // touch the keyboard at all.
    let mut audio = open_source(kind)?;
    let rate = audio.sample_rate();
    let mut analyzer = Analyzer::new(rate, fft_size_for(rate))?;

    let mut stream = match open_stream(cli)? {
        StreamOpen::Ready(s) => s,
        StreamOpen::Exit(code) => {
            return Ok(MusicRun {
                code,
                report: Value::Null,
            })
        }
    };

    if !cli.json {
        println!(
            "music-reactive: {} → FFT {} Hz/{} bins → cmd-8 @ {fps} fps (Ctrl-C to stop)",
            audio.describe(),
            rate,
            analyzer.fft_len(),
        );
    }

    // Map colour slots to physical key positions via the keymap so
    // effects follow the real keyboard geometry, not slot order.
    let keymap = stream.keymap();
    let positions = keymap.as_deref().map(key_positions).unwrap_or_default();
    let params = FrameParams {
        sensitivity,
        brightness,
        fps: fps as f32,
        background,
        beat_intensity,
        attack,
        decay,
        ..FrameParams::default()
    };
    let mut viz = if engine == "mixer" {
        let mut mixer = LayerMixer::default();
        mixer.layers = mixer_layers;
        mixer.palette = mixer_palette;
        mixer.speed = speed;
        mixer.mono = mono_rgb;
        mixer.brightness = brightness;
        mixer.gain = sensitivity;
        mixer.set_geometry(mixer_geometry(keymap.as_deref()));
        Viz::Mixer {
            mixer,
            planar: pixel_order == "planar",
        }
    } else if engine == "modes" {
        let mut mode = ModeRenderer::default();
        mode.kind = mode_kind;
        mode.palette = mixer_palette;
        mode.speed = speed;
        mode.mono = mono_rgb;
        mode.brightness = brightness;
        mode.gain = sensitivity;
        mode.set_geometry(mixer_geometry(keymap.as_deref()));
        Viz::Mode {
            mode,
            planar: pixel_order == "planar",
        }
    } else {
        match effect {
            "beat" => {
                let mut v = BeatViz::new(params);
                if !positions.is_empty() {
                    v.set_positions(&positions);
                }
                Viz::Beat(v)
            }
            "pulse" | "bass" | "ambient" => {
                let mode = match effect {
                    "bass" => PulseMode::Bass,
                    "ambient" => PulseMode::Ambient,
                    _ => PulseMode::Beat,
                };
                Viz::Pulse(PulseViz::new(params, mode))
            }
            _ => {
                let mut v = SpectrumViz::new(params);
                if !positions.is_empty() {
                    v.set_positions(&positions.iter().map(|p| p.0).collect::<Vec<_>>());
                }
                Viz::Spectrum(v)
            }
        }
    };

    // Per-frame audio analysis + render, pumped by the shared stream
    // (same pacing, stop handling and verified restore as every cmd-8
    // session — see [`FrameStream::pump`]).
    let mut bands = Bands::default();
    let mut stats = MusicStats::default();
    let interleaved = pixel_order == "interleaved";
    let outcome = stream.pump(fps, duration, stop, |t, dt| {
        // Drain whatever the callback queued; analyse every completed
        // hop (analysis runs ahead of the LED frame rate). Events from
        // all hops in this drain merge into the latest Bands so no
        // transient is dropped between rendered frames.
        let samples = audio.drain();
        let analysed = analyzer.process(&samples);
        stats.analyses += analysed.len() as u64;
        let mut events = Vec::new();
        let mut latest = None;
        for mut b in analysed {
            events.append(&mut b.events);
            latest = Some(b);
        }
        if let Some(mut b) = latest {
            stats.beats += events.len() as u64;
            stats.last_bpm = b.bpm;
            b.events = events;
            bands = b;
        }
        let mut frame = viz.frame(&bands, t, dt);
        match &viz {
            // The layer engines pack their byte order via `pack_frame`;
            // only the legacy visualisers emit planar and may need
            // conversion.
            Viz::Mixer { .. } | Viz::Mode { .. } => {}
            _ => {
                if interleaved {
                    frame = omg_music::to_interleaved(&frame);
                }
            }
        }
        stats.frames += 1;
        if std::env::var("OMG_DEBUG_FRAMES").is_ok() && stats.frames % 20 == 0 {
            let mean = frame.iter().map(|&b| b as u32).sum::<u32>() as f32
                / (frame.len() as f32 * 255.0);
            let lit = frame.iter().filter(|&&b| b > 24).count();
            eprintln!(
                "  [frame {}] mean={mean:.3} lit_bytes={lit} level={:.2} bass={:.2} beat_pulse={:.2} bpm={:.0}",
                stats.frames, bands.level, bands.bass, bands.beat_pulse, bands.bpm
            );
            if std::env::var("OMG_DEBUG_SPECTRUM").is_ok() {
                let bars: Vec<String> = bands
                    .spectrum
                    .chunks(2)
                    .map(|c| format!("{:.2}", c.iter().sum::<f32>() / c.len() as f32))
                    .collect();
                eprintln!("    spectrum[12 bars L→R]: {}", bars.join(" "));
            }
        }
        frame
    });

    let report = json!({
        "device": stream.device,
        "event": "music_done",
        "source": source,
        "audio": audio.describe(),
        "sample_rate": rate,
        "frames_sent": outcome.sent,
        "frames_suppressed": outcome.suppressed,
        "frames_flash_limited": outcome.flash_limited,
        "analyses": stats.analyses,
        "beats": stats.beats,
        "bpm": stats.last_bpm,
        "elapsed_s": outcome.elapsed_s,
        "stopped_by": outcome.stopped_by,
        "stream_error": outcome.stream_error,
        "restore": outcome.restore_steps,
        "restored": outcome.restored,
    });

    if cli.json {
        print_json(&report)?;
    } else {
        println!(
            "music-reactive: {} frames, {} analyses, {} beats in {:.1}s ({}), bpm {:.0}",
            outcome.sent,
            stats.analyses,
            stats.beats,
            outcome.elapsed_s,
            outcome.stopped_by,
            stats.last_bpm
        );
        for s in &outcome.restore_steps {
            if let Some(line) = restore_step_text(s) {
                println!("{line}");
            }
        }
    }

    if let Some(e) = &outcome.stream_error {
        return Err(anyhow!("frame write failed: {e}"));
    }
    if !outcome.restored {
        return Err(anyhow!(
            "lighting restore failed — check `omg kb916 light get` and re-apply"
        ));
    }
    Ok(MusicRun {
        code: ExitCode::SUCCESS,
        report,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_step_unverified_is_not_restored() {
        let (report, failed) = restore_step(
            "restore_profile",
            Ok(WriteOutcome {
                command: 4,
                verified: false,
            }),
        );
        assert!(failed, "Ok(verified:false) must fail the restore");
        assert_eq!(report["verified"], false);
        let text = restore_step_text(&report).unwrap();
        assert!(text.contains("NOT verified"), "{text}");

        let (report, failed) = restore_step(
            "restore_profile",
            Ok(WriteOutcome {
                command: 4,
                verified: true,
            }),
        );
        assert!(!failed);
        assert!(restore_step_text(&report).unwrap().contains("verified"));

        let (report, failed) = restore_step("restore_profile", Err(anyhow!("boom")));
        assert!(failed);
        assert!(restore_step_text(&report).unwrap().contains("FAILED"));
    }

    #[test]
    fn qwerty_positions_follow_geometry() {
        let kv = |usage: u16| KeyValue::Normal {
            usage,
            ctrl: false,
            shift: false,
            alt: false,
            gui: false,
        };
        // q (row 2) is above-left of z (row 4).
        let pos = key_positions(&[kv(0x14), kv(0x1D)]);
        assert!(
            pos[0].0 < pos[1].0,
            "q x {} should be left of z x {}",
            pos[0].0,
            pos[1].0
        );
        assert!(
            pos[0].1 < pos[1].1,
            "q y {} should be above z y {}",
            pos[0].1,
            pos[1].1
        );
        // Esc sits top-left; space sits bottom-centre.
        let pos = key_positions(&[kv(0x29), kv(0x2C)]);
        assert!(pos[0].1 < pos[1].1);
        assert!(pos[1].0 > 0.3 && pos[1].0 < 0.7);
    }

    #[test]
    fn unknown_values_fall_back_to_linear() {
        let pos = key_positions(&[KeyValue::Empty, KeyValue::Fn { layer: 0 }]);
        assert_eq!(pos[0], (0.0, 0.5));
        assert_eq!(pos[1], (1.0, 0.5));
    }

    #[test]
    fn catch_panic_converts_and_restore_would_run() {
        // Code after the guard (the restore) always executes.
        let r: std::result::Result<(), String> = catch_panic("frame", || panic!("dsp boom"));
        assert!(r.unwrap_err().contains("dsp boom"));
        assert_eq!(catch_panic("frame", || 42).unwrap(), 42);
    }

    #[test]
    fn stop_request_requires_matching_token() {
        let dir = std::env::temp_dir().join(crate::state::unique_id("omg-stop-test"));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("active.stop");
        let req = StopRequest {
            path: &path,
            token: "tok-a",
        };
        assert!(!req.requested());
        std::fs::write(&path, "tok-b").unwrap();
        assert!(!req.requested(), "stale token must not stop this session");
        std::fs::write(&path, "tok-a").unwrap();
        assert!(req.requested());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn frame_gate_suppresses_unchanged_with_keepalive() {
        let t0 = Instant::now();
        let mut gate = FrameGate::default();
        assert!(gate.should_send(&[1u8; 378], t0), "first frame always");
        assert!(!gate.should_send(&[1u8; 378], t0 + Duration::from_millis(33)));
        assert!(!gate.should_send(&[1u8; 378], t0 + Duration::from_millis(1000)));
        assert_eq!(gate.suppressed, 2);
        assert!(
            gate.should_send(&[1u8; 378], t0 + FRAME_KEEPALIVE),
            "keepalive resend at 2s"
        );
        assert!(
            gate.should_send(&[2u8; 378], t0 + FRAME_KEEPALIVE),
            "changed frame"
        );
        assert!(!gate.should_send(&[2u8; 378], t0 + FRAME_KEEPALIVE));
        assert_eq!(gate.suppressed, 3);
    }
}
