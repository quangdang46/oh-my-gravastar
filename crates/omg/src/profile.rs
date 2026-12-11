//! Unified profile export/import (F7, docs/plan.md §3).
//!
//! Schema v1:
//!
//! ```json
//! {
//!   "schema": 1,
//!   "exported_at": "2026-11-24T12:00:00Z",
//!   "host": "…",
//!   "devices": [
//!     {
//!       "protocol": "khub916" | "he-v2" | "compx" | "sparkplayjoy",
//!       "vid": 9610, "pid": 268, "usage_page": 65280, "usage": 0,
//!       "model": "…",
//!       "profiles": [{ "name": "current", "state": { … } }],
//!       "note" | "error": "…"   // optional
//!     }
//!   ]
//! }
//! ```
//!
//! Per-device `state` is protocol-specific and captures every readable
//! setting (see the `*_state` functions). Writes on import go through each
//! proto crate's setters with read-back verification. khub916 wired
//! entries import section-by-section (see [`khub916_plan`]); the wireless
//! and screen interfaces and sparkplayjoy are never written.

use std::path::Path;

use anyhow::{anyhow, bail, Result};
use omg_hid::DeviceKind;
use omg_proto_he as he;
use omg_proto_khub916 as khub;
use omg_proto_mouse as pm;
use omg_proto_sparkplayjoy as spj;
use serde_json::{json, Map, Value};

pub const SCHEMA_VERSION: u32 = 1;

/// Human-readable reason khub916 wireless entries are never written on
/// import: the 916_wireLess transport has no live hardware verification
/// and is not exposed for normal use.
pub const KHUB916_WIRELESS_WRITE_SKIP: &str =
    "khub916 wireless profile import is unsupported (916_wireLess transport is hardware-unverified); connect the wired interface";

/// Human-readable reason khub916 screen entries are never written.
pub const KHUB916_SCREEN_WRITE_SKIP: &str =
    "khub916 screen interface is write-only; nothing to apply";

/// SparkPlayJoy has no write path at all (read-only protocol).
pub const SPARK_WRITE_SKIP: &str = "sparkplayjoy protocol is read-only; nothing to apply";

// ── Protocol naming / matching ─────────────────────────────────────────

/// Stable protocol id used in profile files.
pub fn protocol_of(kind: DeviceKind) -> &'static str {
    match kind {
        DeviceKind::HeKeyboardV2 => "he-v2",
        DeviceKind::SparkPlayJoy => "sparkplayjoy",
        DeviceKind::CompxMouse => "compx",
        DeviceKind::Khub916Wired | DeviceKind::Khub916Wireless => "khub916",
        DeviceKind::Khub916Screen => "khub916-screen",
    }
}

/// Device kinds a profile-file `protocol` string may match.
pub fn kinds_for_protocol(protocol: &str) -> Vec<DeviceKind> {
    match protocol {
        "he-v2" => vec![DeviceKind::HeKeyboardV2],
        "compx" => vec![DeviceKind::CompxMouse],
        "sparkplayjoy" => vec![DeviceKind::SparkPlayJoy],
        "khub916" => vec![DeviceKind::Khub916Wired, DeviceKind::Khub916Wireless],
        "khub916-screen" => vec![DeviceKind::Khub916Screen],
        _ => vec![],
    }
}

/// Does a connected device match a profile-file device entry?
/// Matches protocol family + VID + PID + usage page (when the file has one).
pub fn device_matches_entry(
    kind: DeviceKind,
    vid: u16,
    pid: u16,
    usage_page: u16,
    entry: &Value,
) -> bool {
    let Some(kinds) = entry
        .get("protocol")
        .and_then(Value::as_str)
        .map(kinds_for_protocol)
    else {
        return false;
    };
    if !kinds.contains(&kind) {
        return false;
    }
    let eq = |key: &str, v: u64| entry.get(key).and_then(Value::as_u64) == Some(v);
    if !eq("vid", vid as u64) || !eq("pid", pid as u64) {
        return false;
    }
    match entry.get("usage_page").and_then(Value::as_u64) {
        Some(page) => page == usage_page as u64,
        None => true,
    }
}

// ── File load / validate ───────────────────────────────────────────────

/// Read and validate a profile file. `schema` must be exactly 1.
pub fn load_profile(path: &Path) -> Result<Value> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| anyhow!("cannot read {}: {e}", path.display()))?;
    let v: Value = serde_json::from_str(&text)
        .map_err(|e| anyhow!("{}: invalid JSON: {e}", path.display()))?;
    validate_profile(&v)?;
    Ok(v)
}

/// Schema checks shared by load and tests.
pub fn validate_profile(v: &Value) -> Result<()> {
    let schema = v
        .get("schema")
        .and_then(Value::as_u64)
        .ok_or_else(|| anyhow!("profile file: missing integer \"schema\""))?;
    if schema != SCHEMA_VERSION as u64 {
        bail!(
            "profile file: unsupported schema {schema} (this omg understands schema {SCHEMA_VERSION})"
        );
    }
    let devices = v
        .get("devices")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("profile file: missing \"devices\" array"))?;
    if devices.is_empty() {
        bail!("profile file: \"devices\" is empty");
    }
    for (i, d) in devices.iter().enumerate() {
        let protocol = d
            .get("protocol")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("devices[{i}]: missing \"protocol\" string"))?;
        if kinds_for_protocol(protocol).is_empty() {
            bail!("devices[{i}]: unknown protocol '{protocol}'");
        }
        for key in ["vid", "pid"] {
            let n = d
                .get(key)
                .and_then(Value::as_u64)
                .ok_or_else(|| anyhow!("devices[{i}]: missing integer '{key}'"))?;
            if n > 0xFFFF {
                bail!("devices[{i}]: '{key}' {n} out of range");
            }
        }
        if let Some(page) = d.get("usage_page") {
            let n = page
                .as_u64()
                .ok_or_else(|| anyhow!("devices[{i}]: 'usage_page' must be an integer"))?;
            if n > 0xFFFF {
                bail!("devices[{i}]: 'usage_page' {n} out of range");
            }
        }
        match d.get("profiles") {
            None | Some(Value::Null) => {}
            Some(Value::Array(ps)) => {
                for (j, p) in ps.iter().enumerate() {
                    if p.get("state").map(|s| s.is_object()) != Some(true) {
                        bail!("devices[{i}].profiles[{j}]: missing object \"state\"");
                    }
                }
            }
            _ => bail!("devices[{i}]: 'profiles' must be an array"),
        }
    }
    Ok(())
}

// ── Small JSON helpers ─────────────────────────────────────────────────

fn u64_at(v: &Value, key: &str) -> Result<u64> {
    v.get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| anyhow!("missing or non-integer field '{key}'"))
}

/// Narrow a JSON integer field with `try_into` — never `as`, which wraps
/// silently (brightness 265 -> 9) and then passes post-cast validation,
/// so the wrapped write even read-back "verifies" against the wrapped
/// want. The error names the field and the offending value.
pub(crate) fn num_at<T>(v: &Value, key: &str) -> Result<T>
where
    T: TryFrom<u64>,
{
    let n = u64_at(v, key)?;
    T::try_from(n).map_err(|_| anyhow!("field '{key}' value {n} out of range"))
}

pub(crate) fn u8_at(v: &Value, key: &str) -> Result<u8> {
    num_at(v, key)
}
pub(crate) fn u16_at(v: &Value, key: &str) -> Result<u16> {
    num_at(v, key)
}
pub(crate) fn u32_at(v: &Value, key: &str) -> Result<u32> {
    num_at(v, key)
}
pub(crate) fn usize_at(v: &Value, key: &str) -> Result<usize> {
    num_at(v, key)
}

/// Narrow an already-extracted JSON integer (array entries, bare values).
pub(crate) fn narrow<T>(n: u64, what: &str) -> Result<T>
where
    T: TryFrom<u64>,
{
    T::try_from(n).map_err(|_| anyhow!("{what} value {n} out of range"))
}

fn f64_at(v: &Value, key: &str) -> Result<f64> {
    v.get(key)
        .and_then(Value::as_f64)
        .ok_or_else(|| anyhow!("missing or non-number field '{key}'"))
}

fn bool_at(v: &Value, key: &str) -> Result<bool> {
    v.get(key)
        .and_then(Value::as_bool)
        .ok_or_else(|| anyhow!("missing or non-bool field '{key}'"))
}

fn arr_at<'a>(v: &'a Value, key: &str) -> Result<&'a Vec<Value>> {
    v.get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("missing or non-array field '{key}'"))
}

/// Wrap one export read: `Ok` serialises, `Err` becomes `{"error": "…"}`
/// so one failed section does not hide the rest of the backup.
fn sec<T: serde::Serialize>(r: Result<T>) -> Value {
    match r {
        Ok(v) => serde_json::to_value(v).unwrap_or(Value::Null),
        Err(e) => json!({ "error": format!("{e:#}") }),
    }
}

fn hex_bytes(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn hex_u32(v: u32) -> String {
    format!("0x{v:08X}")
}

// ── UTC timestamp / host ───────────────────────────────────────────────

/// `YYYY-MM-DDTHH:MM:SSZ` in UTC, computed without extra dependencies.
pub fn utc_now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // civil-from-days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if mo <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{mo:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// Compact timestamp for backup directory names: `YYYYMMDDTHHMMSSZ`.
pub fn utc_stamp() -> String {
    utc_now().replace(['-', ':'], "")
}

/// Best-effort host name for the export header. HOSTNAME is often a
/// non-exported shell variable, so fall back to the `hostname` command.
pub fn host_name() -> String {
    if let Ok(h) = std::env::var("HOSTNAME").or_else(|_| std::env::var("COMPUTERNAME")) {
        if !h.is_empty() {
            return h;
        }
    }
    std::process::Command::new("hostname")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string())
}

// ── Export: per-protocol state capture ─────────────────────────────────

/// HE keyboard v2: identity, profiles, polling, OS, lighting (all zones +
/// palettes), geometry, keymap (layers 0-3) and per-key performance for
/// every physical slot.
pub fn he_state(kb: &mut he::HeKeyboard) -> Result<Value> {
    let mut st = Map::new();

    st.insert(
        "info".into(),
        sec(kb.info().map(|i| {
            json!({
                "firmware": i.firmware,
                "pcb": i.pcb,
                "build_time": i.build_time,
                "protocol": i.protocol,
                "board_id": format!("0x{:08X}", i.board_id),
            })
        })),
    );
    st.insert(
        "profile".into(),
        sec((|| {
            Ok(json!({
                "count": kb.profile_count()?,
                "active": kb.profile()?,
            }))
        })()),
    );
    st.insert(
        "polling".into(),
        sec((|| {
            let current = kb.report_rate()?;
            let supported = kb.report_rates()?;
            Ok(json!({
                "current": current,
                "current_hz": rate_hz(current),
                "supported_ids": supported,
                "supported_hz": supported.iter().map(|&i| rate_hz(i)).collect::<Vec<_>>(),
            }))
        })()),
    );
    st.insert(
        "os".into(),
        sec(kb
            .system()
            .map(|v| json!({ "os": if v == 0 { "windows" } else { "macos" }, "os_id": v }))),
    );
    st.insert("rt_precision_mm".into(), sec(kb.rt_precision()));
    st.insert("lighting_sleep_minutes".into(), sec(kb.lighting_sleep()));

    let areas = match kb.lighting_areas() {
        Ok(a) => a,
        Err(e) => {
            st.insert(
                "lighting_areas".into(),
                json!({ "error": format!("{e:#}") }),
            );
            st.insert("lighting".into(), Value::Null);
            // Geometry/perf still work without the zone list.
            let slots = match kb.key_slots() {
                Ok(s) => s,
                Err(e2) => {
                    st.insert("key_slots".into(), json!({ "error": format!("{e2:#}") }));
                    st.insert("keymap".into(), Value::Null);
                    st.insert("perf".into(), Value::Null);
                    return Ok(Value::Object(st));
                }
            };
            return he_geometry_state(kb, &mut st, &slots);
        }
    };
    let mut lighting = Vec::new();
    for a in &areas {
        let base = sec(kb.lighting(a.index).map(|l| light_json(&l)));
        let palette = sec(kb
            .palette(a.index)
            .map(|p| p.iter().map(rgb_hex).collect::<Vec<_>>()));
        lighting.push(
            json!({ "area": a.index, "effects": a.count, "lighting": base, "palette": palette }),
        );
    }
    st.insert(
        "lighting_areas".into(),
        json!(areas
            .iter()
            .map(|a| json!({"index": a.index, "effects": a.count}))
            .collect::<Vec<_>>()),
    );
    st.insert("lighting".into(), Value::Array(lighting));

    // Geometry + keymap. Rows come from the slot table; layers 0-3 are read
    // (the vendor layout has four layers; out-of-range layers error inline).
    let slots = match kb.key_slots() {
        Ok(s) => s,
        Err(e) => {
            st.insert("key_slots".into(), json!({ "error": format!("{e:#}") }));
            st.insert("keymap".into(), Value::Null);
            st.insert("perf".into(), Value::Null);
            return Ok(Value::Object(st));
        }
    };
    he_geometry_state(kb, &mut st, &slots)
}

/// Shared tail of [`he_state`]: key slots, keymap layers and per-key perf.
fn he_geometry_state(
    kb: &mut he::HeKeyboard,
    st: &mut Map<String, Value>,
    slots: &[he::KeySlot],
) -> Result<Value> {
    st.insert(
        "key_slots".into(),
        json!(slots
            .iter()
            .map(|s| {
                let (w, h, _) = omg_model::key_size(s.size);
                json!({
                    "row": s.row, "col": s.col, "x": s.x, "y": s.y,
                    "size": s.size, "w": w, "h": h,
                })
            })
            .collect::<Vec<_>>()),
    );

    let mut rows: Vec<u8> = slots.iter().map(|s| s.row).collect();
    rows.sort_unstable();
    rows.dedup();
    let mut keymap = Vec::new();
    for layer in 0..4u8 {
        for &row in &rows {
            match kb.key_codes(layer, row) {
                Ok(codes) => keymap.push(json!({
                    "layer": layer, "row": row,
                    "codes": codes.iter().map(|&c| json!(c)).collect::<Vec<_>>(),
                })),
                Err(e) => keymap.push(json!({
                    "layer": layer, "row": row, "error": format!("{e:#}"),
                })),
            }
        }
    }
    st.insert("keymap".into(), Value::Array(keymap));

    // Per-key performance for every physical slot — the point of a backup.
    let mut perf = Vec::with_capacity(slots.len());
    for s in slots {
        match kb.key_perf(s.row, s.col) {
            Ok(p) => perf.push(json!({
                "row": s.row, "col": s.col,
                "perf": perf_json(&p),
            })),
            Err(e) => perf.push(json!({
                "row": s.row, "col": s.col, "error": format!("{e:#}"),
            })),
        }
    }
    st.insert("perf".into(), Value::Array(perf));
    Ok(Value::Object(std::mem::take(st)))
}

pub(crate) fn rate_hz(id: u8) -> u32 {
    match id {
        0 => 8000,
        1 => 4000,
        2 => 2000,
        3 => 1000,
        4 => 500,
        5 => 250,
        6 => 125,
        _ => 0,
    }
}

pub(crate) fn perf_json(p: &he::KeyPerf) -> Value {
    json!({
        "mode": if p.mode == he::MODE_RAPID { "rt" } else { "fixed" },
        "mode_id": p.mode,
        "normal_press": p.normal_press,
        "normal_release": p.normal_release,
        "rt_first_touch": p.rt_first_touch,
        "rt_press": p.rt_press,
        "rt_release": p.rt_release,
        "press_deadzone": p.press_deadzone,
        "release_deadzone": p.release_deadzone,
        "axis": p.axis,
        "calibrate": p.calibrate,
        "axis_v2_id": p.axis_v2_id,
        "axis_range_max": p.axis_range_max,
        "axis_coefficient": p.axis_coefficient,
        "max_travel_mm": omg_model::max_travel(p.axis_v2_id),
    })
}

pub(crate) fn light_json(l: &he::LightingBase) -> Value {
    json!({
        "on": l.on,
        "mode": l.mode,
        "brightness": l.brightness,
        "speed": l.speed,
        "direction": if l.direction == 0 { "fwd" } else { "back" },
        "direction_id": l.direction,
        "color_index": l.color_index,
    })
}

pub(crate) fn rgb_hex(c: &he::Rgb) -> String {
    format!("#{:02X}{:02X}{:02X}", c.r, c.g, c.b)
}

/// Compx mouse: identity, full decoded flash config, battery, firmware.
pub fn mouse_state(m: &mut pm::CompxMouse) -> Result<Value> {
    let identity = sec(m.identify());
    // identify() also caches the sensor for clamping; config does not need it.
    let config = m.read_config()?;
    let battery = sec(m.battery());
    let firmware = sec(m
        .firmware()
        .map(|(mouse, dongle)| json!({ "mouse": mouse, "receiver": dongle })));
    Ok(json!({
        "identity": identity,
        "config": serde_json::to_value(&config)?,
        "battery": battery,
        "firmware": firmware,
    }))
}

/// khub916 wired: device info, all 8 keymap args, profile blob, power,
/// per-key light colours; `--full` adds the light-data, macro and
/// adv-key history blobs (the sections whole-profile import restores).
pub fn khub916_state(kb: &mut khub::Khub916, full: bool) -> Result<Value> {
    let mut st = Map::new();
    st.insert("device_info".into(), sec(kb.device_info()));

    let mut keymap = Map::new();
    for arg in 0..8u8 {
        keymap.insert(
            arg.to_string(),
            sec(kb
                .key_values(arg)
                .map(|vs| vs.iter().map(|&v| hex_u32(v)).collect::<Vec<_>>())),
        );
    }
    st.insert("keymap".into(), Value::Object(keymap));

    st.insert(
        "profile".into(),
        sec(kb.profile().map(|p| {
            json!({
                "bytes": p.raw.len(),
                "light_mode": p.light_mode(),
                "sleep_seconds": p.sleep_seconds(),
                "hex": hex_bytes(&p.raw),
            })
        })),
    );
    st.insert("power".into(), sec(kb.power()));
    st.insert("light_colors".into(), sec(kb.custom_light_colors()));
    if full {
        st.insert(
            "light_data_hex".into(),
            sec(kb.light_color_data().map(|b| hex_bytes(&b))),
        );
        st.insert(
            "macro_hex".into(),
            sec(kb.macro_region().map(|b| hex_bytes(&b))),
        );
        // Adv history: double-read agreement before the blob is trusted
        // as a backup/import section (cmd 146 returns unrelated firmware
        // pages for ~60 s after a cmd-18 write — see kb916_adv.rs).
        st.insert(
            "adv_history_hex".into(),
            sec((|| {
                let first = kb.adv_key_config()?;
                let a = khub::advkey::validate_blob_base(&first)?;
                let second = kb.adv_key_config()?;
                let b = khub::advkey::validate_blob_base(&second)?;
                if a != b {
                    bail!(
                        "khub916 adv-key history read disagreed with itself on re-read — \
                         refusing to export an untrustworthy blob"
                    );
                }
                Ok(hex_bytes(&a))
            })()),
        );
    }
    Ok(Value::Object(st))
}

/// SparkPlayJoy 6x21: sync (serial redacted — privacy rule), scale,
/// default map and the active Fn0 map. Read-only protocol; live travel is
/// deliberately not part of a profile.
pub fn spark_state(sp: &mut spj::SparkPlayJoy) -> Result<Value> {
    let sync = sec(sp.sync().map(|s| {
        json!({
            "board_id": format!("0x{:08X}", s.board_id),
            "platform": s.platform,
            "app_version": s.app_version,
            "build_label": s.build_label,
            "serial": "[redacted]",
        })
    }));
    let scale = sec(sp.scale());
    let maps = sec((|| {
        let map = sp.default_map()?;
        let active = sp.active_map(&map)?;
        Ok(json!({
            "default_map": map,
            "active_map": active,
        }))
    })());
    Ok(json!({ "sync": sync, "scale": scale, "maps": maps }))
}

// ── Import: Compx mouse ────────────────────────────────────────────────

/// Parse the `config` object of a mouse device state into a MouseConfig.
pub fn mouse_config_from_json(v: &Value) -> Result<pm::MouseConfig> {
    let c = v
        .get("config")
        .ok_or_else(|| anyhow!("mouse state: missing 'config' object"))?;
    let u32s = |key: &str| -> Result<Vec<u32>> {
        arr_at(c, key)?
            .iter()
            .enumerate()
            .map(|(i, x)| {
                let n = x
                    .as_u64()
                    .ok_or_else(|| anyhow!("mouse config: '{key}[{i}]' must be an integer"))?;
                narrow(n, &format!("mouse config: '{key}[{i}]'"))
            })
            .collect()
    };
    let rgbs = |key: &str| -> Result<Vec<pm::Rgb>> {
        arr_at(c, key)?
            .iter()
            .enumerate()
            .map(|(i, x)| {
                let get = |k: &str| -> Result<u8> {
                    match x.get(k).and_then(Value::as_u64) {
                        Some(n) => narrow(n, &format!("mouse config: '{key}[{i}].{k}'")),
                        None => Err(anyhow!("mouse config: '{key}[{i}].{k}' missing")),
                    }
                };
                Ok(pm::Rgb {
                    r: get("r")?,
                    g: get("g")?,
                    b: get("b")?,
                })
            })
            .collect()
    };
    let dpi = u32s("dpi")?;
    let dpi_colors = rgbs("dpi_colors")?;
    if dpi.len() != pm::MAX_STAGES || dpi_colors.len() != pm::MAX_STAGES {
        bail!(
            "mouse config: dpi/dpi_colors must have {} entries (got {}/{})",
            pm::MAX_STAGES,
            dpi.len(),
            dpi_colors.len()
        );
    }
    let buttons_v = arr_at(c, "buttons")?;
    if buttons_v.len() != pm::BUTTON_SLOTS {
        bail!(
            "mouse config: buttons must have {} entries (got {})",
            pm::BUTTON_SLOTS,
            buttons_v.len()
        );
    }
    let mut buttons = [pm::Button::default(); pm::BUTTON_SLOTS];
    for (i, b) in buttons_v.iter().enumerate() {
        buttons[i] = pm::Button {
            kind: u8_at(b, "kind")?,
            param: u16_at(b, "param")?,
        };
    }
    let light_v = c
        .get("light")
        .ok_or_else(|| anyhow!("mouse config: missing 'light'"))?;
    let light_color = {
        let o = light_v
            .get("color")
            .and_then(Value::as_object)
            .ok_or_else(|| anyhow!("mouse config: 'light.color' missing"))?;
        let comp = |k: &str| -> Result<u8> {
            match o.get(k).and_then(Value::as_u64) {
                Some(n) => narrow(n, &format!("mouse config: 'light.color.{k}'")),
                None => Err(anyhow!("mouse config: 'light.color.{k}' missing")),
            }
        };
        pm::Rgb {
            r: comp("r")?,
            g: comp("g")?,
            b: comp("b")?,
        }
    };
    Ok(pm::MouseConfig {
        report_rate: u32_at(c, "report_rate")?,
        stage_count: usize_at(c, "stage_count")?,
        current_stage: usize_at(c, "current_stage")?,
        dpi: dpi.try_into().expect("length checked"),
        dpi_colors: dpi_colors.try_into().expect("length checked"),
        lod: u8_at(c, "lod")?,
        light: pm::Light {
            on: bool_at(light_v, "on")?,
            mode: u8_at(light_v, "mode")?,
            color: light_color,
            speed: u8_at(light_v, "speed")?,
            brightness: u8_at(light_v, "brightness")?,
        },
        debounce: u8_at(c, "debounce")?,
        motion_sync: bool_at(c, "motion_sync")?,
        sleep: u8_at(c, "sleep")?,
        angle_snap: bool_at(c, "angle_snap")?,
        ripple: bool_at(c, "ripple")?,
        light_off_moving: bool_at(c, "light_off_moving")?,
        sensor_mode: u8_at(c, "sensor_mode")?,
        buttons,
    })
}

/// Field-by-field diff between current and wanted config (human strings).
pub fn mouse_changes(current: &pm::MouseConfig, want: &pm::MouseConfig) -> Vec<String> {
    let mut out = Vec::new();
    let mut diff = |name: &str, a: String, b: String| {
        if a != b {
            out.push(format!("{name}: {a} -> {b}"));
        }
    };
    diff(
        "report_rate",
        format!("{}", current.report_rate),
        format!("{}", want.report_rate),
    );
    diff(
        "stage_count",
        format!("{}", current.stage_count),
        format!("{}", want.stage_count),
    );
    diff(
        "current_stage",
        format!("{}", current.current_stage),
        format!("{}", want.current_stage),
    );
    diff("lod", format!("{}", current.lod), format!("{}", want.lod));
    diff(
        "debounce",
        format!("{}", current.debounce),
        format!("{}", want.debounce),
    );
    diff(
        "sleep",
        format!("{}", current.sleep),
        format!("{}", want.sleep),
    );
    diff(
        "sensor_mode",
        format!("{}", current.sensor_mode),
        format!("{}", want.sensor_mode),
    );
    for name in ["motion_sync", "angle_snap", "ripple", "light_off_moving"] {
        let (a, b) = match name {
            "motion_sync" => (current.motion_sync, want.motion_sync),
            "angle_snap" => (current.angle_snap, want.angle_snap),
            "ripple" => (current.ripple, want.ripple),
            _ => (current.light_off_moving, want.light_off_moving),
        };
        if a != b {
            out.push(format!("{name}: {} -> {}", yn(a), yn(b)));
        }
    }
    for i in 0..pm::MAX_STAGES {
        if current.dpi[i] != want.dpi[i] {
            out.push(format!("dpi[{i}]: {} -> {}", current.dpi[i], want.dpi[i]));
        }
        if current.dpi_colors[i] != want.dpi_colors[i] {
            out.push(format!(
                "dpi_color[{i}]: {} -> {}",
                current.dpi_colors[i].to_hex(),
                want.dpi_colors[i].to_hex()
            ));
        }
    }
    let cl = &current.light;
    let wl = &want.light;
    if cl != wl {
        out.push(format!(
            "light: on={} mode={} color={} speed={} brightness={} -> on={} mode={} color={} speed={} brightness={}",
            cl.on, cl.mode, cl.color.to_hex(), cl.speed, cl.brightness,
            wl.on, wl.mode, wl.color.to_hex(), wl.speed, wl.brightness,
        ));
    }
    for i in 0..pm::BUTTON_SLOTS {
        if current.buttons[i] != want.buttons[i] {
            out.push(format!(
                "button[{i}]: kind={} param=0x{:04x} -> kind={} param=0x{:04x}",
                current.buttons[i].kind,
                current.buttons[i].param,
                want.buttons[i].kind,
                want.buttons[i].param,
            ));
        }
    }
    out
}

fn yn(b: bool) -> &'static str {
    if b {
        "on"
    } else {
        "off"
    }
}

/// Validate a wanted config against the mouse identity (sensor limits,
/// link rate) before anything is sent. Returns human-readable problems.
pub fn mouse_validate(want: &pm::MouseConfig, id: &pm::Identity) -> Vec<String> {
    let mut problems = Vec::new();
    if !pm::REPORT_RATES.contains(&want.report_rate) {
        problems.push(format!(
            "report_rate {} Hz is not a valid rate ({:?})",
            want.report_rate,
            pm::REPORT_RATES
        ));
    } else if want.report_rate > id.max_rate {
        problems.push(format!(
            "report_rate {} Hz exceeds this link's max {} Hz",
            want.report_rate, id.max_rate
        ));
    }
    if !(1..=pm::MAX_STAGES).contains(&want.stage_count) {
        problems.push(format!(
            "stage_count {} out of range 1..={}",
            want.stage_count,
            pm::MAX_STAGES
        ));
    }
    if want.current_stage >= want.stage_count.max(1) && want.stage_count <= pm::MAX_STAGES {
        problems.push(format!(
            "current_stage {} is not within stage_count {}",
            want.current_stage, want.stage_count
        ));
    }
    // DPI values the sensor cannot store exactly would be silently
    // clamped/rounded by set_dpi — reject instead (§Safety 4/7).
    for (i, &dpi) in want
        .dpi
        .iter()
        .enumerate()
        .take(want.stage_count.min(pm::MAX_STAGES))
    {
        if !(50..=id.sensor.max_dpi).contains(&dpi) || dpi % 50 != 0 {
            problems.push(format!(
                "dpi[{i}] {dpi} is not storable on {} (50..={} in 50 steps)",
                id.sensor.name, id.sensor.max_dpi
            ));
        }
    }
    if want.current_stage >= pm::MAX_STAGES {
        problems.push(format!(
            "current_stage {} out of range 0..{}",
            want.current_stage,
            pm::MAX_STAGES - 1
        ));
    }
    if !id.sensor.lod.iter().any(|(v, _)| *v == want.lod) {
        problems.push(format!(
            "lod {} is not valid for {} (valid: {:?})",
            want.lod, id.sensor.name, id.sensor.lod
        ));
    }
    if want.debounce > 15 {
        problems.push(format!("debounce {} out of range 0..=15", want.debounce));
    }
    if !pm::SLEEP_TIMES.contains(&want.sleep) {
        problems.push(format!(
            "sleep {} is not a valid timeout (valid raw values: {:?})",
            want.sleep,
            pm::SLEEP_TIMES
        ));
    }
    if want.sensor_mode > 1 {
        problems.push(format!(
            "sensor_mode {} out of range 0..=1",
            want.sensor_mode
        ));
    }
    if want.light.mode > 6 {
        problems.push(format!("light mode {} out of range 0..=6", want.light.mode));
    }
    if want.light.speed > 9 || want.light.brightness > 9 {
        problems.push("light speed/brightness must be 0..=9".to_string());
    }
    problems
}

/// Apply a full mouse config through the proto setters, safest order first.
pub fn mouse_apply(m: &mut pm::CompxMouse, want: &pm::MouseConfig) -> Result<()> {
    m.set_report_rate(want.report_rate)?;
    m.set_stage_count(want.stage_count)?;
    for i in 0..pm::MAX_STAGES {
        m.set_dpi(i, want.dpi[i])?;
        m.set_dpi_color(i, want.dpi_colors[i])?;
    }
    m.set_current_stage(want.current_stage)?;
    m.set_lod(want.lod)?;
    m.set_light(&want.light)?;
    m.set_debounce(want.debounce)?;
    m.set_flag(pm::addr::MOTION_SYNC, want.motion_sync)?;
    m.set_flag(pm::addr::ANGLE_SNAP, want.angle_snap)?;
    m.set_flag(pm::addr::RIPPLE, want.ripple)?;
    m.set_flag(pm::addr::LIGHT_OFF_MOVING, want.light_off_moving)?;
    m.set_sleep(want.sleep)?;
    m.set_sensor_mode(want.sensor_mode)?;
    for (i, b) in want.buttons.iter().enumerate() {
        m.set_button(i, *b)?;
    }
    Ok(())
}

/// Read the config back and list fields that differ from `want`.
/// Empty vec = verified.
pub fn mouse_verify(m: &mut pm::CompxMouse, want: &pm::MouseConfig) -> Result<Vec<String>> {
    let after = m.read_config()?;
    Ok(mouse_changes(&after, want))
}

// ── Import: HE keyboard ────────────────────────────────────────────────

/// One pending HE write, already validated and diffed against the device.
#[derive(Clone, Debug)]
pub enum HeWrite {
    /// Switch the active profile.
    Profile(u8),
    /// Change the polling rate id (0=8K … 6=125). The keyboard restarts.
    Polling(u8),
    /// OS mode: 0 = Windows, 1 = macOS.
    Os(u8),
    /// Lighting sleep timeout in minutes.
    LightSleep(u16),
    /// One lighting zone (+ optional palette replacement).
    Lighting {
        area: u8,
        base: he::LightingBase,
        palette: Option<Vec<he::Rgb>>,
    },
    /// One key's performance settings (full record incl. switch echoes).
    Perf { row: u8, col: u8, perf: he::KeyPerf },
}

impl HeWrite {
    pub fn describe(&self) -> String {
        match self {
            HeWrite::Profile(i) => format!("profile -> {}", i + 1),
            HeWrite::Polling(id) => format!("polling -> {} Hz", rate_hz(*id)),
            HeWrite::Os(v) => format!("os -> {}", if *v == 0 { "windows" } else { "macos" }),
            HeWrite::LightSleep(m) => format!("lighting sleep -> {m} min"),
            HeWrite::Lighting {
                area,
                base,
                palette,
            } => format!(
                "lighting area {area}: on={} mode={} brightness={} speed={} dir={} color={}{}",
                base.on,
                base.mode,
                base.brightness,
                base.speed,
                if base.direction == 0 { "fwd" } else { "back" },
                base.color_index,
                if palette.is_some() { " +palette" } else { "" }
            ),
            HeWrite::Perf { row, col, perf } => format!(
                "perf r{row} c{col}: mode={} actuation={:.3}mm",
                if perf.mode == he::MODE_RAPID {
                    "rt"
                } else {
                    "fixed"
                },
                if perf.mode == he::MODE_RAPID {
                    perf.rt_first_touch
                } else {
                    perf.normal_press
                }
            ),
        }
    }
}

/// Diff an exported HE `state` object against the live keyboard.
/// Returns the writes to perform plus human-readable notes (skipped or
/// unreadable sections). Read-only by itself — sends nothing.
pub fn he_plan(kb: &mut he::HeKeyboard, state: &Value) -> Result<(Vec<HeWrite>, Vec<String>)> {
    let mut writes = Vec::new();
    let mut notes = Vec::new();

    if let Some(p) = state.get("profile") {
        if p.get("error").is_some() {
            notes.push("profile section unreadable at export; skipped".into());
        } else if p.get("active").is_some() {
            match u8_at(p, "active") {
                Ok(active) => {
                    let count = kb.profile_count()?;
                    if active >= count {
                        notes.push(format!(
                            "profile active {active} out of range (0..{}); skipped",
                            count.saturating_sub(1)
                        ));
                    } else if kb.profile()? != active {
                        writes.push(HeWrite::Profile(active));
                    }
                }
                Err(e) => notes.push(format!("profile: {e:#}; skipped")),
            }
        }
    }
    if let Some(p) = state.get("polling") {
        if p.get("error").is_some() {
            notes.push("polling section unreadable at export; skipped".into());
        } else if p.get("current").is_some() {
            match u8_at(p, "current") {
                Ok(current) => {
                    let supported = kb.report_rates()?;
                    if supported.contains(&current) {
                        if kb.report_rate()? != current {
                            writes.push(HeWrite::Polling(current));
                        }
                    } else {
                        notes.push(format!(
                            "polling id {current} is not in this keyboard's supported list; skipped"
                        ));
                    }
                }
                Err(e) => notes.push(format!("polling: {e:#}; skipped")),
            }
        }
    }
    if let Some(o) = state.get("os") {
        if o.get("error").is_some() {
            notes.push("os section unreadable at export; skipped".into());
        } else if o.get("os_id").is_some() {
            match u8_at(o, "os_id") {
                Ok(v) if v <= 1 => {
                    if kb.system()? != v {
                        writes.push(HeWrite::Os(v));
                    }
                }
                Ok(v) => notes.push(format!("os_id {v} out of range 0..=1; skipped")),
                Err(e) => notes.push(format!("os: {e:#}; skipped")),
            }
        }
    }
    if let Some(v) = state.get("lighting_sleep_minutes") {
        if v.get("error").is_some() {
            notes.push("lighting_sleep_minutes unreadable at export; skipped".into());
        } else if let Some(raw) = v.as_u64() {
            match narrow::<u16>(raw, "lighting_sleep_minutes") {
                Ok(minutes) if omg_model::LIGHT_SLEEP_MINUTES.contains(&minutes) => {
                    if kb.lighting_sleep()? != minutes {
                        writes.push(HeWrite::LightSleep(minutes));
                    }
                }
                Ok(minutes) => notes.push(format!(
                    "lighting sleep {minutes} min is not a valid option; skipped"
                )),
                Err(e) => notes.push(format!("{e:#}; skipped")),
            }
        }
    }

    // Lighting zones: compare base settings and palette per area.
    if let Some(areas) = state.get("lighting").and_then(Value::as_array) {
        // Zone membership from the device itself (CLI parity): an area
        // the keyboard does not report must never be written.
        let known_areas: Vec<u8> = kb
            .lighting_areas()
            .map(|v| v.iter().map(|a| a.index).collect())
            .unwrap_or_default();
        for entry in areas {
            let area = match entry.get("area").and_then(Value::as_u64) {
                Some(a) => match narrow::<u8>(a, "lighting area") {
                    Ok(a) => a,
                    Err(e) => {
                        notes.push(format!("{e:#}; skipped"));
                        continue;
                    }
                },
                None => continue,
            };
            if !known_areas.is_empty() && !known_areas.contains(&area) {
                notes.push(format!(
                    "lighting area {area} not present on this keyboard; skipped"
                ));
                continue;
            }
            if entry.get("lighting").and_then(|l| l.get("error")).is_some() {
                notes.push(format!(
                    "lighting area {area} unreadable at export; skipped"
                ));
                continue;
            }
            let l = match entry.get("lighting") {
                Some(l) if l.is_object() => l,
                _ => continue,
            };
            let want_base = match lighting_base_from_json(l) {
                Ok(b) => b,
                Err(e) => {
                    notes.push(format!("lighting area {area}: {e:#}; skipped"));
                    continue;
                }
            };
            let want_palette = match entry.get("palette") {
                Some(Value::Array(cols)) => {
                    let mut p = Vec::with_capacity(cols.len());
                    let mut ok = true;
                    for c in cols {
                        match c.as_str().and_then(parse_hex_color) {
                            Some(rgb) => p.push(rgb),
                            None => {
                                notes.push(format!(
                                    "lighting area {area}: bad palette colour; palette skipped"
                                ));
                                ok = false;
                                break;
                            }
                        }
                    }
                    if ok && p.len() != 8 {
                        notes.push(format!(
                            "lighting area {area}: palette has {} colours (need exactly 8); palette skipped",
                            p.len()
                        ));
                        ok = false;
                    }
                    if ok {
                        Some(p)
                    } else {
                        None
                    }
                }
                _ => None,
            };
            let current = kb.lighting(area)?;
            let palette_changed = match &want_palette {
                Some(want) => kb.palette(area).map(|cur| cur != *want).unwrap_or(true),
                None => false,
            };
            if current != want_base || palette_changed {
                writes.push(HeWrite::Lighting {
                    area,
                    base: want_base,
                    palette: if palette_changed { want_palette } else { None },
                });
            }
        }
    }

    // Per-key performance for every exported slot.
    if let Some(perf) = state.get("perf").and_then(Value::as_array) {
        for entry in perf {
            if entry.get("error").is_some() {
                continue;
            }
            let (row, col) = match (
                entry.get("row").and_then(Value::as_u64),
                entry.get("col").and_then(Value::as_u64),
            ) {
                (Some(r), Some(c)) => {
                    match (narrow::<u8>(r, "perf row"), narrow::<u8>(c, "perf col")) {
                        (Ok(r), Ok(c)) => (r, c),
                        (Err(e), _) | (_, Err(e)) => {
                            notes.push(format!("{e:#}; skipped"));
                            continue;
                        }
                    }
                }
                _ => continue,
            };
            let want = match entry
                .get("perf")
                .ok_or_else(|| anyhow!("missing perf"))
                .and_then(perf_from_json)
            {
                Ok(p) => p,
                Err(e) => {
                    notes.push(format!("perf r{row} c{col}: {e:#}; skipped"));
                    continue;
                }
            };
            match kb.key_perf(row, col) {
                Ok(current) if current == want => {}
                Ok(_) => writes.push(HeWrite::Perf {
                    row,
                    col,
                    perf: want,
                }),
                Err(e) => notes.push(format!("perf r{row} c{col}: read failed: {e:#}; skipped")),
            }
        }
    }

    // Sections the v2 proto API cannot write back.
    if state
        .get("keymap")
        .and_then(Value::as_array)
        .is_some_and(|k| !k.is_empty())
    {
        notes.push(
            "keymap captured but not applied: the proto has no keymap write API (03 02/03 04 are documented but unimplemented)"
                .into(),
        );
    }
    if state.get("key_slots").is_some() {
        notes.push("key geometry is firmware-owned; not applied".into());
    }
    Ok((writes, notes))
}

/// Parse one exported perf record back into a KeyPerf with range checks.
fn perf_from_json(v: &Value) -> Result<he::KeyPerf> {
    let mode = match v.get("mode_id").and_then(Value::as_u64) {
        Some(m) => narrow(m, "perf mode_id")?,
        None => match v.get("mode").and_then(Value::as_str) {
            Some("rt") => he::MODE_RAPID,
            Some("fixed") => he::MODE_FIXED,
            _ => bail!("perf: missing 'mode_id'"),
        },
    };
    if mode > he::MODE_RAPID {
        bail!("perf: invalid mode {mode}");
    }
    let axis_v2_id = u16_at(v, "axis_v2_id")?;
    let limit = omg_model::max_travel(axis_v2_id);
    let dist = |key: &str| -> Result<f32> {
        let x = f64_at(v, key)? as f32;
        if !(0.0..=limit).contains(&x) {
            bail!("perf.{key} {x} out of range 0..={limit} mm for this switch");
        }
        Ok(x)
    };
    let dz = |key: &str| -> Result<f32> {
        let x = f64_at(v, key)? as f32;
        if !(0.0..=omg_model::DEADZONE_MAX).contains(&x) {
            bail!(
                "perf.{key} {x} out of range 0..={:.1} mm",
                omg_model::DEADZONE_MAX
            );
        }
        Ok(x)
    };
    Ok(he::KeyPerf {
        mode,
        normal_press: dist("normal_press")?,
        normal_release: dist("normal_release")?,
        rt_first_touch: dist("rt_first_touch")?,
        rt_press: dist("rt_press")?,
        rt_release: dist("rt_release")?,
        press_deadzone: dz("press_deadzone")?,
        release_deadzone: dz("release_deadzone")?,
        axis: u8_at(v, "axis")?,
        calibrate: u8_at(v, "calibrate")?,
        axis_v2_id,
        axis_range_max: u16_at(v, "axis_range_max")?,
        axis_coefficient: u16_at(v, "axis_coefficient")?,
    })
}

/// Parse one exported lighting record into a LightingBase with range checks.
fn lighting_base_from_json(v: &Value) -> Result<he::LightingBase> {
    let on = bool_at(v, "on")?;
    let mode = u8_at(v, "mode")?;
    let brightness = u8_at(v, "brightness")?;
    let speed = u8_at(v, "speed")?;
    let color_index = u8_at(v, "color_index")?;
    if brightness > 100 {
        bail!("lighting brightness {brightness} out of range 0..=100");
    }
    if speed > 100 {
        bail!("lighting speed {speed} out of range 0..=100");
    }
    if color_index > 7 {
        bail!("lighting color_index {color_index} out of range 0..=7");
    }
    let direction = match v.get("direction_id").and_then(Value::as_u64) {
        Some(d) => narrow(d, "lighting direction_id")?,
        None => match v.get("direction").and_then(Value::as_str) {
            Some("fwd") => 0,
            Some("back") => 1,
            _ => bail!("lighting: missing 'direction'/'direction_id'"),
        },
    };
    if direction > 1 {
        bail!("lighting direction {direction} out of range 0..=1");
    }
    Ok(he::LightingBase {
        on,
        mode,
        brightness,
        speed,
        direction,
        color_index,
    })
}

/// `#rrggbb` → he::Rgb.
fn parse_hex_color(s: &str) -> Option<he::Rgb> {
    let t = s.trim().strip_prefix('#')?;
    if t.len() != 6 || !t.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let v = u32::from_str_radix(t, 16).ok()?;
    Some(he::Rgb {
        r: ((v >> 16) & 0xff) as u8,
        g: ((v >> 8) & 0xff) as u8,
        b: (v & 0xff) as u8,
    })
}

/// Execute planned HE writes. Each write is followed by a read-back
/// verify; polling is applied last because the keyboard restarts.
/// Returns one result line per write.
pub fn he_apply(kb: &mut he::HeKeyboard, writes: &[HeWrite]) -> Result<Vec<String>> {
    // Order: everything except polling first, polling last (restart drops
    // the keyboard off the bus).
    let mut ordered: Vec<&HeWrite> = writes
        .iter()
        .filter(|w| !matches!(w, HeWrite::Polling(_)))
        .collect();
    for w in writes.iter().filter(|w| matches!(w, HeWrite::Polling(_))) {
        ordered.push(w);
    }
    let mut results = Vec::with_capacity(ordered.len());
    for w in ordered {
        let line = match w {
            HeWrite::Profile(index) => {
                kb.set_profile(*index)?;
                let actual = kb.profile()?;
                if actual == *index {
                    format!("{}: verified", w.describe())
                } else {
                    format!("{}: FAILED (read back {})", w.describe(), actual)
                }
            }
            HeWrite::Os(v) => {
                kb.set_system(*v)?;
                let actual = kb.system()?;
                if actual == *v {
                    format!("{}: verified", w.describe())
                } else {
                    format!("{}: FAILED (read back {actual})", w.describe())
                }
            }
            HeWrite::LightSleep(minutes) => {
                kb.set_lighting_sleep(*minutes)?;
                let actual = kb.lighting_sleep()?;
                if actual == *minutes {
                    format!("{}: verified", w.describe())
                } else {
                    format!("{}: FAILED (read back {actual})", w.describe())
                }
            }
            HeWrite::Lighting {
                area,
                base,
                palette,
            } => {
                kb.set_lighting(*area, base)?;
                let mut ok = kb.lighting(*area).map(|l| l == *base).unwrap_or(false);
                if let Some(p) = palette {
                    kb.set_palette(*area, p)?;
                    ok = ok && kb.palette(*area).map(|cur| cur == *p).unwrap_or(false);
                }
                if ok {
                    format!("{}: verified", w.describe())
                } else {
                    format!("{}: FAILED (read-back mismatch)", w.describe())
                }
            }
            HeWrite::Perf { row, col, perf } => {
                kb.set_key_perf(*row, *col, perf)?;
                // Rate-limit like the official driver (~5 ms/key).
                std::thread::sleep(std::time::Duration::from_millis(5));
                match kb.key_perf(*row, *col) {
                    Ok(actual) if actual == *perf => format!("{}: verified", w.describe()),
                    Ok(_) => format!("{}: FAILED (read-back mismatch)", w.describe()),
                    Err(e) => format!("{}: FAILED (verify read: {e:#})", w.describe()),
                }
            }
            HeWrite::Polling(id) => {
                kb.set_report_rate(*id)?; // NoAnswer tolerated inside proto
                match kb.report_rate() {
                    Ok(actual) if actual == *id => format!("{}: verified", w.describe()),
                    Ok(actual) => format!("{}: FAILED (read back {actual})", w.describe()),
                    Err(e) if e.is::<omg_hid::NoAnswer>() => {
                        format!("{}: sent, unverified (keyboard restarted)", w.describe())
                    }
                    Err(e) => return Err(e),
                }
            }
        };
        results.push(line);
    }
    Ok(results)
}

// ── Import: khub916 wired ──────────────────────────────────────────────
//
// Whole-profile import maps each exported section to an existing
// verified write. Planning is read-only: every exported section is
// parsed and validated fail-closed *before* any write is planned, then
// diffed against the live device. A malformed or opaque section aborts
// that section only — the rest still apply and the overall result is
// reported partial (never silent success). System keymap args 4–7 are
// compared but never written (batch-5 config-lowering guard: only
// args 0–3, system 0, have a verified write mapping).

/// One planned khub916 section write.
#[derive(Clone, Debug)]
enum KhubWrite {
    Macro(Vec<u8>),
    AdvHistory(Vec<u8>),
    Keymap { arg: u8, values: Vec<u32> },
    CustomLight(Vec<khub::Rgb>),
    Profile(Vec<u8>),
    LightData(Vec<u8>),
}

impl KhubWrite {
    /// Apply order: macro region and adv history first (keymap slots
    /// bind into them), then keymap layers, then the lighting trio in
    /// the config-apply order cmd 6 → cmd 4 → cmd 10.
    fn priority(&self) -> u8 {
        match self {
            KhubWrite::Macro(_) => 0,
            KhubWrite::AdvHistory(_) => 1,
            KhubWrite::Keymap { .. } => 2,
            KhubWrite::CustomLight(_) => 3,
            KhubWrite::Profile(_) => 4,
            KhubWrite::LightData(_) => 5,
        }
    }
}

/// Per-section import verdict. `status` is one of planned / unchanged /
/// skipped / error before apply, then applied / failed / unverified.
#[derive(Clone, Debug)]
pub struct KhubSection {
    pub name: String,
    pub status: String,
    pub detail: String,
    pub changed: Option<usize>,
    pub verified: Option<bool>,
    /// True when this section means the whole profile was not fully
    /// restored (error, unsupported skip, absent section, unverified).
    pub incomplete: bool,
    write: Option<KhubWrite>,
}

impl KhubSection {
    fn new(name: &str, status: &str, detail: String, incomplete: bool) -> Self {
        KhubSection {
            name: name.to_string(),
            status: status.to_string(),
            detail,
            changed: None,
            verified: None,
            incomplete,
            write: None,
        }
    }

    fn error(name: &str, detail: String) -> Self {
        Self::new(name, "error", detail, true)
    }

    pub fn to_json(&self) -> Value {
        json!({
            "section": self.name,
            "status": self.status,
            "detail": self.detail,
            "changed": self.changed,
            "verified": self.verified,
            "incomplete": self.incomplete,
        })
    }
}

/// A validated, diffed khub916 import plan (read-only until applied).
#[derive(Clone, Debug)]
pub struct KhubImportPlan {
    pub sections: Vec<KhubSection>,
}

impl KhubImportPlan {
    pub fn has_writes(&self) -> bool {
        self.sections.iter().any(|s| s.write.is_some())
    }

    /// True when any section could not be / was not fully restored.
    pub fn incomplete(&self) -> bool {
        self.sections.iter().any(|s| s.incomplete)
    }

    /// True only when every section applied or was already identical
    /// and every write read-back verified.
    pub fn verified(&self) -> bool {
        !self.incomplete()
            && self
                .sections
                .iter()
                .all(|s| s.verified != Some(false) && s.status != "planned")
    }

    pub fn changes(&self) -> Vec<String> {
        self.sections
            .iter()
            .filter(|s| {
                matches!(
                    s.status.as_str(),
                    "planned" | "applied" | "failed" | "unverified"
                )
            })
            .map(|s| format!("{}: {}", s.name, s.detail))
            .collect()
    }

    pub fn notes(&self) -> Vec<String> {
        self.sections
            .iter()
            .filter(|s| matches!(s.status.as_str(), "skipped" | "error" | "unchanged"))
            .map(|s| format!("{}: {}", s.name, s.detail))
            .collect()
    }

    pub fn sections_json(&self) -> Vec<Value> {
        self.sections.iter().map(KhubSection::to_json).collect()
    }
}

/// `{"error": "…"}` section marker written by the exporter.
fn section_error(v: &Value) -> Option<String> {
    v.get("error")
        .and_then(Value::as_str)
        .map(|e| format!("section unreadable at export: {e}"))
}

/// Strict hex byte string (export format: even length, hex digits only).
fn parse_hex_bytes(v: &Value, what: &str) -> Result<Vec<u8>> {
    let s = v
        .as_str()
        .ok_or_else(|| anyhow!("{what}: must be a hex string"))?;
    if s.len() % 2 != 0 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("{what}: malformed hex ({} chars)", s.len());
    }
    (0..s.len())
        .step_by(2)
        .map(|i| {
            u8::from_str_radix(&s[i..i + 2], 16)
                .map_err(|_| anyhow!("{what}: malformed hex at byte {}", i / 2))
        })
        .collect()
}

/// Strict exported keymap value: `0x` + exactly 8 hex digits.
fn parse_key_value(v: &Value, what: &str) -> Result<u32> {
    let s = v
        .as_str()
        .ok_or_else(|| anyhow!("{what}: must be a \"0x........\" string"))?;
    let hex = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .ok_or_else(|| anyhow!("{what}: '{s}' is not a 0x-prefixed value"))?;
    if hex.len() != 8 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("{what}: '{s}' must carry exactly 8 hex digits");
    }
    u32::from_str_radix(hex, 16).map_err(|_| anyhow!("{what}: '{s}' is not valid hex"))
}

fn parse_keymap_values(v: &Value, what: &str) -> Result<Vec<u32>> {
    let arr = v
        .as_array()
        .ok_or_else(|| anyhow!("{what}: must be an array of key values"))?;
    arr.iter()
        .enumerate()
        .map(|(i, x)| parse_key_value(x, &format!("{what}[{i}]")))
        .collect()
}

fn parse_light_colors(v: &Value) -> Result<Vec<khub::Rgb>> {
    let arr = v
        .as_array()
        .ok_or_else(|| anyhow!("light_colors: must be an array"))?;
    if arr.len() != khub::CUSTOM_LIGHT_ENTRIES {
        bail!(
            "light_colors: {} entries (want exactly {})",
            arr.len(),
            khub::CUSTOM_LIGHT_ENTRIES
        );
    }
    arr.iter()
        .enumerate()
        .map(|(i, c)| {
            if let Some(e) = section_error(c) {
                bail!("light_colors[{i}]: {e}");
            }
            let index = usize_at(c, "index").map_err(|e| anyhow!("light_colors[{i}]: {e:#}"))?;
            if index != i {
                bail!("light_colors[{i}]: index field is {index}, out of order");
            }
            if let Some(pos) = c.get("pos") {
                let pos = pos
                    .as_u64()
                    .ok_or_else(|| anyhow!("light_colors[{i}]: 'pos' must be an integer"))?;
                if pos != (8 + i * 4) as u64 {
                    bail!(
                        "light_colors[{i}]: pos {pos} != {} (vendor pos = 8 + index*4)",
                        8 + i * 4
                    );
                }
            }
            Ok(khub::Rgb {
                r: u8_at(c, "r").map_err(|e| anyhow!("light_colors[{i}]: {e:#}"))?,
                g: u8_at(c, "g").map_err(|e| anyhow!("light_colors[{i}]: {e:#}"))?,
                b: u8_at(c, "b").map_err(|e| anyhow!("light_colors[{i}]: {e:#}"))?,
            })
        })
        .collect()
}

fn is_unknown_value(v: u32) -> bool {
    matches!(khub::decode_key_value(v), khub::KeyValue::Unknown { .. })
}

/// Slots whose value changes and either side carries an unknown tag
/// (§Safety 7: opaque slots are read-only and byte-preserved; a new
/// unknown encoding is never written).
fn opaque_changed_slots(current: &[u32], want: &[u32]) -> Vec<usize> {
    current
        .iter()
        .zip(want)
        .enumerate()
        .filter(|(_, (old, new))| {
            old != new && (is_unknown_value(**old) || is_unknown_value(**new))
        })
        .map(|(i, _)| i)
        .collect()
}

fn diff_count<T: PartialEq>(current: &[T], want: &[T]) -> usize {
    current.iter().zip(want).filter(|(a, b)| a != b).count()
}

/// Validate an adv history blob's stored key values: every non-empty
/// slot must decode to a known tag (§Safety 7).
fn validate_adv_values(blob: &[u8]) -> Result<()> {
    for entry in khub::advkey::history_entries(blob) {
        for v in &entry.values {
            if is_unknown_value(*v) {
                bail!(
                    "adv_history: {} slot {} stores opaque value 0x{v:08X} (unknown tag 0x{:02X}) — refusing to write an undocumented encoding",
                    entry.kind.name(),
                    entry.slot,
                    (v >> 24) as u8
                );
            }
        }
    }
    Ok(())
}

/// Is a captured khub916 state a restorable pre-import backup? Every
/// section import can write must be present and pass the same
/// fail-closed validation the import plan applies to the source file;
/// anything less aborts the import before the first write.
pub fn khub916_backup_restorable(state: &Value) -> Result<(), String> {
    let fail = |e: anyhow::Error| e.to_string();
    let km = state
        .get("keymap")
        .and_then(Value::as_object)
        .ok_or_else(|| "backup keymap section missing".to_string())?;
    let mut slot_count: Option<usize> = None;
    for arg in 0..8u8 {
        let v = km
            .get(&arg.to_string())
            .ok_or_else(|| format!("backup keymap arg {arg} missing"))?;
        if let Some(e) = section_error(v) {
            return Err(format!("backup keymap arg {arg}: {e}"));
        }
        let values = parse_keymap_values(v, &format!("keymap.{arg}")).map_err(fail)?;
        if values.is_empty() || values.len() > khub::KEYMAP_ENTRIES {
            return Err(format!(
                "backup keymap arg {arg} has {} entries",
                values.len()
            ));
        }
        match slot_count {
            None => slot_count = Some(values.len()),
            Some(n) if n != values.len() => {
                return Err(format!(
                    "backup keymap arg {arg} has {} entries, other args report {n}",
                    values.len()
                ));
            }
            _ => {}
        }
    }
    let profile = state
        .get("profile")
        .ok_or_else(|| "backup profile section missing".to_string())?;
    if let Some(e) = section_error(profile) {
        return Err(format!("backup profile: {e}"));
    }
    let hex = profile
        .get("hex")
        .ok_or_else(|| "backup profile.hex missing".to_string())?;
    let blob = parse_hex_bytes(hex, "profile.hex").map_err(fail)?;
    khub::validate_profile_blob(&blob).map_err(fail)?;
    let colors = state
        .get("light_colors")
        .ok_or_else(|| "backup light_colors section missing".to_string())?;
    if let Some(e) = section_error(colors) {
        return Err(format!("backup light_colors: {e}"));
    }
    parse_light_colors(colors).map_err(fail)?;
    let light = state
        .get("light_data_hex")
        .ok_or_else(|| "backup light_data_hex missing (capture with --full)".to_string())?;
    if let Some(e) = section_error(light) {
        return Err(format!("backup light_data: {e}"));
    }
    let blob = parse_hex_bytes(light, "light_data_hex").map_err(fail)?;
    khub::light::validate_light_data_base(&blob).map_err(fail)?;
    let macro_hex = state
        .get("macro_hex")
        .ok_or_else(|| "backup macro_hex missing (capture with --full)".to_string())?;
    if let Some(e) = section_error(macro_hex) {
        return Err(format!("backup macro: {e}"));
    }
    let region = parse_hex_bytes(macro_hex, "macro_hex").map_err(fail)?;
    khub::macro916::parse_macro_region(&region).map_err(fail)?;
    let adv = state
        .get("adv_history_hex")
        .ok_or_else(|| "backup adv_history_hex missing (capture with --full)".to_string())?;
    if let Some(e) = section_error(adv) {
        return Err(format!("backup adv_history: {e}"));
    }
    let blob = parse_hex_bytes(adv, "adv_history_hex").map_err(fail)?;
    let blob = khub::advkey::validate_blob_base(&blob).map_err(fail)?;
    validate_adv_values(&blob).map_err(fail)?;
    Ok(())
}

/// Diff an exported khub916 `state` object against the live wired
/// keyboard. Read-only: sends no writes. Every exported section is
/// parsed/validated first; a malformed, short, opaque-changing or
/// unreadable section becomes an `error` section (aborted before any
/// write to it) while the remaining sections still plan.
pub fn khub916_plan(kb: &mut khub::Khub916, state: &Value) -> Result<KhubImportPlan> {
    if !state.is_object() {
        bail!("khub916 state: must be an object");
    }
    let mut sections: Vec<KhubSection> = Vec::new();
    // Cross-section facts for dependency checks after planning.
    let mut macro_entry_count: Option<usize> = None;
    let mut macro_bad = false;
    let mut adv_blob: Option<Vec<u8>> = None;
    let mut adv_bad = false;
    let mut arg0_want: Option<Vec<u32>> = None;

    // ── Keymap args 0–7 (write 0–3 only) ──
    match state.get("keymap") {
        None => sections.push(KhubSection::new(
            "keymap",
            "skipped",
            "not present in export; keymap not restored".into(),
            true,
        )),
        Some(km) => {
            if let Some(e) = section_error(km) {
                sections.push(KhubSection::error("keymap", e));
            } else if let Some(obj) = km.as_object() {
                for key in obj.keys() {
                    if !matches!(key.as_str(), "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7") {
                        sections.push(KhubSection::error(
                            &format!("keymap.{key}"),
                            format!("unknown keymap arg '{key}' (want 0..=7)"),
                        ));
                    }
                }
                for arg in 0..8u8 {
                    let name = format!("keymap.{arg}");
                    let Some(v) = obj.get(&arg.to_string()) else {
                        sections.push(KhubSection::new(
                            &name,
                            "skipped",
                            "arg not present in export; layer not restored".into(),
                            true,
                        ));
                        continue;
                    };
                    if let Some(e) = section_error(v) {
                        sections.push(KhubSection::error(&name, e));
                        continue;
                    }
                    let want = match parse_keymap_values(v, &name) {
                        Ok(w) => w,
                        Err(e) => {
                            sections.push(KhubSection::error(&name, format!("{e:#}")));
                            continue;
                        }
                    };
                    if arg == 0 {
                        arg0_want = Some(want.clone());
                    }
                    if want.is_empty() || want.len() > khub::KEYMAP_ENTRIES {
                        sections.push(KhubSection::error(
                            &name,
                            format!(
                                "exported table has {} entries (want 1..={}) — refusing a short/oversized whole-table write",
                                want.len(),
                                khub::KEYMAP_ENTRIES
                            ),
                        ));
                        continue;
                    }
                    if kb.is_poisoned() {
                        sections.push(KhubSection::error(
                            &name,
                            "session poisoned by an earlier transport error; layer not read or written".into(),
                        ));
                        continue;
                    }
                    let current = match kb.key_values(arg) {
                        Ok(c) => c,
                        Err(e) => {
                            sections.push(KhubSection::error(
                                &name,
                                format!("live read failed: {e:#}; layer aborted"),
                            ));
                            continue;
                        }
                    };
                    if current.len() != want.len() {
                        sections.push(KhubSection::error(
                            &name,
                            format!(
                                "exported table has {} entries but this keyboard reports {} — refusing whole-table restore across slot counts",
                                want.len(),
                                current.len()
                            ),
                        ));
                        continue;
                    }
                    let changed = diff_count(&current, &want);
                    if changed == 0 {
                        let mut s = KhubSection::new(
                            &name,
                            "unchanged",
                            format!("{} slots already identical", want.len()),
                            false,
                        );
                        s.changed = Some(0);
                        s.verified = Some(true);
                        sections.push(s);
                        continue;
                    }
                    if arg >= 4 {
                        let mut s = KhubSection::new(
                            &name,
                            "skipped",
                            format!(
                                "{changed} slot(s) differ; system keymap args 4-7 have no verified write mapping and are never written"
                            ),
                            true,
                        );
                        s.changed = Some(changed);
                        sections.push(s);
                        continue;
                    }
                    let opaque = opaque_changed_slots(&current, &want);
                    if !opaque.is_empty() {
                        sections.push(KhubSection::error(
                            &name,
                            format!(
                                "changed slot(s) {opaque:?} carry opaque unknown tags — layer aborted before writing; opaque slots are byte-preserved (AGENTS.md §Safety 7)"
                            ),
                        ));
                        continue;
                    }
                    let mut s = KhubSection::new(
                        &name,
                        "planned",
                        format!(
                            "rewrite layer {arg} ({} slots, {changed} changed)",
                            want.len()
                        ),
                        false,
                    );
                    s.changed = Some(changed);
                    s.write = Some(KhubWrite::Keymap { arg, values: want });
                    sections.push(s);
                }
            } else {
                sections.push(KhubSection::error(
                    "keymap",
                    "must be an object keyed by arg 0..=7".into(),
                ));
            }
        }
    }

    // ── Profile/config blob ──
    match state.get("profile") {
        None => sections.push(KhubSection::new(
            "profile",
            "skipped",
            "not present in export; profile blob not restored".into(),
            true,
        )),
        Some(p) => {
            let want = (|| -> Result<Vec<u8>> {
                if let Some(e) = section_error(p) {
                    bail!("{e}");
                }
                let hex = p
                    .get("hex")
                    .ok_or_else(|| anyhow!("profile: missing 'hex'"))?;
                let blob = parse_hex_bytes(hex, "profile.hex")?;
                khub::validate_profile_blob(&blob)?;
                if let Some(bytes) = p.get("bytes") {
                    let bytes = bytes
                        .as_u64()
                        .ok_or_else(|| anyhow!("profile.bytes: must be an integer"))?;
                    if bytes != blob.len() as u64 {
                        bail!(
                            "profile.bytes {bytes} disagrees with hex length {}",
                            blob.len()
                        );
                    }
                }
                let decoded = khub::Profile { raw: blob.clone() };
                if let Some(mode) = p.get("light_mode") {
                    if !mode.is_null() && mode.as_u64() != decoded.light_mode().map(u64::from) {
                        bail!("profile.light_mode disagrees with the blob bytes");
                    }
                }
                if let Some(sleep) = p.get("sleep_seconds") {
                    if !sleep.is_null() && sleep.as_u64() != decoded.sleep_seconds().map(u64::from)
                    {
                        bail!("profile.sleep_seconds disagrees with the blob bytes");
                    }
                }
                Ok(blob)
            })();
            match want {
                Err(e) => sections.push(KhubSection::error("profile", format!("{e:#}"))),
                Ok(want) => {
                    if kb.is_poisoned() {
                        sections.push(KhubSection::error(
                            "profile",
                            "session poisoned by an earlier transport error; profile not read or written".into(),
                        ));
                    } else {
                        match kb.profile().and_then(|cur| {
                            khub::validate_profile_blob(&cur.raw)
                                .map(|()| cur.raw)
                                .map_err(|e| anyhow!("live profile blob untrustworthy: {e:#}"))
                        }) {
                            Err(e) => sections.push(KhubSection::error(
                                "profile",
                                format!("{e:#}; section aborted"),
                            )),
                            Ok(current) => {
                                let changed = diff_count(&current, &want);
                                if changed == 0 {
                                    let mut s = KhubSection::new(
                                        "profile",
                                        "unchanged",
                                        "128-byte profile blob already identical".into(),
                                        false,
                                    );
                                    s.changed = Some(0);
                                    s.verified = Some(true);
                                    sections.push(s);
                                } else {
                                    let mut s = KhubSection::new(
                                        "profile",
                                        "planned",
                                        format!(
                                            "write 128-byte profile blob ({changed} byte(s) differ)"
                                        ),
                                        false,
                                    );
                                    s.changed = Some(changed);
                                    s.write = Some(KhubWrite::Profile(want));
                                    sections.push(s);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // ── Custom light colours ──
    match state.get("light_colors") {
        None => sections.push(KhubSection::new(
            "light_colors",
            "skipped",
            "not present in export; custom colours not restored".into(),
            true,
        )),
        Some(v) => {
            let want = match section_error(v) {
                Some(e) => Err(anyhow!("{e}")),
                None => parse_light_colors(v),
            };
            match want {
                Err(e) => sections.push(KhubSection::error("light_colors", format!("{e:#}"))),
                Ok(want) => {
                    if kb.is_poisoned() {
                        sections.push(KhubSection::error(
                            "light_colors",
                            "session poisoned by an earlier transport error; colours not read or written".into(),
                        ));
                    } else {
                        match kb.custom_light_colors() {
                            Err(e) => sections.push(KhubSection::error(
                                "light_colors",
                                format!("live read failed: {e:#}; section aborted"),
                            )),
                            Ok(current) => {
                                let changed = current
                                    .iter()
                                    .zip(&want)
                                    .filter(|(c, w)| (c.r, c.g, c.b) != (w.r, w.g, w.b))
                                    .count();
                                if changed == 0 {
                                    let mut s = KhubSection::new(
                                        "light_colors",
                                        "unchanged",
                                        "126 custom colours already identical".into(),
                                        false,
                                    );
                                    s.changed = Some(0);
                                    s.verified = Some(true);
                                    sections.push(s);
                                } else {
                                    let mut s = KhubSection::new(
                                        "light_colors",
                                        "planned",
                                        format!(
                                            "write 126 custom colours ({changed} slot(s) differ)"
                                        ),
                                        false,
                                    );
                                    s.changed = Some(changed);
                                    s.write = Some(KhubWrite::CustomLight(want));
                                    sections.push(s);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // ── Light data blob (full export only) ──
    match state.get("light_data_hex") {
        None => sections.push(KhubSection::new(
            "light_data",
            "skipped",
            "not present in export (capture with --full); light data not restored".into(),
            true,
        )),
        Some(v) => {
            let want = (|| -> Result<Vec<u8>> {
                if let Some(e) = section_error(v) {
                    bail!("{e}");
                }
                let blob = parse_hex_bytes(v, "light_data_hex")?;
                khub::light::validate_light_data_base(&blob)?;
                Ok(blob)
            })();
            match want {
                Err(e) => sections.push(KhubSection::error("light_data", format!("{e:#}"))),
                Ok(want) => {
                    if kb.is_poisoned() {
                        sections.push(KhubSection::error(
                            "light_data",
                            "session poisoned by an earlier transport error; light data not read or written".into(),
                        ));
                    } else {
                        match kb.light_color_data().and_then(|cur| {
                            khub::light::validate_light_data_base(&cur)
                                .map(|()| cur)
                                .map_err(|e| anyhow!("live light data untrustworthy: {e:#}"))
                        }) {
                            Err(e) => sections.push(KhubSection::error(
                                "light_data",
                                format!("{e:#}; section aborted"),
                            )),
                            Ok(current) => {
                                let changed = diff_count(&current, &want);
                                if changed == 0 {
                                    let mut s = KhubSection::new(
                                        "light_data",
                                        "unchanged",
                                        "483-byte light data already identical".into(),
                                        false,
                                    );
                                    s.changed = Some(0);
                                    s.verified = Some(true);
                                    sections.push(s);
                                } else {
                                    let mut s = KhubSection::new(
                                        "light_data",
                                        "planned",
                                        format!(
                                            "write 483-byte light data ({changed} byte(s) differ)"
                                        ),
                                        false,
                                    );
                                    s.changed = Some(changed);
                                    s.write = Some(KhubWrite::LightData(want));
                                    sections.push(s);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // ── Macro region (full export only) ──
    match state.get("macro_hex") {
        None => sections.push(KhubSection::new(
            "macro",
            "skipped",
            "not present in export (capture with --full); macro region not restored".into(),
            true,
        )),
        Some(v) => {
            let want = (|| -> Result<(Vec<u8>, usize)> {
                if let Some(e) = section_error(v) {
                    bail!("{e}");
                }
                let region = parse_hex_bytes(v, "macro_hex")?;
                // Strict parse (batch 5): a malformed region is never
                // rebuilt or written back over the live table.
                let entries = khub::macro916::parse_macro_region(&region)?;
                let padded = khub::macro916::pad_macro_region(&region)?;
                Ok((padded, entries.len()))
            })();
            match want {
                Err(e) => {
                    macro_bad = true;
                    sections.push(KhubSection::error("macro", format!("{e:#}")));
                }
                Ok((want, count)) => {
                    macro_entry_count = Some(count);
                    if kb.is_poisoned() {
                        macro_bad = true;
                        sections.push(KhubSection::error(
                            "macro",
                            "session poisoned by an earlier transport error; macro region not read or written".into(),
                        ));
                    } else {
                        match kb.macro_region().and_then(|cur| {
                            khub::macro916::parse_macro_region(&cur)
                                .map_err(|e| anyhow!("live macro region untrustworthy: {e:#}"))?;
                            khub::macro916::pad_macro_region(&cur)
                        }) {
                            Err(e) => {
                                macro_bad = true;
                                sections.push(KhubSection::error(
                                    "macro",
                                    format!("{e:#}; section aborted"),
                                ));
                            }
                            Ok(current) => {
                                let changed = diff_count(&current, &want);
                                if changed == 0 {
                                    let mut s = KhubSection::new(
                                        "macro",
                                        "unchanged",
                                        format!(
                                            "macro region already identical ({count} macro(s))"
                                        ),
                                        false,
                                    );
                                    s.changed = Some(0);
                                    s.verified = Some(true);
                                    sections.push(s);
                                } else {
                                    let mut s = KhubSection::new(
                                        "macro",
                                        "planned",
                                        format!(
                                            "write macro region ({count} macro(s), {changed} byte(s) differ)"
                                        ),
                                        false,
                                    );
                                    s.changed = Some(changed);
                                    s.write = Some(KhubWrite::Macro(want));
                                    sections.push(s);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // ── Adv-key history (full export only) ──
    match state.get("adv_history_hex") {
        None => sections.push(KhubSection::new(
            "adv_history",
            "skipped",
            "not present in export (capture with --full); adv-key history not restored".into(),
            true,
        )),
        Some(v) => {
            let want = (|| -> Result<Vec<u8>> {
                if let Some(e) = section_error(v) {
                    bail!("{e}");
                }
                let raw = parse_hex_bytes(v, "adv_history_hex")?;
                let blob = khub::advkey::validate_blob_base(&raw)?;
                validate_adv_values(&blob)?;
                Ok(blob.to_vec())
            })();
            match want {
                Err(e) => {
                    adv_bad = true;
                    sections.push(KhubSection::error("adv_history", format!("{e:#}")));
                }
                Ok(want) => {
                    adv_blob = Some(want.clone());
                    if kb.is_poisoned() {
                        adv_bad = true;
                        sections.push(KhubSection::error(
                            "adv_history",
                            "session poisoned by an earlier transport error; adv history not read or written".into(),
                        ));
                    } else {
                        // Double-read agreement, same gate as adv set:
                        // cmd 146 is unstable after a cmd-18 write.
                        let current = (|| -> Result<Vec<u8>> {
                            let first = kb.adv_key_config()?;
                            let a = khub::advkey::validate_blob_base(&first)?;
                            let second = kb.adv_key_config()?;
                            let b = khub::advkey::validate_blob_base(&second)?;
                            if a != b {
                                bail!(
                                    "live adv-key history read disagreed with itself on re-read — section aborted, retry shortly"
                                );
                            }
                            Ok(a.to_vec())
                        })();
                        match current {
                            Err(e) => {
                                adv_bad = true;
                                sections.push(KhubSection::error("adv_history", format!("{e:#}")));
                            }
                            Ok(current) => {
                                let changed = diff_count(&current, &want);
                                if changed == 0 {
                                    let mut s = KhubSection::new(
                                        "adv_history",
                                        "unchanged",
                                        "512-byte adv-key history already identical".into(),
                                        false,
                                    );
                                    s.changed = Some(0);
                                    s.verified = Some(true);
                                    sections.push(s);
                                } else {
                                    let mut s = KhubSection::new(
                                        "adv_history",
                                        "planned",
                                        format!(
                                            "write 512-byte adv-key history ({changed} byte(s) differ; cmd-18 persistence is unconfirmed on K1 Pro)"
                                        ),
                                        false,
                                    );
                                    s.changed = Some(changed);
                                    s.write = Some(KhubWrite::AdvHistory(want));
                                    sections.push(s);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // ── Read-only / unknown sections ──
    for key in ["device_info", "power"] {
        if state.get(key).is_some() {
            sections.push(KhubSection::new(
                key,
                "skipped",
                "read-only identity/state; nothing to restore".into(),
                false,
            ));
        }
    }
    if let Some(obj) = state.as_object() {
        for key in obj.keys() {
            if !matches!(
                key.as_str(),
                "device_info"
                    | "keymap"
                    | "profile"
                    | "power"
                    | "light_colors"
                    | "light_data_hex"
                    | "macro_hex"
                    | "adv_history_hex"
            ) {
                sections.push(KhubSection::new(
                    key,
                    "skipped",
                    "unknown section; not restored".into(),
                    true,
                ));
            }
        }
    }

    // ── Cross-section dependency checks ──
    // Adv bindings in the exported arg-0 keymap must reference a
    // non-empty history slot in the exported blob.
    if let (Some(blob), Some(arg0)) = (&adv_blob, &arg0_want) {
        let dangling: Vec<usize> = khub::advkey::scan_adv_bindings(arg0)
            .iter()
            .filter(|b| khub::advkey::binding_payload(blob, b).is_none())
            .map(|b| b.index)
            .collect();
        if !dangling.is_empty() {
            adv_bad = true;
            if let Some(s) = sections.iter_mut().find(|s| s.name == "adv_history") {
                s.status = "error".into();
                s.detail = format!(
                    "exported keymap slot(s) {dangling:?} bind adv history slots that are empty in the exported blob — adv section aborted"
                );
                s.incomplete = true;
                s.write = None;
            }
        }
    }
    // A planned keymap layer that binds macros/adv keys must not land
    // when its dependency section is malformed, nor reference a macro
    // index the exported region does not carry.
    for s in sections.iter_mut() {
        let Some(KhubWrite::Keymap { values, .. }) = &s.write else {
            continue;
        };
        let macro_refs: Vec<u32> = values
            .iter()
            .filter(|v| (*v >> 24) == 0x03)
            .copied()
            .collect();
        let adv_refs = values.iter().any(|v| matches!(v >> 24, 0x20..=0x22));
        let problem = if macro_bad && !macro_refs.is_empty() {
            Some(
                "layer binds macros but the macro section aborted — layer aborted before writing"
                    .to_string(),
            )
        } else if let Some(count) = macro_entry_count {
            macro_refs
                .iter()
                .find(|v| (*v & 0xFF) as usize >= count)
                .map(|v| {
                    format!(
                        "layer binds macro index {} but the exported region carries {count} macro(s) — layer aborted before writing",
                        v & 0xFF
                    )
                })
        } else {
            None
        }
        .or_else(|| {
            (adv_bad && adv_refs).then(|| {
                "layer binds adv keys but the adv_history section aborted — layer aborted before writing"
                    .to_string()
            })
        });
        if let Some(detail) = problem {
            s.status = "error".into();
            s.detail = detail;
            s.incomplete = true;
            s.write = None;
        }
    }

    Ok(KhubImportPlan { sections })
}

/// Execute a khub916 import plan. The unknown-UUID gate runs before
/// the first write packet (`--allow-unknown-model` is honoured via
/// [`khub::Khub916::set_allow_unknown_model`], set by the caller).
/// Sections apply in dependency order; a failed macro/adv write skips
/// dependent keymap layers, other sections still attempt, and every
/// outcome is recorded on the plan — partial failure is never
/// reported as success.
pub fn khub916_apply(kb: &mut khub::Khub916, plan: &mut KhubImportPlan) -> Result<()> {
    kb.ensure_writes_allowed()?;
    let mut order: Vec<usize> = (0..plan.sections.len())
        .filter(|&i| plan.sections[i].write.is_some())
        .collect();
    order.sort_by_key(|&i| {
        plan.sections[i]
            .write
            .as_ref()
            .map(KhubWrite::priority)
            .unwrap_or(u8::MAX)
    });
    let mut macro_failed = false;
    let mut adv_failed = false;
    for i in order {
        let write = plan.sections[i].write.take().expect("filtered above");
        // Dependency gate: never bind keymap slots into a macro/adv
        // table whose own write just failed.
        if let KhubWrite::Keymap { values, .. } = &write {
            let binds_macro = values.iter().any(|v| (v >> 24) == 0x03);
            let binds_adv = values.iter().any(|v| matches!(v >> 24, 0x20..=0x22));
            if (macro_failed && binds_macro) || (adv_failed && binds_adv) {
                let s = &mut plan.sections[i];
                s.status = "skipped".into();
                s.detail = format!(
                    "{} — skipped: {} write failed, refusing to bind into it",
                    s.detail,
                    if macro_failed && binds_macro {
                        "macro"
                    } else {
                        "adv_history"
                    }
                );
                s.incomplete = true;
                s.verified = Some(false);
                continue;
            }
        }
        if kb.is_poisoned() {
            let s = &mut plan.sections[i];
            s.status = "failed".into();
            s.detail = format!(
                "{} — not attempted: session poisoned by an earlier transport error",
                s.detail
            );
            s.incomplete = true;
            s.verified = Some(false);
            continue;
        }
        let outcome = match &write {
            KhubWrite::Macro(region) => kb.write_macro_region(region),
            KhubWrite::AdvHistory(blob) => kb.write_adv_key_config(blob),
            KhubWrite::Keymap { arg, values } => {
                // RMW path re-reads the base, cross-checks slot count
                // and re-runs the opaque-tag gate at write time.
                let values = values.clone();
                kb.write_keymap_rmw(*arg, 0, |cur| {
                    if cur.len() != values.len() {
                        bail!(
                            "keymap table has {} slots, export carries {} — refusing whole-table restore",
                            cur.len(),
                            values.len()
                        );
                    }
                    *cur = values;
                    Ok(())
                })
            }
            KhubWrite::CustomLight(colors) => kb.write_custom_light_colors(colors),
            KhubWrite::Profile(blob) => kb.write_profile(blob),
            KhubWrite::LightData(blob) => kb.write_light_data(blob),
        };
        let s = &mut plan.sections[i];
        match outcome {
            Ok(o) if o.verified => {
                s.status = "applied".into();
                s.detail = format!("{} — verified by read-back (cmd {})", s.detail, o.command);
                s.verified = Some(true);
            }
            Ok(o) => {
                s.status = "unverified".into();
                s.detail = format!(
                    "{} — sent (cmd {}) but read-back did not confirm; treat as not persisted",
                    s.detail, o.command
                );
                s.incomplete = true;
                s.verified = Some(false);
                match write {
                    KhubWrite::Macro(_) => macro_failed = true,
                    KhubWrite::AdvHistory(_) => adv_failed = true,
                    _ => {}
                }
            }
            Err(e) => {
                s.status = "failed".into();
                s.detail = format!("{} — FAILED: {e:#}", s.detail);
                s.incomplete = true;
                s.verified = Some(false);
                match write {
                    KhubWrite::Macro(_) => macro_failed = true,
                    KhubWrite::AdvHistory(_) => adv_failed = true,
                    _ => {}
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use omg_hid::Link;
    use std::time::Duration;

    // ── Schema validation ─────────────────────────────────────────────

    fn valid_doc() -> Value {
        json!({
            "schema": 1,
            "exported_at": "2026-11-24T00:00:00Z",
            "host": "test",
            "devices": [{
                "protocol": "khub916",
                "vid": 0x258a, "pid": 0x010c,
                "usage_page": 0xff00, "usage": 0,
                "model": "Gaming Keyboard",
                "profiles": [{ "name": "current", "state": { "power": { "percent": 100, "flags": 17 } } }],
            }],
        })
    }

    #[test]
    fn schema_accepts_valid_doc() {
        validate_profile(&valid_doc()).unwrap();
    }

    #[test]
    fn schema_rejects_wrong_version() {
        let mut d = valid_doc();
        d["schema"] = json!(2);
        assert!(validate_profile(&d)
            .unwrap_err()
            .to_string()
            .contains("schema 2"));
        d["schema"] = json!("1");
        assert!(validate_profile(&d).is_err());
    }

    #[test]
    fn schema_rejects_bad_protocol_and_shape() {
        let mut d = valid_doc();
        d["devices"][0]["protocol"] = json!("nope");
        assert!(validate_profile(&d).is_err());

        let mut d = valid_doc();
        d["devices"][0]["vid"] = json!(0x1_0000);
        assert!(validate_profile(&d).is_err());

        let mut d = valid_doc();
        d["devices"][0]["profiles"] = json!([{ "name": "x" }]); // no state
        assert!(validate_profile(&d).is_err());

        let mut d = valid_doc();
        d["devices"] = json!([]);
        assert!(validate_profile(&d).is_err());
        d = valid_doc();
        d.as_object_mut().unwrap().remove("devices");
        assert!(validate_profile(&d).is_err());
    }

    #[test]
    fn protocol_mapping_roundtrip() {
        assert_eq!(protocol_of(DeviceKind::HeKeyboardV2), "he-v2");
        assert_eq!(protocol_of(DeviceKind::CompxMouse), "compx");
        assert_eq!(protocol_of(DeviceKind::SparkPlayJoy), "sparkplayjoy");
        assert_eq!(protocol_of(DeviceKind::Khub916Wired), "khub916");
        assert_eq!(protocol_of(DeviceKind::Khub916Wireless), "khub916");
        assert!(kinds_for_protocol("he-v2").contains(&DeviceKind::HeKeyboardV2));
        assert!(kinds_for_protocol("khub916").contains(&DeviceKind::Khub916Wireless));
        assert!(kinds_for_protocol("bogus").is_empty());
    }

    #[test]
    fn device_entry_matching() {
        let d = valid_doc();
        let e = &d["devices"][0];
        assert!(device_matches_entry(
            DeviceKind::Khub916Wired,
            0x258a,
            0x010c,
            0xff00,
            e
        ));
        assert!(!device_matches_entry(
            DeviceKind::Khub916Wired,
            0x258a,
            0x010c,
            0x0001, // wrong usage page
            e
        ));
        assert!(!device_matches_entry(
            DeviceKind::HeKeyboardV2,
            0x258a,
            0x010c,
            0xff00,
            e
        ));
        // usage_page absent in file → matches on vid/pid/kind alone.
        let mut e2 = e.clone();
        e2.as_object_mut().unwrap().remove("usage_page");
        assert!(device_matches_entry(
            DeviceKind::Khub916Wireless,
            0x258a,
            0x010c,
            0x1234,
            &e2
        ));
    }

    // ── Mouse config JSON roundtrip ───────────────────────────────────

    #[test]
    fn mouse_config_json_roundtrip() {
        let want = pm::MouseConfig {
            report_rate: 2000,
            stage_count: 3,
            current_stage: 1,
            dpi: [800, 1600, 3200, 6400, 12800, 0, 0, 0],
            dpi_colors: [
                pm::Rgb { r: 255, g: 0, b: 0 },
                pm::Rgb { r: 0, g: 255, b: 0 },
                pm::Rgb::default(),
                pm::Rgb::default(),
                pm::Rgb::default(),
                pm::Rgb::default(),
                pm::Rgb::default(),
                pm::Rgb::default(),
            ],
            lod: 1,
            light: pm::Light {
                on: true,
                mode: 3,
                color: pm::Rgb { r: 1, g: 2, b: 3 },
                speed: 5,
                brightness: 7,
            },
            debounce: 4,
            motion_sync: true,
            sleep: 6,
            angle_snap: false,
            ripple: true,
            light_off_moving: false,
            sensor_mode: 1,
            buttons: [
                pm::Button {
                    kind: 1,
                    param: 0x0100,
                },
                pm::Button::default(),
                pm::Button {
                    kind: 2,
                    param: 0x0100,
                },
                pm::Button::default(),
                pm::Button::default(),
                pm::Button::default(),
            ],
        };
        let v = json!({ "config": serde_json::to_value(&want).unwrap() });
        let got = mouse_config_from_json(&v).unwrap();
        // No PartialEq on MouseConfig; compare via re-serialization.
        assert_eq!(
            serde_json::to_value(&got).unwrap(),
            serde_json::to_value(&want).unwrap()
        );
    }

    #[test]
    fn mouse_config_json_rejects_bad_shape() {
        assert!(mouse_config_from_json(&json!({})).is_err());
        let v = json!({ "config": { "dpi": [1,2,3] } });
        assert!(mouse_config_from_json(&v).is_err());
    }

    // ── HE perf / lighting JSON roundtrip ─────────────────────────────

    #[test]
    fn he_perf_json_roundtrip() {
        let p = he::KeyPerf {
            mode: he::MODE_RAPID,
            normal_press: 1.5,
            normal_release: 0.0,
            rt_first_touch: 0.8,
            rt_press: 0.2,
            rt_release: 1.0,
            press_deadzone: 0.1,
            release_deadzone: 0.05,
            axis: 3,
            calibrate: 1,
            axis_v2_id: 13232, // UFO switch → 3.5 mm limit
            axis_range_max: 3400,
            axis_coefficient: 42,
        };
        let j = perf_json(&p);
        let back = perf_from_json(&j).unwrap();
        assert_eq!(back, p);
        // Out-of-range actuation is rejected.
        let mut bad = j.clone();
        bad["normal_press"] = json!(9.9);
        assert!(perf_from_json(&bad).is_err());
        // Deadzone above 1 mm rejected.
        let mut bad = j.clone();
        bad["press_deadzone"] = json!(1.5);
        assert!(perf_from_json(&bad).is_err());
    }

    #[test]
    fn he_lighting_json_roundtrip() {
        let l = he::LightingBase {
            on: true,
            mode: 4,
            brightness: 80,
            speed: 30,
            direction: 1,
            color_index: 5,
        };
        let j = light_json(&l);
        assert_eq!(lighting_base_from_json(&j).unwrap(), l);
        let mut bad = j.clone();
        bad["color_index"] = json!(9);
        assert!(lighting_base_from_json(&bad).is_err());
        let mut bad = j.clone();
        bad["direction"] = json!("sideways");
        bad.as_object_mut().unwrap().remove("direction_id");
        assert!(lighting_base_from_json(&bad).is_err());
    }

    // ── khub916 export through a scripted feature-report link ─────────

    /// Scripted khub916 link: answers feature exchanges by request header.
    struct KhubMock {
        sent: Vec<(u8, Vec<u8>)>,
    }

    impl Link for KhubMock {
        fn write(&mut self, _id: u8, _data: &[u8]) -> Result<()> {
            Ok(())
        }
        fn read(&mut self, _t: Duration) -> Result<Option<Vec<u8>>> {
            Ok(None)
        }
        fn feature_exchange(
            &mut self,
            report_id: u8,
            payload: &[u8],
            _t: Duration,
        ) -> Result<Option<Vec<u8>>> {
            self.sent.push((report_id, payload.to_vec()));
            let cmd = payload[0];
            let arg = payload[1];
            // Echo the 7-byte header, then the payload.
            let mut resp = payload[..7].to_vec();
            match cmd {
                // device info (130): uuid K1 Pro + version + screen 0
                130 => {
                    resp.extend_from_slice(&[0x03, 0x00, 0x00, 0x00, 0x01, 0x97, 0x01, 0x00, 0x00])
                }
                // keymap read (131): 8 u32 BE values
                131 => {
                    for v in [
                        0x29u32,
                        0x35,
                        0x2B,
                        0x39,
                        0x0001_0004,
                        0x0D00_0000,
                        0,
                        0xDEAD_BEEF,
                    ] {
                        resp.extend_from_slice(&v.to_be_bytes());
                    }
                }
                // profile read (132): 128 bytes, sleep=30 at offset 24
                132 => {
                    let mut p = vec![0u8; 128];
                    p[24] = 30;
                    p[126] = 0x5A;
                    p[127] = 0xA5;
                    resp.extend_from_slice(&p);
                }
                // power read (135)
                135 => resp.extend_from_slice(&[0x64, 0x11]),
                // custom light read (134): 378 plane bytes
                134 => resp.extend_from_slice(&[0x5Au8; 378]),
                // light data read (138)
                138 => resp.extend_from_slice(&[0xA5u8; 483]),
                // macro read (133): erased region
                133 => resp.extend_from_slice(&[0u8; 512]),
                // adv history read (146): empty blob
                146 => resp.extend_from_slice(&[0u8; 512]),
                _ => bail!("mock: unexpected cmd {cmd}"),
            }
            let _ = arg;
            Ok(Some(resp))
        }
    }

    #[test]
    fn khub916_state_captures_all_sections() {
        let link = Box::new(KhubMock { sent: Vec::new() });
        let mut kb = khub::Khub916::new(link, 6);
        let st = khub916_state(&mut kb, false).unwrap();

        let info = &st["device_info"];
        assert_eq!(info["catalog_model"], "916_K1_PRO");
        // AGENTS.md §Safety 5: UUID redacted in profile export.
        assert_eq!(info["uuid"], "[redacted]");
        assert!(
            !serde_json::to_string(&st).unwrap().contains("030000000197"),
            "export must not contain the raw UUID"
        );

        // All 8 keymap args captured.
        let km = st["keymap"].as_object().unwrap();
        assert_eq!(km.len(), 8);
        assert_eq!(km["0"].as_array().unwrap().len(), 8);
        assert_eq!(km["0"][0], "0x00000029");
        assert_eq!(km["7"][7], "0xDEADBEEF");

        assert_eq!(st["profile"]["bytes"], 128);
        assert_eq!(st["profile"]["sleep_seconds"], 30);
        assert_eq!(st["profile"]["hex"].as_str().unwrap().len(), 256);

        assert_eq!(st["power"]["percent"], 100);
        assert_eq!(st["light_colors"].as_array().unwrap().len(), 126);

        // --full blobs are absent without the flag.
        assert!(st.get("light_data_hex").is_none());
        assert!(st.get("macro_hex").is_none());
        assert!(st.get("adv_history_hex").is_none());
    }

    #[test]
    fn khub916_state_full_adds_blobs() {
        let link = Box::new(KhubMock { sent: Vec::new() });
        let mut kb = khub::Khub916::new(link, 6);
        let st = khub916_state(&mut kb, true).unwrap();
        assert_eq!(st["light_data_hex"].as_str().unwrap().len(), 966);
        assert_eq!(st["macro_hex"].as_str().unwrap().len(), 1024);
        assert_eq!(st["adv_history_hex"].as_str().unwrap().len(), 1024);
        // A full capture passes the pre-import backup gate.
        khub916_backup_restorable(&st).unwrap();
    }

    // ── khub916 import: stateful mock device ──────────────────────────

    #[derive(Clone)]
    struct MockDevice {
        uuid: [u8; 6],
        keymap: Vec<Vec<u32>>,
        profile: Vec<u8>,
        colors: Vec<(u8, u8, u8)>,
        light: Vec<u8>,
        macro_region: Vec<u8>,
        adv: Vec<u8>,
        writes: Vec<u8>,
    }

    fn valid_profile(sleep: u8) -> Vec<u8> {
        let mut p = vec![0u8; 128];
        p[10] = 15;
        p[24] = sleep;
        p[56] = 0xFF;
        p[57] = 0xFF;
        p[126] = 0x5A;
        p[127] = 0xA5;
        p
    }

    fn macro_region_named(name: &str) -> Vec<u8> {
        let entries = vec![khub::macro916::MacroEntry {
            name: name.to_string(),
            steps: vec![khub::macro916::MacroStep {
                action: 0,
                delay_ms: 8,
                usage: 4,
                kind: khub::macro916::StepKind::Key,
            }],
        }];
        khub::macro916::pad_macro_region(&khub::macro916::build_macro_region(&entries).unwrap())
            .unwrap()
    }

    fn adv_blob_with_socd() -> Vec<u8> {
        let mut blob = vec![0u8; 512];
        blob[0..4].copy_from_slice(&0x0000_0004u32.to_be_bytes());
        blob[4..8].copy_from_slice(&0x0000_0005u32.to_be_bytes());
        blob
    }

    fn mock_device() -> MockDevice {
        // 126 slots per arg; arg 0 binds macro 0 + an SOCD adv slot,
        // arg 1 (Fn) carries an opaque tag-0x08 value that must survive
        // byte-identical when unchanged.
        let mut keymap: Vec<Vec<u32>> = (0..8)
            .map(|arg| {
                (0..126u32)
                    .map(|i| 0x04 + ((i + arg as u32) % 40))
                    .collect()
            })
            .collect();
        keymap[0][0] = khub::macro916::macro_key_value(1, 1, 0);
        keymap[0][1] = 0x2000_0000; // SOCD slot 0
        keymap[1][4] = 0x0802_0000; // opaque Fn value
        MockDevice {
            uuid: [0x03, 0, 0, 0, 0x01, 0x97], // catalog K1 Pro
            keymap,
            profile: valid_profile(30),
            colors: (0..126u8)
                .map(|i| (i, i.wrapping_add(1), i.wrapping_add(2)))
                .collect(),
            light: vec![0x11u8; 483],
            macro_region: macro_region_named("hello"),
            adv: adv_blob_with_socd(),
            writes: Vec::new(),
        }
    }

    struct StatefulMock(std::sync::Arc<std::sync::Mutex<MockDevice>>);

    impl Link for StatefulMock {
        fn write(&mut self, _id: u8, _data: &[u8]) -> Result<()> {
            Ok(())
        }
        fn read(&mut self, _t: Duration) -> Result<Option<Vec<u8>>> {
            Ok(None)
        }
        fn feature_write(&mut self, _id: u8, payload: &[u8]) -> Result<()> {
            let mut d = self.0.lock().unwrap();
            let cmd = payload[0];
            d.writes.push(cmd);
            match cmd {
                3 => {
                    let arg = payload[1] as usize;
                    let values: Vec<u32> = payload[7..7 + 126 * 4]
                        .chunks_exact(4)
                        .map(|c| u32::from_be_bytes([c[0], c[1], c[2], c[3]]))
                        .collect();
                    d.keymap[arg] = values;
                }
                4 => d.profile = payload[7..7 + 128].to_vec(),
                5 => d.macro_region = payload[7..7 + 512].to_vec(),
                6 => {
                    for i in 0..126 {
                        d.colors[i] = (payload[7 + i], payload[7 + 126 + i], payload[7 + 252 + i]);
                    }
                }
                10 => d.light = payload[7..7 + 483].to_vec(),
                18 => d.adv = payload[7..7 + 512].to_vec(),
                _ => bail!("mock: unexpected write cmd {cmd}"),
            }
            Ok(())
        }
        fn feature_exchange(
            &mut self,
            _report_id: u8,
            payload: &[u8],
            _t: Duration,
        ) -> Result<Option<Vec<u8>>> {
            let d = self.0.lock().unwrap();
            let cmd = payload[0];
            let arg = payload[1];
            let mut resp = payload[..7].to_vec();
            match cmd {
                130 => {
                    resp.extend_from_slice(&d.uuid);
                    resp.extend_from_slice(&[0x01, 0x00, 0x00]);
                }
                131 => {
                    for v in &d.keymap[arg as usize] {
                        resp.extend_from_slice(&v.to_be_bytes());
                    }
                }
                132 => resp.extend_from_slice(&d.profile),
                133 => resp.extend_from_slice(&d.macro_region),
                134 => {
                    for plane in 0..3 {
                        for c in &d.colors {
                            resp.push([c.0, c.1, c.2][plane]);
                        }
                    }
                }
                135 => resp.extend_from_slice(&[0x64, 0x11]),
                138 => resp.extend_from_slice(&d.light),
                146 => resp.extend_from_slice(&d.adv),
                _ => bail!("mock: unexpected read cmd {cmd}"),
            }
            Ok(Some(resp))
        }
    }

    fn stateful_kb(dev: &std::sync::Arc<std::sync::Mutex<MockDevice>>) -> khub::Khub916 {
        khub::Khub916::new(Box::new(StatefulMock(dev.clone())), 6)
    }

    #[test]
    fn khub916_export_import_round_trip() {
        let dev = std::sync::Arc::new(std::sync::Mutex::new(mock_device()));
        let exported = {
            let mut kb = stateful_kb(&dev);
            khub916_state(&mut kb, true).unwrap()
        };
        khub916_backup_restorable(&exported).unwrap();

        // Mutate the device away from the export in every writable
        // section (system args 4-7 stay identical, Fn opaque slot too).
        {
            let mut d = dev.lock().unwrap();
            for layer in d.keymap.iter_mut().take(4) {
                layer[10] = 0x0000_0029;
            }
            d.profile = valid_profile(5);
            d.colors = vec![(9, 9, 9); 126];
            d.light = vec![0x22u8; 483];
            d.macro_region = macro_region_named("other");
            d.adv = vec![0u8; 512];
            d.writes.clear();
        }

        let mut kb = stateful_kb(&dev);
        let mut plan = khub916_plan(&mut kb, &exported).unwrap();
        assert!(plan.has_writes(), "{:?}", plan.sections_json());
        assert!(!plan.incomplete(), "{:?}", plan.sections_json());
        // Planning is read-only.
        assert!(dev.lock().unwrap().writes.is_empty());

        khub916_apply(&mut kb, &mut plan).unwrap();
        assert!(plan.verified(), "{:?}", plan.sections_json());
        assert!(!plan.incomplete());

        let d = dev.lock().unwrap();
        // Dependency order: macro, adv, keymap, colours, profile, light.
        assert_eq!(d.writes, vec![5, 18, 3, 3, 3, 3, 6, 4, 10]);
        assert_eq!(d.profile, valid_profile(30));
        assert_eq!(d.light, vec![0x11u8; 483]);
        assert_eq!(d.macro_region, macro_region_named("hello"));
        assert_eq!(d.adv, adv_blob_with_socd());
        assert_eq!(d.keymap[0][0], khub::macro916::macro_key_value(1, 1, 0));
        assert_eq!(d.keymap[1][4], 0x0802_0000, "opaque Fn slot preserved");
        assert_ne!(d.colors[0], (9, 9, 9));
    }

    #[test]
    fn khub916_import_unchanged_is_no_write() {
        let dev = std::sync::Arc::new(std::sync::Mutex::new(mock_device()));
        let exported = {
            let mut kb = stateful_kb(&dev);
            khub916_state(&mut kb, true).unwrap()
        };
        let mut kb = stateful_kb(&dev);
        let plan = khub916_plan(&mut kb, &exported).unwrap();
        assert!(!plan.has_writes(), "{:?}", plan.sections_json());
        assert!(!plan.incomplete(), "{:?}", plan.sections_json());
        assert!(dev.lock().unwrap().writes.is_empty());
    }

    #[test]
    fn khub916_import_malformed_sections_abort_without_silent_success() {
        let dev = std::sync::Arc::new(std::sync::Mutex::new(mock_device()));
        let mut exported = {
            let mut kb = stateful_kb(&dev);
            khub916_state(&mut kb, true).unwrap()
        };
        // Corrupt several sections in different ways; leave profile
        // valid but different so one section still applies.
        exported["keymap"]["0"][3] = json!("not-a-value");
        exported["keymap"]["1"][4] = json!("0x00000029"); // overwrite opaque Fn slot
        exported["keymap"]["5"][0] = json!("0x00000029"); // system layer differs
        exported["light_data_hex"] = json!(hex_bytes(&[0u8; 480])); // not 483
        exported["macro_hex"] = json!(hex_bytes(&[0x3Cu8; 512])); // strict parse fails
        exported["adv_history_hex"] = json!(hex_bytes(&[0u8; 100])); // truncated
        exported["profile"]["hex"] = json!(hex_bytes(&valid_profile(7)));
        exported["profile"]["sleep_seconds"] = json!(7);
        dev.lock().unwrap().writes.clear();

        let mut kb = stateful_kb(&dev);
        let mut plan = khub916_plan(&mut kb, &exported).unwrap();
        assert!(plan.incomplete());
        let status = |name: &str| {
            plan.sections
                .iter()
                .find(|s| s.name == name)
                .map(|s| s.status.clone())
                .unwrap_or_default()
        };
        assert_eq!(status("keymap.0"), "error");
        assert_eq!(status("keymap.1"), "error", "opaque overwrite aborted");
        assert_eq!(status("keymap.5"), "skipped", "system arg never written");
        assert_eq!(status("light_data"), "error");
        assert_eq!(status("macro"), "error");
        assert_eq!(status("adv_history"), "error");
        assert_eq!(status("profile"), "planned");

        khub916_apply(&mut kb, &mut plan).unwrap();
        // Partial: profile landed, everything else reported, overall
        // never verified.
        assert!(plan.incomplete());
        assert!(!plan.verified());
        let d = dev.lock().unwrap();
        assert_eq!(d.writes, vec![4], "only the valid profile section wrote");
        assert_eq!(d.profile, valid_profile(7));
        assert_eq!(d.keymap[1][4], 0x0802_0000, "opaque slot untouched");
    }

    #[test]
    fn khub916_import_unknown_uuid_gate_and_override() {
        let mut device = mock_device();
        device.uuid = [0x09, 9, 9, 9, 9, 9]; // not in catalog
        let dev = std::sync::Arc::new(std::sync::Mutex::new(device));
        let exported = {
            let mut kb = stateful_kb(&dev);
            khub916_state(&mut kb, true).unwrap()
        };
        dev.lock().unwrap().profile = valid_profile(5);
        dev.lock().unwrap().writes.clear();

        // Without the override: gate refuses before any write packet.
        let mut kb = stateful_kb(&dev);
        let mut plan = khub916_plan(&mut kb, &exported).unwrap();
        assert!(plan.has_writes());
        let err = khub916_apply(&mut kb, &mut plan).unwrap_err();
        assert!(
            format!("{err:#}").contains("--allow-unknown-model"),
            "{err:#}"
        );
        assert!(dev.lock().unwrap().writes.is_empty());

        // With the explicit override the same plan applies.
        let mut kb = stateful_kb(&dev);
        kb.set_allow_unknown_model(true);
        let mut plan = khub916_plan(&mut kb, &exported).unwrap();
        khub916_apply(&mut kb, &mut plan).unwrap();
        assert!(plan.verified(), "{:?}", plan.sections_json());
        assert_eq!(dev.lock().unwrap().profile, valid_profile(30));
    }

    #[test]
    fn khub916_import_absent_full_sections_are_partial() {
        let dev = std::sync::Arc::new(std::sync::Mutex::new(mock_device()));
        let exported = {
            let mut kb = stateful_kb(&dev);
            khub916_state(&mut kb, false).unwrap() // no --full blobs
        };
        let mut kb = stateful_kb(&dev);
        let plan = khub916_plan(&mut kb, &exported).unwrap();
        assert!(plan.incomplete(), "non-full export cannot fully restore");
        for name in ["light_data", "macro", "adv_history"] {
            let s = plan.sections.iter().find(|s| s.name == name).unwrap();
            assert_eq!(s.status, "skipped", "{name}");
            assert!(s.incomplete, "{name}");
        }
        // And such a capture is not a restorable backup either.
        assert!(khub916_backup_restorable(&exported).is_err());
    }

    #[test]
    fn utc_timestamp_format() {
        let ts = utc_now();
        // YYYY-MM-DDTHH:MM:SSZ
        assert_eq!(ts.len(), 20);
        assert!(ts.ends_with('Z'));
        assert_eq!(utc_stamp().len(), 16);
    }

    #[test]
    fn mouse_config_truncation_rejected() {
        let base = |patch: &dyn Fn(&mut Value)| -> Value {
            let mut v = json!({"config": {
                "report_rate": 1000, "stage_count": 1, "current_stage": 0,
                "dpi": vec![800; pm::MAX_STAGES],
                "dpi_colors": vec![json!({"r":1,"g":2,"b":3}); pm::MAX_STAGES],
                "lod": 1,
                "light": {"on": true, "mode": 1, "color": {"r":1,"g":2,"b":3}, "speed": 1, "brightness": 1},
                "debounce": 1, "motion_sync": false, "sleep": 6,
                "angle_snap": false, "ripple": false, "light_off_moving": false,
                "sensor_mode": 0,
                "buttons": vec![json!({"kind":0,"param":0}); pm::BUTTON_SLOTS],
            }});
            patch(&mut v);
            v
        };
        assert!(mouse_config_from_json(&base(&|_| {})).is_ok());
        // 265 -> 9, 262 -> 6, 257 -> 1, 271 -> 15 would all wrap-pass
        // semantic checks if cast with `as`.
        for patch in [
            |v: &mut Value| v["config"]["light"]["brightness"] = json!(265),
            |v: &mut Value| v["config"]["sleep"] = json!(262),
            |v: &mut Value| v["config"]["sensor_mode"] = json!(257),
            |v: &mut Value| v["config"]["debounce"] = json!(271),
            |v: &mut Value| v["config"]["report_rate"] = json!(4294968296u64),
            |v: &mut Value| v["config"]["dpi"][0] = json!(4294968096u64),
            |v: &mut Value| v["config"]["buttons"][0]["param"] = json!(65537),
        ] {
            let v = base(&patch);
            assert!(mouse_config_from_json(&v).is_err(), "{v}");
        }
    }

    #[test]
    fn he_lighting_perf_truncation_rejected() {
        // brightness 356 -> 100, color_index 263 -> 7, direction 257 -> 1
        for (field, val) in [
            ("brightness", 356),
            ("speed", 356),
            ("color_index", 263),
            ("direction_id", 257),
            ("mode", 256),
        ] {
            let mut v = json!({"on": true, "mode": 1, "brightness": 50, "speed": 50,
                               "color_index": 1, "direction_id": 0});
            v[field] = json!(val);
            assert!(lighting_base_from_json(&v).is_err(), "{field}={val}");
        }
        let perf = |patch: &dyn Fn(&mut Value)| -> Value {
            let mut v = json!({"mode_id": 0, "axis_v2_id": 0,
                "normal_press": 1.0, "normal_release": 1.0, "rt_first_touch": 1.0,
                "rt_press": 1.0, "rt_release": 1.0, "press_deadzone": 0.0,
                "release_deadzone": 0.0, "axis": 0, "calibrate": 0,
                "axis_range_max": 0, "axis_coefficient": 0});
            patch(&mut v);
            v
        };
        assert!(perf_from_json(&perf(&|_| {})).is_ok());
        for patch in [
            |v: &mut Value| v["mode_id"] = json!(256),
            |v: &mut Value| v["axis"] = json!(256),
            |v: &mut Value| v["axis_v2_id"] = json!(65537),
            |v: &mut Value| v["axis_range_max"] = json!(65537),
        ] {
            assert!(perf_from_json(&perf(&patch)).is_err());
        }
    }
}
