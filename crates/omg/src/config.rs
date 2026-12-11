//! `omg config` — desired-state device configuration
//! (docs/device-config-schema.md, schemas/device-config.schema.json).
//!
//! Three layers, kept strictly separate:
//!   1. Structural — Draft 2020-12 validation against the shared schema
//!      artifact (embedded at compile time so the CLI works from any cwd).
//!   2. Semantic — device identity, capability gating, dynamic limits,
//!      keymap-slot conflicts, opaque-step preservation.
//!   3. Execution — ordered writes with read-back verify.
//!
//! A schema-valid document is never reported as apply-able; sections
//! without a proven lowering are `not_applied` with an explicit reason.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::OnceLock;

use anyhow::{bail, Result};
use clap::Subcommand;
use omg_hid::{find_devices, DeviceInfo};
use omg_proto_khub916::macro916::{self, MacroEntry};
use serde_json::{json, Value};

use crate::kb916_light;
use crate::kb916_macro;
use crate::{device_matches, kb916_session, parse_kb916_key_value, print_json, Cli, Yes};

/// The single structural-truth artifact, embedded so `omg config` works
/// regardless of the caller's working directory. `config schema` prints
/// this verbatim; a test asserts it is byte-identical to the repo file.
pub const DEVICE_CONFIG_SCHEMA: &str = include_str!("../../../schemas/device-config.schema.json");

#[derive(Subcommand)]
pub enum ConfigCommands {
    /// Print the device-config JSON Schema (Draft 2020-12) artifact.
    Schema,
    /// Validate a desired-state config file. Offline — no HID access.
    /// Reports every structural error with its JSON path.
    Validate {
        /// Path to the desired-state JSON document.
        file: PathBuf,
    },
    /// Validate, plan and (with `--yes --approve <hash>`) apply a
    /// desired-state config. Without `--yes` this is a dry run: structural
    /// validation, device match, the per-section plan and the `plan_hash`
    /// are printed, nothing is written. `--approve` must name the hash a
    /// dry run printed, binding approval to the exact previewed plan.
    Apply {
        /// Path to the desired-state JSON document.
        file: PathBuf,
        /// Execute the writes (still subject to every safety gate).
        #[command(flatten)]
        yes: Yes,
        /// Plan hash printed by a dry run — binds this approval to
        /// exactly the previewed document, device and section plan.
        /// Required together with `--yes`.
        #[arg(long)]
        approve: Option<String>,
    },
    /// Read the connected khub916 device's current state as a
    /// desired-state document (the `get` half of the config loop:
    /// get → edit → validate → apply → rollback). Emits every section
    /// the device can represent in `device-config.schema.json`:
    /// `settings.sleep_seconds`, `lighting` scalars, one `keymap`
    /// table, and decodable `macros` entries. The doc format carries a
    /// single `keymap` section, so `--layer`/`--system` select which
    /// (layer, system) arg is dumped (default 0/0 — the main layer).
    /// Always JSON on stdout.
    Get {
        /// Keymap layer bits 0-1 of the arg to dump (0-3).
        #[arg(long, default_value_t = 0)]
        layer: u8,
        /// Keymap system/layout bit of the arg to dump (0-1).
        #[arg(long, default_value_t = 0)]
        system: u8,
    },
    /// Diff a desired-state document against the connected khub916
    /// device's live state (the doc `config get` would emit). Prints a
    /// JSON array of leaf differences `{path, doc, device}`; exits 0
    /// when the doc matches live state, 1 when differences exist.
    /// `--layer`/`--system` select the live keymap table, same as get.
    Diff {
        /// Desired-state JSON document to compare.
        file: PathBuf,
        /// Keymap layer bits 0-1 of the live table to compare (0-3).
        #[arg(long, default_value_t = 0)]
        layer: u8,
        /// Keymap system/layout bit of the live table to compare (0-1).
        #[arg(long, default_value_t = 0)]
        system: u8,
    },
    /// Verify a desired-state document against the connected khub916
    /// device: structural validation, per-section apply coverage
    /// (`not_applied` sections are reported — apply cannot lower them),
    /// and a leaf diff vs live state. Prints a JSON report; exits 0
    /// only when the device already matches every section the doc
    /// carries (sections apply cannot write still count — a diff there
    /// can never converge).
    Verify {
        /// Desired-state JSON document to verify.
        file: PathBuf,
        /// Keymap layer bits 0-1 of the live table to compare (0-3).
        #[arg(long, default_value_t = 0)]
        layer: u8,
        /// Keymap system/layout bit of the live table to compare (0-1).
        #[arg(long, default_value_t = 0)]
        system: u8,
    },
    /// Restore the pre-apply snapshot written by `config apply --yes`.
    /// Snapshots live next to plan journals (`$OMG_PLAN_DIR` or
    /// `~/.local/share/omg/plans`) as `<id>.snapshots.json`.
    Rollback {
        /// Apply id printed by `config apply` (or listed in the journal).
        id: String,
        /// Execute the restore writes.
        #[command(flatten)]
        yes: Yes,
    },
}

// ── Layer 1: structural validation ─────────────────────────────────────

fn schema_doc() -> &'static Value {
    static SCHEMA: OnceLock<Value> = OnceLock::new();
    SCHEMA.get_or_init(|| {
        serde_json::from_str(DEVICE_CONFIG_SCHEMA).expect("embedded schema must parse")
    })
}

fn validator() -> &'static jsonschema::Validator {
    static V: OnceLock<jsonschema::Validator> = OnceLock::new();
    V.get_or_init(|| jsonschema::validator_for(schema_doc()).expect("embedded schema must compile"))
}

/// All structural errors as `path: message` strings (empty = valid).
pub fn structural_errors(doc: &Value) -> Vec<String> {
    validator()
        .iter_errors(doc)
        .map(|e| format!("{}: {}", e.instance_path, e))
        .collect()
}

fn load_config(path: &PathBuf) -> Result<Value> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| anyhow::anyhow!("cannot read '{}': {e}", path.display()))?;
    serde_json::from_str(&text)
        .map_err(|e| anyhow::anyhow!("'{}' is not valid JSON: {e}", path.display()))
}

// ── Device matching (layer 2 input) ────────────────────────────────────

/// Connected devices matching the document's `device` block
/// (protocol family + VID + PID + optional usage page).
fn matching_devices(doc: &Value) -> Result<Vec<DeviceInfo>> {
    let want = doc
        .get("device")
        .and_then(Value::as_object)
        .ok_or_else(|| anyhow::anyhow!("config: missing 'device' object"))?;
    let protocol = want["protocol"].as_str().unwrap_or_default();
    let vid = want["vid"].as_u64().unwrap_or(u64::MAX) as u16;
    let pid = want["pid"].as_u64().unwrap_or(u64::MAX) as u16;
    let page = want
        .get("usage_page")
        .and_then(Value::as_u64)
        .map(|p| p as u16);
    let devices = find_devices()?;
    let hits: Vec<DeviceInfo> = devices
        .iter()
        .filter(|d| {
            crate::profile::protocol_of(d.kind) == protocol
                && d.vid == vid
                && d.pid == pid
                && page.is_none_or(|p| d.usage_page == p)
        })
        .cloned()
        .collect();
    if hits.is_empty() {
        bail!(
            "no connected device matches protocol '{protocol}' vid {vid:#06x} pid {pid:#06x} \
             (omg devices lists what was found)"
        );
    }
    Ok(hits)
}

// ── Per-section plan ───────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SectionStatus {
    ApplyPlanned,
    NotApplied,
}

#[derive(Debug)]
struct SectionPlan {
    name: &'static str,
    status: SectionStatus,
    detail: String,
}

/// Decide, per present section, whether apply has a proven lowering.
/// This is the capability gate — independent of structural validity.
fn plan_sections(doc: &Value) -> Vec<SectionPlan> {
    let protocol = doc["device"]["protocol"].as_str().unwrap_or("");
    let mut out = Vec::new();
    let mut add = |name: &'static str, ok: bool, why: &str| {
        out.push(SectionPlan {
            name,
            status: if ok {
                SectionStatus::ApplyPlanned
            } else {
                SectionStatus::NotApplied
            },
            detail: if ok { "supported".into() } else { why.into() },
        });
    };
    for key in ["keymap", "lighting", "settings", "macros", "advanced_keys"] {
        let Some(section) = doc.get(key) else {
            continue;
        };
        let mode = section.get("mode").and_then(Value::as_str).unwrap_or("");
        let (ok, why) = match (protocol, key, mode) {
            // compx: full-config replace only (patch needs read-merge).
            ("compx", "settings", "replace") => (true, ""),
            ("compx", "lighting", "replace") => (true, ""),
            ("compx", _, "patch") => (
                false,
                "patch mode is schema-valid but apply-rejected: no read-merge path yet",
            ),
            // khub916 wired paths.
            ("khub916", "keymap", "patch") | ("khub916", "keymap", "replace") => (true, ""),
            ("khub916", "macros", "") => (true, ""),
            ("khub916", "settings", "") => (true, ""),
            // khub916 lighting IS the `kb916 light apply` schema
            // (docs/device-config-schema.md §4) — lowered through the same
            // verified cmd 6→4→10 sequence.
            ("khub916", "lighting", _) => (true, ""),
            ("khub916", "advanced_keys", _) => (
                false,
                "advanced_keys apply lowering not yet wired to desired-state",
            ),
            // he-v2: no write path exists for keymap; other sections not lowered yet.
            ("he-v2", _, _) => (false, "he-v2 apply lowering not yet implemented"),
            // sparkplayjoy: read-only.
            ("sparkplayjoy", _, _) => (false, "sparkplayjoy is read-only"),
            _ => (false, "no apply path for this section/protocol"),
        };
        add(key, ok, why);
    }
    out
}

/// sha256 (hex) of the canonical apply plan — binds `--approve` to
/// exactly what a dry run previewed: the document, the selected device
/// identity, and the per-section plan. serde_json maps are BTreeMaps, so
/// `to_vec` output is canonical (sorted keys) already.
fn plan_hash(doc: &Value, device: &DeviceInfo, plan: &[SectionPlan]) -> String {
    use sha2::Digest;
    let payload = json!({
        "schema_version": 1,
        "doc": doc,
        "device": {
            "vid": device.vid,
            "pid": device.pid,
            "usage_page": device.usage_page,
            "usage": device.usage,
            "kind": format!("{:?}", device.kind),
            // Instance identity: approving a preview for one physical
            // unit must not authorise writes to an identical twin.
            "path": device.path,
            "product": device.product,
            "manufacturer": device.manufacturer,
        },
        "sections": plan
            .iter()
            .map(|p| {
                json!({
                    "name": p.name,
                    "status": match p.status {
                        SectionStatus::ApplyPlanned => "planned",
                        SectionStatus::NotApplied => "not_applied",
                    },
                    "detail": p.detail,
                })
            })
            .collect::<Vec<_>>(),
    });
    let bytes = serde_json::to_vec(&payload).expect("plan payload serializes");
    format!("{:x}", sha2::Sha256::digest(&bytes))
}

// ── Layer 2 semantic checks ────────────────────────────────────────────

/// Collect semantic problems that the schema cannot express.
fn semantic_errors(doc: &Value) -> Result<Vec<String>> {
    let mut errs = Vec::new();
    let protocol = doc["device"]["protocol"].as_str().unwrap_or("");

    // D7 conflict rule: implicit keymap writers must not collide on
    // (arg, slot). Collect targets from `keymap` (patch entries and
    // replace positions), `macros[].bind`, and `advanced_keys`.
    let mut targets: BTreeMap<(u8, usize), String> = BTreeMap::new();
    let mut claim = |arg: u8, slot: usize, who: String, errs: &mut Vec<String>| {
        if let Some(prev) = targets.insert((arg, slot), who.clone()) {
            errs.push(format!(
                "keymap slot conflict: {who} and {prev} both target arg {arg} slot {slot}"
            ));
        }
    };
    if let Some(km) = doc.get("keymap") {
        let layer = km["layer"]
            .as_u64()
            .and_then(|n| u8::try_from(n).ok())
            .unwrap_or(u8::MAX);
        let system = km["system"]
            .as_u64()
            .and_then(|n| u8::try_from(n).ok())
            .unwrap_or(u8::MAX);
        let arg = match omg_proto_khub916::keymap_arg(layer, system) {
            Ok(a) => a,
            Err(e) => {
                errs.push(format!("keymap: {e:#}"));
                u8::MAX // sentinel: claims below cannot collide with a real arg
            }
        };
        let mode = km["mode"].as_str().unwrap_or("");
        if let Some(entries) = km.get("entries").and_then(Value::as_array) {
            let mut seen = BTreeSet::new();
            for e in entries {
                let idx = e["index"].as_u64().unwrap_or(u64::MAX) as usize;
                if !seen.insert(idx) {
                    errs.push(format!("keymap patch: duplicate index {idx}"));
                }
                claim(arg, idx, "keymap.entries".into(), &mut errs);
            }
        }
        // Replace writes the whole table — every position is a target.
        if mode == "replace" {
            if let Some(values) = km.get("values").and_then(Value::as_array) {
                for slot in 0..values.len() {
                    claim(arg, slot, "keymap.values".into(), &mut errs);
                }
            }
        }
    }
    if let Some(macros) = doc.get("macros").and_then(Value::as_array) {
        // Two entries resolving to the same region slot would silently
        // overwrite each other in document order. Explicit numeric
        // duplicates are detectable here; collisions involving "next"
        // depend on the live region size and are rejected at apply time.
        let mut idx_seen = BTreeSet::new();
        for (i, m) in macros.iter().enumerate() {
            if let Some(n) = m["index"].as_u64() {
                if !idx_seen.insert(n) {
                    errs.push(format!("macros: duplicate index {n}"));
                }
            }
            if let Some(b) = m.get("bind") {
                let arg = ((b["layer"]
                    .as_u64()
                    .and_then(|n| u8::try_from(n).ok())
                    .unwrap_or(u8::MAX))
                    & 3)
                    | (((b["system"]
                        .as_u64()
                        .and_then(|n| u8::try_from(n).ok())
                        .unwrap_or(u8::MAX))
                        & 1)
                        << 2);
                let slot = b["key"].as_u64().unwrap_or(u64::MAX) as usize;
                claim(arg, slot, format!("macros[{i}].bind"), &mut errs);
            }
        }
    }
    // advanced_keys entries implicitly write keymap arg 0 at their slot(s)
    // (D7): mt→key, socd→key_a+key_b, tgl→key+toggle.
    if let Some(adv) = doc.get("advanced_keys").and_then(Value::as_array) {
        for (i, e) in adv.iter().enumerate() {
            let who = format!("advanced_keys[{i}]");
            let slots: &[&str] = match e["kind"].as_str().unwrap_or("") {
                "mt" => &["key"],
                "tgl" => &["key", "toggle"],
                "socd" => &["key_a", "key_b"],
                _ => &[],
            };
            for field in slots {
                if let Some(slot) = e[field].as_u64() {
                    claim(0, slot as usize, who.clone(), &mut errs);
                }
            }
        }
    }
    if protocol == "sparkplayjoy"
        && doc.as_object().is_some_and(|o| {
            ["keymap", "lighting", "settings", "macros", "advanced_keys"]
                .iter()
                .any(|k| o.contains_key(*k))
        })
    {
        errs.push("sparkplayjoy has no writable config sections".into());
    }
    Ok(errs)
}

// ── Execution helpers ──────────────────────────────────────────────────

fn hex_color(s: &str) -> Result<omg_proto_mouse::Rgb> {
    omg_proto_mouse::Rgb::parse(s).map_err(|e| anyhow::anyhow!("bad #rrggbb color '{s}': {e}"))
}

/// Overlay the `settings` section onto the current mouse config.
/// `mode:"replace"` is enforced by the schema (all fields required);
/// `light` is not part of this section and is preserved from the read.
fn mouse_settings_overlay(
    cur: &omg_proto_mouse::MouseConfig,
    s: &Value,
) -> Result<omg_proto_mouse::MouseConfig> {
    let mut want = cur.clone();
    macro_rules! set {
        ($f:ident, $t:ty) => {
            if let Some(v) = s.get(stringify!($f)) {
                want.$f = serde_json::from_value::<$t>(v.clone())
                    .map_err(|e| anyhow::anyhow!("settings.{}: {e}", stringify!($f)))?;
            }
        };
    }
    set!(report_rate, u32);
    set!(lod, u8);
    set!(debounce, u8);
    set!(sleep, u8);
    set!(sensor_mode, u8);
    set!(motion_sync, bool);
    set!(angle_snap, bool);
    set!(ripple, bool);
    set!(light_off_moving, bool);
    if let Some(v) = s.get("stage_count") {
        want.stage_count = v.as_u64().unwrap_or(0) as usize;
    }
    if let Some(v) = s.get("current_stage") {
        want.current_stage = v.as_u64().unwrap_or(0) as usize;
    }
    if let Some(dpi) = s.get("dpi").and_then(Value::as_array) {
        if dpi.len() > want.dpi.len() {
            bail!(
                "settings.dpi has {} stages, max {}",
                dpi.len(),
                want.dpi.len()
            );
        }
        for (i, v) in dpi.iter().enumerate() {
            want.dpi[i] = v.as_u64().unwrap_or(0) as u32;
        }
    }
    if let Some(colors) = s.get("dpi_colors").and_then(Value::as_array) {
        if colors.len() > want.dpi_colors.len() {
            bail!(
                "settings.dpi_colors has {} entries, max {}",
                colors.len(),
                want.dpi_colors.len()
            );
        }
        for (i, v) in colors.iter().enumerate() {
            want.dpi_colors[i] = hex_color(v.as_str().unwrap_or("#000000"))?;
        }
    }
    if let Some(buttons) = s.get("buttons").and_then(Value::as_array) {
        for (i, b) in buttons
            .iter()
            .enumerate()
            .take(omg_proto_mouse::BUTTON_SLOTS)
        {
            let kind = b["kind"].as_str().unwrap_or("disabled");
            let param = b.get("param").and_then(Value::as_str);
            let (k, p) = crate::parse_button(kind, param)
                .map_err(|e| anyhow::anyhow!("settings.buttons[{i}]: {e}"))?;
            want.buttons[i] = omg_proto_mouse::Button { kind: k, param: p };
        }
    }
    Ok(want)
}

fn mouse_lighting_to_light(l: &Value) -> Result<omg_proto_mouse::Light> {
    let color = l
        .get("color")
        .and_then(Value::as_str)
        .map(hex_color)
        .transpose()?
        .unwrap_or_default();
    Ok(omg_proto_mouse::Light {
        on: l.get("on").and_then(Value::as_bool).unwrap_or(false),
        mode: l
            .get("mode_id")
            .and_then(Value::as_u64)
            .map(|n| u8::try_from(n).unwrap_or(u8::MAX))
            .unwrap_or(0),
        color,
        speed: l
            .get("speed")
            .and_then(Value::as_u64)
            .map(|n| u8::try_from(n).unwrap_or(u8::MAX))
            .unwrap_or(1),
        brightness: l
            .get("brightness")
            .and_then(Value::as_u64)
            .map(|n| u8::try_from(n).unwrap_or(u8::MAX))
            .unwrap_or(1),
    })
}

// ── khub916 lowering ───────────────────────────────────────────────────

/// Apply `keymap` patch entries / replace values through the verified
/// read-modify-write path. Rollback snapshots are captured separately
/// *before* this runs — see `snap_khub916` — so a write-then-verify
/// failure can never lose the pre-write state.
/// Apply the khub916 `lighting` section through the verified
/// `kb916 light apply` sequence (cmd 6 custom colours → cmd 4 profile →
/// cmd 10 group colour). The section value is parsed with the exact
/// `LightConfig` rules of `omg kb916 light apply` (`parse_light_config`)
/// so both surfaces enforce one contract; there is no section `mode`
/// here — this section is always a patch. Rollback snapshots are
/// captured separately *before* this runs — see `snap_khub916`.
fn apply_khub_lighting(
    kb: &mut omg_proto_khub916::Khub916,
    section: &Value,
) -> Result<Vec<String>> {
    let text = serde_json::to_string(section)?;
    let cfg = kb916_light::parse_light_config(&text)?;
    let report = kb916_light::apply_lighting(kb, &cfg)?;
    let mut lines = Vec::new();
    for s in &report.steps {
        let step = s["step"].as_str().unwrap_or("?");
        if let Some(err) = s["error"].as_str() {
            lines.push(format!("lighting {step}: FAILED — {err}"));
        } else if let Some(why) = s["skipped"].as_str() {
            lines.push(format!("lighting {step}: skipped ({why})"));
        } else {
            lines.push(format!(
                "lighting {step}: {} (cmd {})",
                if s["verified"].as_bool() == Some(true) {
                    "verified"
                } else {
                    "UNVERIFIED"
                },
                s["command"]
            ));
        }
    }
    if report.failed {
        bail!("lighting: one or more light writes failed verification");
    }
    Ok(lines)
}

fn apply_khub_keymap(kb: &mut omg_proto_khub916::Khub916, km: &Value) -> Result<Vec<String>> {
    let layer = km["layer"]
        .as_u64()
        .and_then(|n| u8::try_from(n).ok())
        .unwrap_or(u8::MAX);
    let system = km["system"]
        .as_u64()
        .and_then(|n| u8::try_from(n).ok())
        .unwrap_or(u8::MAX);
    kb916_macro::check_keymap_args(layer, system)?;
    let mode = km["mode"].as_str().unwrap_or("");
    let arg_desc = format!("keymap layer {layer} system {system}");

    // Group edits per arg; patch entries and replace share one rmw each.
    if mode == "patch" {
        let entries = km["entries"].as_array().cloned().unwrap_or_default();
        let mut edits: BTreeMap<usize, u32> = BTreeMap::new();
        for e in &entries {
            let idx = e["index"].as_u64().unwrap_or(u64::MAX) as usize;
            let v = parse_kb916_key_value(e["value"].as_str().unwrap_or(""))?;
            edits.insert(idx, v);
        }
        let mut changes = Vec::new();
        let outcome = kb.write_keymap_rmw(layer, system, |values| {
            for (idx, v) in &edits {
                if *idx >= values.len() {
                    bail!(
                        "keymap index {idx} out of range: arg has {} slots",
                        values.len()
                    );
                }
                changes.push(format!(
                    "{arg_desc} key[{idx}]: 0x{:08X} -> 0x{v:08X}",
                    values[*idx]
                ));
                values[*idx] = *v;
            }
            Ok(())
        })?;
        if !outcome.verified {
            bail!("{arg_desc}: write not verified by read-back");
        }
        return Ok(changes);
    }

    // replace: values[] must match the live table length exactly.
    let wants: Vec<u32> = km["values"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|v| parse_kb916_key_value(v.as_str().unwrap_or("")))
                .collect::<Result<Vec<_>>>()
        })
        .transpose()?
        .unwrap_or_default();
    let outcome = kb.write_keymap_rmw(layer, system, |values| {
        if wants.len() != values.len() {
            bail!(
                "{arg_desc} replace: config has {} values but device reports {} slots",
                wants.len(),
                values.len()
            );
        }
        values.copy_from_slice(&wants);
        Ok(())
    })?;
    if !outcome.verified {
        bail!("{arg_desc}: replace write not verified by read-back");
    }
    Ok(vec![format!("{arg_desc}: replaced {} slots", wants.len())])
}

/// Apply the `macros` section: patch entries by index (`next` appends),
/// rebuild the region through the same codec as `macro set`, verify by
/// re-reading and comparing the parsed entries, then write the tag-3
/// bind slots. Every check that can fail runs before the first write —
/// including a full bind preflight — so a bad bind can never leave a
/// rewritten region behind a failed section. Rollback snapshots are
/// captured separately before this runs (`snap_khub916`).
fn apply_khub_macros(kb: &mut omg_proto_khub916::Khub916, macros: &[Value]) -> Result<Vec<String>> {
    let raw = kb.macro_region()?;
    let mut entries = macro916::parse_macro_region(&raw)?;

    // Resolve "next" indices in document order, then guard: every entry
    // the user is not replacing must be preservable.
    let mut resolved: Vec<(usize, usize)> = Vec::new(); // (doc pos, slot)
    let mut next = entries.len();
    for (i, m) in macros.iter().enumerate() {
        let slot = match &m["index"] {
            Value::String(s) if s == "next" => {
                let s = next;
                next += 1;
                s
            }
            Value::Number(n) => n.as_u64().unwrap_or(u64::MAX) as usize,
            _ => bail!("macros[{i}]: bad index"),
        };
        resolved.push((i, slot));
    }
    // Two doc entries resolving to the same slot would overwrite each
    // other in order — reject instead of silently picking a winner.
    let mut seen_slots = BTreeSet::new();
    for &(_, s) in &resolved {
        if !seen_slots.insert(s) {
            bail!("macros: duplicate resolved index {s} — entries would overwrite each other");
        }
    }
    let replaced: Vec<usize> = resolved
        .iter()
        .filter(|(_, s)| *s < entries.len())
        .map(|(_, s)| *s)
        .collect();
    kb916_macro::check_region_preservable(&entries, &replaced)?;

    let mut changes = Vec::new();
    for &(doc_pos, slot) in &resolved {
        let m = &macros[doc_pos];
        let steps_v = m["steps"]
            .as_array()
            .ok_or_else(|| anyhow::anyhow!("macros[{doc_pos}]: missing steps array"))?;
        let text = serde_json::to_string(steps_v)?;
        let input = kb916_macro::parse_steps_input(&text)?;
        let name = m["name"]
            .as_str()
            .map(str::to_string)
            .or(input.name)
            .or_else(|| {
                if slot >= entries.len() {
                    Some(format!("macro{slot}"))
                } else {
                    entries.get(slot).map(|e| e.name.clone())
                }
            })
            .unwrap_or_default();
        if slot == entries.len() {
            entries.push(MacroEntry {
                name: name.clone(),
                steps: input.steps,
            });
        } else if slot > entries.len() {
            bail!(
                "macros[{doc_pos}]: index {slot} out of range ({} entries)",
                entries.len()
            );
        } else {
            entries[slot] = MacroEntry {
                name: name.clone(),
                steps: input.steps,
            };
        }
        changes.push(format!(
            "macro[{slot}] \"{name}\" — {} steps",
            m["steps"].as_array().map_or(0, |a| a.len())
        ));
    }

    // Bind preflight — BEFORE the region write. Every condition the bind
    // writes depend on (tag-3 u8 range, loop count, keymap args, live key
    // slot bounds) is checked here with read-only queries; a failure
    // aborts the section before a single byte is written.
    for (i, m) in macros.iter().enumerate() {
        let Some(b) = m.get("bind") else { continue };
        let slot = resolved[i].1;
        if slot > u8::MAX as usize {
            bail!("macros[{i}]: index {slot} does not fit the tag-3 u8 field");
        }
        let layer = b["layer"]
            .as_u64()
            .and_then(|n| u8::try_from(n).ok())
            .unwrap_or(u8::MAX);
        let system = b["system"]
            .as_u64()
            .and_then(|n| u8::try_from(n).ok())
            .unwrap_or(u8::MAX);
        let key = b["key"].as_u64().unwrap_or(u64::MAX) as usize;
        let loops = b["loop_count"]
            .as_u64()
            .and_then(|n| u8::try_from(n).ok())
            .unwrap_or(u8::MAX);
        kb916_macro::check_keymap_args(layer, system)?;
        if loops == 0 {
            bail!("macros[{i}].bind: loop_count must be >= 1");
        }
        let values = kb.key_values(kb916_macro::keymap_arg(layer, system)?)?;
        if key >= values.len() {
            bail!(
                "macros[{i}].bind: key slot {key} out of range (keymap has {} slots)",
                values.len()
            );
        }
    }

    // Space pre-check for appends (vendor MacroConfiguration `ae()`):
    // the rebuilt region must still fit the 512-byte payload.
    let region = macro916::build_macro_region(&entries)?;
    let outcome = kb.write_macro_region(&region)?;
    if !outcome.verified {
        bail!("macro region write not verified by read-back");
    }

    // Semantic verify: re-read and compare parsed entries.
    let raw2 = kb.macro_region()?;
    let entries2 = macro916::parse_macro_region(&raw2)?;
    if entries2 != entries {
        bail!("macro region read-back does not match intended entries");
    }

    // binds: tag-3 keymap writes (same lowering as `macro bind`). All
    // inputs were preflighted above; the rmw still re-validates the base
    // read at write time (§Safety 6).
    for (i, m) in macros.iter().enumerate() {
        let Some(b) = m.get("bind") else { continue };
        let slot = resolved[i].1;
        let layer = b["layer"]
            .as_u64()
            .and_then(|n| u8::try_from(n).ok())
            .unwrap_or(u8::MAX);
        let system = b["system"]
            .as_u64()
            .and_then(|n| u8::try_from(n).ok())
            .unwrap_or(u8::MAX);
        let key = b["key"].as_u64().unwrap_or(u64::MAX) as usize;
        let mtype = b["macro_type"]
            .as_u64()
            .and_then(|n| u8::try_from(n).ok())
            .unwrap_or(u8::MAX);
        let loops = b["loop_count"]
            .as_u64()
            .and_then(|n| u8::try_from(n).ok())
            .unwrap_or(u8::MAX);
        let value = macro916::macro_key_value(mtype, loops, slot as u8);
        let outcome2 = kb.write_keymap_rmw(layer, system, |values| {
            if key >= values.len() {
                bail!("macros[{i}].bind: key slot {key} out of range");
            }
            changes.push(format!(
                "key[{key}] layer {layer} system {system}: -> macro[{slot}] (0x{value:08X})"
            ));
            values[key] = value;
            Ok(())
        })?;
        if !outcome2.verified {
            bail!("macros[{i}].bind: keymap write not verified");
        }
    }
    Ok(changes)
}

// ── Snapshot / journal storage ─────────────────────────────────────────
//
// `config apply --yes` snapshots every section BEFORE the first write,
// persists `<id>.snapshots.json`, then journals per-section results —
// mirroring `omg plan`'s model but keyed to the config document. Files
// live in the same directory as plan journals (`$OMG_PLAN_DIR` or
// `~/.local/share/omg/plans`):
//   <id>.snapshots.json  — pre-write state, input to `config rollback`;
//                          written and verified BEFORE any device write
//   <id>.journal.json    — rewritten after every section + final status

fn new_apply_id() -> String {
    crate::state::unique_id("config")
}

fn store_path(id: &str, kind: &str) -> Result<PathBuf> {
    crate::state::validate_id(id)?;
    crate::state::validate_id(kind)?;
    Ok(crate::plan::plans_dir().join(format!("{id}.{kind}")))
}

fn save_store_json(path: &std::path::Path, v: &Value) -> Result<()> {
    // Atomic temp+fsync+rename (shared with plan journals): a crash
    // mid-write must not tear the snapshot/journal rollback needs.
    crate::plan::save_json(path, v)
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Result<Vec<u8>> {
    // Byte-wise: &str slicing at i+2 panics on non-ASCII input whose
    // byte length happens to be even.
    if s.len() % 2 != 0 || !s.is_ascii() {
        bail!("invalid hex string (odd length or non-ASCII)");
    }
    s.as_bytes()
        .chunks_exact(2)
        .map(|c| {
            let hi = (c[0] as char).to_digit(16);
            let lo = (c[1] as char).to_digit(16);
            match (hi, lo) {
                (Some(h), Some(l)) => Ok(((h << 4) | l) as u8),
                _ => bail!("invalid hex digit in '{s}'"),
            }
        })
        .collect()
}

fn light_snapshot(l: &omg_proto_mouse::Light) -> Value {
    json!({
        "on": l.on,
        "mode_id": l.mode,
        "color": format!("#{:02x}{:02x}{:02x}", l.color.r, l.color.g, l.color.b),
        "speed": l.speed,
        "brightness": l.brightness,
    })
}

fn light_from_snapshot(v: &Value) -> Result<omg_proto_mouse::Light> {
    // Strict: a snapshot field that is missing/mistyped is corrupt
    // data, never a licence to substitute defaults (§Safety 6/7).
    let u8_field = |k: &str| -> Result<u8> {
        v[k].as_u64()
            .filter(|n| *n <= u8::MAX as u64)
            .map(|n| n as u8)
            .ok_or_else(|| anyhow::anyhow!("light snapshot: '{k}' missing or out of range"))
    };
    let light = omg_proto_mouse::Light {
        on: v["on"]
            .as_bool()
            .ok_or_else(|| anyhow::anyhow!("light snapshot: 'on' missing or not a bool"))?,
        mode: u8_field("mode_id")?,
        color: hex_color(
            v["color"]
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("light snapshot: 'color' missing"))?,
        )?,
        speed: u8_field("speed")?,
        brightness: u8_field("brightness")?,
    };
    // Semantic range, not just u8: brightness 200 fits a byte but is not
    // a value the mouse light record accepts.
    if light.mode > 6 {
        bail!("light snapshot: mode {} out of range 0..=6", light.mode);
    }
    if light.speed > 9 || light.brightness > 9 {
        bail!(
            "light snapshot: speed/brightness {}/{} out of range 0..=9",
            light.speed,
            light.brightness
        );
    }
    Ok(light)
}

// ── Pre-write snapshots ────────────────────────────────────────────────
//
// Every `apply --yes` MUST persist a rollback snapshot before the first
// device write. These functions are read-only: they run after the
// session is opened but before any mutation, and any error aborts the
// apply. Snapshots are therefore independent of whether the lowering
// later returns Ok or Err — a write-then-verify failure can never lose
// the pre-write state.

/// Snapshot one khub916 `keymap` section: the full live value table for
/// its (layer, system) arg.
fn snap_khub_keymap(kb: &mut omg_proto_khub916::Khub916, km: &Value) -> Result<Value> {
    let layer = km["layer"]
        .as_u64()
        .and_then(|n| u8::try_from(n).ok())
        .unwrap_or(u8::MAX);
    let system = km["system"]
        .as_u64()
        .and_then(|n| u8::try_from(n).ok())
        .unwrap_or(u8::MAX);
    kb916_macro::check_keymap_args(layer, system)?;
    let values = kb.key_values(kb916_macro::keymap_arg(layer, system)?)?;
    Ok(json!({"kind":"khub916-keymap","args":[{
        "layer": layer, "system": system, "values": values,
    }]}))
}

/// Snapshot the khub916 `macros` section: raw region bytes plus the old
/// value of every bind slot the doc will write. Keymap tables are read
/// once per unique arg and cached.
fn snap_khub_macros(kb: &mut omg_proto_khub916::Khub916, macros: &[Value]) -> Result<Value> {
    let raw = kb.macro_region()?;
    // §Safety 6: snapshots run before the first write of *any* section
    // (keymap applies before macros), so parse the region here — a
    // malformed base aborts the whole apply with zero write packets
    // instead of surfacing after the keymap section already landed.
    // `apply_khub_macros` re-reads and re-parses at its own start.
    macro916::parse_macro_region(&raw)?;
    let mut binds = Vec::new();
    let mut cache: BTreeMap<u8, Vec<u32>> = BTreeMap::new();
    for m in macros {
        let Some(b) = m.get("bind") else { continue };
        let layer = b["layer"]
            .as_u64()
            .and_then(|n| u8::try_from(n).ok())
            .unwrap_or(u8::MAX);
        let system = b["system"]
            .as_u64()
            .and_then(|n| u8::try_from(n).ok())
            .unwrap_or(u8::MAX);
        let key = b["key"].as_u64().unwrap_or(u64::MAX) as usize;
        kb916_macro::check_keymap_args(layer, system)?;
        let arg = kb916_macro::keymap_arg(layer, system)?;
        let values = match cache.entry(arg) {
            std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::btree_map::Entry::Vacant(e) => e.insert(kb.key_values(arg)?),
        };
        // A key slot past the end of the live table cannot be written —
        // apply's preflight refuses it — so there is nothing to restore.
        if let Some(&old) = values.get(key) {
            binds.push(json!({"layer":layer,"system":system,"key":key,"value":old}));
        }
    }
    Ok(json!({
        "kind": "khub916-macros",
        "region": hex(&raw),
        "binds": binds,
    }))
}

/// Snapshot every khub916 section present in the doc that apply can
/// execute. Mirrors `plan_sections`/the execution arms exactly.
fn snap_khub916(kb: &mut omg_proto_khub916::Khub916, doc: &Value) -> Result<Value> {
    let mut sections = serde_json::Map::new();
    if let Some(km) = doc.get("keymap") {
        if matches!(km["mode"].as_str(), Some("patch") | Some("replace")) {
            sections.insert("keymap".into(), snap_khub_keymap(kb, km)?);
        }
    }
    if let Some(macros) = doc.get("macros").and_then(Value::as_array) {
        sections.insert("macros".into(), snap_khub_macros(kb, macros)?);
    }
    if doc
        .get("settings")
        .is_some_and(|st| st.get("sleep_seconds").is_some())
    {
        let p = kb.profile()?;
        sections.insert(
            "settings".into(),
            json!({"kind":"khub916-profile","raw":hex(&p.raw)}),
        );
    }
    if doc.get("lighting").is_some() {
        // Lighting writes cmd 6 (custom colours), cmd 4 (profile) and
        // cmd 10 (light-data blob) — snapshot all three read-backs so
        // rollback can restore the exact pre-apply lighting state.
        let p = kb.profile()?;
        let blob = kb.light_color_data()?;
        // §Safety 6: a short/garbled light-data base aborts the apply in
        // the pre-write snapshot phase, before any section writes —
        // rollback could not restore from it either.
        omg_proto_khub916::light::validate_light_data_base(&blob)?;
        let custom = kb.custom_light_colors()?;
        sections.insert(
            "lighting".into(),
            json!({
                "kind": "khub916-lighting",
                "profile": hex(&p.raw),
                "light_data": hex(&blob),
                "custom": custom
                    .iter()
                    .map(|c| json!({"r": c.r, "g": c.g, "b": c.b}))
                    .collect::<Vec<_>>(),
            }),
        );
    }
    Ok(Value::Object(sections))
}

/// Snapshot every compx section `apply` can execute (replace-mode
/// settings + lighting).
fn snap_compx(m: &mut omg_proto_mouse::CompxMouse, doc: &Value) -> Result<Value> {
    let mut sections = serde_json::Map::new();
    if doc
        .get("settings")
        .is_some_and(|s| s["mode"].as_str() == Some("replace"))
    {
        let state = crate::profile::mouse_state(m)?;
        sections.insert(
            "settings".into(),
            json!({"kind":"compx-settings","state":state}),
        );
    }
    if doc
        .get("lighting")
        .is_some_and(|l| l["mode"].as_str() == Some("replace"))
    {
        let light = m.read_config()?.light;
        sections.insert(
            "lighting".into(),
            json!({"kind":"compx-lighting","light":light_snapshot(&light)}),
        );
    }
    Ok(Value::Object(sections))
}

/// Persist `<id>.snapshots.json` for a set of pre-write section
/// snapshots. Called BEFORE the first device write; failure aborts the
/// apply (no write without a durable rollback record). Returns the id.
pub(crate) fn persist_snapshot(
    device: &DeviceInfo,
    protocol: &str,
    sections: Value,
) -> Result<String> {
    let id = new_apply_id();
    let snaps = json!({
        "id": id,
        "device": {
            "protocol": protocol,
            "vid": device.vid,
            "pid": device.pid,
            "usage_page": device.usage_page,
            "vid_pid": device.vid_pid(),
            "path": device.path,
        },
        "schema_version": 1,
        "sections": sections,
        "status": "captured",
    });
    save_store_json(&store_path(&id, "snapshots.json")?, &snaps)?;
    Ok(id)
}

/// Write/refresh `<id>.journal.json`. Best-effort at call sites that
/// cannot fail safely (mid-apply); the snapshots file is the artifact
/// rollback depends on.
fn write_apply_journal(
    id: &str,
    file: &PathBuf,
    device: &Value,
    status: &str,
    results: &Value,
    plan_hash: &str,
) -> Result<()> {
    let journal = json!({
        "id": id,
        "file": file,
        "device": device,
        "plan_hash": plan_hash,
        "status": status,
        "results": results,
    });
    save_store_json(&store_path(id, "journal.json")?, &journal)
}

/// Verify the device a session actually opened matches the config
/// document's `device` block (VID + PID always; usage_page when the doc
/// specifies it). `matching_devices` selects on the same fields, but the
/// session openers resolve "first device of this protocol" — without
/// this check a doc targeting device A could write to device B of the
/// same family.
fn verify_apply_device(want: &Value, got: &DeviceInfo) -> Result<()> {
    let wv = want["vid"].as_u64();
    let wp = want["pid"].as_u64();
    if wv != Some(got.vid as u64) || wp != Some(got.pid as u64) {
        bail!(
            "connected device {} does not match the config's device block \
             (want vid {:?} pid {:?}, connected {})",
            got.vid_pid(),
            wv.map(|v| format!("{v:#06x}")),
            wp.map(|v| format!("{v:#06x}")),
            got.vid_pid(),
        );
    }
    if let Some(wp_) = want.get("usage_page").and_then(Value::as_u64) {
        if wp_ != got.usage_page as u64 {
            bail!(
                "connected device {} usage_page {:#06x} does not match the config's \
                 usage_page {wp_:#06x}",
                got.vid_pid(),
                got.usage_page,
            );
        }
    }
    Ok(())
}

/// Roll up per-section journal rows into the apply's overall status.
/// `applied` is reserved for "at least one write landed AND nothing
/// failed AND nothing is unverified" — a doc that wrote nothing, or
/// wrote something we could not confirm, is never reported `applied`.
fn overall_status(results: &[Value]) -> &'static str {
    let applied = results
        .iter()
        .filter(|r| {
            matches!(
                r["status"].as_str(),
                Some("applied_verified" | "applied_unverified")
            )
        })
        .count();
    let unverified = results
        .iter()
        .filter(|r| r["status"] == "applied_unverified")
        .count();
    let failed = results.iter().filter(|r| r["status"] == "failed").count();
    let not_applied = results
        .iter()
        .filter(|r| r["status"] == "not_applied")
        .count();
    if applied == 0 && failed == 0 {
        "not_applied"
    } else if not_applied > 0 && failed == 0 && unverified == 0 {
        "partial"
    } else if failed > 0 {
        if applied > 0 {
            "partial"
        } else {
            "failed"
        }
    } else if unverified > 0 {
        "applied_unverified"
    } else {
        "applied"
    }
}

/// Refuse rollback when the connected device does not match the identity
/// recorded in the snapshot (protocol + VID + PID + usage page). Prevents
/// restoring device A's state onto a different device B of the same
/// protocol family.
fn verify_rollback_device(snap_dev: &Value, got: &DeviceInfo) -> Result<()> {
    // VID/PID are mandatory — a snapshot without a recorded identity
    // cannot prove which device it belongs to, so rollback refuses.
    let (Some(wv), Some(wp)) = (snap_dev["vid"].as_u64(), snap_dev["pid"].as_u64()) else {
        bail!(
            "rollback refused: snapshot has no device identity (vid/pid) — \
             it cannot be proven to belong to the connected {}",
            got.vid_pid(),
        );
    };
    if let Some(want_path) = snap_dev["path"].as_str() {
        if want_path != got.path {
            bail!(
                "rollback refused: snapshot was taken from device instance {want_path},                  connected instance is {} — refusing to restore onto a different unit",
                got.path
            );
        }
    }
    for (field, w, g) in [
        ("vid", wv, got.vid as u64),
        ("pid", wp, got.pid as u64),
        (
            "usage_page",
            snap_dev["usage_page"]
                .as_u64()
                .unwrap_or(got.usage_page as u64),
            got.usage_page as u64,
        ),
    ] {
        if w != g {
            bail!(
                "rollback refused: snapshot device {} does not match the connected \
                 device {} — {field} differs (snapshot {w:#06x}, connected {g:#06x})",
                snap_dev["vid_pid"].as_str().unwrap_or("?"),
                got.vid_pid(),
            );
        }
    }
    Ok(())
}

// ── Command entry ──────────────────────────────────────────────────────

pub fn run(cli: &Cli, command: &ConfigCommands) -> Result<ExitCode> {
    match command {
        ConfigCommands::Schema => {
            print!("{DEVICE_CONFIG_SCHEMA}");
            Ok(ExitCode::SUCCESS)
        }
        ConfigCommands::Validate { file } => {
            let doc = load_config(file)?;
            let errs = structural_errors(&doc);
            if errs.is_empty() {
                if cli.json {
                    print_json(&json!({ "file": file, "valid": true, "errors": [] }))?;
                } else {
                    println!(
                        "{}: valid against device-config.schema.json (Draft 2020-12)",
                        file.display()
                    );
                }
                Ok(ExitCode::SUCCESS)
            } else {
                for e in &errs {
                    eprintln!("error: {e}");
                }
                if cli.json {
                    print_json(&json!({ "file": file, "valid": false, "errors": errs }))?;
                }
                Ok(ExitCode::FAILURE)
            }
        }
        ConfigCommands::Apply { file, yes, approve } => {
            if yes.yes && cli.dry_run {
                bail!("--yes and --dry-run are mutually exclusive");
            }
            let doc = load_config(file)?;
            let errs = structural_errors(&doc);
            if !errs.is_empty() {
                for e in &errs {
                    eprintln!("error: {e}");
                }
                bail!(
                    "config failed structural validation ({} error{})",
                    errs.len(),
                    if errs.len() == 1 { "" } else { "s" }
                );
            }
            let sem = semantic_errors(&doc)?;
            if !sem.is_empty() {
                for e in &sem {
                    eprintln!("error: {e}");
                }
                bail!("config failed semantic validation");
            }
            let devices = match matching_devices(&doc) {
                Ok(d) => d,
                Err(e) => {
                    if cli.json {
                        print_json(&json!({
                            "error": { "code": "no_device", "message": format!("{e:#}") }
                        }))?;
                    } else {
                        eprintln!("error: {e:#}");
                    }
                    return Ok(ExitCode::from(2));
                }
            };
            let device = if let Some(sel) = cli.device.as_deref() {
                let hits: Vec<&DeviceInfo> =
                    devices.iter().filter(|d| device_matches(d, sel)).collect();
                match hits.len() {
                    0 => {
                        if cli.json {
                            print_json(&json!({
                                "error": { "code": "no_device",
                                           "message": format!("--device '{sel}' matches none of the config's devices") }
                            }))?;
                        } else {
                            eprintln!(
                                "error: --device '{sel}' matches none of the config's devices"
                            );
                        }
                        return Ok(ExitCode::from(2));
                    }
                    1 => hits[0].clone(),
                    n => bail!("--device '{sel}' matches {n} devices; be more specific"),
                }
            } else if devices.len() == 1 {
                devices[0].clone()
            } else {
                bail!(
                    "config matches {} devices; pass --device to pick one",
                    devices.len()
                );
            };

            let plan = plan_sections(&doc);
            let hash = plan_hash(&doc, &device, &plan);
            if !yes.yes {
                // Dry run: print the plan, write nothing.
                let mut rows = Vec::new();
                for p in &plan {
                    rows.push(json!({
                        "section": p.name,
                        "status": match p.status {
                            SectionStatus::ApplyPlanned => "planned",
                            SectionStatus::NotApplied => "not_applied",
                        },
                        "detail": p.detail,
                    }));
                }
                if cli.json {
                    print_json(&json!({
                        "file": file, "dry_run": true, "device": device,
                        "plan_hash": hash, "sections": rows,
                    }))?;
                } else {
                    println!("dry run — no writes performed");
                    println!("device: {} ({})", device.vid_pid(), device.path);
                    for p in &plan {
                        println!(
                            "  {:<15} {} — {}",
                            p.name,
                            match p.status {
                                SectionStatus::ApplyPlanned => "planned",
                                SectionStatus::NotApplied => "not_applied",
                            },
                            p.detail
                        );
                    }
                    println!("plan_hash: {hash}");
                    println!(
                        "to apply: omg config apply {} --yes --approve {hash}",
                        file.display()
                    );
                }
                return Ok(ExitCode::SUCCESS);
            }

            // Approval is bound to the previewed plan: --approve must name
            // the hash a dry run printed for THIS doc + device + plan.
            // A changed doc, different device or different plan yields a
            // different hash and is refused before any snapshot or write.
            match approve.as_deref() {
                None => bail!(
                    "--yes requires --approve <plan_hash> from a dry run \
                     (omg config apply {} --dry-run prints it)",
                    file.display()
                ),
                Some(got) if got != hash => bail!(
                    "--approve hash does not match the current plan — the \
                     document, device or section plan changed since the \
                     preview; re-run the dry run and approve the new hash"
                ),
                _ => {}
            }

            // --yes: snapshot every section BEFORE the first write,
            // persist it, then execute. A section failure stops the
            // apply; the journal is rewritten after every section so a
            // crash mid-apply still leaves an accurate record.
            let protocol = doc["device"]["protocol"].as_str().unwrap_or("");
            let has_planned = plan.iter().any(|p| p.status == SectionStatus::ApplyPlanned);
            // Serialise RMW/apply on this physical device across
            // processes; held until the apply arm returns.
            let _device_lock = crate::state::acquire_target_lock("config-device", &device.path)?;

            // Open the session and capture read-only snapshots first.
            // No write happens until `persist_snapshot` succeeds.
            enum Session {
                Compx(omg_proto_mouse::CompxMouse),
                Khub916(omg_proto_khub916::Khub916),
            }
            let mut session: Option<Session> = None;
            let mut opened: Option<DeviceInfo> = None;
            let mut snap_sections = serde_json::Map::new();
            if has_planned {
                match protocol {
                    "compx" => {
                        let (d, mut m) = match crate::open_mouse(cli)? {
                            Some(s) => s,
                            None => return Ok(ExitCode::from(2)),
                        };
                        verify_apply_device(&doc["device"], &d)?;
                        snap_sections = snap_compx(&mut m, &doc)?
                            .as_object()
                            .cloned()
                            .unwrap_or_default();
                        session = Some(Session::Compx(m));
                        opened = Some(d);
                    }
                    "khub916" => {
                        let (d, mut kb) = match kb916_session(cli)? {
                            Ok(s) => s,
                            Err(code) => return Ok(code),
                        };
                        verify_apply_device(&doc["device"], &d)?;
                        kb.ensure_writes_allowed()?;
                        snap_sections = snap_khub916(&mut kb, &doc)?
                            .as_object()
                            .cloned()
                            .unwrap_or_default();
                        session = Some(Session::Khub916(kb));
                        opened = Some(d);
                    }
                    _ => {}
                }
            }

            if let Some(d) = opened.as_ref() {
                if d.path != device.path {
                    bail!(
                        "opened device instance {} is not the approved device {} —                          refusing to write to a different unit",
                        d.path, device.path
                    );
                }
            }
            let apply_id;
            if has_planned && !snap_sections.is_empty() {
                let d = opened
                    .as_ref()
                    .expect("session opened when sections are plannable");
                // Durable rollback record FIRST — abort before any write
                // if it cannot be persisted.
                apply_id = persist_snapshot(d, protocol, Value::Object(snap_sections.clone()))?;
                if let Err(e) = write_apply_journal(
                    &apply_id,
                    file,
                    &json!({"protocol":protocol,"vid":d.vid,"pid":d.pid,
                            "usage_page":d.usage_page,"vid_pid":d.vid_pid()}),
                    "in_progress",
                    &json!([]),
                    &hash,
                ) {
                    eprintln!("warning: could not write apply journal: {e:#}");
                }
            } else {
                apply_id = new_apply_id();
            }

            let mut results: Vec<Value> = Vec::new();
            let mut any_failed = false;
            let mut stop = false;
            let device_json = json!({
                "protocol": protocol,
                "vid": opened.as_ref().map(|d| d.vid),
                "pid": opened.as_ref().map(|d| d.pid),
                "usage_page": opened.as_ref().map(|d| d.usage_page),
                "vid_pid": opened.as_ref().map(|d| d.vid_pid()),
            });
            macro_rules! flush_journal {
                () => {
                    let _ = write_apply_journal(
                        &apply_id,
                        file,
                        &device_json,
                        "in_progress",
                        &json!(results),
                        &hash,
                    );
                };
            }

            type SectionOut = Result<(Vec<String>, &'static str, bool)>;
            // Body returns (change lines, status, hard_fail). `hard_fail`
            // marks applied-but-unverified writes: they count toward a
            // non-clean exit AND stop the remaining sections — desired-
            // state apply never continues past an unverified write.
            macro_rules! section {
                ($name:literal, $body:expr) => {{
                    if !stop {
                        match $body {
                            Ok((lines, status, hard_fail)) => {
                                results.push(json!({
                                    "section": $name,
                                    "status": status,
                                    "detail": lines,
                                }));
                                if hard_fail {
                                    any_failed = true;
                                    stop = true;
                                }
                                flush_journal!();
                            }
                            Err(e) => {
                                results.push(json!({
                                    "section": $name,
                                    "status": "failed",
                                    "detail": format!("{e:#}"),
                                }));
                                any_failed = true;
                                stop = true;
                                flush_journal!();
                            }
                        }
                    }
                }};
            }

            match session.as_mut() {
                Some(Session::Compx(m)) => {
                    if let Some(s) = doc.get("settings") {
                        if s["mode"].as_str() == Some("replace") {
                            section!(
                                "settings",
                                (|| -> SectionOut {
                                    let state = crate::profile::mouse_state(m)?;
                                    let cur = crate::profile::mouse_config_from_json(&state)?;
                                    let want = mouse_settings_overlay(&cur, s)?;
                                    crate::profile::mouse_apply(m, &want)?;
                                    let problems = crate::profile::mouse_verify(m, &want)?;
                                    let (status, hard) = if problems.is_empty() {
                                        ("applied_verified", false)
                                    } else {
                                        ("applied_unverified", true)
                                    };
                                    Ok((problems, status, hard))
                                })()
                            );
                        }
                    }
                    if let Some(l) = doc.get("lighting") {
                        if l["mode"].as_str() == Some("replace") {
                            section!(
                                "lighting",
                                (|| -> SectionOut {
                                    let light = mouse_lighting_to_light(l)?;
                                    m.set_light(&light)?;
                                    let after = m.read_config()?;
                                    if after.light != light {
                                        bail!("lighting read-back differs");
                                    }
                                    Ok((
                                        vec!["read-back verified".into()],
                                        "applied_verified",
                                        false,
                                    ))
                                })()
                            );
                        }
                    }
                }
                Some(Session::Khub916(kb)) => {
                    if let Some(km) = doc.get("keymap") {
                        section!(
                            "keymap",
                            (|| -> SectionOut {
                                let changes = apply_khub_keymap(kb, km)?;
                                Ok((changes, "applied_verified", false))
                            })()
                        );
                    }
                    if let Some(macros) = doc.get("macros").and_then(Value::as_array) {
                        section!(
                            "macros",
                            (|| -> SectionOut {
                                let changes = apply_khub_macros(kb, macros)?;
                                Ok((changes, "applied_verified", false))
                            })()
                        );
                    }
                    if let Some(lighting) = doc.get("lighting") {
                        section!(
                            "lighting",
                            (|| -> SectionOut {
                                let changes = apply_khub_lighting(kb, lighting)?;
                                Ok((changes, "applied_verified", false))
                            })()
                        );
                    }
                    if let Some(st) = doc.get("settings") {
                        if let Some(secs) = st.get("sleep_seconds").and_then(Value::as_u64) {
                            section!(
                                "settings",
                                (|| -> SectionOut {
                                    let p = kb.profile()?;
                                    let raw = p.with_sleep_seconds(secs as u8)?;
                                    let outcome = kb.write_profile(&raw)?;
                                    let (status, hard) = if outcome.verified {
                                        ("applied_verified", false)
                                    } else {
                                        ("applied_unverified", true)
                                    };
                                    Ok((
                                        vec![format!("sleep_seconds -> {secs} ({status})")],
                                        status,
                                        hard,
                                    ))
                                })()
                            );
                        }
                    }
                }
                None => {}
            }

            // Sections the plan could not execute — either rejected up
            // front (NotApplied, with reason) or never reached because an
            // earlier section failed or verified poorly.
            for p in &plan {
                let ran = results.iter().any(|r| r["section"] == p.name);
                if ran {
                    continue;
                }
                match p.status {
                    SectionStatus::NotApplied => results.push(json!({
                        "section": p.name,
                        "status": "not_applied",
                        "detail": p.detail,
                    })),
                    SectionStatus::ApplyPlanned => results.push(json!({
                        "section": p.name,
                        "status": "not_applied",
                        "detail": if stop {
                            "not attempted — apply stopped after an earlier section failed"
                        } else {
                            "not attempted — no executable lowering for this section"
                        },
                    })),
                }
            }

            // Honest overall status: `applied` requires at least one
            // write AND zero failures AND zero unverified writes.
            let status = overall_status(&results);
            let applied_count = results
                .iter()
                .filter(|r| {
                    matches!(
                        r["status"].as_str(),
                        Some("applied_verified" | "applied_unverified")
                    )
                })
                .count();
            if let Err(e) = write_apply_journal(
                &apply_id,
                file,
                &device_json,
                status,
                &json!(results),
                &hash,
            ) {
                eprintln!("warning: could not write final apply journal: {e:#}");
            }

            if cli.json {
                print_json(&json!({
                    "file":file,"applied":applied_count>0,"id":apply_id,"device":device_json,
                    "plan_hash":hash,"status":status,"results":results,
                }))?;
            } else {
                println!(
                    "applied config for {} ({}) — id {apply_id}, status {status}",
                    opened.as_ref().map(|d| d.vid_pid()).unwrap_or_default(),
                    opened.as_ref().map(|d| d.path.as_str()).unwrap_or("?")
                );
                if snap_sections.is_empty() {
                    println!("  (no rollback snapshot — nothing was written)");
                } else {
                    println!("  rollback: omg config rollback {apply_id} --yes");
                }
                for r in &results {
                    println!(
                        "  {:<15} {}",
                        r["section"].as_str().unwrap_or("?"),
                        r["status"].as_str().unwrap_or("?")
                    );
                    if let Some(d) = r["detail"].as_str() {
                        println!("      {d}");
                    } else if let Some(a) = r["detail"].as_array() {
                        for line in a {
                            println!("      {line}");
                        }
                    }
                }
            }
            // Desired state not fully applied is not success.
            Ok(if any_failed || status != "applied" {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            })
        }
        ConfigCommands::Get { layer, system } => cmd_get(cli, *layer, *system),
        ConfigCommands::Diff {
            file,
            layer,
            system,
        } => cmd_diff(cli, file, *layer, *system),
        ConfigCommands::Verify {
            file,
            layer,
            system,
        } => cmd_verify(cli, file, *layer, *system),
        ConfigCommands::Rollback { id, yes } => cmd_rollback(cli, id, yes.yes),
    }
}

// ── Rollback ───────────────────────────────────────────────────────────

/// Restore the snapshot written by `config apply --yes`. Each stored
/// section is written back through the same verified write paths; the
/// result is journaled to `<id>.rollback.json`.
/// Validate an entire rollback snapshot BEFORE any device session or
/// write. Every problem is collected (unknown section/kind, missing
/// or mistyped args, corrupt hex/blobs) so one bad section never
/// surfaces mid-rollback after earlier sections already landed, and
/// nothing is silently skipped.
fn validate_rollback_snapshot(snaps: &Value) -> Vec<String> {
    let mut errs: Vec<String> = Vec::new();
    let protocol = snaps["device"]["protocol"].as_str().unwrap_or("");
    if !matches!(protocol, "khub916" | "compx") {
        errs.push(format!("unknown rollback protocol '{protocol}'"));
    }
    if snaps["device"]["vid"].as_u64().is_none() || snaps["device"]["pid"].as_u64().is_none() {
        errs.push("snapshot has no device identity (vid/pid)".into());
    }
    let Some(sections) = snaps["sections"].as_object() else {
        errs.push("snapshot has no 'sections' object".into());
        return errs;
    };
    if sections.is_empty() {
        errs.push("snapshot recorded no sections — nothing to restore".into());
        return errs;
    }
    let u64_in = |v: &Value, max: u64| v.as_u64().filter(|n| *n <= max);
    let hex_field = |sec: &str, v: &Value, field: &str, errs: &mut Vec<String>| -> Vec<u8> {
        match v[field].as_str() {
            Some(h) => match unhex(h) {
                Ok(b) if !b.is_empty() => b,
                Ok(_) => {
                    errs.push(format!("{sec}.{field}: empty hex blob"));
                    Vec::new()
                }
                Err(e) => {
                    errs.push(format!("{sec}.{field}: invalid hex: {e:#}"));
                    Vec::new()
                }
            },
            None => {
                errs.push(format!("{sec}.{field}: missing hex string"));
                Vec::new()
            }
        }
    };
    for (name, sec) in sections {
        let kind = sec["kind"].as_str().unwrap_or("");
        let want_kind = match (protocol, name.as_str()) {
            ("khub916", "keymap") => "khub916-keymap",
            ("khub916", "macros") => "khub916-macros",
            ("khub916", "settings") => "khub916-profile",
            ("khub916", "lighting") => "khub916-lighting",
            ("compx", "settings") => "compx-settings",
            ("compx", "lighting") => "compx-lighting",
            _ => {
                errs.push(format!(
                    "unknown section '{name}' for protocol '{protocol}'"
                ));
                continue;
            }
        };
        if kind != want_kind {
            errs.push(format!(
                "section '{name}': kind '{kind}' (want '{want_kind}')"
            ));
            continue;
        }
        match (protocol, name.as_str()) {
            ("khub916", "keymap") => match sec["args"].as_array() {
                Some(args) if !args.is_empty() => {
                    for (i, a) in args.iter().enumerate() {
                        let layer = u64_in(&a["layer"], 3);
                        let system = u64_in(&a["system"], 1);
                        if layer.is_none() || system.is_none() {
                            errs.push(format!(
                                "keymap.args[{i}]: layer/system missing or out of range"
                            ));
                        }
                        match a["values"].as_array() {
                            Some(vals) if !vals.is_empty() && vals.len() <= 128 => {
                                if vals.iter().any(|x| u64_in(x, u32::MAX as u64).is_none()) {
                                    errs.push(format!("keymap.args[{i}].values: non-u32 entry"));
                                }
                            }
                            _ => errs.push(format!(
                                "keymap.args[{i}].values: missing, empty or >128 entries"
                            )),
                        }
                    }
                }
                _ => errs.push("keymap.args: missing or empty array".into()),
            },
            ("khub916", "macros") => {
                let region = hex_field(name, sec, "region", &mut errs);
                if !region.is_empty() {
                    if let Err(e) = macro916::parse_macro_region(&region) {
                        errs.push(format!("macros.region: unparseable: {e:#}"));
                    }
                }
                match sec["binds"].as_array() {
                    Some(binds) => {
                        for (i, b) in binds.iter().enumerate() {
                            if u64_in(&b["layer"], 3).is_none()
                                || u64_in(&b["system"], 1).is_none()
                                || b["key"].as_u64().is_none()
                                || u64_in(&b["value"], u32::MAX as u64).is_none()
                            {
                                errs.push(format!(
                                    "macros.binds[{i}]: missing/out-of-range layer/system/key/value"
                                ));
                            }
                        }
                    }
                    None => errs.push("macros.binds: missing array".into()),
                }
            }
            ("khub916", "settings") => {
                let raw = hex_field(name, sec, "raw", &mut errs);
                if !raw.is_empty() {
                    if let Err(e) = omg_proto_khub916::validate_profile_blob(&raw) {
                        errs.push(format!("settings.raw: {e:#}"));
                    }
                }
            }
            ("khub916", "lighting") => {
                let profile = hex_field(name, sec, "profile", &mut errs);
                if !profile.is_empty() {
                    if let Err(e) = omg_proto_khub916::validate_profile_blob(&profile) {
                        errs.push(format!("lighting.profile: {e:#}"));
                    }
                }
                let blob = hex_field(name, sec, "light_data", &mut errs);
                if !blob.is_empty() {
                    if let Err(e) = omg_proto_khub916::light::validate_light_data_base(&blob) {
                        errs.push(format!("lighting.light_data: {e:#}"));
                    }
                }
                match sec["custom"].as_array() {
                    Some(custom) if custom.len() == omg_proto_khub916::CUSTOM_LIGHT_ENTRIES => {
                        if custom.iter().any(|c| {
                            ["r", "g", "b"]
                                .iter()
                                .any(|k| u64_in(&c[*k], 255).is_none())
                        }) {
                            errs.push("lighting.custom: entry missing r/g/b in 0..=255".into());
                        }
                    }
                    _ => errs.push(format!(
                        "lighting.custom: want exactly {} entries",
                        omg_proto_khub916::CUSTOM_LIGHT_ENTRIES
                    )),
                }
            }
            ("compx", "settings") => {
                match crate::profile::mouse_config_from_json(&sec["state"]) {
                    Ok(want) => {
                        // Identity-independent semantic subset; the full
                        // identity-aware mouse_validate runs in rollback
                        // before mouse_apply.
                        if !omg_proto_mouse::REPORT_RATES.contains(&want.report_rate) {
                            errs.push(format!(
                                "settings.state: report_rate {} is not a valid rate",
                                want.report_rate
                            ));
                        }
                        if !(1..=omg_proto_mouse::MAX_STAGES).contains(&want.stage_count)
                            || want.current_stage >= omg_proto_mouse::MAX_STAGES
                            || want.debounce > 15
                            || !omg_proto_mouse::SLEEP_TIMES.contains(&want.sleep)
                            || want.sensor_mode > 1
                            || want.light.mode > 6
                            || want.light.speed > 9
                            || want.light.brightness > 9
                        {
                            errs.push(
                                "settings.state: field out of semantic range (stage/debounce/sleep/sensor/light)"
                                    .into(),
                            );
                        }
                    }
                    Err(e) => errs.push(format!("settings.state: {e:#}")),
                }
            }
            ("compx", "lighting") => {
                if let Err(e) = light_from_snapshot(&sec["light"]) {
                    errs.push(format!("lighting.light: {e:#}"));
                }
            }
            _ => unreachable!("kind gate above"),
        }
    }
    errs
}

fn cmd_rollback(cli: &Cli, id: &str, yes: bool) -> Result<ExitCode> {
    let path = store_path(id, "snapshots.json")?;
    let text = std::fs::read_to_string(&path)
        .map_err(|e| anyhow::anyhow!("cannot read snapshot '{}': {e}", path.display()))?;
    let snaps: Value =
        serde_json::from_str(&text).map_err(|e| anyhow::anyhow!("snapshot is not JSON: {e}"))?;
    let protocol = snaps["device"]["protocol"]
        .as_str()
        .unwrap_or("")
        .to_string();
    // Validate the WHOLE snapshot before opening a session or writing.
    let validation_errors = validate_rollback_snapshot(&snaps);
    if yes && cli.dry_run {
        bail!("--yes and --dry-run are mutually exclusive");
    }
    if !yes || cli.dry_run {
        let sections: Vec<String> = snaps["sections"]
            .as_object()
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default();
        if cli.json {
            print_json(&json!({
                "dry_run": true, "id": id, "protocol": protocol,
                "sections": sections,
                "valid": validation_errors.is_empty(),
                "errors": validation_errors,
                "note": "nothing was written; re-run with --yes to restore",
            }))?;
        } else {
            println!("rollback plan for config apply '{id}' ({protocol}):");
            for name in &sections {
                println!("  {name}");
            }
            if validation_errors.is_empty() {
                println!("re-run with --yes to restore the snapshot");
            }
            for e in &validation_errors {
                println!("  invalid: {e}");
            }
        }
        return Ok(if validation_errors.is_empty() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        });
    }

    let _device_lock = crate::state::acquire_target_lock(
        "config-device",
        snaps["device"]["path"].as_str().unwrap_or(id),
    )?;
    let mut results: Vec<Value> = Vec::new();
    // Journal is ALWAYS written with the outcome — validation failure,
    // no device, device mismatch, partial and success alike.
    let finish = |results: Vec<Value>, code: ExitCode| -> Result<ExitCode> {
        let rolled = results
            .iter()
            .filter(|r| r["status"].as_str() == Some("rolled_back"))
            .count();
        let status = if !results.is_empty() && rolled == results.len() {
            "rolled_back"
        } else if rolled > 0 {
            "partial"
        } else {
            "failed"
        };
        let journal = json!({ "id": id, "status": status, "results": results });
        let journal_ok =
            match store_path(id, "rollback.json").and_then(|p| save_store_json(&p, &journal)) {
                Ok(()) => true,
                Err(e) => {
                    eprintln!("warning: could not write rollback journal: {e:#}");
                    false
                }
            };
        if cli.json {
            print_json(&journal)?;
        } else {
            for r in journal["results"].as_array().cloned().unwrap_or_default() {
                println!(
                    "  {:<15} {} — {}",
                    r["section"].as_str().unwrap_or("?"),
                    r["status"].as_str().unwrap_or("?"),
                    r["detail"]
                );
            }
            println!("rollback {status}");
        }
        Ok(if journal_ok && status == "rolled_back" {
            code
        } else if code == ExitCode::SUCCESS {
            ExitCode::FAILURE
        } else {
            code
        })
    };

    if !validation_errors.is_empty() {
        for e in &validation_errors {
            results.push(json!({
                "section": "validation", "status": "failed", "detail": e,
            }));
        }
        return finish(results, ExitCode::FAILURE);
    }
    let sections = snaps["sections"].as_object().expect("validated");

    match protocol.as_str() {
        "khub916" => {
            let (d, mut kb) = match kb916_session(cli)? {
                Ok(s) => s,
                Err(code) => {
                    results.push(json!({
                        "section": "device", "status": "failed",
                        "detail": "no khub916 device session",
                    }));
                    return finish(results, code);
                }
            };
            if let Err(e) = kb.ensure_writes_allowed() {
                results.push(json!({
                    "section": "device", "status": "failed", "detail": format!("{e:#}"),
                }));
                return finish(results, ExitCode::FAILURE);
            }
            if let Err(e) = verify_rollback_device(&snaps["device"], &d) {
                results.push(json!({
                    "section": "device", "status": "failed", "detail": format!("{e:#}"),
                }));
                return finish(results, ExitCode::FAILURE);
            }
            // Keymap args first (macro binds live in keymap slots), then
            // the macro region, then the profile blob. Per-section
            // errors are collected; later sections still attempt.
            if let Some(k) = sections.get("keymap") {
                for a in k["args"].as_array().cloned().unwrap_or_default() {
                    let layer = a["layer"]
                        .as_u64()
                        .and_then(|n| u8::try_from(n).ok())
                        .unwrap_or(u8::MAX);
                    let system = a["system"]
                        .as_u64()
                        .and_then(|n| u8::try_from(n).ok())
                        .unwrap_or(u8::MAX);
                    let values: Vec<u32> = a["values"]
                        .as_array()
                        .map(|v| {
                            v.iter()
                                .filter_map(|x| x.as_u64().map(|n| n as u32))
                                .collect()
                        })
                        .unwrap_or_default();
                    let r = kb.write_keymap_rmw(layer, system, |cur| {
                        if cur.len() != values.len() {
                            bail!(
                                "keymap snapshot has {} values, device table has {} — refusing whole-table restore",
                                values.len(),
                                cur.len()
                            );
                        }
                        *cur = values.clone();
                        Ok(())
                    });
                    match r {
                        Ok(o) if o.verified => results.push(json!({
                            "section":"keymap","status":"rolled_back",
                            "detail":format!("layer {layer} system {system}"),
                        })),
                        Ok(_) => results.push(json!({"section":"keymap","status":"failed","detail":"read-back mismatch"})),
                        Err(e) => results.push(json!({"section":"keymap","status":"failed","detail":format!("{e:#}")})),
                    }
                }
            }
            if let Some(m) = sections.get("macros") {
                let region = unhex(m["region"].as_str().unwrap_or("")).unwrap_or_default();
                match kb.write_macro_region(&region) {
                    Ok(o) if o.verified => {
                        let binds = m["binds"].as_array().cloned().unwrap_or_default();
                        for b in &binds {
                            let layer = b["layer"].as_u64().and_then(|n| u8::try_from(n).ok()).unwrap_or(u8::MAX);
                            let system = b["system"].as_u64().and_then(|n| u8::try_from(n).ok()).unwrap_or(u8::MAX);
                            let key = b["key"].as_u64().unwrap_or(u64::MAX) as usize;
                            let old = b["value"].as_u64().unwrap_or(0) as u32;
                            let r = kb.write_keymap_rmw(layer, system, |cur| {
                                if key >= cur.len() {
                                    bail!("bind slot {key} out of range during rollback");
                                }
                                cur[key] = old;
                                Ok(())
                            });
                            match r {
                                Ok(o) if o.verified => results.push(json!({"section":"macros","status":"rolled_back","detail":format!("bind layer {layer} system {system} key {key}")})),
                                Ok(_) => results.push(json!({"section":"macros","status":"failed","detail":"bind read-back mismatch"})),
                                Err(e) => results.push(json!({"section":"macros","status":"failed","detail":format!("{e:#}")})),
                            }
                        }
                        if binds.is_empty() {
                            results.push(json!({"section":"macros","status":"rolled_back","detail":"region restored"}));
                        }
                    }
                    Ok(_) => results.push(json!({"section":"macros","status":"failed","detail":"region read-back mismatch"})),
                    Err(e) => results.push(
                        json!({"section":"macros","status":"failed","detail":format!("{e:#}")}),
                    ),
                }
            }
            if let Some(s) = sections.get("settings") {
                let raw = unhex(s["raw"].as_str().unwrap_or("")).unwrap_or_default();
                match kb.write_profile(&raw) {
                    Ok(o) if o.verified => results.push(json!({
                        "section":"settings","status":"rolled_back","detail":"profile blob",
                    })),
                    Ok(_) => results.push(json!({"section":"settings","status":"failed","detail":"profile read-back mismatch"})),
                    Err(e) => results.push(json!({"section":"settings","status":"failed","detail":format!("{e:#}")})),
                }
            }
            if let Some(l) = sections.get("lighting") {
                // Restore cmd 6 → cmd 4 → cmd 10; snapshot already
                // validated whole, so no field can be silently absent.
                let restore = (|| -> Result<()> {
                    let custom: Vec<omg_proto_khub916::Rgb> = l["custom"]
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .map(|c| omg_proto_khub916::Rgb {
                                    r: c["r"]
                                        .as_u64()
                                        .and_then(|n| u8::try_from(n).ok())
                                        .unwrap_or(u8::MAX),
                                    g: c["g"]
                                        .as_u64()
                                        .and_then(|n| u8::try_from(n).ok())
                                        .unwrap_or(u8::MAX),
                                    b: c["b"]
                                        .as_u64()
                                        .and_then(|n| u8::try_from(n).ok())
                                        .unwrap_or(u8::MAX),
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    let o = kb.write_custom_light_colors(&custom)?;
                    if !o.verified {
                        bail!("custom colours read-back mismatch");
                    }
                    let profile = unhex(l["profile"].as_str().unwrap_or(""))?;
                    let o = kb.write_profile(&profile)?;
                    if !o.verified {
                        bail!("profile read-back mismatch");
                    }
                    let blob = unhex(l["light_data"].as_str().unwrap_or(""))?;
                    let o = kb.write_light_data(&blob)?;
                    if !o.verified {
                        bail!("light data read-back mismatch");
                    }
                    Ok(())
                })();
                match restore {
                    Ok(()) => results.push(json!({
                        "section":"lighting","status":"rolled_back","detail":"lighting restored (cmd 6/4/10)",
                    })),
                    Err(e) => results.push(json!({"section":"lighting","status":"failed","detail":format!("{e:#}")})),
                }
            }
        }
        "compx" => {
            let (d, mut m) = match crate::open_mouse(cli)? {
                Some(s) => s,
                None => {
                    results.push(json!({
                        "section": "device", "status": "failed",
                        "detail": "no Compx mouse detected",
                    }));
                    return finish(results, ExitCode::from(2));
                }
            };
            if let Err(e) = verify_rollback_device(&snaps["device"], &d) {
                results.push(json!({
                    "section": "device", "status": "failed", "detail": format!("{e:#}"),
                }));
                return finish(results, ExitCode::FAILURE);
            }
            if let Some(s) = sections.get("settings") {
                let state = &s["state"];
                match crate::profile::mouse_config_from_json(state).and_then(|want| {
                    // Full identity-aware validation BEFORE the first
                    // write (profile import does this; rollback must too,
                    // or an invalid snapshot lands partially then bails).
                    let id = m
                        .identity
                        .ok_or_else(|| anyhow::anyhow!("mouse identity unknown"))?;
                    let problems = crate::profile::mouse_validate(&want, &id);
                    if !problems.is_empty() {
                        bail!("snapshot config invalid: {}", problems.join("; "));
                    }
                    crate::profile::mouse_apply(&mut m, &want)?;
                    crate::profile::mouse_verify(&mut m, &want)
                }) {
                    Ok(problems) if problems.is_empty() => results.push(json!({
                        "section":"settings","status":"rolled_back","detail":"config restored",
                    })),
                    Ok(problems) => results
                        .push(json!({"section":"settings","status":"failed","detail":problems})),
                    Err(e) => results.push(
                        json!({"section":"settings","status":"failed","detail":format!("{e:#}")}),
                    ),
                }
            }
            if let Some(l) = sections.get("lighting") {
                match light_from_snapshot(&l["light"]).and_then(|light| {
                    m.set_light(&light)?;
                    let after = m.read_config()?;
                    if after.light != light {
                        bail!("lighting read-back differs");
                    }
                    Ok(())
                }) {
                    Ok(()) => results.push(json!({
                        "section":"lighting","status":"rolled_back","detail":"light restored",
                    })),
                    Err(e) => results.push(
                        json!({"section":"lighting","status":"failed","detail":format!("{e:#}")}),
                    ),
                }
            }
        }
        _ => unreachable!("protocol validated above"),
    }

    finish(results, ExitCode::SUCCESS)
}

// ── config get ─────────────────────────────────────────────────────────
//
// Read-side of the desired-state loop. The emitted document must pass
// `structural_errors` — `cmd_get` self-checks before printing so a get
// can never hand the user a doc `config validate` would reject.

/// One macro step as a schema `macroStep`: action down/up, the raw
/// usage byte as `0xNN` (kind preserved via the `kind` field so
/// modifier/mouse steps round-trip). `StepKind::Other` has no schema
/// representation — the caller skips the whole entry (§Safety 7: an
/// opaque step must not be rendered as something it isn't).
fn macro_step_json(s: &macro916::MacroStep) -> Option<Value> {
    let kind = match s.kind {
        macro916::StepKind::Key => "key",
        macro916::StepKind::Modifier => "modifier",
        macro916::StepKind::Mouse => "mouse",
        macro916::StepKind::Other(_) => return None,
    };
    let mut step = json!({
        "action": if s.action == 0 { "down" } else { "up" },
        "key": format!("0x{:02X}", s.usage),
        "kind": kind,
    });
    if s.delay_ms > 0 {
        step["delay_ms"] = json!(s.delay_ms);
    }
    Some(step)
}

/// One macro region entry as a schema `macroEntry`, or `None` when any
/// step is `StepKind::Other` (unrepresentable — see macro_step_json).
fn macro_entry_json(index: usize, e: &MacroEntry) -> Option<Value> {
    let steps: Option<Vec<Value>> = e.steps.iter().map(macro_step_json).collect();
    let steps = steps?;
    if steps.is_empty() {
        return None;
    }
    let mut entry = json!({
        "index": index,
        "steps": steps,
    });
    if !e.name.is_empty() {
        entry["name"] = json!(e.name);
    }
    Some(entry)
}

/// khub916 light state (profile decode) as the schema's sparse
/// `lighting` patch object. Only fields inside the schema's ranges are
/// emitted — an out-of-range stored byte is reported on stderr by the
/// caller, never silently clamped or emitted to make an invalid doc.
fn lighting_state_json(ls: &omg_proto_khub916::light::LightState) -> (Value, Vec<&'static str>) {
    let mut obj = serde_json::Map::new();
    let mut skipped = Vec::new();
    obj.insert("mode".into(), json!(ls.mode));
    if ls.speed <= 20 {
        obj.insert("speed".into(), json!(ls.speed));
    } else {
        skipped.push("speed");
    }
    if ls.brightness <= 20 {
        obj.insert("brightness".into(), json!(ls.brightness));
    } else {
        skipped.push("brightness");
    }
    if matches!(ls.color_model, 1 | 2) {
        obj.insert("color_model".into(), json!(ls.color_model));
    } else {
        skipped.push("color_model");
    }
    (Value::Object(obj), skipped)
}

/// `keymap` section for one (layer, system) arg as a `replace` doc —
/// the full live table, values as `0x%08X` strings (the grammar
/// `parse_kb916_key_value` accepts and round-trips exactly).
fn keymap_section_json(layer: u8, system: u8, values: &[u32]) -> Value {
    json!({
        "layer": layer,
        "system": system,
        "mode": "replace",
        "values": values.iter().map(|v| format!("0x{v:08X}")).collect::<Vec<_>>(),
    })
}

/// Build the desired-state doc for the connected khub916 device —
/// shared by `config get` (print) and `config diff` (compare). The
/// result is self-checked through `structural_errors` before return.
fn khub916_current_doc(
    cli: &Cli,
    layer: u8,
    system: u8,
) -> Result<std::result::Result<Value, ExitCode>> {
    kb916_macro::check_keymap_args(layer, system)?;
    let (device, mut kb) = match kb916_session(cli)? {
        Ok(s) => s,
        Err(code) => return Ok(Err(code)),
    };

    let profile = kb.profile()?;
    let mut sections = serde_json::Map::new();

    if let Some(secs) = profile.sleep_seconds() {
        sections.insert("settings".into(), json!({ "sleep_seconds": secs }));
    }
    if let Some(ls) = omg_proto_khub916::light::decode_light_state(&profile) {
        let (lighting, skipped) = lighting_state_json(&ls);
        for f in skipped {
            eprintln!(
                "warning: light.{f} = {} is outside the schema range — field omitted from the doc",
                match f {
                    "speed" => json!(ls.speed).to_string(),
                    "brightness" => json!(ls.brightness).to_string(),
                    _ => json!(ls.color_model).to_string(),
                }
            );
        }
        sections.insert("lighting".into(), lighting);
    }

    let arg = kb916_macro::keymap_arg(layer, system)?;
    let values = kb.key_values(arg)?;
    sections.insert("keymap".into(), keymap_section_json(layer, system, &values));

    let raw = kb.macro_region()?;
    match macro916::parse_macro_region(&raw) {
        Ok(entries) => {
            let mut skipped = Vec::new();
            let arr: Vec<Value> = entries
                .iter()
                .enumerate()
                .filter_map(|(i, e)| match macro_entry_json(i, e) {
                    Some(v) => Some(v),
                    None => {
                        skipped.push(i);
                        None
                    }
                })
                .collect();
            if !skipped.is_empty() {
                eprintln!(
                    "warning: macro entries {skipped:?} contain step kinds the config \
                     format cannot represent — omitted (apply preserves them untouched)"
                );
            }
            if !arr.is_empty() {
                sections.insert("macros".into(), Value::Array(arr));
            }
        }
        Err(e) => {
            eprintln!("warning: macro region did not decode ({e:#}) — macros section omitted");
        }
    }

    let mut doc = json!({
        "schema_version": 1,
        "device": {
            "protocol": "khub916",
            "vid": device.vid,
            "pid": device.pid,
            "usage_page": device.usage_page,
        },
    });
    if let Some(o) = doc.as_object_mut() {
        for (k, v) in sections {
            o.insert(k, v);
        }
    }

    // A get must never emit a doc `config validate` would reject.
    let errs = structural_errors(&doc);
    if !errs.is_empty() {
        bail!("internal: emitted doc failed schema validation: {errs:?}");
    }
    let sem = semantic_errors(&doc)?;
    if !sem.is_empty() {
        eprintln!("warning: emitted doc has semantic notes: {sem:?}");
    }
    Ok(Ok(doc))
}

fn cmd_get(cli: &Cli, layer: u8, system: u8) -> Result<ExitCode> {
    match khub916_current_doc(cli, layer, system)? {
        Ok(doc) => {
            print_json(&doc)?;
            Ok(ExitCode::SUCCESS)
        }
        Err(code) => Ok(code),
    }
}

/// Recursive leaf diff between two JSON values. Objects compare
/// per-key (missing key → diff with `null` on the absent side),
/// arrays compare element-wise by index, scalars compare by value.
/// Returns `{path, doc, device}` entries for every leaf difference.
fn doc_diff(doc: &Value, live: &Value, path: &str, out: &mut Vec<Value>) {
    match (doc, live) {
        (Value::Object(a), Value::Object(b)) => {
            let mut keys: BTreeSet<&String> = a.keys().collect();
            keys.extend(b.keys());
            for k in keys {
                let p = format!("{path}.{k}");
                match (a.get(k), b.get(k)) {
                    (Some(x), Some(y)) => doc_diff(x, y, &p, out),
                    (x, y) => out.push(json!({
                        "path": p,
                        "doc": x.cloned().unwrap_or(Value::Null),
                        "device": y.cloned().unwrap_or(Value::Null),
                    })),
                }
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            for i in 0..a.len().max(b.len()) {
                let p = format!("{path}[{i}]");
                match (a.get(i), b.get(i)) {
                    (Some(x), Some(y)) => doc_diff(x, y, &p, out),
                    (x, y) => out.push(json!({
                        "path": p,
                        "doc": x.cloned().unwrap_or(Value::Null),
                        "device": y.cloned().unwrap_or(Value::Null),
                    })),
                }
            }
        }
        _ => {
            if doc != live {
                out.push(json!({
                    "path": path,
                    "doc": doc,
                    "device": live,
                }));
            }
        }
    }
}

fn cmd_diff(cli: &Cli, file: &PathBuf, layer: u8, system: u8) -> Result<ExitCode> {
    let desired = load_config(file)?;
    let errs = structural_errors(&desired);
    if !errs.is_empty() {
        bail!("{file:?} is not schema-valid: {errs:?}");
    }
    let diffs = match live_diffs(cli, &desired, layer, system)? {
        Ok(d) => d,
        Err(code) => return Ok(code),
    };
    print_json(&Value::Array(diffs.clone()))?;
    if diffs.is_empty() {
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::from(1))
    }
}

/// Leaf diffs between a desired-state doc and the live khub916 doc —
/// shared by `config diff` (prints them) and `config verify` (reports).
/// `device`/`schema_version` are identity, not state, and are excluded.
fn live_diffs(
    cli: &Cli,
    desired: &Value,
    layer: u8,
    system: u8,
) -> Result<std::result::Result<Vec<Value>, ExitCode>> {
    let live = match khub916_current_doc(cli, layer, system)? {
        Ok(d) => d,
        Err(code) => return Ok(Err(code)),
    };
    let strip = |v: &Value| {
        let mut o = v.as_object().cloned().unwrap_or_default();
        o.remove("device");
        o.remove("schema_version");
        Value::Object(o)
    };
    let mut diffs = Vec::new();
    doc_diff(&strip(desired), &strip(&live), "", &mut diffs);
    for d in &mut diffs {
        if let Some(p) = d["path"].as_str() {
            d["path"] = json!(p.trim_start_matches('.'));
        }
    }
    Ok(Ok(diffs))
}

fn cmd_verify(cli: &Cli, file: &PathBuf, layer: u8, system: u8) -> Result<ExitCode> {
    let desired = load_config(file)?;
    let errs = structural_errors(&desired);
    if !errs.is_empty() {
        bail!("{file:?} is not schema-valid: {errs:?}");
    }
    let plan = plan_sections(&desired);
    let not_applied: Vec<&SectionPlan> = plan
        .iter()
        .filter(|s| s.status == SectionStatus::NotApplied)
        .collect();
    let diffs = match live_diffs(cli, &desired, layer, system)? {
        Ok(d) => d,
        Err(code) => return Ok(code),
    };
    let report = json!({
        "file": file.display().to_string(),
        "schema_valid": true,
        "converged": diffs.is_empty(),
        "diffs": diffs,
        "not_applied": not_applied.iter().map(|s| json!({
            "section": s.name,
            "reason": s.detail,
        })).collect::<Vec<_>>(),
    });
    print_json(&report)?;
    if diffs.is_empty() {
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::from(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_macro_step_key_kind_roundtrips() {
        let s = macro916::MacroStep {
            action: 0,
            delay_ms: 12,
            usage: 0x1E,
            kind: macro916::StepKind::Key,
        };
        let v = macro_step_json(&s).unwrap();
        assert_eq!(v["action"], "down");
        assert_eq!(v["key"], "0x1E");
        assert_eq!(v["kind"], "key");
        assert_eq!(v["delay_ms"], 12);
        assert!(structural_errors(&json!({
            "schema_version": 1,
            "device": {"protocol":"khub916","vid":0x2f68,"pid":0x010C,"usage_page":0x01},
            "macros": [{"index":0,"steps":[v]}]
        }))
        .is_empty());
    }

    #[test]
    fn get_macro_step_other_is_unrepresentable() {
        let s = macro916::MacroStep {
            action: 1,
            delay_ms: 0,
            usage: 0x99,
            kind: macro916::StepKind::Other(0x55),
        };
        assert!(macro_step_json(&s).is_none());
    }

    #[test]
    fn get_keymap_replace_is_schema_valid() {
        let values = vec![0u32, 0x00070004, 0xFFFF_FFFF];
        let km = keymap_section_json(2, 1, &values);
        let doc = json!({
            "schema_version": 1,
            "device": {"protocol":"khub916","vid":0x2f68,"pid":0x010C,"usage_page":0x01},
            "keymap": km,
        });
        assert!(structural_errors(&doc).is_empty());
        assert_eq!(doc["keymap"]["values"][1], "0x00070004");
    }

    #[test]
    fn get_lighting_out_of_range_fields_are_dropped() {
        let ls = omg_proto_khub916::light::LightState {
            mode: 3,
            speed: 99,
            brightness: 4,
            color_model: 7,
        };
        let (v, skipped) = lighting_state_json(&ls);
        assert_eq!(v["mode"], 3);
        assert!(v.get("speed").is_none());
        assert_eq!(v["brightness"], 4);
        assert!(v.get("color_model").is_none());
        assert_eq!(skipped, vec!["speed", "color_model"]);
    }

    #[test]
    fn doc_diff_reports_leaf_paths() {
        let doc = json!({"a": 1, "b": {"c": "x", "d": [1, 2]}, "e": null});
        let live = json!({"a": 1, "b": {"c": "y", "d": [1, 3, 4]}, "f": true});
        let mut out = Vec::new();
        doc_diff(&doc, &live, "", &mut out);
        let paths: Vec<&str> = out.iter().filter_map(|d| d["path"].as_str()).collect();
        assert!(paths.contains(&".b.c"));
        assert!(paths.contains(&".b.d[1]"));
        assert!(paths.contains(&".b.d[2]"));
        assert!(paths.contains(&".e"));
        assert!(paths.contains(&".f"));
        assert!(!paths.contains(&".a"));
        // identical docs produce no diffs
        let mut same = Vec::new();
        doc_diff(&doc, &doc, "", &mut same);
        assert!(same.is_empty());
    }

    #[test]
    fn embedded_schema_is_valid_draft_2020_12() {
        // validator_for compiles the schema; reaching here means it parsed.
        let _ = validator();
    }

    #[test]
    fn known_valid_and_invalid_docs() {
        let valid = json!({
            "schema_version": 1,
            "device": {"protocol":"khub916","vid":0x1e7d,"pid":0xf501},
            "settings": {"sleep_seconds": 30},
        });
        // VID/PID may not match a real device — structural check only.
        assert!(
            structural_errors(&valid).is_empty(),
            "{:?}",
            structural_errors(&valid)
        );
        let invalid = json!({
            "schema_version": 1,
            "device": {"protocol":"khub916","vid":0x1e7d,"pid":0xf501},
            "settings": {"sleep_seconds": 30, "bogus": 1},
        });
        assert!(!structural_errors(&invalid).is_empty());
    }

    /// Cross-implementation parity: schemas/fixtures/cases.json is also
    /// exercised by schemas/test_schema.py (python) and
    /// web/scripts/smoke-device-config.ts (AJV). Every entry must agree.
    #[test]
    fn shared_fixtures_match_python_and_web() {
        let fixtures: Value =
            serde_json::from_str(include_str!("../../../schemas/fixtures/cases.json"))
                .expect("fixtures parse");
        for case in fixtures["valid"].as_array().unwrap() {
            let errs = structural_errors(&case["doc"]);
            assert!(
                errs.is_empty(),
                "fixture valid:{} -> {errs:?}",
                case["name"]
            );
        }
        for case in fixtures["invalid"].as_array().unwrap() {
            let errs = structural_errors(&case["doc"]);
            assert!(!errs.is_empty(), "fixture invalid:{} passed", case["name"]);
        }
    }

    #[test]
    fn hex_roundtrip_and_validation() {
        assert_eq!(
            unhex(&hex(&[0x00, 0x5a, 0xa5, 0xff])).unwrap(),
            vec![0, 0x5a, 0xa5, 0xff]
        );
        assert!(unhex("abc").is_err());
        assert!(unhex("zz").is_err());
        assert!(store_path("bad id!", "snapshots.json").is_err());
        assert!(store_path("config-x-1", "snapshots.json").is_ok());
    }

    #[test]
    fn light_snapshot_roundtrip() {
        let l = omg_proto_mouse::Light {
            on: true,
            mode: 3,
            color: omg_proto_mouse::Rgb {
                r: 0x12,
                g: 0x34,
                b: 0x56,
            },
            speed: 5,
            brightness: 7,
        };
        let back = light_from_snapshot(&light_snapshot(&l)).unwrap();
        assert_eq!(back, l);
    }

    #[test]
    fn rollback_device_identity_enforced() {
        let dev = |vid: u16, pid: u16, page: u16| DeviceInfo {
            path: "test".into(),
            vid,
            pid,
            product: None,
            manufacturer: None,
            usage_page: page,
            usage: 0,
            kind: omg_hid::DeviceKind::Khub916Wired,
        };
        // Matching identity passes.
        let snap = json!({"vid":0x1e7d,"pid":0xf501,"usage_page":0x00ff,"vid_pid":"1E7D:F501"});
        assert!(verify_rollback_device(&snap, &dev(0x1e7d, 0xf501, 0x00ff)).is_ok());
        // Wrong PID / usage page / VID all refuse.
        for bad in [
            dev(0x1e7d, 0xf502, 0x00ff),
            dev(0x1e7d, 0xf501, 0x0001),
            dev(0x1234, 0xf501, 0x00ff),
        ] {
            assert!(verify_rollback_device(&snap, &bad).is_err());
        }
        // A snapshot without vid/pid cannot prove its device — refuse.
        let no_id = json!({"vid_pid":"1E7D:F501"});
        assert!(verify_rollback_device(&no_id, &dev(0x1e7d, 0xf501, 0x00ff)).is_err());
        // usage_page absent in the snapshot is tolerated (older writers).
        let no_page = json!({"vid":0x1e7d,"pid":0xf501,"vid_pid":"1E7D:F501"});
        assert!(verify_rollback_device(&no_page, &dev(0x1e7d, 0xf501, 0x0001)).is_ok());
    }

    #[test]
    fn apply_device_must_match_doc_block() {
        let dev = |vid: u16, pid: u16, page: u16| DeviceInfo {
            path: "test".into(),
            vid,
            pid,
            product: None,
            manufacturer: None,
            usage_page: page,
            usage: 0,
            kind: omg_hid::DeviceKind::CompxMouse,
        };
        let want = json!({"protocol":"compx","vid":0x258a,"pid":0x010c});
        assert!(verify_apply_device(&want, &dev(0x258a, 0x010c, 0xff02)).is_ok());
        // Same protocol family, different PID → refuse (wrong mouse).
        assert!(verify_apply_device(&want, &dev(0x258a, 0x010d, 0xff02)).is_err());
        // Doc usage_page enforced when present.
        let want_page = json!({"protocol":"compx","vid":0x258a,"pid":0x010c,"usage_page":0xff02});
        assert!(verify_apply_device(&want_page, &dev(0x258a, 0x010c, 0xff02)).is_ok());
        assert!(verify_apply_device(&want_page, &dev(0x258a, 0x010c, 0x0001)).is_err());
    }

    #[test]
    fn semantic_rejects_duplicate_macro_index() {
        let doc = json!({
            "schema_version": 1,
            "device": {"protocol":"khub916","vid":0x1e7d,"pid":0xf501},
            "macros": [
                {"index": 0, "steps": [{"action":"press","key":"KeyA"}]},
                {"index": 0, "steps": [{"action":"press","key":"KeyB"}]},
            ],
        });
        let errs = semantic_errors(&doc).unwrap();
        assert!(
            errs.iter().any(|e| e.contains("duplicate index 0")),
            "{errs:?}"
        );
        // "next" appends cannot collide with each other.
        let doc2 = json!({
            "schema_version": 1,
            "device": {"protocol":"khub916","vid":0x1e7d,"pid":0xf501},
            "macros": [
                {"index": "next", "steps": [{"action":"press","key":"KeyA"}]},
                {"index": "next", "steps": [{"action":"press","key":"KeyB"}]},
            ],
        });
        assert!(semantic_errors(&doc2).unwrap().is_empty());
    }

    #[test]
    fn overall_status_rolls_up_honestly() {
        let row = |s: &str| json!({"status": s});
        // Nothing written at all → not_applied, never "applied".
        assert_eq!(
            overall_status(&[row("not_applied"), row("not_applied")]),
            "not_applied"
        );
        // Verified write + not-applied sections → partial, not applied.
        assert_eq!(
            overall_status(&[row("applied_verified"), row("not_applied")]),
            "partial"
        );
        assert_eq!(overall_status(&[row("applied_verified")]), "applied");
        // Unverified write must not report success.
        assert_eq!(
            overall_status(&[row("applied_unverified")]),
            "applied_unverified"
        );
        assert_eq!(
            overall_status(&[row("applied_verified"), row("applied_unverified")]),
            "applied_unverified"
        );
        // Failure + some applied → partial; failure only → failed.
        assert_eq!(
            overall_status(&[row("applied_verified"), row("failed")]),
            "partial"
        );
        assert_eq!(overall_status(&[row("failed")]), "failed");
        // Unverified write also counts toward "applied" for partiality.
        assert_eq!(
            overall_status(&[row("applied_unverified"), row("failed")]),
            "partial"
        );
    }

    /// Shared semantic fixtures — the same cases the web smoke test runs
    /// against `configSemanticErrors`, so both implementations must agree.
    #[test]
    fn shared_semantic_fixtures() {
        let text = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../schemas/fixtures/semantic-cases.json"
        ))
        .expect("semantic fixtures readable");
        let cases: Value = serde_json::from_str(&text).unwrap();
        for case in cases["cases"].as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            let errs = semantic_errors(&case["doc"]).unwrap();
            let joined = errs.join("\n");
            if case["expect_ok"].as_bool().unwrap() {
                assert!(errs.is_empty(), "{name}: unexpected errors: {joined}");
            } else {
                for want in case["expect_errors"].as_array().unwrap() {
                    let want = want.as_str().unwrap();
                    assert!(
                        joined.contains(want),
                        "{name}: missing '{want}' in: {joined}"
                    );
                }
            }
        }
    }

    /// Shared capability-gate fixtures — khub916 cases pinned identically
    /// for `planConfigSections` in the web smoke test.
    #[test]
    fn shared_plan_fixtures() {
        let text = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../schemas/fixtures/plan-cases.json"
        ))
        .expect("plan fixtures readable");
        let cases: Value = serde_json::from_str(&text).unwrap();
        for case in cases["cases"].as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            let plans = plan_sections(&case["doc"]);
            let got: BTreeMap<&str, &str> = plans
                .iter()
                .map(|p| {
                    (
                        p.name,
                        match p.status {
                            SectionStatus::ApplyPlanned => "planned",
                            SectionStatus::NotApplied => "not_applied",
                        },
                    )
                })
                .collect();
            for (section, want) in case["expect"].as_object().unwrap() {
                let want = want.as_str().unwrap();
                assert_eq!(
                    got.get(section.as_str()).copied(),
                    Some(want),
                    "{name}: section {section} expected {want}, plans: {plans:?}"
                );
            }
        }
    }

    #[test]
    fn plan_hash_binds_doc_device_and_plan() {
        let dev = |vid: u16, pid: u16, page: u16| DeviceInfo {
            path: "test".into(),
            vid,
            pid,
            product: None,
            manufacturer: None,
            usage_page: page,
            usage: 0,
            kind: omg_hid::DeviceKind::Khub916Wired,
        };
        let doc = json!({
            "schema_version": 1,
            "device": {"protocol":"khub916","vid":0x1e7d,"pid":0xf501},
            "settings": {"sleep_seconds": 30},
        });
        let plan = plan_sections(&doc);
        let h1 = plan_hash(&doc, &dev(0x1e7d, 0xf501, 0), &plan);
        // Deterministic for identical inputs.
        assert_eq!(h1, plan_hash(&doc, &dev(0x1e7d, 0xf501, 0), &plan));
        assert_eq!(h1.len(), 64);
        // Any change to doc, device or plan changes the hash.
        let doc2 = json!({
            "schema_version": 1,
            "device": {"protocol":"khub916","vid":0x1e7d,"pid":0xf501},
            "settings": {"sleep_seconds": 60},
        });
        assert_ne!(
            h1,
            plan_hash(&doc2, &dev(0x1e7d, 0xf501, 0), &plan_sections(&doc2))
        );
        assert_ne!(h1, plan_hash(&doc, &dev(0x1e7d, 0xf502, 0), &plan));
        assert_ne!(h1, plan_hash(&doc, &dev(0x1e7d, 0xf502, 0), &plan));
        // Identical twin at a different HID path => different hash.
        let mut twin = dev(0x1e7d, 0xf501, 0);
        twin.path = "other-instance".into();
        assert_ne!(h1, plan_hash(&doc, &twin, &plan));
        assert_ne!(h1, plan_hash(&doc, &dev(0x1e7d, 0xf501, 1), &plan));
    }

    #[test]
    fn unhex_is_ascii_safe() {
        assert_eq!(unhex("5aa5").unwrap(), vec![0x5a, 0xa5]);
        // Even byte length, multi-byte chars: slicing would panic.
        for bad in ["éé", "aé", "zz", "abc"] {
            assert!(unhex(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn store_path_rejects_bad_ids_and_json_roundtrips() {
        // Rollback ids come from filenames — traversal must be impossible.
        for bad in ["", "../x", "a/b", "a\\b", "id;rm", " spaced "] {
            assert!(store_path(bad, "snapshots.json").is_err(), "id {bad:?}");
        }
        assert!(store_path("config-2026-01-01-0000-abcd", "snapshots.json").is_ok());
        // The durable-write primitive the pre-write snapshot relies on.
        let dir = std::env::temp_dir().join(format!(
            "omg-config-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = dir.join("x.snapshots.json");
        save_store_json(&path, &json!({"sections":{"keymap":"aa"}})).unwrap();
        let back: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(back["sections"]["keymap"], "aa");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn macro_apply_and_snapshot_abort_on_malformed_region_before_writes() {
        // §Safety 6 mock-Link apply path: a garbled (non-empty, malformed)
        // macro region must abort both the pre-write snapshot phase and
        // the macros lowering itself with zero write packets — never be
        // treated as "no macros" and rebuilt over.
        use std::cell::RefCell;
        use std::rc::Rc;

        #[derive(Default)]
        struct Shared {
            feature_writes: Vec<Vec<u8>>,
        }
        struct Mock {
            shared: Rc<RefCell<Shared>>,
        }
        impl omg_hid::Link for Mock {
            fn write(&mut self, _id: u8, _data: &[u8]) -> Result<()> {
                Ok(())
            }
            fn read(&mut self, _t: std::time::Duration) -> Result<Option<Vec<u8>>> {
                Ok(None)
            }
            fn feature_exchange(
                &mut self,
                _id: u8,
                payload: &[u8],
                _t: std::time::Duration,
            ) -> Result<Option<Vec<u8>>> {
                let mut resp = payload[..7].to_vec();
                match payload[0] {
                    // macro region (133): header claims r=4, body len 10,
                    // but the name is invalid UTF-8.
                    133 => {
                        let mut region = vec![0u8; 512];
                        region[0..4].copy_from_slice(&[4, 0, 10, 0]);
                        region[4] = 1;
                        region[5] = 0xFF;
                        resp.extend_from_slice(&region);
                    }
                    cmd => bail!("mock: unexpected cmd {cmd}"),
                }
                Ok(Some(resp))
            }
            fn feature_write(&mut self, _id: u8, payload: &[u8]) -> Result<()> {
                self.shared
                    .borrow_mut()
                    .feature_writes
                    .push(payload.to_vec());
                Ok(())
            }
        }

        let shared = Rc::new(RefCell::new(Shared::default()));
        let mut kb = omg_proto_khub916::Khub916::new(
            Box::new(Mock {
                shared: shared.clone(),
            }),
            6,
        );
        let macros = vec![json!({
            "index": "next",
            "name": "x",
            "steps": [{"action": "down", "delay_ms": 0, "key": "0x04", "kind": "key"}],
        })];
        assert!(snap_khub_macros(&mut kb, &macros).is_err());
        assert!(apply_khub_macros(&mut kb, &macros).is_err());
        assert!(
            shared.borrow().feature_writes.is_empty(),
            "no write packet may be sent on a malformed macro base"
        );
    }

    /// The embedded schema must be byte-identical to the repo artifact —
    /// `include_str!` makes drift impossible at compile time, but assert
    /// anyway so a stale binary can't silently diverge in tests.
    #[test]
    fn embedded_schema_matches_repo_file() {
        let on_disk = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../schemas/device-config.schema.json"
        ))
        .expect("repo schema readable");
        assert_eq!(DEVICE_CONFIG_SCHEMA, on_disk);
    }

    #[test]
    fn rollback_snapshot_validation_collects_every_error() {
        // Unknown section + wrong kind + missing args + corrupt hex
        // are all reported together, before any write — none skipped.
        let snaps = json!({
            "device": {"protocol": "khub916", "vid": 0x258a, "pid": 0x010c},
            "sections": {
                "bogus": {"kind": "whatever"},
                "keymap": {"kind": "wrong-kind"},
                "macros": {"kind": "khub916-macros", "region": "zz"},
                "settings": {"kind": "khub916-profile", "raw": "00"},
                "lighting": {"kind": "khub916-lighting"}
            }
        });
        let errs = validate_rollback_snapshot(&snaps);
        let joined = errs.join("\n");
        assert!(joined.contains("unknown section 'bogus'"), "{joined}");
        assert!(joined.contains("kind 'wrong-kind'"), "{joined}");
        assert!(joined.contains("macros.region"), "{joined}");
        assert!(joined.contains("macros.binds"), "{joined}");
        assert!(joined.contains("settings.raw"), "{joined}");
        assert!(joined.contains("lighting.profile"), "{joined}");
        assert!(joined.contains("lighting.custom"), "{joined}");
        assert!(errs.len() >= 7, "{errs:?}");
    }

    #[test]
    fn rollback_snapshot_validation_empty_and_unknown_protocol() {
        let empty = json!({
            "device": {"protocol": "khub916", "vid": 1, "pid": 2},
            "sections": {}
        });
        assert!(validate_rollback_snapshot(&empty)
            .iter()
            .any(|e| e.contains("nothing to restore")));
        let unknown = json!({
            "device": {"protocol": "nope", "vid": 1, "pid": 2},
            "sections": {"settings": {"kind": "x"}}
        });
        assert!(validate_rollback_snapshot(&unknown)
            .iter()
            .any(|e| e.contains("unknown rollback protocol")));
        let no_id = json!({
            "device": {"protocol": "compx"},
            "sections": {"lighting": {"kind": "compx-lighting", "light": {}}}
        });
        let errs = validate_rollback_snapshot(&no_id);
        assert!(
            errs.iter().any(|e| e.contains("no device identity")),
            "{errs:?}"
        );
        assert!(
            errs.iter().any(|e| e.contains("lighting.light")),
            "{errs:?}"
        );
    }

    #[test]
    fn rollback_snapshot_validation_accepts_well_formed() {
        let mut profile = vec![0u8; 128];
        profile[126] = 0x5A;
        profile[127] = 0xA5;
        let snaps = json!({
            "device": {"protocol": "khub916", "vid": 0x258a, "pid": 0x010c},
            "sections": {
                "settings": {"kind": "khub916-profile", "raw": hex(&profile)},
                "keymap": {"kind": "khub916-keymap", "args": [
                    {"layer": 0, "system": 0, "values": [1, 2, 3]}
                ]}
            }
        });
        assert_eq!(validate_rollback_snapshot(&snaps), Vec::<String>::new());
        // Strict light snapshot: missing fields are errors, not defaults.
        assert!(light_from_snapshot(&json!({"on": true})).is_err());
    }

    #[test]
    fn rollback_snapshot_truncation_rejected() {
        // compx lighting brightness 200 fits u8 but is semantically bad.
        let light = json!({"on": true, "mode_id": 1, "color": "#010203",
                           "speed": 1, "brightness": 200});
        assert!(light_from_snapshot(&light).is_err());
        let light = json!({"on": true, "mode_id": 7, "color": "#010203",
                           "speed": 1, "brightness": 1});
        assert!(light_from_snapshot(&light).is_err());
    }
}
