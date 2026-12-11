//! Unified effect registry + layered composition format (keylux lesson,
//! docs/research/keylux-lessons.md, docs/effect-compositions.md).
//!
//! Keylux's extensible core is: every effect self-declares typed
//! parameters ([`ParamSpec`]) so CLI/web/agent controls are generated
//! from one declaration, and user animations are layered compositions
//! (blend / opacity / key mask / easing) stored as JSON. This module
//! reimplements that idea as pure logic — no device access, no HID.
//!
//! Deliberate divergence from keylux: parsing is **fail-closed**
//! (AGENTS.md Safety §6/§7). Bad hex is an error, never black; unknown
//! fields, unknown parameter ids, out-of-range values, non-finite
//! numbers and geometry mismatches all reject the whole document
//! instead of being silently repaired or defaulted.

use std::collections::BTreeMap;

use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};

use crate::mixer::{pack_frame, KeyPoint, Rgb, BOARD_H, BOARD_W};

/// Maximum LEDs in a composition document (sanity cap, not a wire limit).
pub const MAX_LEDS: usize = 1024;
/// Maximum layers in a composition document.
pub const MAX_LAYERS: usize = 64;
/// Maximum keyframes in one animation layer.
pub const MAX_KEYFRAMES: usize = 512;

// ── Colour helpers ───────────────────────────────────────────────────

/// Parse `#rrggbb` strictly. Anything else is an error — never a
/// silent black default.
pub fn parse_hex_color(s: &str) -> Result<Rgb> {
    let hex = s
        .strip_prefix('#')
        .ok_or_else(|| anyhow!("colour '{s}' must be #rrggbb"))?;
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("colour '{s}' must be #rrggbb");
    }
    let v = u32::from_str_radix(hex, 16).map_err(|e| anyhow!("colour '{s}': {e}"))?;
    Ok(Rgb {
        r: ((v >> 16) & 0xFF) as f32 / 255.0,
        g: ((v >> 8) & 0xFF) as f32 / 255.0,
        b: (v & 0xFF) as f32 / 255.0,
    })
}

/// `#rrggbb` for a colour, channels clamped to 0..=1 and rounded.
pub fn rgb_to_hex(c: Rgb) -> String {
    let ch = |x: f32| crate::render::chan_byte(x);
    format!("#{:02x}{:02x}{:02x}", ch(c.r), ch(c.g), ch(c.b))
}

fn lerp_rgb(a: Rgb, b: Rgb, t: f32) -> Rgb {
    Rgb {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
    }
}

fn clamp_rgb(c: Rgb) -> Rgb {
    Rgb {
        r: c.r.clamp(0.0, 1.0),
        g: c.g.clamp(0.0, 1.0),
        b: c.b.clamp(0.0, 1.0),
    }
}

fn hsv(h: f32, s: f32, v: f32) -> Rgb {
    let hh = h.rem_euclid(1.0);
    let i = ((hh * 6.0) as i32).rem_euclid(6);
    let f = hh * 6.0 - (hh * 6.0).floor();
    let p = v * (1.0 - s);
    let q = v * (1.0 - s * f);
    let t = v * (1.0 - s * (1.0 - f));
    match i {
        0 => Rgb { r: v, g: t, b: p },
        1 => Rgb { r: q, g: v, b: p },
        2 => Rgb { r: p, g: v, b: t },
        3 => Rgb { r: p, g: q, b: v },
        4 => Rgb { r: t, g: p, b: v },
        _ => Rgb { r: v, g: p, b: q },
    }
}

// ── Parameter declarations ───────────────────────────────────────────

/// One self-declared effect parameter. Serialised as
/// `{"id":…,"name":…,"description":…,"kind":"float","min":…,…}` so a
/// UI/agent can generate a control without effect-specific code.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParamSpec {
    pub id: String,
    pub name: String,
    pub description: String,
    #[serde(flatten)]
    pub kind: ParamKind,
}

/// Typed parameter kind with bounds and a default.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ParamKind {
    Float {
        min: f64,
        max: f64,
        default: f64,
    },
    Int {
        min: i64,
        max: i64,
        default: i64,
    },
    Bool {
        default: bool,
    },
    /// `#rrggbb`.
    Color {
        default: String,
    },
    Text {
        default: String,
    },
    Choice {
        options: Vec<String>,
        default: String,
    },
}

/// A parameter value as written in JSON (`1`, `1.5`, `true`, `"#ff0000"`).
/// Integers are accepted for float parameters and resolved to floats.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ParamValue {
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
}

impl ParamSpec {
    /// Validate the declaration itself (bounds ordered, default inside,
    /// choice default present, colour default parseable).
    pub fn validate(&self) -> Result<()> {
        if self.id.is_empty()
            || !self
                .id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        {
            bail!("parameter id '{}' must be [a-z0-9_]+", self.id);
        }
        match &self.kind {
            ParamKind::Float { min, max, default } => {
                if !min.is_finite() || !max.is_finite() || !default.is_finite() {
                    bail!("parameter '{}': bounds/default must be finite", self.id);
                }
                if min > max || !(min..=max).contains(&default) {
                    bail!(
                        "parameter '{}': default {default} outside {min}..={max}",
                        self.id
                    );
                }
            }
            ParamKind::Int { min, max, default } => {
                if min > max || !(min..=max).contains(&default) {
                    bail!(
                        "parameter '{}': default {default} outside {min}..={max}",
                        self.id
                    );
                }
            }
            ParamKind::Bool { .. } | ParamKind::Text { .. } => {}
            ParamKind::Color { default } => {
                parse_hex_color(default)
                    .map_err(|e| anyhow!("parameter '{}' default: {e:#}", self.id))?;
            }
            ParamKind::Choice { options, default } => {
                if options.is_empty() {
                    bail!("parameter '{}': choice needs options", self.id);
                }
                let mut seen = std::collections::BTreeSet::new();
                for o in options {
                    if !seen.insert(o) {
                        bail!("parameter '{}': duplicate choice '{o}'", self.id);
                    }
                }
                if !options.contains(default) {
                    bail!(
                        "parameter '{}': default '{default}' not in options {options:?}",
                        self.id
                    );
                }
            }
        }
        Ok(())
    }

    fn default_value(&self) -> ParamValue {
        match &self.kind {
            ParamKind::Float { default, .. } => ParamValue::Float(*default),
            ParamKind::Int { default, .. } => ParamValue::Int(*default),
            ParamKind::Bool { default } => ParamValue::Bool(*default),
            ParamKind::Color { default }
            | ParamKind::Text { default }
            | ParamKind::Choice { default, .. } => ParamValue::Text(default.clone()),
        }
    }

    /// Validate one supplied value; returns the normalised value
    /// (integers widened to floats for float parameters).
    pub fn validate_value(&self, v: &ParamValue) -> Result<ParamValue> {
        let bad = |want: &str| anyhow!("parameter '{}' must be {want}, got {v:?}", self.id);
        match (&self.kind, v) {
            (ParamKind::Float { min, max, .. }, ParamValue::Float(x)) => {
                if !x.is_finite() {
                    bail!("parameter '{}' must be finite, got {x}", self.id);
                }
                if !(min..=max).contains(&x) {
                    bail!("parameter '{}' {x} outside {min}..={max}", self.id);
                }
                Ok(ParamValue::Float(*x))
            }
            (ParamKind::Float { .. }, ParamValue::Int(i)) => {
                self.validate_value(&ParamValue::Float(*i as f64))
            }
            (ParamKind::Int { min, max, .. }, ParamValue::Int(i)) => {
                if !(min..=max).contains(&i) {
                    bail!("parameter '{}' {i} outside {min}..={max}", self.id);
                }
                Ok(ParamValue::Int(*i))
            }
            (ParamKind::Bool { .. }, ParamValue::Bool(b)) => Ok(ParamValue::Bool(*b)),
            (ParamKind::Color { .. }, ParamValue::Text(s)) => {
                parse_hex_color(s).map_err(|e| anyhow!("parameter '{}': {e:#}", self.id))?;
                Ok(ParamValue::Text(s.clone()))
            }
            (ParamKind::Text { .. }, ParamValue::Text(s)) => {
                if s.chars().count() > 256 {
                    bail!("parameter '{}' text longer than 256 chars", self.id);
                }
                Ok(ParamValue::Text(s.clone()))
            }
            (ParamKind::Choice { options, .. }, ParamValue::Text(s)) => {
                if !options.contains(s) {
                    bail!("parameter '{}' '{s}' not in options {options:?}", self.id);
                }
                Ok(ParamValue::Text(s.clone()))
            }
            (ParamKind::Float { .. }, _) => Err(bad("a number")),
            (ParamKind::Int { .. }, _) => Err(bad("an integer")),
            (ParamKind::Bool { .. }, _) => Err(bad("a boolean")),
            (ParamKind::Color { .. }, _) => Err(bad("a #rrggbb string")),
            (ParamKind::Text { .. } | ParamKind::Choice { .. }, _) => Err(bad("a string")),
        }
    }
}

/// Effect identity + self-declared parameters: the registry contract a
/// CLI/web/agent surface renders controls from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EffectMeta {
    pub id: String,
    pub name: String,
    pub description: String,
    pub params: Vec<ParamSpec>,
}

impl EffectMeta {
    pub fn validate(&self) -> Result<()> {
        if self.id.is_empty()
            || !self
                .id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        {
            bail!("effect id '{}' must be [a-z0-9_-]+", self.id);
        }
        let mut seen = std::collections::BTreeSet::new();
        for p in &self.params {
            p.validate()?;
            if !seen.insert(&p.id) {
                bail!("effect '{}': duplicate parameter '{}'", self.id, p.id);
            }
        }
        Ok(())
    }
}

/// Validate supplied values against declarations and fill defaults.
/// Unknown ids are an error (never ignored), as are out-of-range,
/// wrong-type and non-finite values.
pub fn resolve_params(
    specs: &[ParamSpec],
    values: &BTreeMap<String, ParamValue>,
) -> Result<BTreeMap<String, ParamValue>> {
    let mut out = BTreeMap::new();
    for spec in specs {
        spec.validate()?;
        let v = match values.get(&spec.id) {
            Some(v) => spec.validate_value(v)?,
            None => spec.default_value(),
        };
        out.insert(spec.id.clone(), v);
    }
    for id in values.keys() {
        if !specs.iter().any(|s| &s.id == id) {
            bail!("unknown parameter '{id}'");
        }
    }
    Ok(out)
}

fn param_f64(params: &BTreeMap<String, ParamValue>, id: &str) -> f64 {
    match params.get(id) {
        Some(ParamValue::Float(x)) => *x,
        Some(ParamValue::Int(i)) => *i as f64,
        _ => 0.0,
    }
}

fn param_color(params: &BTreeMap<String, ParamValue>, id: &str) -> Rgb {
    match params.get(id) {
        Some(ParamValue::Text(s)) => parse_hex_color(s).unwrap_or(Rgb::BLACK),
        _ => Rgb::BLACK,
    }
}

fn param_text<'a>(params: &'a BTreeMap<String, ParamValue>, id: &str) -> &'a str {
    match params.get(id) {
        Some(ParamValue::Text(s)) => s,
        _ => "",
    }
}

// ── Channel gain (colour balance at the output stage) ────────────────

/// Per-channel output gain in percent (100 = identity, 0..=200).
/// Applied only when a frame is packed for output, so source
/// compositions stay unmodified — the keylux colour-calibration idea,
/// named `color-balance` here because "calibration" already means HE
/// sensor calibration in this project.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChannelGain {
    #[serde(default = "gain_default")]
    pub r: u16,
    #[serde(default = "gain_default")]
    pub g: u16,
    #[serde(default = "gain_default")]
    pub b: u16,
}

fn gain_default() -> u16 {
    100
}

impl Default for ChannelGain {
    fn default() -> Self {
        ChannelGain {
            r: 100,
            g: 100,
            b: 100,
        }
    }
}

impl ChannelGain {
    pub fn new(r: u16, g: u16, b: u16) -> Result<Self> {
        let gain = ChannelGain { r, g, b };
        gain.validate()?;
        Ok(gain)
    }

    pub fn validate(&self) -> Result<()> {
        for (name, v) in [("r", self.r), ("g", self.g), ("b", self.b)] {
            if v > 200 {
                bail!("color_balance.{name} {v} outside 0..=200 (percent)");
            }
        }
        Ok(())
    }

    pub fn is_identity(&self) -> bool {
        *self == ChannelGain::default()
    }

    /// Scale one colour; result clamped to 0..=1 per channel.
    pub fn apply(&self, c: Rgb) -> Rgb {
        clamp_rgb(Rgb {
            r: c.r * self.r as f32 / 100.0,
            g: c.g * self.g as f32 / 100.0,
            b: c.b * self.b as f32 / 100.0,
        })
    }

    pub fn apply_frame(&self, frame: &mut [Rgb]) {
        if self.is_identity() {
            return;
        }
        for c in frame.iter_mut() {
            *c = self.apply(*c);
        }
    }
}

/// Pack a frame for the wire with channel gain applied at this output
/// boundary (the single place gain touches colours).
pub fn pack_frame_with_gain(
    colors: &[Rgb],
    slots: usize,
    planar: bool,
    gain: ChannelGain,
) -> Vec<u8> {
    if gain.is_identity() {
        return pack_frame(colors, slots, planar);
    }
    let adjusted: Vec<Rgb> = colors.iter().map(|&c| gain.apply(c)).collect();
    pack_frame(&adjusted, slots, planar)
}

// ── Keyframe animation ───────────────────────────────────────────────

/// Easing of the segment *starting* at a keyframe (to the next one,
/// or wrapping to the first when the composition loops).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ease {
    #[default]
    Linear,
    EaseIn,
    EaseOut,
    EaseInOut,
    /// Hold this keyframe's colours until the next keyframe time.
    Hold,
}

impl Ease {
    pub fn apply(self, t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        match self {
            Ease::Linear => t,
            Ease::EaseIn => t * t,
            Ease::EaseOut => 1.0 - (1.0 - t) * (1.0 - t),
            Ease::EaseInOut => {
                if t < 0.5 {
                    2.0 * t * t
                } else {
                    1.0 - (-2.0 * t + 2.0).powi(2) / 2.0
                }
            }
            Ease::Hold => 0.0,
        }
    }
}

/// One keyframe: full per-LED colour table at time `t` (seconds).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Keyframe {
    pub t: f64,
    pub colors: Vec<String>,
    #[serde(default)]
    pub ease: Ease,
}

/// Keyframe animation layer content. Timing (duration / looping) is
/// owned by the enclosing [`Composition`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Animation {
    pub keyframes: Vec<Keyframe>,
}

impl Animation {
    pub fn validate(&self, leds: usize, duration: f64) -> Result<()> {
        if self.keyframes.is_empty() {
            bail!("animation needs at least one keyframe");
        }
        if self.keyframes.len() > MAX_KEYFRAMES {
            bail!(
                "animation has {} keyframes (max {MAX_KEYFRAMES})",
                self.keyframes.len()
            );
        }
        let mut prev: Option<f64> = None;
        for (i, kf) in self.keyframes.iter().enumerate() {
            if !kf.t.is_finite() || kf.t < 0.0 || kf.t > duration {
                bail!("keyframe {i}: t {} outside 0..={duration}", kf.t);
            }
            if i == 0 && kf.t != 0.0 {
                bail!("keyframe 0: t must be 0 (got {})", kf.t);
            }
            if let Some(p) = prev {
                if kf.t <= p {
                    bail!("keyframe {i}: t {} not strictly after previous {p}", kf.t);
                }
            }
            prev = Some(kf.t);
            if kf.colors.len() != leds {
                bail!(
                    "keyframe {i}: {} colours, composition declares {leds} leds",
                    kf.colors.len()
                );
            }
            for c in &kf.colors {
                parse_hex_color(c).map_err(|e| anyhow!("keyframe {i}: {e:#}"))?;
            }
        }
        Ok(())
    }

    fn frame_colors(kf: &Keyframe) -> Vec<Rgb> {
        // Validated before sampling; parse cannot fail on a valid doc.
        kf.colors
            .iter()
            .map(|c| parse_hex_color(c).unwrap_or(Rgb::BLACK))
            .collect()
    }

    /// Sample at composition-local time `t` (already loop-mapped into
    /// `0..=duration`). With `loops`, the segment after the last
    /// keyframe interpolates back to the first across the wrap;
    /// without, the last keyframe holds to the end.
    pub fn sample(&self, t: f64, duration: f64, loops: bool) -> Vec<Rgb> {
        let kfs = &self.keyframes;
        if kfs.is_empty() {
            return Vec::new();
        }
        if kfs.len() == 1 {
            return Self::frame_colors(&kfs[0]);
        }
        // Find the segment [kfs[i].t, next_t).
        for i in 0..kfs.len() {
            let start = kfs[i].t;
            let (next, next_t) = if i + 1 < kfs.len() {
                (&kfs[i + 1], kfs[i + 1].t)
            } else if loops {
                (&kfs[0], duration)
            } else {
                return Self::frame_colors(&kfs[i]);
            };
            if t >= start && t < next_t {
                let span = next_t - start;
                let frac = if span > 0.0 {
                    ((t - start) / span) as f32
                } else {
                    0.0
                };
                let eased = kfs[i].ease.apply(frac);
                let a = Self::frame_colors(&kfs[i]);
                if eased == 0.0 {
                    return a;
                }
                let b = Self::frame_colors(next);
                return a
                    .iter()
                    .zip(b.iter())
                    .map(|(&x, &y)| lerp_rgb(x, y, eased))
                    .collect();
            }
        }
        // t == duration (non-loop clamp) or past the last keyframe.
        Self::frame_colors(kfs.last().expect("validated non-empty"))
    }
}

// ── Generators ───────────────────────────────────────────────────────

fn spec(id: &str, name: &str, description: &str, kind: ParamKind) -> ParamSpec {
    ParamSpec {
        id: id.to_string(),
        name: name.to_string(),
        description: description.to_string(),
        kind,
    }
}

fn color_spec(id: &str, name: &str, default: &str) -> ParamSpec {
    spec(
        id,
        name,
        "#rrggbb colour",
        ParamKind::Color {
            default: default.to_string(),
        },
    )
}

fn speed_spec() -> ParamSpec {
    spec(
        "speed",
        "Speed",
        "cycles per composition loop (1 = one cycle per duration)",
        ParamKind::Float {
            min: 0.0,
            max: 8.0,
            default: 1.0,
        },
    )
}

fn direction_spec() -> ParamSpec {
    spec(
        "direction",
        "Direction",
        "travel direction across the board",
        ParamKind::Choice {
            options: vec![
                "left".to_string(),
                "right".to_string(),
                "up".to_string(),
                "down".to_string(),
            ],
            default: "left".to_string(),
        },
    )
}

/// Registry of built-in generator effects with their declared
/// parameters. This is the list `omg kb916 light effect list` prints
/// and the contract a UI/agent generates controls from.
pub fn builtin_effects() -> Vec<EffectMeta> {
    vec![
        EffectMeta {
            id: "sweep".into(),
            name: "Sweep".into(),
            description: "A bright band travels across the board".into(),
            params: vec![
                color_spec("color", "Colour", "#ffffff"),
                color_spec("background", "Background", "#000000"),
                speed_spec(),
                direction_spec(),
                spec(
                    "width",
                    "Width",
                    "band width as a fraction of the board",
                    ParamKind::Float {
                        min: 0.02,
                        max: 1.0,
                        default: 0.25,
                    },
                ),
            ],
        },
        EffectMeta {
            id: "wave".into(),
            name: "Wave".into(),
            description: "Sinusoidal colour wave across the board".into(),
            params: vec![
                color_spec("color", "Colour", "#0080ff"),
                color_spec("background", "Background", "#000000"),
                speed_spec(),
                direction_spec(),
                spec(
                    "cycles",
                    "Cycles",
                    "wave cycles across the board",
                    ParamKind::Float {
                        min: 0.25,
                        max: 8.0,
                        default: 2.0,
                    },
                ),
            ],
        },
        EffectMeta {
            id: "gradient".into(),
            name: "Gradient".into(),
            description: "Scrolling two-colour gradient".into(),
            params: vec![
                color_spec("color", "Colour", "#ff0000"),
                color_spec("color2", "Second colour", "#0000ff"),
                speed_spec(),
                direction_spec(),
            ],
        },
        EffectMeta {
            id: "ripple".into(),
            name: "Ripple".into(),
            description: "Concentric rings expanding from the centre".into(),
            params: vec![
                color_spec("color", "Colour", "#00ffff"),
                color_spec("background", "Background", "#000000"),
                speed_spec(),
                spec(
                    "rings",
                    "Rings",
                    "rings between centre and corner",
                    ParamKind::Float {
                        min: 0.25,
                        max: 8.0,
                        default: 3.0,
                    },
                ),
            ],
        },
        EffectMeta {
            id: "rainbow".into(),
            name: "Rainbow".into(),
            description: "Hue wheel scrolling across the board".into(),
            params: vec![
                speed_spec(),
                spec(
                    "saturation",
                    "Saturation",
                    "0 = white, 1 = full colour",
                    ParamKind::Float {
                        min: 0.0,
                        max: 1.0,
                        default: 1.0,
                    },
                ),
                spec(
                    "brightness",
                    "Brightness",
                    "output brightness 0..=1",
                    ParamKind::Float {
                        min: 0.0,
                        max: 1.0,
                        default: 1.0,
                    },
                ),
            ],
        },
    ]
}

/// Metadata for one built-in generator, if it exists.
pub fn builtin_effect(id: &str) -> Option<EffectMeta> {
    builtin_effects().into_iter().find(|e| e.id == id)
}

fn coord(direction: &str, u: f32, v: f32) -> f32 {
    match direction {
        "right" => 1.0 - u,
        "up" => v,
        "down" => 1.0 - v,
        _ => u, // "left"
    }
}

/// Sample a built-in generator. `t` is composition-local seconds,
/// `duration` the composition loop length; geometry positions are
/// normalised against the mixer board extents.
pub fn sample_generator(
    id: &str,
    params: &BTreeMap<String, ParamValue>,
    t: f64,
    duration: f64,
    geometry: &[KeyPoint],
) -> Result<Vec<Rgb>> {
    let meta = builtin_effect(id).ok_or_else(|| {
        anyhow!(
            "unknown generator '{id}' (want {})",
            builtin_effects()
                .iter()
                .map(|e| e.id.as_str())
                .collect::<Vec<_>>()
                .join("|")
        )
    })?;
    let p = resolve_params(&meta.params, params)?;
    let speed = param_f64(&p, "speed");
    let phase = (t / duration * speed) as f32; // cycles elapsed
    let color = param_color(&p, "color");
    let background = param_color(&p, "background");
    let direction = param_text(&p, "direction").to_string();

    let out = geometry
        .iter()
        .map(|kp| {
            let u = (kp.x / BOARD_W).clamp(0.0, 1.0);
            let v = (kp.y / BOARD_H).clamp(0.0, 1.0);
            match id {
                "sweep" => {
                    let c = coord(&direction, u, v);
                    let head = phase.rem_euclid(1.0);
                    let d = (c - head).abs();
                    let d = d.min(1.0 - d);
                    let width = param_f64(&p, "width") as f32;
                    let k = (1.0 - d / width).clamp(0.0, 1.0);
                    lerp_rgb(background, color, k)
                }
                "wave" => {
                    let c = coord(&direction, u, v);
                    let cycles = param_f64(&p, "cycles") as f32;
                    let s = 0.5 + 0.5 * ((c * cycles - phase) * std::f32::consts::TAU).sin();
                    lerp_rgb(background, color, s)
                }
                "gradient" => {
                    let c = coord(&direction, u, v);
                    let f = (c + phase).rem_euclid(1.0);
                    let color2 = param_color(&p, "color2");
                    if f < 0.5 {
                        lerp_rgb(color, color2, f * 2.0)
                    } else {
                        lerp_rgb(color2, color, (f - 0.5) * 2.0)
                    }
                }
                "ripple" => {
                    let dx = u - 0.5;
                    let dy = v - 0.5;
                    let dist = (dx * dx + dy * dy).sqrt() / std::f32::consts::FRAC_1_SQRT_2;
                    let rings = param_f64(&p, "rings") as f32;
                    let s = 0.5 + 0.5 * ((dist * rings - phase) * std::f32::consts::TAU).sin();
                    lerp_rgb(background, color, s * s)
                }
                "rainbow" => hsv(
                    u + phase,
                    param_f64(&p, "saturation") as f32,
                    param_f64(&p, "brightness") as f32,
                ),
                _ => unreachable!("builtin_effect checked the id"),
            }
        })
        .collect();
    Ok(out)
}

// ── Composition ──────────────────────────────────────────────────────

/// How a layer combines with the accumulated frame below it.
/// `opacity` is the layer alpha; masked-out keys are transparent
/// (alpha 0) in every mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Blend {
    #[default]
    Normal,
    Add,
    Screen,
    Multiply,
    Max,
}

impl Blend {
    fn channel(self, base: f32, src: f32, alpha: f32) -> f32 {
        let blended = match self {
            Blend::Normal => src,
            Blend::Add => base + src,
            Blend::Screen => 1.0 - (1.0 - base) * (1.0 - src),
            Blend::Multiply => base * src,
            Blend::Max => base.max(src),
        };
        // Normal/Add apply alpha directly to the source contribution;
        // the others mix the blended result over the base by alpha.
        match self {
            Blend::Normal => src * alpha + base * (1.0 - alpha),
            Blend::Add => base + src * alpha,
            _ => blended * alpha + base * (1.0 - alpha),
        }
    }

    fn apply(self, base: Rgb, src: Rgb, alpha: f32) -> Rgb {
        if alpha <= 0.0 {
            return base;
        }
        clamp_rgb(Rgb {
            r: self.channel(base.r, src.r, alpha),
            g: self.channel(base.g, src.g, alpha),
            b: self.channel(base.b, src.b, alpha),
        })
    }
}

/// Layer content: a keyframe animation or a built-in generator with
/// parameter values (validated against the generator's [`ParamSpec`]s).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum LayerContent {
    Keyframes {
        keyframes: Vec<Keyframe>,
    },
    Generator {
        generator: String,
        #[serde(default)]
        params: BTreeMap<String, ParamValue>,
    },
}

/// One composition layer, bottom-to-top order in [`Composition::layers`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layer {
    pub name: String,
    pub content: LayerContent,
    #[serde(default)]
    pub blend: Blend,
    /// Layer alpha 0..=1.
    #[serde(default = "opacity_default")]
    pub opacity: f64,
    #[serde(default = "enabled_default")]
    pub enabled: bool,
    /// Key mask: `None` = all LEDs, `Some([])` = no LEDs,
    /// `Some([i, …])` = only those slot indices.
    #[serde(default)]
    pub keys: Option<Vec<usize>>,
}

fn opacity_default() -> f64 {
    1.0
}

fn enabled_default() -> bool {
    true
}

/// A layered effect composition document (schema 1,
/// docs/effect-compositions.md).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Composition {
    pub schema: u32,
    pub name: String,
    /// LED slot count every keyframe table / mask is validated against.
    pub leds: usize,
    /// Loop length in seconds (> 0).
    pub duration: f64,
    #[serde(default = "enabled_default")]
    pub loops: bool,
    /// Output-stage channel gain; source colours are unmodified.
    #[serde(default)]
    pub color_balance: ChannelGain,
    pub layers: Vec<Layer>,
}

impl Composition {
    /// Parse + validate a composition JSON document, fail-closed.
    pub fn from_json(text: &str) -> Result<Self> {
        let comp: Composition =
            serde_json::from_str(text).map_err(|e| anyhow!("composition JSON: {e}"))?;
        comp.validate()?;
        Ok(comp)
    }

    pub fn to_json(&self) -> Result<String> {
        serde_json::to_string_pretty(self).map_err(|e| anyhow!("composition JSON: {e}"))
    }

    pub fn validate(&self) -> Result<()> {
        if self.schema != 1 {
            bail!("composition schema must be 1, got {}", self.schema);
        }
        if self.name.trim().is_empty() || self.name.chars().count() > 128 {
            bail!("composition name must be 1..=128 chars");
        }
        if self.leds == 0 || self.leds > MAX_LEDS {
            bail!("composition leds {} outside 1..={MAX_LEDS}", self.leds);
        }
        if !self.duration.is_finite() || self.duration <= 0.0 || self.duration > 3600.0 {
            bail!(
                "composition duration {} must be finite and in (0, 3600]",
                self.duration
            );
        }
        self.color_balance.validate()?;
        if self.layers.is_empty() {
            bail!("composition needs at least one layer");
        }
        if self.layers.len() > MAX_LAYERS {
            bail!(
                "composition has {} layers (max {MAX_LAYERS})",
                self.layers.len()
            );
        }
        for (i, layer) in self.layers.iter().enumerate() {
            let ctx = format!("layer {i} ('{}')", layer.name);
            if layer.name.trim().is_empty() {
                bail!("layer {i}: name must not be empty");
            }
            if !layer.opacity.is_finite() || !(0.0..=1.0).contains(&layer.opacity) {
                bail!("{ctx}: opacity {} outside 0..=1", layer.opacity);
            }
            if let Some(keys) = &layer.keys {
                let mut seen = std::collections::BTreeSet::new();
                for &k in keys {
                    if k >= self.leds {
                        bail!("{ctx}: mask key {k} outside 0..{}", self.leds);
                    }
                    if !seen.insert(k) {
                        bail!("{ctx}: duplicate mask key {k}");
                    }
                }
            }
            match &layer.content {
                LayerContent::Keyframes { keyframes } => {
                    Animation {
                        keyframes: keyframes.clone(),
                    }
                    .validate(self.leds, self.duration)
                    .map_err(|e| anyhow!("{ctx}: {e:#}"))?;
                }
                LayerContent::Generator { generator, params } => {
                    let meta = builtin_effect(generator).ok_or_else(|| {
                        anyhow!(
                            "{ctx}: unknown generator '{generator}' (want {})",
                            builtin_effects()
                                .iter()
                                .map(|e| e.id.as_str())
                                .collect::<Vec<_>>()
                                .join("|")
                        )
                    })?;
                    resolve_params(&meta.params, params).map_err(|e| anyhow!("{ctx}: {e:#}"))?;
                }
            }
        }
        Ok(())
    }

    /// Map absolute time into the composition timeline: wrap when
    /// looping, clamp to the end otherwise. Negative/non-finite
    /// times are an error.
    pub fn local_time(&self, t: f64) -> Result<f64> {
        if !t.is_finite() || t < 0.0 {
            bail!("time {t} must be finite and >= 0");
        }
        Ok(if self.loops {
            t.rem_euclid(self.duration)
        } else {
            t.min(self.duration)
        })
    }

    /// Sample source colours at absolute time `t` (seconds).
    /// `geometry` must have exactly `leds` entries (generators use the
    /// normalised positions; keyframe layers ignore them). Channel
    /// gain is **not** applied here — see [`Self::sample_output`].
    pub fn sample(&self, t: f64, geometry: &[KeyPoint]) -> Result<Vec<Rgb>> {
        self.validate()?;
        if geometry.len() != self.leds {
            bail!(
                "geometry has {} points, composition declares {} leds",
                geometry.len(),
                self.leds
            );
        }
        let local = self.local_time(t)?;
        let mut frame = vec![Rgb::BLACK; self.leds];
        for layer in &self.layers {
            if !layer.enabled || layer.opacity == 0.0 {
                continue;
            }
            let src = match &layer.content {
                LayerContent::Keyframes { keyframes } => Animation {
                    keyframes: keyframes.clone(),
                }
                .sample(local, self.duration, self.loops),
                LayerContent::Generator { generator, params } => {
                    sample_generator(generator, params, local, self.duration, geometry)?
                }
            };
            let alpha = layer.opacity as f32;
            for (i, slot) in frame.iter_mut().enumerate() {
                let masked_in = layer.keys.as_ref().is_none_or(|keys| keys.contains(&i));
                if masked_in {
                    *slot = layer.blend.apply(*slot, src[i], alpha);
                }
            }
        }
        Ok(frame)
    }

    /// Sample with `color_balance` channel gain applied — the output
    /// boundary form used by CLI render/play.
    pub fn sample_output(&self, t: f64, geometry: &[KeyPoint]) -> Result<Vec<Rgb>> {
        let mut frame = self.sample(t, geometry)?;
        self.color_balance.apply_frame(&mut frame);
        Ok(frame)
    }
}

// ── Tests ────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mixer::grid_geometry;

    fn comp_json(layers: &str) -> String {
        format!(
            r##"{{"schema":1,"name":"t","leds":2,"duration":2.0,"loops":true,"layers":[{layers}]}}"##
        )
    }

    fn kf_layer(colors: &[&str], extra: &str) -> String {
        let cols: Vec<String> = colors.iter().map(|c| format!("\"{c}\"")).collect();
        format!(
            r##"{{"name":"base","content":{{"type":"keyframes","keyframes":[{{"t":0,"colors":[{}]}}]}}{extra}}}"##,
            cols.join(",")
        )
    }

    fn sample2(json: &str, t: f64) -> Vec<String> {
        let comp = Composition::from_json(json).unwrap();
        comp.sample(t, &grid_geometry(2))
            .unwrap()
            .iter()
            .map(|&c| rgb_to_hex(c))
            .collect()
    }

    #[test]
    fn blend_modes_opacity_and_mask() {
        // Base red, then each blend mode with a half-opacity green
        // layer masked to LED 0 only. LED 1 must stay red in all modes
        // (masked-out = transparent).
        for (blend, want0) in [
            ("normal", "#808000"),   // .5 red + .5 green
            ("add", "#ff8000"),      // red + .5 green
            ("screen", "#ff8000"),   // screen= yellow, mixed .5 over red
            ("multiply", "#800000"), // red*green=black, mixed .5 over red
            ("max", "#ff8000"),      // max=yellow, mixed .5 over red
        ] {
            let top = format!(
                r##"{{"name":"top","blend":"{blend}","opacity":0.5,"keys":[0],"content":{{"type":"keyframes","keyframes":[{{"t":0,"colors":["#00ff00","#00ff00"]}}]}}}}"##
            );
            let json = comp_json(&format!(
                "{},{}",
                kf_layer(&["#ff0000", "#ff0000"], ""),
                top
            ));
            assert_eq!(sample2(&json, 0.0), vec![want0, "#ff0000"], "{blend}");
        }
        // Empty mask = transparent everywhere; disabled layer skipped.
        let json = comp_json(&format!(
            "{},{}",
            kf_layer(&["#ff0000", "#ff0000"], ""),
            r##"{"name":"top","keys":[],"content":{"type":"keyframes","keyframes":[{"t":0,"colors":["#00ff00","#00ff00"]}]}}"##
        ));
        assert_eq!(sample2(&json, 0.0), vec!["#ff0000", "#ff0000"]);
    }

    #[test]
    fn ease_hold_vs_neighbours_and_loop_wrap() {
        let json = comp_json(
            r##"{"name":"a","content":{"type":"keyframes","keyframes":[
                {"t":0,"colors":["#000000","#000000"],"ease":"hold"},
                {"t":1,"colors":["#ffffff","#ff0000"],"ease":"linear"}]}}"##,
        );
        // Hold: still black just before t=1, jumps at t=1.
        assert_eq!(sample2(&json, 0.99), vec!["#000000", "#000000"]);
        assert_eq!(sample2(&json, 1.0), vec!["#ffffff", "#ff0000"]);
        // Looping wrap segment 1..2 interpolates back to first frame.
        assert_eq!(sample2(&json, 1.5), vec!["#808080", "#800000"]);
        // t == duration wraps to 0; t beyond wraps too.
        assert_eq!(sample2(&json, 2.0), vec!["#000000", "#000000"]);
        assert_eq!(sample2(&json, 3.5), vec!["#808080", "#800000"]);

        // Non-looping: clamp at the end, last frame holds.
        let json = json.replace("\"loops\":true", "\"loops\":false");
        assert_eq!(sample2(&json, 99.0), vec!["#ffffff", "#ff0000"]);
        assert_eq!(sample2(&json, 1.5), vec!["#ffffff", "#ff0000"]);
    }

    #[test]
    fn ease_curves() {
        assert_eq!(Ease::Linear.apply(0.5), 0.5);
        assert_eq!(Ease::EaseIn.apply(0.5), 0.25);
        assert_eq!(Ease::EaseOut.apply(0.5), 0.75);
        assert_eq!(Ease::EaseInOut.apply(0.5), 0.5);
        assert_eq!(Ease::Hold.apply(0.999), 0.0);
    }

    #[test]
    fn json_round_trip() {
        let json = comp_json(&format!(
            "{},{}",
            kf_layer(&["#102030", "#405060"], r##","opacity":0.75"##),
            r##"{"name":"gen","blend":"screen","keys":[1],"content":{"type":"generator","generator":"wave","params":{"color":"#0080ff","speed":2}}}"##
        ));
        let comp = Composition::from_json(&json).unwrap();
        let again = Composition::from_json(&comp.to_json().unwrap()).unwrap();
        assert_eq!(comp, again);
    }

    #[test]
    fn invalid_documents_all_error() {
        let good_layer = kf_layer(&["#ff0000", "#00ff00"], "");
        let cases: Vec<String> = vec![
            // schema / name / leds / duration
            comp_json(&good_layer).replace("\"schema\":1", "\"schema\":2"),
            comp_json(&good_layer).replace("\"name\":\"t\"", "\"name\":\"\""),
            comp_json(&good_layer).replace("\"leds\":2", "\"leds\":0"),
            comp_json(&good_layer).replace("\"duration\":2.0", "\"duration\":0"),
            comp_json(&good_layer).replace("\"duration\":2.0", "\"duration\":-1"),
            // unknown top-level + layer fields
            comp_json(&good_layer).replace("\"layers\"", "\"bogus\":1,\"layers\""),
            comp_json(&kf_layer(&["#ff0000", "#00ff00"], ",\"bogus\":1")),
            // empty layers
            r##"{"schema":1,"name":"t","leds":2,"duration":2,"layers":[]}"##.into(),
            // bad hex (never black-default), short hex, missing #
            comp_json(&kf_layer(&["#gggggg", "#00ff00"], "")),
            comp_json(&kf_layer(&["#fff", "#00ff00"], "")),
            comp_json(&kf_layer(&["ff0000", "#00ff00"], "")),
            // leds mismatch in keyframe table
            comp_json(&kf_layer(&["#ff0000"], "")),
            // opacity out of range
            comp_json(&kf_layer(&["#ff0000", "#00ff00"], ",\"opacity\":1.5")),
            comp_json(&kf_layer(&["#ff0000", "#00ff00"], ",\"opacity\":-0.1")),
            // mask out of range / duplicate
            comp_json(&kf_layer(&["#ff0000", "#00ff00"], ",\"keys\":[2]")),
            comp_json(&kf_layer(&["#ff0000", "#00ff00"], ",\"keys\":[1,1]")),
            // empty keyframes, first t != 0, non-increasing, t > duration
            comp_json(r##"{"name":"a","content":{"type":"keyframes","keyframes":[]}}"##),
            comp_json(
                r##"{"name":"a","content":{"type":"keyframes","keyframes":[{"t":0.5,"colors":["#000000","#000000"]}]}}"##,
            ),
            comp_json(
                r##"{"name":"a","content":{"type":"keyframes","keyframes":[{"t":0,"colors":["#000000","#000000"]},{"t":0,"colors":["#ffffff","#ffffff"]}]}}"##,
            ),
            comp_json(
                r##"{"name":"a","content":{"type":"keyframes","keyframes":[{"t":0,"colors":["#000000","#000000"]},{"t":3,"colors":["#ffffff","#ffffff"]}]}}"##,
            ),
            // unknown generator / unknown param / param out of range /
            // wrong param type / bad choice / bad param colour
            comp_json(r##"{"name":"g","content":{"type":"generator","generator":"nope"}}"##),
            comp_json(
                r##"{"name":"g","content":{"type":"generator","generator":"wave","params":{"bogus":1}}}"##,
            ),
            comp_json(
                r##"{"name":"g","content":{"type":"generator","generator":"wave","params":{"speed":99}}}"##,
            ),
            comp_json(
                r##"{"name":"g","content":{"type":"generator","generator":"wave","params":{"speed":"fast"}}}"##,
            ),
            comp_json(
                r##"{"name":"g","content":{"type":"generator","generator":"sweep","params":{"direction":"diagonal"}}}"##,
            ),
            comp_json(
                r##"{"name":"g","content":{"type":"generator","generator":"wave","params":{"color":"red"}}}"##,
            ),
            // color_balance out of range / unknown field
            comp_json(&good_layer)
                .replace("\"layers\"", "\"color_balance\":{\"r\":201},\"layers\""),
            comp_json(&good_layer)
                .replace("\"layers\"", "\"color_balance\":{\"alpha\":50},\"layers\""),
            // not JSON at all
            "nope".into(),
        ];
        for (i, case) in cases.iter().enumerate() {
            assert!(
                Composition::from_json(case).is_err(),
                "case {i} must error: {case}"
            );
        }
        // NaN cannot appear in JSON, but the API must reject it.
        let mut comp = Composition::from_json(&comp_json(&good_layer)).unwrap();
        comp.duration = f64::NAN;
        assert!(comp.validate().is_err());
        comp.duration = 2.0;
        comp.layers[0].opacity = f64::NAN;
        assert!(comp.validate().is_err());
        assert!(comp.sample(f64::NAN, &grid_geometry(2)).is_err());
        assert!(comp.sample(-1.0, &grid_geometry(2)).is_err());
        assert!(comp.sample(0.0, &grid_geometry(3)).is_err());
    }

    #[test]
    fn param_validation() {
        let meta = builtin_effect("sweep").unwrap();
        meta.validate().unwrap();
        // Defaults fill in; integer widens to float.
        let resolved = resolve_params(
            &meta.params,
            &BTreeMap::from([("speed".to_string(), ParamValue::Int(2))]),
        )
        .unwrap();
        assert_eq!(resolved["speed"], ParamValue::Float(2.0));
        assert_eq!(resolved["direction"], ParamValue::Text("left".into()));
        // NaN, unknown id, out of range, wrong type.
        for values in [
            BTreeMap::from([("speed".to_string(), ParamValue::Float(f64::NAN))]),
            BTreeMap::from([("bogus".to_string(), ParamValue::Int(1))]),
            BTreeMap::from([("width".to_string(), ParamValue::Float(2.0))]),
            BTreeMap::from([("color".to_string(), ParamValue::Int(3))]),
        ] {
            assert!(resolve_params(&meta.params, &values).is_err(), "{values:?}");
        }
        // Every builtin meta is self-consistent and ids are unique.
        let all = builtin_effects();
        let mut ids = std::collections::BTreeSet::new();
        for e in &all {
            e.validate().unwrap();
            assert!(ids.insert(&e.id));
            // Registry serialises for CLI/agent consumers.
            serde_json::to_string(e).unwrap();
        }
        assert_eq!(all.len(), 5);
    }

    #[test]
    fn channel_gain_identity_black_clamp_scale() {
        let c = Rgb {
            r: 0.5,
            g: 0.25,
            b: 1.0,
        };
        assert_eq!(rgb_to_hex(ChannelGain::default().apply(c)), "#8040ff");
        assert_eq!(
            rgb_to_hex(ChannelGain::new(0, 0, 0).unwrap().apply(c)),
            "#000000"
        );
        // 200% doubles and clamps at 1.0.
        assert_eq!(
            rgb_to_hex(ChannelGain::new(200, 200, 200).unwrap().apply(c)),
            "#ff80ff"
        );
        // Per-channel: halve red only.
        assert_eq!(
            rgb_to_hex(ChannelGain::new(50, 100, 100).unwrap().apply(c)),
            "#4040ff"
        );
        assert!(ChannelGain::new(201, 100, 100).is_err());
        // Pack boundary applies gain; identity packs unchanged.
        let frame = vec![c];
        assert_eq!(
            pack_frame_with_gain(&frame, 1, false, ChannelGain::default()),
            pack_frame(&frame, 1, false)
        );
        assert_eq!(
            pack_frame_with_gain(&frame, 1, false, ChannelGain::new(0, 100, 100).unwrap()),
            vec![0, 64, 255] // pack rounds (0.25*255=63.75 -> 64), like rgb_to_hex
        );
    }

    #[test]
    fn generator_determinism_and_golden_frame() {
        let geom = grid_geometry(126);
        let json = r##"{"schema":1,"name":"golden","leds":126,"duration":4.0,"loops":true,
            "color_balance":{"r":100,"g":90,"b":80},
            "layers":[
              {"name":"rainbow","content":{"type":"generator","generator":"rainbow","params":{"speed":1}}},
              {"name":"sweep","blend":"add","opacity":0.5,"content":{"type":"generator","generator":"sweep","params":{"color":"#ffffff","width":0.25}}}
            ]}"##;
        let comp = Composition::from_json(json).unwrap();
        let a = comp.sample_output(1.0, &geom).unwrap();
        let b = comp.sample_output(1.0, &geom).unwrap();
        let hex = |f: &[Rgb]| f.iter().map(|&c| rgb_to_hex(c)).collect::<Vec<_>>();
        assert_eq!(hex(&a), hex(&b), "deterministic");
        assert_eq!(a.len(), 126);
        // Golden slots (grid geometry, t=1 of 4s loop) — pinned so a
        // generator math change is a deliberate, reviewed diff.
        let h = hex(&a);
        assert_eq!(h[0], GOLDEN_0);
        assert_eq!(h[63], GOLDEN_63);
        assert_eq!(h[125], GOLDEN_125);
        // Source sample ignores gain; output applies it.
        let src = comp.sample(1.0, &geom).unwrap();
        assert_ne!(hex(&src), h);
    }

    // Pinned golden values; see test above.
    const GOLDEN_0: &str = "#67e60a";
    const GOLDEN_63: &str = "#67e60a";
    const GOLDEN_125: &str = "#a4e600";
}
