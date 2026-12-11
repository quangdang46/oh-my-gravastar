//! GravaStar mice with a Compx chipset (2.4 GHz receiver or cable).
//!
//! Requests are output report 8 with a 16-byte payload
//! `[cmd, 0, addrHi, addrLo, len, data × 10, checksum]`, where
//! `(8 + sum of all 16 bytes) & 0xFF == 0x55`. Replies come back on input
//! report 8 with the same header; byte 1 is a status (0 ok, 1 failed).
//!
//! All settings live in a flash map read with 0x08 and written with 0x07.
//! Scalars are stored as `[value, 0x55 - value]`; longer records end in a
//! check byte that makes the record sum to 0x55. See `docs/protocol-mouse.md`.
//!
//! **Safety (docs/plan.md §2, non-negotiable):**
//! - Writes are restricted to the known `WRITABLE` flash ranges; every other
//!   address is refused before anything is sent.
//! - Pairing (`0x05`/`0x06`), factory reset (`0x09`), RF channel (`0x31`) and
//!   the bootloader range (`0xB0`–`0xB7`) are **never implemented** — there is
//!   intentionally no code path that can emit those commands.
//! - Firmware update traffic is not implemented.
//!
//! Ported from `orbit-gravastar/src/protocol/mouse.rs` (MIT).

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Result};
use omg_hid::{transfer, Link, NoAnswer};
use serde::Serialize;

pub const VID: u16 = 0x3554;
pub const PIDS: [u16; 6] = [0xf54b, 0xf575, 0xf548, 0xf577, 0xf576, 0xf549];
pub const USAGE_PAGE: u16 = 0xff02;
const RID: u8 = 8;

const CMD_INFO: u8 = 0x01;
const CMD_ONLINE: u8 = 0x03;
const CMD_BATTERY: u8 = 0x04;
const CMD_WRITE: u8 = 0x07;
const CMD_READ: u8 = 0x08;
const CMD_MOUSE_FW: u8 = 0x12;
const CMD_DONGLE_FW: u8 = 0x1d;

/// Flash addresses.
pub mod addr {
    pub const REPORT_RATE: u16 = 0;
    pub const STAGE_COUNT: u16 = 2;
    pub const CURRENT_STAGE: u16 = 4;
    pub const LOD: u16 = 10;
    pub const DPI: u16 = 12;
    pub const DPI_COLOR: u16 = 44;
    pub const BUTTONS: u16 = 96;
    pub const LIGHT: u16 = 160;
    pub const LIGHT_STATE: u16 = 167;
    pub const DEBOUNCE: u16 = 169;
    pub const MOTION_SYNC: u16 = 171;
    pub const SLEEP: u16 = 173;
    pub const ANGLE_SNAP: u16 = 175;
    pub const RIPPLE: u16 = 177;
    pub const LIGHT_OFF_MOVING: u16 = 179;
    pub const SENSOR_MODE: u16 = 185;
}

pub const MAX_STAGES: usize = 8;
pub const BUTTON_SLOTS: usize = 6;

/// Only these flash ranges are ever written. Everything else is refused.
const WRITABLE: [(u16, u16); 15] = [
    (addr::REPORT_RATE, 2),
    (addr::STAGE_COUNT, 2),
    (addr::CURRENT_STAGE, 2),
    (addr::LOD, 2),
    (addr::DPI, 4 * MAX_STAGES as u16),
    (addr::DPI_COLOR, 4 * MAX_STAGES as u16),
    (addr::BUTTONS, 4 * BUTTON_SLOTS as u16),
    (addr::LIGHT, 9),
    (addr::DEBOUNCE, 2),
    (addr::MOTION_SYNC, 2),
    (addr::SLEEP, 2),
    (addr::ANGLE_SNAP, 2),
    (addr::RIPPLE, 2),
    (addr::LIGHT_OFF_MOVING, 2),
    (addr::SENSOR_MODE, 2),
];

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Sensor {
    pub name: &'static str,
    pub max_dpi: u32,
    /// Highest DPI reachable without the ×2 range flag.
    pub base_max: u32,
    /// `(raw value, human label)` lift-off distance options.
    pub lod: &'static [(u8, &'static str)],
}

const PAW3395: Sensor = Sensor {
    name: "PAW3395",
    max_dpi: 26000,
    base_max: 26000,
    lod: &[(1, "1 mm"), (2, "2 mm")],
};
const PAW3950: Sensor = Sensor {
    name: "PAW3950",
    max_dpi: 32000,
    base_max: 30000,
    lod: &[(3, "0.7 mm"), (1, "1 mm"), (2, "2 mm")],
};

pub const REPORT_RATES: [u32; 7] = [125, 250, 500, 1000, 2000, 4000, 8000];
/// Sleep timeouts in units of 10 s.
pub const SLEEP_TIMES: [u8; 8] = [1, 3, 6, 12, 18, 30, 60, 90];

pub const BUTTON_DISABLED: u8 = 0;
pub const BUTTON_MOUSE: u8 = 1;
pub const BUTTON_DPI: u8 = 2;

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Identity {
    pub cid: u8,
    pub mid: u8,
    /// `true` when talking to the mouse over its cable, `false` via receiver.
    pub wired: bool,
    /// Highest polling rate the current link supports.
    pub max_rate: u32,
    pub sensor: Sensor,
    /// Product name from the model id, if known.
    pub model: Option<&'static str>,
}

/// GravaStar model ids (customer id 18), as named by the official driver ("GS X PRO", …).
pub fn model_name(mid: u8) -> Option<&'static str> {
    match mid {
        1 => Some("Mercury M1"),
        2 => Some("Mercury M2"),
        3 => Some("Mercury X Pro"),
        4 => Some("Mercury X"),
        5 => Some("Mercury X Air"),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct Battery {
    pub level: u8,
    pub charging: bool,
    pub millivolts: u16,
}

/// An RGB colour (`#[serde]` serialises as `"#rrggbb"` via `rgb_json` helpers
/// in the CLI; the struct itself is plain r/g/b fields).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    /// Parse `#rrggbb`, `rrggbb` or `r,g,b`.
    pub fn parse(s: &str) -> Result<Self> {
        let s = s.trim().trim_start_matches('#');
        if let Some((r, rest)) = s.split_once(',') {
            let (g, b) = rest
                .split_once(',')
                .ok_or_else(|| anyhow!("bad colour '{s}'"))?;
            return Ok(Self {
                r: r.trim().parse().map_err(|_| anyhow!("bad colour '{s}'"))?,
                g: g.trim().parse().map_err(|_| anyhow!("bad colour '{s}'"))?,
                b: b.trim().parse().map_err(|_| anyhow!("bad colour '{s}'"))?,
            });
        }
        if s.len() == 6 {
            let v = u32::from_str_radix(s, 16).map_err(|_| anyhow!("bad colour '{s}'"))?;
            return Ok(Self {
                r: (v >> 16) as u8,
                g: (v >> 8) as u8,
                b: v as u8,
            });
        }
        bail!("bad colour '{s}' (want #rrggbb or r,g,b)")
    }

    pub fn to_hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct Light {
    pub on: bool,
    pub mode: u8,
    pub color: Rgb,
    pub speed: u8,
    pub brightness: u8,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct Button {
    pub kind: u8,
    /// `0x0100` left, `0x0200` right, `0x0400` middle, `0x0800` back,
    /// `0x1000` forward for kind `BUTTON_MOUSE`; stage index for `BUTTON_DPI`.
    pub param: u16,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct MouseConfig {
    pub report_rate: u32,
    pub stage_count: usize,
    pub current_stage: usize,
    pub dpi: [u32; MAX_STAGES],
    pub dpi_colors: [Rgb; MAX_STAGES],
    pub lod: u8,
    pub light: Light,
    pub debounce: u8,
    pub motion_sync: bool,
    pub sleep: u8,
    pub angle_snap: bool,
    pub ripple: bool,
    pub light_off_moving: bool,
    pub sensor_mode: u8,
    pub buttons: [Button; BUTTON_SLOTS],
}

const VOLTAGE_TABLE: [u16; 21] = [
    3050, 3420, 3480, 3540, 3600, 3660, 3720, 3760, 3800, 3840, 3880, 3920, 3940, 3960, 3980, 4000,
    4020, 4040, 4060, 4080, 4110,
];

/// Battery percentage from cell voltage, as the official driver computes it.
fn voltage_to_percent(mv: u16, charging: bool) -> u8 {
    if mv >= VOLTAGE_TABLE[20] {
        return if charging { 99 } else { 100 };
    }
    if mv <= VOLTAGE_TABLE[0] {
        return 0;
    }
    let i = VOLTAGE_TABLE.iter().position(|&v| v > mv).unwrap_or(20);
    let (lo, hi) = (VOLTAGE_TABLE[i - 1] as f32, VOLTAGE_TABLE[i] as f32);
    ((mv as f32 - lo) / ((hi - lo) / 5.0) + (i as f32 - 1.0) * 5.0).round() as u8
}

/// Build a 16-byte request packet. `checksum` satisfies
/// `(8 + sum of all 16 bytes) & 0xFF == 0x55`.
///
/// Fail-closed (no silent truncation): `len` and `data` must each fit
/// the 10-byte data field, and a non-empty `data` must be exactly
/// `len` bytes. (Reads pass empty `data` with `len` = bytes wanted.)
pub fn packet(cmd: u8, address: u16, len: u8, data: &[u8]) -> Result<[u8; 16]> {
    // Command whitelist: blacklisted pairing/reset/RF commands can
    // never even be constructed through this constructor.
    let shape_ok = match cmd {
        CMD_INFO => len == 8 && data.len() == 8,
        CMD_ONLINE | CMD_BATTERY | CMD_MOUSE_FW | CMD_DONGLE_FW => len == 0 && data.is_empty(),
        CMD_READ => (1..=10).contains(&len) && data.is_empty(),
        CMD_WRITE => (1..=10).contains(&len) && data.len() == len as usize,
        _ => false,
    };
    if !shape_ok {
        bail!(
            "invalid mouse packet cmd {cmd:#04x} len {len} data {} bytes",
            data.len()
        );
    }
    if len > 10 {
        bail!("mouse packet len {len} exceeds 10-byte data field");
    }
    if data.len() > 10 {
        bail!(
            "mouse packet data {} bytes exceeds 10-byte data field",
            data.len()
        );
    }
    if !data.is_empty() && data.len() != len as usize {
        bail!("mouse packet len {len} != data length {}", data.len());
    }
    let mut p = [0u8; 16];
    p[0] = cmd;
    p[2..4].copy_from_slice(&address.to_be_bytes());
    p[4] = len;
    p[5..5 + data.len()].copy_from_slice(data);
    let sum = p[..15].iter().fold(0u8, |a, &b| a.wrapping_add(b));
    p[15] = 0x55u8.wrapping_sub(RID).wrapping_sub(sum);
    Ok(p)
}

fn pair(v: u8) -> [u8; 2] {
    [v, 0x55u8.wrapping_sub(v)]
}

/// Scalar/record encoding: append a check byte so the record sums to 0x55.
fn record(bytes: &[u8]) -> Vec<u8> {
    let sum = bytes.iter().fold(0u8, |a, &b| a.wrapping_add(b));
    let mut out = bytes.to_vec();
    out.push(0x55u8.wrapping_sub(sum));
    out
}

/// Does `r` answer request `pkt`? Exact 16-byte report, command echo,
/// flash address echo for read/write, and the wire checksum invariant
/// `(8 + sum of all 16 bytes) & 0xFF == 0x55` (same as requests).
fn reply_matches(pkt: &[u8; 16], r: &[u8]) -> bool {
    if r.len() != 16 || r[0] != pkt[0] {
        return false;
    }
    if (RID as u16 + r.iter().map(|&b| b as u16).sum::<u16>()) & 0xFF != 0x55 {
        return false;
    }
    if pkt[0] == CMD_READ || pkt[0] == CMD_WRITE {
        // Address + length echo; write replies also echo the data.
        if r[2] != pkt[2] || r[3] != pkt[3] || r[4] != pkt[4] {
            return false;
        }
        let len = pkt[4] as usize;
        if pkt[0] == CMD_WRITE && r[1] == 0 && (len > 10 || r[5..5 + len] != pkt[5..5 + len]) {
            return false;
        }
    }
    true
}

pub struct CompxMouse {
    link: Box<dyn Link>,
    pub identity: Option<Identity>,
}

impl CompxMouse {
    pub fn new(link: Box<dyn Link>) -> Self {
        Self {
            link,
            identity: None,
        }
    }

    pub fn matches(vid: u16, pid: u16, usage_page: u16) -> bool {
        vid == VID && PIDS.contains(&pid) && usage_page == USAGE_PAGE
    }

    fn request(&mut self, pkt: [u8; 16]) -> Result<[u8; 16]> {
        for _ in 0..5 {
            let answer = transfer(
                self.link.as_mut(),
                RID,
                &pkt,
                Duration::from_millis(250),
                // Exact length + command/address echo + wire checksum:
                // a stale, truncated or corrupt report must never be
                // parsed as this command's answer (its status/data bytes
                // would be fiction). Non-matching reports are discarded
                // by `transfer` and the wait continues.
                |r| reply_matches(&pkt, r),
            )?;
            if let Some(r) = answer {
                match r[1] {
                    0 => {}
                    1 => bail!("command 0x{:02x} rejected by the mouse", pkt[0]),
                    other => bail!(
                        "command 0x{:02x}: unknown mouse status byte {other}",
                        pkt[0]
                    ),
                }
                let mut out = [0u8; 16];
                out.copy_from_slice(&r[..16]);
                return Ok(out);
            }
        }
        Err(NoAnswer(format!("mouse command 0x{:02x}", pkt[0])).into())
    }

    // ── Status ─────────────────────────────────────────────────────────

    pub fn identify(&mut self) -> Result<Identity> {
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0x5eed);
        let challenge = seed.to_le_bytes();
        let d = self.request(packet(
            CMD_INFO,
            0,
            8,
            &[
                challenge[0],
                challenge[1],
                challenge[2],
                challenge[3],
                0,
                0,
                0,
                0,
            ],
        )?)?;
        if d[9] == 0 || d[10] == 0 {
            return Err(anyhow!("mouse offline"));
        }
        let (wired, max_rate) = match d[11] {
            1 => (false, 4000),
            4 => (false, 2000),
            5 => (false, 8000),
            2 => (true, 1000),
            3 => (true, 8000),
            _ => (false, 1000),
        };
        let sensor = if (3..=5).contains(&d[10]) {
            PAW3950
        } else {
            PAW3395
        };
        let model = if d[9] == 18 { model_name(d[10]) } else { None };
        let id = Identity {
            cid: d[9],
            mid: d[10],
            wired,
            max_rate,
            sensor,
            model,
        };
        self.identity = Some(id);
        Ok(id)
    }

    pub fn online(&mut self) -> Result<bool> {
        Ok(self.request(packet(CMD_ONLINE, 0, 0, &[])?)?[5] == 1)
    }

    pub fn battery(&mut self) -> Result<Battery> {
        let d = self.request(packet(CMD_BATTERY, 0, 0, &[])?)?;
        let charging = d[6] == 1;
        let millivolts = u16::from_be_bytes([d[7], d[8]]);
        let level = if d[9] == 1 {
            d[10]
        } else if millivolts > 0 {
            voltage_to_percent(millivolts, charging)
        } else {
            d[5]
        };
        Ok(Battery {
            level: level.min(100),
            charging,
            millivolts,
        })
    }

    /// `(mouse firmware, receiver firmware)`; the receiver part is `None`
    /// for wired links and for older receivers that don't answer.
    pub fn firmware(&mut self) -> Result<(String, Option<String>)> {
        let fmt = |d: [u8; 16]| format!("v{}.{:02x}", d[5], d[6]);
        let mouse = fmt(self.request(packet(CMD_MOUSE_FW, 0, 0, &[])?)?);
        let wired = self.identity.map(|i| i.wired).unwrap_or(false);
        // Older receivers don't answer the version query.
        let dongle = if wired {
            None
        } else {
            self.request(packet(CMD_DONGLE_FW, 0, 0, &[])?)
                .ok()
                .map(fmt)
        };
        Ok((mouse, dongle))
    }

    // ── Flash access ───────────────────────────────────────────────────

    pub fn read_flash(&mut self, address: u16, len: usize) -> Result<Vec<u8>> {
        // Checked end: address+len must not wrap the u16 flash space.
        let end = (address as u32)
            .checked_add(len as u32)
            .filter(|&e| e <= u16::MAX as u32 + 1)
            .ok_or_else(|| anyhow!("mouse flash read {address}+{len} overflows address space"))?;
        let _ = end;
        let mut out = Vec::with_capacity(len);
        for off in (0..len).step_by(10) {
            let n = (len - off).min(10);
            let addr = u16::try_from(address as u32 + off as u32)
                .map_err(|_| anyhow!("mouse flash read address overflow"))?;
            let d = self.request(packet(CMD_READ, addr, n as u8, &[])?)?;
            out.extend_from_slice(&d[5..5 + n]);
        }
        Ok(out)
    }

    /// Write raw bytes to flash. **Refuses any range outside `WRITABLE`.**
    fn write_flash(&mut self, address: u16, bytes: &[u8]) -> Result<()> {
        // Checked arithmetic in u32: a wrapping u16 end could land
        // back inside a WRITABLE range and pass the allowlist.
        let end = address as u32 + bytes.len() as u32;
        if end > u16::MAX as u32 + 1
            || !WRITABLE
                .iter()
                .any(|&(start, size)| address >= start && end <= start as u32 + size as u32)
        {
            bail!("refusing to write flash {address}+{}", bytes.len());
        }
        if !self.online()? {
            bail!("mouse offline — if it is on the wireless receiver, move it to wake the link");
        }
        for (i, chunk) in bytes.chunks(10).enumerate() {
            let addr = u16::try_from(address as u32 + (i * 10) as u32)
                .map_err(|_| anyhow!("mouse flash write address overflow"))?;
            self.request(packet(CMD_WRITE, addr, chunk.len() as u8, chunk)?)?;
        }
        Ok(())
    }

    fn write_value(&mut self, address: u16, v: u8) -> Result<()> {
        self.write_flash(address, &pair(v))
    }

    // ── Config ─────────────────────────────────────────────────────────

    pub fn read_config(&mut self) -> Result<MouseConfig> {
        let f = self.read_flash(0, 190)?;
        let rgb = |a: usize| Rgb {
            r: f[a],
            g: f[a + 1],
            b: f[a + 2],
        };
        let light = addr::LIGHT as usize;
        Ok(MouseConfig {
            report_rate: if f[0] >= 16 {
                f[0] as u32 / 16 * 2000
            } else {
                1000 / (f[0].max(1) as u32)
            },
            stage_count: (f[addr::STAGE_COUNT as usize] as usize).clamp(1, MAX_STAGES),
            current_stage: f[addr::CURRENT_STAGE as usize] as usize,
            dpi: std::array::from_fn(|i| decode_dpi(&f[addr::DPI as usize + 4 * i..])),
            dpi_colors: std::array::from_fn(|i| rgb(addr::DPI_COLOR as usize + 4 * i)),
            lod: f[addr::LOD as usize],
            light: Light {
                on: f[addr::LIGHT_STATE as usize] == 1,
                mode: f[light],
                color: rgb(light + 1),
                speed: f[light + 4].min(9),
                brightness: f[light + 5].min(9),
            },
            debounce: f[addr::DEBOUNCE as usize],
            motion_sync: f[addr::MOTION_SYNC as usize] == 1,
            sleep: f[addr::SLEEP as usize],
            angle_snap: f[addr::ANGLE_SNAP as usize] == 1,
            ripple: f[addr::RIPPLE as usize] == 1,
            light_off_moving: f[addr::LIGHT_OFF_MOVING as usize] == 1,
            sensor_mode: f[addr::SENSOR_MODE as usize],
            buttons: std::array::from_fn(|i| {
                let a = addr::BUTTONS as usize + 4 * i;
                Button {
                    kind: f[a],
                    param: u16::from_be_bytes([f[a + 1], f[a + 2]]),
                }
            }),
        })
    }

    /// The DPI button on the mouse changes this behind our back.
    pub fn current_stage(&mut self) -> Result<usize> {
        Ok(self.read_flash(addr::CURRENT_STAGE, 1)?[0] as usize)
    }

    fn sensor(&self) -> Sensor {
        self.identity.map(|i| i.sensor).unwrap_or(PAW3395)
    }

    /// Round a requested DPI to what the sensor can store.
    pub fn clamp_dpi(&self, dpi: u32) -> u32 {
        let s = self.sensor();
        let step = if dpi > s.base_max { 100 } else { 50 };
        ((dpi as f32 / step as f32).round() as u32 * step).clamp(50, s.max_dpi)
    }

    /// Encode a (already clamped) DPI into the 4-byte stage record.
    pub fn encode_dpi(&self, dpi: u32) -> Vec<u8> {
        let high = dpi > self.sensor().base_max;
        let raw = ((dpi / if high { 100 } else { 50 }).saturating_sub(1)).min(1023) as u16;
        let lo = (raw & 0xff) as u8;
        let hi = (raw >> 8) as u8 & 3;
        let flags = high as u8;
        record(&[lo, lo, (hi << 2) | (hi << 6) | flags | (flags << 4)])
    }

    // ── Setters ────────────────────────────────────────────────────────

    pub fn set_report_rate(&mut self, hz: u32) -> Result<()> {
        if !REPORT_RATES.contains(&hz) {
            bail!("invalid report rate {hz} Hz (valid: {REPORT_RATES:?})");
        }
        let v = if hz <= 1000 {
            1000 / hz
        } else {
            hz / 2000 * 16
        };
        self.write_value(addr::REPORT_RATE, v as u8)
    }

    pub fn set_dpi(&mut self, stage: usize, dpi: u32) -> Result<()> {
        if stage >= MAX_STAGES {
            bail!("invalid DPI stage {stage} (0..{})", MAX_STAGES - 1);
        }
        let rec = self.encode_dpi(self.clamp_dpi(dpi));
        self.write_flash(addr::DPI + 4 * stage as u16, &rec)
    }

    pub fn set_dpi_color(&mut self, stage: usize, c: Rgb) -> Result<()> {
        if stage >= MAX_STAGES {
            bail!("invalid DPI stage {stage} (0..{})", MAX_STAGES - 1);
        }
        self.write_flash(
            addr::DPI_COLOR + 4 * stage as u16,
            &record(&[c.r, c.g, c.b]),
        )
    }

    pub fn set_stage_count(&mut self, n: usize) -> Result<()> {
        if !(1..=MAX_STAGES).contains(&n) {
            bail!("invalid stage count {n} (1..={MAX_STAGES})");
        }
        self.write_value(addr::STAGE_COUNT, n as u8)
    }

    pub fn set_current_stage(&mut self, i: usize) -> Result<()> {
        if i >= MAX_STAGES {
            bail!("invalid stage {i} (0..{})", MAX_STAGES - 1);
        }
        self.write_value(addr::CURRENT_STAGE, i as u8)
    }

    pub fn set_lod(&mut self, v: u8) -> Result<()> {
        self.write_value(addr::LOD, v)
    }

    /// Wire range for speed/brightness is 0..=9 (a device may store 0
    /// and restore must reproduce it); user-facing CLI/schema restrict
    /// to 1..=9. Values >9 are rejected, never truncated.
    ///
    /// Write the whole lighting record, including when turning off:
    /// writing only the on/off byte would silently drop the requested
    /// mode/colour/speed/brightness, so a later "light on" (or a profile
    /// import that restores an off state) would resurrect stale values
    /// instead of the ones that were asked for.
    pub fn set_light(&mut self, l: &Light) -> Result<()> {
        if l.mode > 6 {
            bail!("invalid light mode {} (0..=6)", l.mode);
        }
        if l.speed > 9 || l.brightness > 9 {
            bail!(
                "light speed/brightness {}/{} out of range 0..=9",
                l.speed,
                l.brightness
            );
        }
        let mut bytes = record(&[
            l.mode,
            l.color.r,
            l.color.g,
            l.color.b,
            l.speed,
            l.brightness,
        ]);
        bytes.extend_from_slice(&pair(u8::from(l.on && l.mode != 0)));
        self.write_flash(addr::LIGHT, &bytes)
    }

    pub fn set_debounce(&mut self, ms: u8) -> Result<()> {
        if ms > 15 {
            bail!("debounce {ms} ms out of range 0..=15");
        }
        self.write_value(addr::DEBOUNCE, ms)
    }

    /// Write a `[v, 0x55-v]` pair flag (motion sync, angle snap, ripple,
    /// light-off-moving live at fixed addresses — see [`addr`]).
    pub fn set_flag(&mut self, address: u16, on: bool) -> Result<()> {
        // Defence in depth: only the four known flag addresses are allowed.
        if ![
            addr::MOTION_SYNC,
            addr::ANGLE_SNAP,
            addr::RIPPLE,
            addr::LIGHT_OFF_MOVING,
        ]
        .contains(&address)
        {
            bail!("not a flag address: {address}");
        }
        self.write_value(address, on as u8)
    }

    /// Sleep timeout as a raw flash byte; valid values are in [`SLEEP_TIMES`]
    /// (units of 10 s).
    pub fn set_sleep(&mut self, v: u8) -> Result<()> {
        if !SLEEP_TIMES.contains(&v) {
            bail!("invalid sleep timeout {v} (valid: {:?})", SLEEP_TIMES);
        }
        self.write_value(addr::SLEEP, v)
    }

    /// Sensor mode: 0 = LP, 1 = HP.
    pub fn set_sensor_mode(&mut self, v: u8) -> Result<()> {
        if v > 1 {
            bail!("invalid sensor mode {v} (0 = LP, 1 = HP)");
        }
        self.write_value(addr::SENSOR_MODE, v)
    }

    /// `slot` is 0..[`BUTTON_SLOTS`]; `param` semantics depend on `kind`
    /// (see [`Button`]).
    pub fn set_button(&mut self, slot: usize, b: Button) -> Result<()> {
        if slot >= BUTTON_SLOTS {
            bail!("invalid button slot {slot}");
        }
        let [hi, lo] = b.param.to_be_bytes();
        self.write_flash(addr::BUTTONS + 4 * slot as u16, &record(&[b.kind, hi, lo]))
    }
}

fn decode_dpi(rec: &[u8]) -> u32 {
    let raw = rec[0] as u32 | (((rec[2] >> 2) & 3) as u32) << 8;
    let mut dpi = (raw + 1) * 50;
    if rec[2] & 1 != 0 {
        dpi *= 2;
    }
    if rec[2] & 2 != 0 {
        dpi *= 2;
    }
    dpi
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// A link that never answers (for tests that don't touch the wire).
    struct NullLink;
    impl Link for NullLink {
        fn write(&mut self, _: u8, _: &[u8]) -> Result<()> {
            Ok(())
        }
        fn read(&mut self, _: Duration) -> Result<Option<Vec<u8>>> {
            Ok(None)
        }
    }

    #[test]
    fn packet_rejects_truncation_and_mismatch() {
        assert!(packet(CMD_WRITE, 0, 11, &[0u8; 11]).is_err()); // len > 10
        assert!(packet(CMD_WRITE, 0, 10, &[0u8; 11]).is_err()); // data > 10
        assert!(packet(CMD_WRITE, 0, 3, &[1, 2]).is_err()); // len != data
        assert!(packet(CMD_WRITE, 0, 0, &[1]).is_err());
        assert!(packet(CMD_READ, 0, 10, &[]).is_ok()); // read: empty data
                                                       // Blacklisted/unknown commands cannot be constructed at all.
        for cmd in [0x05u8, 0x06, 0x09, 0x31, 0xFF] {
            assert!(packet(cmd, 0, 0, &[]).is_err(), "cmd {cmd:#x}");
        }
        // Address+len overflow must not wrap into a writable range.
        let mut m = CompxMouse {
            link: Box::new(NullLink),
            identity: None,
        };
        assert!(m.read_flash(0xFFFE, 10).is_err());
        assert!(m.write_flash(0xFFFE, &[0u8; 10]).is_err());
        assert!(m.write_flash(0, &vec![0u8; 70_000]).is_err());
    }

    #[test]
    fn packets_match_captured_bytes() {
        // Battery request and "1000 Hz" write as seen on the wire.
        assert_eq!(packet(CMD_BATTERY, 0, 0, &[]).unwrap()[15], 0x49);
        let p = packet(CMD_WRITE, 0, 2, &pair(1)).unwrap();
        assert_eq!(p[..7], [0x07, 0, 0, 0, 2, 0x01, 0x54]);
        assert_eq!(p[15], 0xef);
        // Every packet satisfies the checksum invariant.
        for (cmd, len, data) in [
            (CMD_INFO, 8, &[1u8, 2, 3, 4, 5, 6, 7, 8][..]),
            (CMD_ONLINE, 0, &[][..]),
            (CMD_BATTERY, 0, &[][..]),
            (CMD_WRITE, 3, &[1u8, 2, 3][..]),
            (CMD_READ, 3, &[][..]),
            (CMD_MOUSE_FW, 0, &[][..]),
            (CMD_DONGLE_FW, 0, &[][..]),
        ] {
            let p = packet(cmd, 0x1234, len, data).unwrap();
            let sum = (0x08u16 + p.iter().map(|&b| b as u16).sum::<u16>()) & 0xff;
            assert_eq!(sum, 0x55, "cmd {cmd:#x}");
        }
    }

    #[test]
    fn dpi_roundtrip() {
        assert_eq!(decode_dpi(&[0x1f, 0x1f, 0x00, 0x17]), 1600);
        let m = CompxMouse {
            link: Box::new(NullLink),
            identity: None,
        };
        assert_eq!(m.encode_dpi(1600), vec![0x1f, 0x1f, 0x00, 0x17]);
        // PAW3950 base range: 30000 encodes with step 50, 31000 with step 100.
        assert_eq!(decode_dpi(&m.encode_dpi(30000)), 30000);
        assert_eq!(decode_dpi(&m.encode_dpi(31000)), 31000);
    }

    #[test]
    fn dpi_clamped_to_sensor() {
        let m = CompxMouse {
            link: Box::new(NullLink),
            identity: None,
        };
        // No identity → PAW3395 defaults: max 26000.
        assert_eq!(m.clamp_dpi(50_000), 26000);
        assert_eq!(m.clamp_dpi(1234), 1250);
    }

    #[test]
    fn battery_curve() {
        assert_eq!(voltage_to_percent(3900, false), 53);
        assert_eq!(voltage_to_percent(4200, true), 99);
        assert_eq!(voltage_to_percent(3050, false), 0);
        assert_eq!(voltage_to_percent(4110, false), 100);
    }

    fn reply(pkt: &[u8; 16], status: u8) -> Vec<u8> {
        let mut r = [0u8; 16];
        r[0] = pkt[0];
        r[1] = status;
        r[2] = pkt[2];
        r[3] = pkt[3];
        r[4] = pkt[4];
        r[5..15].copy_from_slice(&pkt[5..15]); // write replies echo data
        let sum = r[..15].iter().fold(0u8, |a, &b| a.wrapping_add(b));
        r[15] = 0x55u8.wrapping_sub(RID).wrapping_sub(sum);
        r.to_vec()
    }

    #[test]
    fn reply_validation_length_checksum_address() {
        let pkt = packet(CMD_READ, 160, 9, &[]).unwrap();
        let good = reply(&pkt, 0);
        assert!(reply_matches(&pkt, &good));
        // Truncated / padded reports are not answers.
        assert!(!reply_matches(&pkt, &good[..15]));
        let mut padded = good.clone();
        padded.push(0);
        assert!(!reply_matches(&pkt, &padded));
        // Corrupt checksum.
        let mut bad = good.clone();
        bad[5] ^= 0xFF;
        assert!(!reply_matches(&pkt, &bad));
        // Wrong flash address echo (stale answer to another read).
        let other = packet(CMD_READ, 161, 9, &[]).unwrap();
        assert!(!reply_matches(&pkt, &reply(&other, 0)));
        // Wrong command echo.
        let other = packet(CMD_BATTERY, 0, 0, &[]).unwrap();
        assert!(!reply_matches(&pkt, &reply(&other, 0)));
    }

    #[test]
    fn light_off_writes_full_record() {
        use std::sync::{Arc, Mutex};
        #[derive(Default)]
        struct Shared {
            sent: Vec<Vec<u8>>,
            replies: std::collections::VecDeque<Vec<u8>>,
        }
        struct SharedLink(Arc<Mutex<Shared>>);
        impl Link for SharedLink {
            fn write(&mut self, _: u8, data: &[u8]) -> Result<()> {
                self.0.lock().unwrap().sent.push(data.to_vec());
                Ok(())
            }
            fn read(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>> {
                if timeout.is_zero() {
                    return Ok(None);
                }
                Ok(self.0.lock().unwrap().replies.pop_front())
            }
        }
        let online_pkt = packet(CMD_ONLINE, 0, 0, &[]).unwrap();
        let mut online = reply(&online_pkt, 0);
        online[5] = 1;
        let sum = online[..15].iter().fold(0u8, |a, &b| a.wrapping_add(b));
        online[15] = 0x55u8.wrapping_sub(RID).wrapping_sub(sum);
        // Reply must echo the written record (reply_matches enforces it).
        let rec = [3u8, 1, 2, 3, 4, 5];
        let chk = 0x55u8.wrapping_sub(rec.iter().fold(0u8, |a, &b| a.wrapping_add(b)));
        let write_pkt = packet(
            CMD_WRITE,
            addr::LIGHT,
            9,
            &[rec[0], rec[1], rec[2], rec[3], rec[4], rec[5], chk, 0, 0x55],
        )
        .unwrap();
        let state = Arc::new(Mutex::new(Shared {
            sent: Vec::new(),
            replies: [online, reply(&write_pkt, 0)].into(),
        }));
        let mut m = CompxMouse {
            link: Box::new(SharedLink(state.clone())),
            identity: None,
        };
        let light = Light {
            on: false,
            mode: 3,
            color: Rgb { r: 1, g: 2, b: 3 },
            speed: 4,
            brightness: 5,
        };
        m.set_light(&light).unwrap();
        let st = state.lock().unwrap();
        // online query + ONE full-record write at LIGHT (not a lone
        // LIGHT_STATE byte): mode/colour/speed/brightness preserved,
        // on/off pair cleared.
        assert_eq!(st.sent.len(), 2);
        let w = &st.sent[1];
        assert_eq!(w[0], CMD_WRITE);
        assert_eq!(u16::from_be_bytes([w[2], w[3]]), addr::LIGHT);
        assert_eq!(w[4], 9);
        assert_eq!(&w[5..11], &[3, 1, 2, 3, 4, 5]);
        assert_eq!(&w[12..14], &[0, 0x55]); // pair(0)
                                            // Out-of-range values refused before any packet.
        drop(st);
        let mut m2 = CompxMouse {
            link: Box::new(NullLink),
            identity: None,
        };
        assert!(m2
            .set_light(&Light {
                brightness: 200,
                ..light
            })
            .is_err());
        assert!(m2.set_report_rate(0).is_err());
        assert!(m2.set_stage_count(0).is_err());
        assert!(m2.set_debounce(16).is_err());
    }

    #[test]
    fn writes_outside_writable_ranges_are_refused() {
        // SAFETY blacklist at the flash-address level: addresses outside the
        // WRITABLE allowlist are refused before the link is touched.
        // (Commands 0x05/0x06/0x09/0x31 are blacklisted at the command layer —
        // this crate only ever emits 0x01/0x03/0x04/0x07/0x08/0x12/0x1d.)
        // Gaps between known ranges, the bootloader range and beyond the map.
        for addr in [6u16, 7, 8, 9, 0x80, 0xB0, 0xB7, 190, 255] {
            let mut m = CompxMouse {
                link: Box::new(NullLink),
                identity: None,
            };
            let err = m.write_flash(addr, &[1, 2]).expect_err("must be refused");
            assert!(
                err.to_string().contains("refusing to write"),
                "addr {addr:#x}: {err}"
            );
        }
        // Spot-check the allowlist predicate itself.
        let allowed = |address: u16, len: usize| {
            let end = address + len as u16;
            WRITABLE
                .iter()
                .any(|&(start, size)| address >= start && end <= start + size)
        };
        assert!(!allowed(6, 2)); // gap between CURRENT_STAGE and LOD
        assert!(!allowed(9, 1)); // last gap byte before LOD
        assert!(!allowed(0xB0, 2)); // bootloader range
        assert!(!allowed(addr::DPI, 4 * MAX_STAGES + 1)); // past end of range
        assert!(allowed(addr::DPI, 4));
        assert!(allowed(addr::LIGHT, 9));
    }
}

#[cfg(test)]
mod prop_tests {
    use super::*;
    use proptest::prelude::*;
    use std::time::Duration;

    /// A link that never answers (for encode-side properties).
    struct NullLink;
    impl Link for NullLink {
        fn write(&mut self, _: u8, _: &[u8]) -> Result<()> {
            Ok(())
        }
        fn read(&mut self, _: Duration) -> Result<Option<Vec<u8>>> {
            Ok(None)
        }
    }

    /// Scripted flash: answers every CMD_READ with the matching 10-byte
    /// slice of a fixed 190-byte flash image.
    struct FlashLink {
        flash: Vec<u8>,
        last: Option<[u8; 16]>,
    }

    impl Link for FlashLink {
        fn write(&mut self, _: u8, data: &[u8]) -> Result<()> {
            let mut p = [0u8; 16];
            let n = data.len().min(16);
            p[..n].copy_from_slice(&data[..n]);
            self.last = Some(p);
            Ok(())
        }
        fn read(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>> {
            if timeout.is_zero() {
                return Ok(None);
            }
            let Some(p) = self.last else {
                return Ok(None);
            };
            let addr = u16::from_be_bytes([p[2], p[3]]) as usize;
            let n = (p[4] as usize).min(10);
            let mut r = [0u8; 16];
            r[0] = p[0];
            r[1] = 0;
            r[2] = p[2];
            r[3] = p[3];
            r[4] = n as u8;
            for i in 0..n {
                r[5 + i] = self.flash.get(addr + i).copied().unwrap_or(0);
            }
            let sum = r[..15].iter().fold(0u8, |a, &b| a.wrapping_add(b));
            r[15] = 0x55u8.wrapping_sub(RID).wrapping_sub(sum);
            Ok(Some(r.to_vec()))
        }
    }

    proptest! {
        /// Every valid-shape request packet satisfies the wire
        /// checksum invariant; arbitrary shapes are rejected iff they
        /// violate the command whitelist.
        #[test]
        fn packet_checksum_invariant(
            address in any::<u16>(),
            (cmd, len, data) in prop_oneof![
                prop::collection::vec(any::<u8>(), 8)
                    .prop_map(|d| (CMD_INFO, 8u8, d)),
                Just((CMD_ONLINE, 0u8, Vec::new())),
                Just((CMD_BATTERY, 0u8, Vec::new())),
                (1u8..=10).prop_flat_map(|len| {
                    prop::collection::vec(any::<u8>(), len as usize)
                        .prop_map(move |d| (CMD_WRITE, len, d))
                }),
                (1u8..=10).prop_map(|len| (CMD_READ, len, Vec::new())),
            ],
        ) {
            let p = packet(cmd, address, len, &data).unwrap();
            prop_assert_eq!(p[0], cmd);
            prop_assert_eq!(p[4], len);
            let sum = (0x08u16 + p.iter().map(|&b| b as u16).sum::<u16>()) & 0xff;
            prop_assert_eq!(sum, 0x55);
        }

        /// `decode_dpi` is total on any record and bounded: raw is at most
        /// 10 bits, flags multiply by at most 4 → ≤ 1024*50*4.
        #[test]
        fn decode_dpi_bounded(rec in prop::collection::vec(any::<u8>(), 3..=8)) {
            let dpi = decode_dpi(&rec);
            prop_assert!((50..=204800).contains(&dpi), "dpi={dpi}");
        }

        /// clamp→encode→decode reproduces the clamped DPI exactly for the
        /// default PAW3395 sensor (every clamped value is a multiple of 50
        /// ≤ 26000, i.e. raw ≤ 519 < 1024).
        #[test]
        fn dpi_encode_decode_roundtrip(dpi in any::<u32>()) {
            let m = CompxMouse { link: Box::new(NullLink), identity: None };
            let clamped = m.clamp_dpi(dpi);
            prop_assert!((50..=26000).contains(&clamped));
            prop_assert_eq!(clamped % 50, 0);
            prop_assert_eq!(decode_dpi(&m.encode_dpi(clamped)), clamped);
        }

        /// An arbitrary 190-byte flash image decodes without panic and
        /// every derived field stays inside its documented bounds.
        #[test]
        fn read_config_never_panics_on_arbitrary_flash(
            mut flash in prop::collection::vec(any::<u8>(), 190..=190),
        ) {
            flash.resize(190, 0);
            let link = Box::new(FlashLink { flash, last: None });
            let mut m = CompxMouse { link, identity: None };
            let cfg = m.read_config().expect("read_config must not fail on a full flash image");
            prop_assert!((1..=MAX_STAGES).contains(&cfg.stage_count));
            prop_assert!(cfg.dpi.iter().all(|&d| (50..=204800).contains(&d)));
            prop_assert!(cfg.light.speed <= 9);
            prop_assert!(cfg.light.brightness <= 9);
        }
    }
}
