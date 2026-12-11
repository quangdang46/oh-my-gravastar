//! Sandboxed [Rhai](https://rhai.rs) script effects — user-written
//! per-frame / per-key colour functions, evaluated fail-closed.
//!
//! A script defines **exactly one** entry point:
//!
//! ```rhai
//! // Whole-frame form: return an array of `leds` colours.
//! fn frame(t, leds) {
//!     let out = [];
//!     for i in 0..leds {
//!         let u = i.to_float() / leds.to_float();
//!         out.push(hsv(u + t * 0.1, 1.0, 1.0));
//!     }
//!     out
//! }
//! ```
//!
//! ```rhai
//! // Per-key form: return one colour. `i` is the slot index,
//! // `x`/`y` are normalised 0..1 board coordinates.
//! fn key(t, i, x, y) {
//!     color(x * 255, y * 255, wave(t, 0.5, x) * 255)
//! }
//! ```
//!
//! `t` is seconds since the effect started (finite, `>= 0`). A colour is
//! `[r, g, b]` or `#{r: …, g: …, b: …}` with numeric channels in
//! `0..=255` (ints or floats). Anything else — wrong length, out-of-range
//! or non-finite channel, wrong type — is an error naming the slot; there
//! is never a silent fallback colour.
//!
//! ## Helpers (all fail-closed on non-finite / out-of-range input)
//!
//! - `color(r, g, b)` → `[r, g, b]`, channels `0..=255`.
//! - `hsv(h, s, v)` → `[r, g, b]`; `h` is a hue fraction (wraps, so
//!   `0.0`/`1.0` are red, `1.0/3.0` green), `s`/`v` in `0..=1`.
//! - `gradient(c1, c2, t)` → colour lerp, `t` clamped to `0..1`.
//! - `wave(t, freq, phase)` → `0..1` sine; `freq` in cycles/second,
//!   `phase` in cycles.
//! - `noise(seed, x, y)` → deterministic smooth value noise in `0..1`;
//!   `seed` is an integer, same inputs always give the same output.
//! - `clamp(x, lo, hi)`, `lerp(a, b, t)` (extrapolates; `t` not
//!   clamped), `fract(x)` → `0..1` fractional part.
//!
//! Int/float arguments may be mixed freely (`color(255, 0.0, 0)` works).
//! The arithmetic/logic/basic-math/array/iterator packages are loaded, so
//! `sin`, `floor`, `min`/`max`, `abs`, `to_float`/`to_int`, array `push`
//! and `for i in 0..n` are available. String/map/time/fn packages are
//! **not**: no `sleep`, no file or network access of any kind, and
//! `import`/`export`/`eval`/`print`/`debug` are disabled symbols
//! (parse errors). Resource limits cap operations per entry invocation,
//! call depth, variables, functions, expression depth, and
//! string/array/map sizes, so a hostile or buggy script errors out
//! instead of hanging the caller.
//!
//! ## Semantics worth knowing
//!
//! - [`EffectScript::compile`] is also validation: after parsing and
//!   checking the entry point, top-level statements run **once** and the
//!   script is sampled at `t = 0` on the standard [`SCRIPT_LEDS`]-slot
//!   grid. A script that errors, loops forever, or returns bad colours
//!   at `t = 0` is rejected at compile time. (So guard divisions by `t`.)
//! - Top-level `const`/`let` values are visible inside the entry
//!   function, but every invocation starts from a pristine copy of that
//!   top-level state: mutations never persist across keys or frames.
//!   Effects are pure functions of `t` (and geometry) — deterministic
//!   and safe to sample repeatedly.
//! - [`EffectScript::sample`] accepts any geometry of `1..=1024` slots,
//!   but a `frame` script that hard-codes a length other than
//!   [`SCRIPT_LEDS`] will already fail compile-time validation.

use crate::mixer::{grid_geometry, KeyPoint, Rgb, BOARD_W};
use anyhow::{bail, Context};
use rhai::packages::{
    ArithmeticPackage, BasicArrayPackage, BasicIteratorPackage, BasicMathPackage, LogicPackage,
    Package,
};
use rhai::{Array, CallFnOptions, Dynamic, Engine, EvalAltResult, Map, Position, Scope, AST};

/// Maximum accepted script source size (256 KiB).
pub const MAX_SCRIPT_BYTES: usize = 256 * 1024;
/// Slot count used for compile-time validation sampling (the board).
pub const SCRIPT_LEDS: usize = 126;
/// Maximum geometry length [`EffectScript::sample`] accepts.
const MAX_GEOMETRY: usize = 1024;
/// Operation budget per entry invocation (`frame` once, `key` per slot).
/// A 126-iteration frame loop with helpers uses a small fraction of this;
/// an infinite loop exhausts it in a few milliseconds.
const MAX_OPERATIONS: u64 = 250_000;
const MAX_CALL_LEVELS: usize = 32;
const MAX_VARIABLES: usize = 4096;
const MAX_FUNCTIONS: usize = 128;
const MAX_EXPR_DEPTH: usize = 64;
const MAX_STRING_SIZE: usize = 4096;
const MAX_ARRAY_SIZE: usize = 4096;
const MAX_MAP_SIZE: usize = 256;

/// Which entry point a script defines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScriptKind {
    /// `fn frame(t, leds)` returning an array of `leds` colours.
    Frame,
    /// `fn key(t, i, x, y)` returning one colour per slot.
    Key,
}

/// A compiled, validated script effect. Sampling is `&self` and
/// stateless (see module docs); wrap in `Arc` to share it. Note it is
/// not `Sync` (Rhai is built without its `sync` feature).
pub struct EffectScript {
    engine: Engine,
    ast: AST,
    /// Top-level state after one evaluation; cloned per invocation.
    base_scope: Scope<'static>,
    kind: ScriptKind,
}

impl std::fmt::Debug for EffectScript {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EffectScript")
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

impl EffectScript {
    /// Parse, sandbox-check and validate `source` (see module docs).
    ///
    /// Fails closed on: oversized source, syntax errors, disabled
    /// symbols (`import`/`export`/`eval`/`print`/`debug`), a missing,
    /// duplicated or wrong-arity entry point, top-level errors, and any
    /// error or malformed colour when sampled at `t = 0`.
    pub fn compile(source: &str) -> anyhow::Result<Self> {
        if source.len() > MAX_SCRIPT_BYTES {
            bail!(
                "script source is {} bytes, over the {MAX_SCRIPT_BYTES}-byte limit",
                source.len()
            );
        }
        let engine = build_engine();
        let ast = engine
            .compile(source)
            .map_err(|e| anyhow::anyhow!("script parse error: {e}"))?;
        let kind = entry_kind(&ast)?;

        // Run top-level statements once; the resulting scope (consts,
        // lookup tables, …) is the pristine state every invocation
        // starts from. `call_fn`'s default would re-run the top level
        // per call *and* hide its variables from the entry function,
        // so sampling uses `eval_ast(false)` with a scope clone.
        let mut base_scope = Scope::new();
        let _ = engine
            .eval_ast_with_scope::<Dynamic>(&mut base_scope, &ast)
            .map_err(|e| anyhow::anyhow!("script top-level evaluation failed: {e}"))?;

        let script = Self {
            engine,
            ast,
            base_scope,
            kind,
        };
        script
            .sample(0.0, &grid_geometry(SCRIPT_LEDS))
            .context("script validation failed when sampled at t=0")?;
        Ok(script)
    }

    /// Which entry point this script defines.
    pub fn kind(&self) -> ScriptKind {
        self.kind
    }

    /// Sample one frame at time `t` (seconds, finite, `>= 0`) over
    /// `geometry` (1..=1024 slots). Returns exactly `geometry.len()`
    /// colours or an error — never a partial/default frame.
    pub fn sample(&self, t: f64, geometry: &[KeyPoint]) -> anyhow::Result<Vec<Rgb>> {
        if !t.is_finite() || t < 0.0 {
            bail!("sample time t must be finite and >= 0, got {t}");
        }
        if geometry.is_empty() || geometry.len() > MAX_GEOMETRY {
            bail!(
                "geometry must have 1..={MAX_GEOMETRY} slots, got {}",
                geometry.len()
            );
        }
        for (i, p) in geometry.iter().enumerate() {
            if !p.x.is_finite() || !p.y.is_finite() {
                bail!(
                    "geometry slot {i} has non-finite position ({}, {})",
                    p.x,
                    p.y
                );
            }
        }
        match self.kind {
            ScriptKind::Frame => self.sample_frame(t, geometry.len()),
            ScriptKind::Key => self.sample_keys(t, geometry),
        }
    }

    fn sample_frame(&self, t: f64, leds: usize) -> anyhow::Result<Vec<Rgb>> {
        let leds_i64 = i64::try_from(leds).context("led count does not fit i64")?;
        let result = self
            .call("frame", (t, leds_i64))
            .context("script frame(t, leds) failed")?;
        let result_type = result.type_name().to_owned();
        let Some(array) = result.flatten().try_cast::<Array>() else {
            bail!(
                "script frame(t, leds) must return an array of {leds} colours, got {result_type}"
            );
        };
        if array.len() != leds {
            bail!(
                "script frame(t, leds) returned {} colours, expected {leds}",
                array.len()
            );
        }
        array
            .iter()
            .enumerate()
            .map(|(i, c)| parse_colour(c).map_err(|e| anyhow::anyhow!("slot {i}: {e}")))
            .collect()
    }

    fn sample_keys(&self, t: f64, geometry: &[KeyPoint]) -> anyhow::Result<Vec<Rgb>> {
        geometry
            .iter()
            .enumerate()
            .map(|(i, p)| {
                // x: key units across BOARD_W; y: row units, rows 0..5.
                let x = (f64::from(p.x) / f64::from(BOARD_W)).clamp(0.0, 1.0);
                let y = (f64::from(p.y) / 5.0).clamp(0.0, 1.0);
                let i_i64 = i64::try_from(i).context("slot index does not fit i64")?;
                let result = self
                    .call("key", (t, i_i64, x, y))
                    .with_context(|| format!("script key(t, i, x, y) failed at slot {i}"))?;
                parse_colour(&result).map_err(|e| anyhow::anyhow!("slot {i}: {e}"))
            })
            .collect()
    }

    fn call(&self, name: &str, args: impl rhai::FuncArgs) -> anyhow::Result<Dynamic> {
        let mut scope = self.base_scope.clone();
        self.engine
            .call_fn_with_options(
                CallFnOptions::new().eval_ast(false),
                &mut scope,
                &self.ast,
                name,
                args,
            )
            .map_err(|e| anyhow::anyhow!("{e}"))
    }
}

/// Inspect defined functions: exactly one of `frame/2` / `key/4`, no
/// overloads of either name. Helper functions are unrestricted.
fn entry_kind(ast: &AST) -> anyhow::Result<ScriptKind> {
    let mut frames = Vec::new();
    let mut keys = Vec::new();
    for f in ast.iter_functions() {
        match f.name {
            "frame" => frames.push(f.params.len()),
            "key" => keys.push(f.params.len()),
            _ => {}
        }
    }
    if frames.len() > 1 || keys.len() > 1 {
        bail!("script must define frame/key exactly once, no overloads");
    }
    match (frames.first(), keys.first()) {
        (Some(_), Some(_)) => {
            bail!("script defines both frame(t, leds) and key(t, i, x, y); define exactly one")
        }
        (Some(&2), None) => Ok(ScriptKind::Frame),
        (Some(&n), None) => bail!("fn frame must take 2 parameters (t, leds), got {n}"),
        (None, Some(&4)) => Ok(ScriptKind::Key),
        (None, Some(&n)) => bail!("fn key must take 4 parameters (t, i, x, y), got {n}"),
        (None, None) => {
            bail!("script defines no entry point; define fn frame(t, leds) or fn key(t, i, x, y)")
        }
    }
}

fn build_engine() -> Engine {
    let mut engine = Engine::new_raw();
    // Deliberately NOT LanguageCorePackage (sleep/exit/reflection),
    // string/map/time/fn packages: nothing here can touch the outside
    // world, block, or even format a string.
    engine.register_global_module(ArithmeticPackage::new().as_shared_module());
    engine.register_global_module(LogicPackage::new().as_shared_module());
    engine.register_global_module(BasicMathPackage::new().as_shared_module());
    engine.register_global_module(BasicArrayPackage::new().as_shared_module());
    engine.register_global_module(BasicIteratorPackage::new().as_shared_module());

    // Belt and braces: print/debug are disabled symbols below, so these
    // callbacks should be unreachable — discard rather than ever write
    // to the host's stdout.
    engine.on_print(|_| {});
    engine.on_debug(|_, _, _| {});
    for symbol in ["import", "export", "eval", "print", "debug"] {
        engine.disable_symbol(symbol);
    }

    engine.set_max_operations(MAX_OPERATIONS);
    engine.set_max_call_levels(MAX_CALL_LEVELS);
    engine.set_max_variables(MAX_VARIABLES);
    engine.set_max_functions(MAX_FUNCTIONS);
    engine.set_max_expr_depths(MAX_EXPR_DEPTH, MAX_EXPR_DEPTH);
    engine.set_max_string_size(MAX_STRING_SIZE);
    engine.set_max_array_size(MAX_ARRAY_SIZE);
    engine.set_max_map_size(MAX_MAP_SIZE);

    register_helpers(&mut engine);
    engine
}

// ── Helpers ─────────────────────────────────────────────────────────────

type HelperResult<T> = Result<T, Box<EvalAltResult>>;

fn runtime_error(message: String) -> Box<EvalAltResult> {
    EvalAltResult::ErrorRuntime(Dynamic::from(message), Position::NONE).into()
}

/// Numeric argument: int or float, nothing else (bools/strings rejected).
fn num(value: &Dynamic, what: &str) -> HelperResult<f64> {
    if let Ok(f) = value.as_float() {
        Ok(f)
    } else if let Ok(i) = value.as_int() {
        #[allow(clippy::cast_precision_loss)]
        Ok(i as f64)
    } else {
        Err(runtime_error(format!(
            "{what} must be a number, got {}",
            value.type_name()
        )))
    }
}

fn finite(value: &Dynamic, what: &str) -> HelperResult<f64> {
    let v = num(value, what)?;
    if v.is_finite() {
        Ok(v)
    } else {
        Err(runtime_error(format!("{what} must be finite, got {v}")))
    }
}

fn channel(value: &Dynamic, what: &str) -> HelperResult<f64> {
    let v = finite(value, what)?;
    if (0.0..=255.0).contains(&v) {
        Ok(v)
    } else {
        Err(runtime_error(format!(
            "{what} channel must be in 0..=255, got {v}"
        )))
    }
}

fn unit(value: &Dynamic, what: &str) -> HelperResult<f64> {
    let v = finite(value, what)?;
    if (0.0..=1.0).contains(&v) {
        Ok(v)
    } else {
        Err(runtime_error(format!("{what} must be in 0..=1, got {v}")))
    }
}

fn colour_array(rgb: [f64; 3]) -> Array {
    rgb.into_iter().map(Dynamic::from_float).collect()
}

/// Parse `[r, g, b]` / `#{r, g, b}` with channels in `0..=255`.
/// Shared by `gradient` (runtime error) and sampling (anyhow, slot named
/// by the caller).
fn parse_colour_channels(value: &Dynamic) -> Result<[f64; 3], String> {
    let flat = value.clone().flatten();
    if let Some(array) = flat.clone().try_cast::<Array>() {
        if array.len() != 3 {
            return Err(format!(
                "colour array must have 3 channels [r, g, b], got {}",
                array.len()
            ));
        }
        let mut out = [0.0; 3];
        for (i, (slot, name)) in out.iter_mut().zip(["r", "g", "b"]).enumerate() {
            *slot = channel(&array[i], name).map_err(|e| e.to_string())?;
        }
        return Ok(out);
    }
    if let Some(map) = flat.try_cast::<Map>() {
        for key in map.keys() {
            if !matches!(key.as_str(), "r" | "g" | "b") {
                return Err(format!(
                    "colour map has unknown key {key:?} (only r, g, b allowed)"
                ));
            }
        }
        let mut out = [0.0; 3];
        for (slot, name) in out.iter_mut().zip(["r", "g", "b"]) {
            let Some(v) = map.get(name) else {
                return Err(format!("colour map is missing key {name:?}"));
            };
            *slot = channel(v, name).map_err(|e| e.to_string())?;
        }
        return Ok(out);
    }
    Err(format!(
        "colour must be [r, g, b] or #{{r, g, b}}, got {}",
        value.type_name()
    ))
}

fn parse_colour(value: &Dynamic) -> anyhow::Result<Rgb> {
    let [r, g, b] = parse_colour_channels(value).map_err(anyhow::Error::msg)?;
    #[allow(clippy::cast_possible_truncation)]
    Ok(Rgb {
        r: (r / 255.0) as f32,
        g: (g / 255.0) as f32,
        b: (b / 255.0) as f32,
    })
}

/// `h` hue fraction (wraps), `s`/`v` in `0..=1` → channels `0..=255`.
fn hsv_to_rgb(hue: f64, s: f64, v: f64) -> [f64; 3] {
    let h = hue.rem_euclid(1.0) * 6.0;
    let c = v * s;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let m = v - c;
    let (r, g, b) = match h {
        h if h < 1.0 => (c, x, 0.0),
        h if h < 2.0 => (x, c, 0.0),
        h if h < 3.0 => (0.0, c, x),
        h if h < 4.0 => (0.0, x, c),
        h if h < 5.0 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [(r + m) * 255.0, (g + m) * 255.0, (b + m) * 255.0]
}

/// SplitMix64 finaliser — deterministic across runs/platforms.
fn splitmix64(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn lattice_hash01(seed: i64, ix: i64, iy: i64) -> f64 {
    let mut h = splitmix64((seed as u64) ^ 0x9E37_79B9_7F4A_7C15);
    h = splitmix64(h ^ (ix as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9));
    h = splitmix64(h ^ (iy as u64).wrapping_mul(0x94D0_49BB_1331_11EB));
    // Top 53 bits → [0, 1).
    #[allow(clippy::cast_precision_loss)]
    let v = (h >> 11) as f64 / (1u64 << 53) as f64;
    v
}

/// Smooth (bilinear, smoothstep) value noise in `0..1`.
fn value_noise(seed: i64, x: f64, y: f64) -> f64 {
    let (x0, y0) = (x.floor(), y.floor());
    let (fx, fy) = (x - x0, y - y0);
    let smooth = |u: f64| u * u * (3.0 - 2.0 * u);
    let (sx, sy) = (smooth(fx), smooth(fy));
    // Saturating casts: absurd coordinates still hash deterministically.
    let (ix, iy) = (x0 as i64, y0 as i64);
    let v00 = lattice_hash01(seed, ix, iy);
    let v10 = lattice_hash01(seed, ix.wrapping_add(1), iy);
    let v01 = lattice_hash01(seed, ix, iy.wrapping_add(1));
    let v11 = lattice_hash01(seed, ix.wrapping_add(1), iy.wrapping_add(1));
    let top = v00 + (v10 - v00) * sx;
    let bottom = v01 + (v11 - v01) * sx;
    (top + (bottom - top) * sy).clamp(0.0, 1.0)
}

fn register_helpers(engine: &mut Engine) {
    engine.register_fn(
        "color",
        |r: Dynamic, g: Dynamic, b: Dynamic| -> HelperResult<Array> {
            Ok(colour_array([
                channel(&r, "color r")?,
                channel(&g, "color g")?,
                channel(&b, "color b")?,
            ]))
        },
    );
    engine.register_fn(
        "hsv",
        |h: Dynamic, s: Dynamic, v: Dynamic| -> HelperResult<Array> {
            Ok(colour_array(hsv_to_rgb(
                finite(&h, "hsv h")?,
                unit(&s, "hsv s")?,
                unit(&v, "hsv v")?,
            )))
        },
    );
    engine.register_fn(
        "gradient",
        |c1: Dynamic, c2: Dynamic, t: Dynamic| -> HelperResult<Array> {
            let a = parse_colour_channels(&c1)
                .map_err(|e| runtime_error(format!("gradient first colour: {e}")))?;
            let b = parse_colour_channels(&c2)
                .map_err(|e| runtime_error(format!("gradient second colour: {e}")))?;
            let t = finite(&t, "gradient t")?.clamp(0.0, 1.0);
            Ok(colour_array([
                a[0] + (b[0] - a[0]) * t,
                a[1] + (b[1] - a[1]) * t,
                a[2] + (b[2] - a[2]) * t,
            ]))
        },
    );
    engine.register_fn(
        "wave",
        |t: Dynamic, freq: Dynamic, phase: Dynamic| -> HelperResult<f64> {
            let t = finite(&t, "wave t")?;
            let freq = finite(&freq, "wave freq")?;
            let phase = finite(&phase, "wave phase")?;
            Ok((0.5 + 0.5 * (std::f64::consts::TAU * (freq * t + phase)).sin()).clamp(0.0, 1.0))
        },
    );
    engine.register_fn(
        "noise",
        |seed: Dynamic, x: Dynamic, y: Dynamic| -> HelperResult<f64> {
            let seed = seed.as_int().map_err(|_| {
                runtime_error(format!(
                    "noise seed must be an integer, got {}",
                    seed.type_name()
                ))
            })?;
            Ok(value_noise(
                seed,
                finite(&x, "noise x")?,
                finite(&y, "noise y")?,
            ))
        },
    );
    engine.register_fn(
        "clamp",
        |x: Dynamic, lo: Dynamic, hi: Dynamic| -> HelperResult<f64> {
            let (x, lo, hi) = (
                finite(&x, "clamp x")?,
                finite(&lo, "clamp lo")?,
                finite(&hi, "clamp hi")?,
            );
            if lo > hi {
                return Err(runtime_error(format!(
                    "clamp lo ({lo}) must be <= hi ({hi})"
                )));
            }
            Ok(x.clamp(lo, hi))
        },
    );
    engine.register_fn(
        "lerp",
        |a: Dynamic, b: Dynamic, t: Dynamic| -> HelperResult<f64> {
            let (a, b, t) = (
                finite(&a, "lerp a")?,
                finite(&b, "lerp b")?,
                finite(&t, "lerp t")?,
            );
            Ok(a + (b - a) * t)
        },
    );
    engine.register_fn("fract", |x: Dynamic| -> HelperResult<f64> {
        let x = finite(&x, "fract x")?;
        Ok(x - x.floor())
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effects::rgb_to_hex;

    fn hexes(frame: &[Rgb]) -> Vec<String> {
        frame.iter().map(|&c| rgb_to_hex(c)).collect()
    }

    fn compile_err(source: &str) -> String {
        match EffectScript::compile(source) {
            Ok(_) => panic!("script should not compile: {source}"),
            Err(e) => format!("{e:#}"),
        }
    }

    const FRAME_SCRIPT: &str = r"
        const SPEED = 0.5;
        fn frame(t, leds) {
            let out = [];
            for i in 0..leds {
                let u = i.to_float() / leds.to_float();
                let c = gradient(color(255, 0, 0), hsv(2.0 / 3.0, 1.0, 1.0), u);
                let w = wave(t, SPEED, u);
                let n = noise(42, i.to_float() * 0.1, t);
                out.push(color(c[0] * w, c[1] * n, clamp(c[2], 0, 255)));
            }
            out
        }
    ";

    #[test]
    fn frame_script_helpers_and_determinism() {
        let script = EffectScript::compile(FRAME_SCRIPT).unwrap();
        assert_eq!(script.kind(), ScriptKind::Frame);
        let geometry = grid_geometry(SCRIPT_LEDS);
        let a = script.sample(1.25, &geometry).unwrap();
        let b = script.sample(1.25, &geometry).unwrap();
        assert_eq!(a.len(), SCRIPT_LEDS);
        assert_eq!(hexes(&a), hexes(&b), "sampling must be deterministic");
        let later = script.sample(2.5, &geometry).unwrap();
        assert_ne!(hexes(&a), hexes(&later), "t must affect the frame");
    }

    #[test]
    fn key_script_uses_index_and_normalised_position() {
        let script =
            EffectScript::compile("fn key(t, i, x, y) { color(x * 255, y * 255, i) }").unwrap();
        assert_eq!(script.kind(), ScriptKind::Key);
        let frame = script.sample(0.0, &grid_geometry(SCRIPT_LEDS)).unwrap();
        assert_eq!(frame.len(), SCRIPT_LEDS);
        // Slot 0: left/top. Slot 20: right end of row 0. Slot 105: row 5.
        assert!(frame[20].r > frame[0].r, "x grows left to right");
        assert_eq!(frame[0].g, 0.0);
        assert_eq!(frame[105].g, 1.0, "bottom row y normalises to 1");
        assert!((frame[105].b - 105.0 / 255.0).abs() < 1e-6);
    }

    #[test]
    fn top_level_state_is_pristine_per_invocation() {
        // const/let at top level are visible in the entry fn, but a
        // mutation must not leak into the next sample (or next key).
        let script = EffectScript::compile(
            "const BASE = 10; let counter = 0;
             fn frame(t, leds) {
                 counter += 1;
                 let out = [];
                 for i in 0..leds { out.push(color(BASE + counter, 0, 0)); }
                 out
             }",
        )
        .unwrap();
        let geometry = grid_geometry(SCRIPT_LEDS);
        let a = script.sample(0.0, &geometry).unwrap();
        let b = script.sample(0.0, &geometry).unwrap();
        assert_eq!(hexes(&a), hexes(&b));
        assert_eq!(rgb_to_hex(a[0]), "#0b0000"); // 10 + 1, every time
    }

    #[test]
    fn helper_values() {
        let one = |expr: &str| {
            let script =
                EffectScript::compile(&format!("fn key(t, i, x, y) {{ {expr} }}")).unwrap();
            script.sample(0.0, &grid_geometry(1)).unwrap()[0]
        };
        assert_eq!(rgb_to_hex(one("color(255, 128, 0)")), "#ff8000");
        assert_eq!(rgb_to_hex(one("color(255.0, 0, 0)")), "#ff0000");
        assert_eq!(rgb_to_hex(one("hsv(0, 1, 1)")), "#ff0000");
        assert_eq!(rgb_to_hex(one("hsv(1, 1, 1)")), "#ff0000", "h wraps");
        assert_eq!(
            rgb_to_hex(one("hsv(-1.0 / 3.0, 1, 1)")),
            "#0000ff",
            "h wraps"
        );
        assert_eq!(rgb_to_hex(one("hsv(1.0 / 3.0, 1, 1)")), "#00ff00");
        assert_eq!(rgb_to_hex(one("hsv(0, 0, 0.5)")), "#808080");
        assert_eq!(
            rgb_to_hex(one("gradient(color(0,0,0), color(255,255,255), 0.5)")),
            "#808080"
        );
        assert_eq!(
            rgb_to_hex(one("gradient(color(0,0,0), color(255,255,255), 2.0)")),
            "#ffffff",
            "gradient t clamps"
        );
        assert_eq!(rgb_to_hex(one("#{r: 255, g: 128, b: 0}")), "#ff8000");
        // wave(0, f, 0) = 0.5, wave peaks at phase 0.25; fract/lerp/clamp.
        assert_eq!(
            rgb_to_hex(one("color(wave(0, 1, 0) * 255, 0, 0)")),
            "#800000"
        );
        assert_eq!(
            rgb_to_hex(one("color(wave(0, 1, 0.25) * 255, 0, 0)")),
            "#ff0000"
        );
        assert_eq!(
            rgb_to_hex(one(
                "color(fract(1.25) * 255, lerp(0, 255, 0.5), clamp(300, 0, 255))"
            )),
            "#4080ff"
        );
        assert_eq!(
            rgb_to_hex(one("color(fract(-0.25) * 255, 0, 0)")),
            "#bf0000"
        );
    }

    #[test]
    fn noise_is_deterministic_and_seed_sensitive() {
        let script = |seed: i64| {
            EffectScript::compile(&format!(
                "fn key(t, i, x, y) {{ let n = noise({seed}, x * 4.0, y * 4.0); color(n * 255, n * 255, n * 255) }}"
            ))
            .unwrap()
        };
        let geometry = grid_geometry(SCRIPT_LEDS);
        let a = script(1).sample(0.0, &geometry).unwrap();
        let a2 = script(1).sample(0.0, &geometry).unwrap();
        let b = script(2).sample(0.0, &geometry).unwrap();
        assert_eq!(hexes(&a), hexes(&a2), "same seed/inputs, same noise");
        assert_ne!(hexes(&a), hexes(&b), "different seed, different noise");
        assert!(a.iter().all(|c| (0.0..=1.0).contains(&c.r)));
    }

    #[test]
    fn documented_example_idioms_compile_and_sample() {
        // The shape docs/effect-scripts.md + examples/effect-script.rhai
        // promise: hue-fraction hsv, int args to noise, floor().
        let script = EffectScript::compile(
            "fn key(t, i, x, y) {
                 let hue = fract(x * 0.8 + y * 0.25 - t * 0.15);
                 let base = hsv(hue, 0.85, 0.35 + 0.45 * wave(t, 0.5, x));
                 let sparkle = noise(42, i, floor(t * 4.0));
                 if sparkle > 0.97 { gradient(base, color(255, 255, 255), 0.8) } else { base }
             }",
        )
        .unwrap();
        let frame = script.sample(1.5, &grid_geometry(SCRIPT_LEDS)).unwrap();
        assert_eq!(frame.len(), SCRIPT_LEDS);
        assert!(frame.iter().any(|c| c.r > 0.1), "not near-black");
    }

    #[test]
    fn entry_point_validation() {
        assert!(compile_err("fn helper() { 1 }").contains("no entry point"));
        assert!(compile_err("").contains("no entry point"));
        assert!(
            compile_err("fn frame(t, leds) { [] } fn key(t, i, x, y) { color(0,0,0) }")
                .contains("both")
        );
        assert!(compile_err("fn frame(t) { [] }").contains("2 parameters"));
        assert!(compile_err("fn key(t, i, x) { color(0,0,0) }").contains("4 parameters"));
        assert!(
            compile_err("fn frame(t, leds) { [] } fn frame(t, leds, extra) { [] }")
                .contains("exactly once")
        );
        assert!(compile_err("fn frame(t, leds) { ").contains("parse error"));
        // Helper functions alongside the entry point are fine.
        EffectScript::compile(
            "fn shade(u) { color(u * 255, 0, 0) }
             fn key(t, i, x, y) { shade(x) }",
        )
        .unwrap();
    }

    #[test]
    fn sandbox_rejects_escape_attempts() {
        for (source, needle) in [
            (
                "import \"x\" as y; fn key(t,i,x,y) { color(0,0,0) }",
                "disabled",
            ),
            ("export fn key(t,i,x,y) { color(0,0,0) }", "disabled"),
            ("fn key(t,i,x,y) { eval(\"color(0,0,0)\") }", "disabled"),
            ("fn key(t,i,x,y) { print(1); color(0,0,0) }", "disabled"),
            ("fn key(t,i,x,y) { debug(1); color(0,0,0) }", "disabled"),
            (
                "fn key(t,i,x,y) { open_file(\"/etc/passwd\") }",
                "open_file",
            ),
            (
                "fn key(t,i,x,y) { read_file(\"/etc/passwd\") }",
                "read_file",
            ),
            ("fn key(t,i,x,y) { sleep(1); color(0,0,0) }", "sleep"),
            ("fn key(t,i,x,y) { exit(1); color(0,0,0) }", "exit"),
        ] {
            let err = compile_err(source);
            assert!(err.contains(needle), "{source} -> {err}");
        }
    }

    #[test]
    fn resource_limits_stop_runaway_scripts() {
        // Infinite loop / recursion / oversized values are caught by
        // compile-time validation sampling and must error, fast.
        let err = compile_err("fn frame(t, leds) { loop {} }");
        assert!(err.to_lowercase().contains("operation"), "{err}");
        let err = compile_err("fn key(t, i, x, y) { loop {} }");
        assert!(err.to_lowercase().contains("operation"), "{err}");
        let err = compile_err("fn f(x) { f(x + 1) } fn key(t,i,x,y) { f(0) }");
        assert!(err.contains("Stack overflow"), "{err}");
        let err =
            compile_err("fn frame(t, leds) { let a = []; for i in 0..10000 { a.push(i); } a }");
        assert!(err.contains("too large"), "{err}");
        let err = compile_err(
            "fn frame(t, leds) { let s = \"\"; for i in 0..10000 { s += \"xxxxxxxxxx\"; } [] }",
        );
        assert!(err.contains("too large"), "{err}");
        // Top-level runaway is caught before validation sampling.
        let err = compile_err("loop {} fn key(t,i,x,y) { color(0,0,0) }");
        assert!(err.contains("top-level"), "{err}");
    }

    #[test]
    fn bad_outputs_rejected_at_compile_and_sample() {
        // Bad at t=0 → compile (validation) rejects.
        for (source, needle) in [
            ("fn frame(t, leds) { [] }", "expected 126"),
            ("fn frame(t, leds) { 42 }", "must return an array"),
            ("fn key(t,i,x,y) { [256, 0, 0] }", "slot 0"),
            ("fn key(t,i,x,y) { [-1, 0, 0] }", "0..=255"),
            ("fn key(t,i,x,y) { [0.0 / 0.0, 0, 0] }", "finite"),
            ("fn key(t,i,x,y) { [\"255\", 0, 0] }", "must be a number"),
            ("fn key(t,i,x,y) { [true, 0, 0] }", "must be a number"),
            ("fn key(t,i,x,y) { [255, 0] }", "3 channels"),
            ("fn key(t,i,x,y) { #{r: 255, g: 0} }", "missing key"),
            (
                "fn key(t,i,x,y) { #{r: 255, g: 0, b: 0, a: 255} }",
                "unknown key",
            ),
            ("fn key(t,i,x,y) { 42 }", "colour must be"),
            ("fn key(t,i,x,y) { color(300, 0, 0) }", "0..=255"),
            ("fn key(t,i,x,y) { hsv(0, 1.5, 1) }", "0..=1"),
            (
                "fn key(t,i,x,y) { gradient(color(0,0,0), color(1,1,1), 0.0/0.0) }",
                "finite",
            ),
            (
                "fn key(t,i,x,y) { color(clamp(1, 10, 0), 0, 0) }",
                "clamp lo",
            ),
            (
                "fn key(t,i,x,y) { color(noise(1.5, x, y) * 255, 0, 0) }",
                "seed",
            ),
        ] {
            let err = compile_err(source);
            assert!(err.contains(needle), "{source} -> {err}");
        }

        // Fine at t=0, bad later → sample rejects, naming the slot.
        let script = EffectScript::compile(
            "fn key(t, i, x, y) { if t > 0.0 && i == 3 { [256, 0, 0] } else { color(0, 0, 0) } }",
        )
        .unwrap();
        let err = script.sample(1.0, &grid_geometry(SCRIPT_LEDS)).unwrap_err();
        assert!(format!("{err:#}").contains("slot 3"), "{err:#}");

        let script = EffectScript::compile(
            "fn frame(t, leds) { if t > 0.0 { [] } else { let o = []; for i in 0..leds { o.push(color(0,0,0)); } o } }",
        )
        .unwrap();
        assert!(script.sample(1.0, &grid_geometry(SCRIPT_LEDS)).is_err());
    }

    #[test]
    fn sample_argument_validation() {
        let script = EffectScript::compile("fn key(t, i, x, y) { color(1, 2, 3) }").unwrap();
        let geometry = grid_geometry(SCRIPT_LEDS);
        assert!(script.sample(-1.0, &geometry).is_err());
        assert!(script.sample(f64::NAN, &geometry).is_err());
        assert!(script.sample(f64::INFINITY, &geometry).is_err());
        assert!(script.sample(0.0, &[]).is_err());
        assert!(script
            .sample(0.0, &grid_geometry(MAX_GEOMETRY + 1))
            .is_err());
        assert!(script
            .sample(
                0.0,
                &[KeyPoint {
                    x: f32::NAN,
                    y: 0.0
                }]
            )
            .is_err());
        // Non-standard geometry sizes work for key scripts and for
        // frame scripts that honour `leds`.
        assert_eq!(script.sample(0.0, &grid_geometry(3)).unwrap().len(), 3);
        let frame = EffectScript::compile(FRAME_SCRIPT).unwrap();
        assert_eq!(frame.sample(0.0, &grid_geometry(3)).unwrap().len(), 3);
    }

    #[test]
    fn source_size_cap() {
        let big = format!(
            "//{}\nfn key(t,i,x,y) {{ color(0,0,0) }}",
            "x".repeat(MAX_SCRIPT_BYTES)
        );
        assert!(compile_err(&big).contains("limit"));
    }
}
