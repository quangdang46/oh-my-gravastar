//! Device enumeration and GravaStar identity matching.
//!
//! Identity tables are taken from the official GravaStar Web HubX Pro device
//! tables (`docs/research/khub-webapp/index.js`, `916` / `916_wireLess`
//! protocol keys) and from `orbit-gravastar` protocol constants.

use std::ffi::CString;

use anyhow::{Context, Result};
use hidapi::HidApi;
use serde::Serialize;

use crate::link::HidLink;

// ── HE keyboard "v2" protocol ──────────────────────────────────────────
// orbit-gravastar/src/protocol/keyboard.rs

/// Vendor ids the official driver routes to the v2 (HE) protocol.
pub const HE_VIDS: [u16; 2] = [0x1ca6, 0x31e3];
pub const HE_USAGE_PAGE: u16 = 0xffb0;

/// Product ids the official web driver routes to the v2 (HE) protocol.
/// Kept as the decimal literals used upstream.
pub const HE_PIDS: [u16; 23] = [
    11272, 11273, 11282, 11275, 11276, 11288, 11289, 11296, 11297, 11290, 11291, 11292, 11293,
    11274, 11278, 11277, 4896, 11283, 11284, 11305, 11306, 11300, 11298,
];

// ── SparkPlayJoy 6x21 analog protocol ─────────────────────────────────
// HallJoy sparklink identities; matched on usage page + usage only.

pub const SPARKPLAYJOY_USAGE_PAGE: u16 = 0xffa0;
pub const SPARKPLAYJOY_USAGE: u16 = 1;

// ── Compx mice ─────────────────────────────────────────────────────────
// orbit-gravastar/src/protocol/mouse.rs

pub const MOUSE_VID: u16 = 0x3554;
pub const MOUSE_PIDS: [u16; 6] = [0xf54b, 0xf575, 0xf548, 0xf577, 0xf576, 0xf549];
pub const MOUSE_USAGE_PAGE: u16 = 0xff02;

// ── khub916 (K1 / K98 series, Web HubX Pro "916" protocol) ─────────────
// docs/research/khub-webapp/index.js device tables.
// VID 0x258A = 9610, VID 0x379A = 14234.

/// Wired identities from the `916` device table.
pub const KHUB916_WIRED: &[(u16, u16)] = &[
    (0x258a, 0x010c), // K1 Pro — "Gaming Keyboard" / "BY Tech"
    (0x258a, 0x019d),
    (0x258a, 0x0297),
    (0x258a, 0x02a5),
    (0x258a, 0x0296),
    (0x258a, 0x02dd),
    (0x258a, 0x02e9),
    (0x258a, 0x0293),
    (0x258a, 0x0294),
    (0x258a, 0x0295),
    (0x379a, 0xa001),
    (0x379a, 0xa000),
    (0x379a, 0xa004),
    (0x379a, 0xa008),
    (0x379a, 0xa005),
];

/// khub916 wired vendor collection: the WebHID driver requires
/// `usagePage >= 0xFF00` on a collection that has both feature and input
/// reports (docs/protocol-khub916.md §1). The K1 Pro exposes 7 HID
/// interfaces under one VID/PID; only this one speaks the protocol.
pub const KHUB916_WIRED_USAGE_PAGE_MIN: u16 = 0xff00;

/// Separate screen interface of screen-capable 916 models (K98 Pro
/// family, K80, Mercury NP PRO): VID 0x258A PID 0x01B4 (436) — the
/// `va["916"][0]` entry of the vendor catalog
/// (docs/protocol-khub916-screen.md §1). Write-only image target using
/// the same 519-byte feature-report layout; the JS driver never reads
/// replies on it.
pub const KHUB916_SCREEN: &[(u16, u16)] = &[(0x258a, 0x01b4)];

/// 2.4 GHz dongle identities from the `916_wireLess` device table
/// (duplicates removed). VID 0x3554 PID 0xfa09 is a wireless dongle and is
/// deliberately distinct from the wired Compx mouse PIDs.
pub const KHUB916_WIRELESS: &[(u16, u16)] = &[
    (0x3554, 0xfa09),
    (0x258a, 0x0150),
    (0x379a, 0xa002),
    (0x379a, 0xa009),
    (0x379a, 0xa006),
];

/// Which GravaStar protocol family a device belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceKind {
    /// Mercury HE keyboards, "v2" 64-byte report protocol (usage page 0xffb0).
    HeKeyboardV2,
    /// SparkPlayJoy 6x21 analog protocol (usage page 0xffa0, usage 1).
    SparkPlayJoy,
    /// Compx-chipset mice (usage page 0xff02, report 0x08).
    CompxMouse,
    /// K1/K98 series over USB cable (Web HubX Pro "916" protocol).
    Khub916Wired,
    /// K1/K98 series over the 2.4 GHz dongle ("916_wireLess" protocol).
    Khub916Wireless,
    /// Separate display interface of screen-capable 916 models
    /// (K98 Pro family): image writes only, no query path.
    Khub916Screen,
}

impl DeviceKind {
    /// Short human-readable label.
    pub fn label(self) -> &'static str {
        match self {
            DeviceKind::HeKeyboardV2 => "HE keyboard (v2 protocol)",
            DeviceKind::SparkPlayJoy => "SparkPlayJoy analog interface",
            DeviceKind::CompxMouse => "Compx mouse",
            DeviceKind::Khub916Wired => "K1-series keyboard (khub916, wired)",
            DeviceKind::Khub916Wireless => "K1-series keyboard (khub916, 2.4 GHz)",
            DeviceKind::Khub916Screen => "K1-series screen interface (khub916)",
        }
    }
}

/// Classify a raw HID interface into a known GravaStar identity.
/// Usage page of the 3554:FA09 receiver output collection (keylux
/// measured on the sibling AULA receiver; the 0xFF04 collection is a
/// trap returning a constant status block). Hardware-unverified on
/// K1 dongles, but accepting every collection is strictly worse:
/// a session opened on the trap can never answer.
pub const KHUB916_WIRELESS_FA09_USAGE_PAGE: u16 = 0xff02;

pub fn classify(vid: u16, pid: u16, usage_page: u16, usage: u16) -> Option<DeviceKind> {
    // fa09 special case first: only the output collection is a
    // wireless session; trap/other collections are near-misses
    // (diagnose), never sessions. Also precedes SparkPlayJoy.
    if (vid, pid) == (0x3554, 0xfa09) {
        return (usage_page == KHUB916_WIRELESS_FA09_USAGE_PAGE)
            .then_some(DeviceKind::Khub916Wireless);
    }
    if HE_VIDS.contains(&vid) && HE_PIDS.contains(&pid) && usage_page == HE_USAGE_PAGE {
        return Some(DeviceKind::HeKeyboardV2);
    }
    if usage_page == SPARKPLAYJOY_USAGE_PAGE && usage == SPARKPLAYJOY_USAGE {
        return Some(DeviceKind::SparkPlayJoy);
    }
    if vid == MOUSE_VID && MOUSE_PIDS.contains(&pid) && usage_page == MOUSE_USAGE_PAGE {
        return Some(DeviceKind::CompxMouse);
    }
    if KHUB916_WIRED.contains(&(vid, pid)) && usage_page >= KHUB916_WIRED_USAGE_PAGE_MIN {
        return Some(DeviceKind::Khub916Wired);
    }
    if KHUB916_SCREEN.contains(&(vid, pid)) && usage_page >= KHUB916_WIRED_USAGE_PAGE_MIN {
        return Some(DeviceKind::Khub916Screen);
    }
    if KHUB916_WIRELESS.contains(&(vid, pid)) {
        return Some(DeviceKind::Khub916Wireless);
    }
    None
}

/// Every VID:PID pair [`classify`] can accept, sorted and deduplicated.
///
/// This is the source of truth for `packaging/70-gravastar.rules`; a unit
/// test asserts the shipped udev rules match this list exactly
/// (anti-drift). Notes:
///
/// - HE keyboards are the full `HE_VIDS × HE_PIDS` cross-product that
///   `classify` accepts — not every combination is necessarily a real
///   product, but the rules must not silently lag the classifier.
/// - SparkPlayJoy is excluded: it is matched on usage page/usage only
///   and has no sourced VID:PID table, so no udev rule can cover it yet.
///   Do not invent a pair from test fixtures.
pub fn known_vid_pids() -> Vec<(u16, u16)> {
    let mut out: Vec<(u16, u16)> = Vec::new();
    for vid in HE_VIDS {
        for pid in HE_PIDS {
            out.push((vid, pid));
        }
    }
    for pid in MOUSE_PIDS {
        out.push((MOUSE_VID, pid));
    }
    out.extend_from_slice(KHUB916_WIRED);
    out.extend_from_slice(KHUB916_SCREEN);
    out.extend_from_slice(KHUB916_WIRELESS);
    out.sort_unstable();
    out.dedup();
    out
}

/// A detected GravaStar HID interface.
#[derive(Clone, Debug, Serialize)]
pub struct DeviceInfo {
    /// Opaque OS path used to reopen the device.
    pub path: String,
    pub vid: u16,
    pub pid: u16,
    pub product: Option<String>,
    pub manufacturer: Option<String>,
    pub usage_page: u16,
    pub usage: u16,
    pub kind: DeviceKind,
}

impl DeviceInfo {
    /// `VID:PID` in hex, e.g. `258A:010C`.
    pub fn vid_pid(&self) -> String {
        format!("{:04X}:{:04X}", self.vid, self.pid)
    }

    /// Open this device as a [`HidLink`]. Compx mice and the khub916
    /// wireless dongle use numbered reports (report id in byte 0 of
    /// reads; the wireless parser expects the 19-byte body only).
    pub fn open_link(&self) -> Result<HidLink> {
        let api = HidApi::new().context("failed to initialise hidapi")?;
        let path = CString::new(self.path.as_bytes()).context("device path contains NUL")?;
        let dev = api
            .open_path(&path)
            .with_context(|| format!("failed to open HID device {}", self.vid_pid()))?;
        let numbered = numbered_for(self.kind);
        Ok(HidLink::new(dev, numbered))
    }
}

/// Whether reads from this kind carry a report-id byte to strip.
/// Wireless included: without stripping, numbered input reports
/// arrive as 20 bytes and every 19-byte validation fails.
pub fn numbered_for(kind: DeviceKind) -> bool {
    matches!(kind, DeviceKind::CompxMouse | DeviceKind::Khub916Wireless)
}

/// Enumerate all HID interfaces and keep only known GravaStar identities.
pub fn find_devices() -> Result<Vec<DeviceInfo>> {
    let mut api = HidApi::new().context("failed to initialise hidapi")?;
    api.refresh_devices()
        .context("failed to refresh HID device list")?;
    let mut out = Vec::new();
    for d in api.device_list() {
        let (vid, pid, page, usage) = (d.vendor_id(), d.product_id(), d.usage_page(), d.usage());
        let Some(kind) = classify(vid, pid, page, usage) else {
            continue;
        };
        out.push(DeviceInfo {
            path: d.path().to_string_lossy().into_owned(),
            vid,
            pid,
            product: d.product_string().map(str::to_string),
            manufacturer: d.manufacturer_string().map(str::to_string),
            usage_page: page,
            usage,
            kind,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn khub916_wired_k1_pro_matches() {
        // Only the vendor collection (usage page >= 0xff00) speaks the
        // protocol; the keyboard's standard interfaces share the VID/PID.
        assert_eq!(
            classify(0x258a, 0x010c, 0xff00, 0),
            Some(DeviceKind::Khub916Wired)
        );
        assert_eq!(classify(0x258a, 0x010c, 0x0001, 0), None);
    }

    #[test]
    fn he_keyboard_matches() {
        assert_eq!(
            classify(0x1ca6, 11272, 0xffb0, 0),
            Some(DeviceKind::HeKeyboardV2)
        );
        assert_eq!(classify(0x1ca6, 11272, 0xff02, 0), None);
    }

    #[test]
    fn mouse_and_wireless_do_not_collide() {
        assert_eq!(
            classify(0x3554, 0xf54b, 0xff02, 0),
            Some(DeviceKind::CompxMouse)
        );
        assert_eq!(
            classify(0x3554, 0xfa09, 0xff02, 0),
            Some(DeviceKind::Khub916Wireless)
        );
        // Trap / standard / SparkPlayJoy-page collections of the same
        // receiver are not wireless sessions.
        assert_eq!(classify(0x3554, 0xfa09, 0xff04, 0), None);
        assert_eq!(classify(0x3554, 0xfa09, 0, 0), None);
        assert_eq!(classify(0x3554, 0xfa09, 0x0001, 0), None);
        assert_eq!(classify(0x3554, 0xfa09, 0xffa0, 1), None);
        // Other wireless dongle identities keep any-page matching
        // (no collection evidence for them yet).
        assert_eq!(
            classify(0x258a, 0x0150, 0, 0),
            Some(DeviceKind::Khub916Wireless)
        );
        assert!(numbered_for(DeviceKind::Khub916Wireless));
        assert!(numbered_for(DeviceKind::CompxMouse));
        assert!(!numbered_for(DeviceKind::Khub916Wired));
    }

    #[test]
    fn khub916_screen_interface_matches() {
        // K98 Pro screen: separate HID device, vendor usage page only.
        assert_eq!(
            classify(0x258a, 0x01b4, 0xff00, 0),
            Some(DeviceKind::Khub916Screen)
        );
        assert_eq!(classify(0x258a, 0x01b4, 0x0001, 0), None);
    }

    #[test]
    fn sparkplayjoy_matches_on_usage() {
        assert_eq!(
            classify(0x1ca5, 0x2201, 0xffa0, 1),
            Some(DeviceKind::SparkPlayJoy)
        );
        assert_eq!(classify(0x1ca5, 0x2201, 0xffa0, 2), None);
    }
    #[test]
    fn known_vid_pids_covers_classify_tables() {
        let known = known_vid_pids();
        // 46 HE cross-product + 6 mouse + 15 khub916 wired + 1 screen
        // + 5 wireless, no overlaps.
        assert_eq!(known.len(), 73);
        assert!(known.contains(&(0x258a, 0x010c))); // K1 Pro wired
        assert!(known.contains(&(0x3554, 0xfa09))); // khub916 dongle
        let mut sorted = known.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(known, sorted);
    }

    #[test]
    fn packaged_udev_rules_match_known_vid_pids() {
        // Anti-drift: packaging/70-gravastar.rules must grant exactly
        // the identities classify() accepts — no more, no fewer.
        let rules = include_str!("../../../packaging/70-gravastar.rules");
        let mut from_rules: Vec<(u16, u16)> = Vec::new();
        for line in rules.lines() {
            let line = line.trim();
            if !line.starts_with("SUBSYSTEM==") {
                continue;
            }
            assert!(
                line.starts_with("SUBSYSTEM==\"hidraw\""),
                "udev rules must be hidraw-only: {line}"
            );
            assert!(
                line.contains("TAG+=\"uaccess\""),
                "udev rule must use uaccess: {line}"
            );
            assert!(
                !line.contains("MODE"),
                "udev rule must not widen permissions with MODE: {line}"
            );
            let field = |name: &str| -> u16 {
                let pat = format!("ATTRS{{{name}}}==\"");
                let start = line.find(&pat).expect("rule field") + pat.len();
                u16::from_str_radix(&line[start..start + 4], 16).expect("hex id")
            };
            from_rules.push((field("idVendor"), field("idProduct")));
        }
        from_rules.sort_unstable();
        from_rules.dedup();
        assert_eq!(from_rules, known_vid_pids());
    }

    #[test]
    fn identity_tables_match_shared_parity_fixture() {
        // Issue #27: Rust identity tables and the web copies
        // (hid.ts / proto/he.ts / proto/mouse.ts / core/device-model.ts)
        // both assert against this fixture; drift on either side fails.
        let fx: serde_json::Value = serde_json::from_str(include_str!(
            "../../../schemas/fixtures/identity-catalog-layout.json"
        ))
        .expect("parity fixture parses");
        let nums = |v: &serde_json::Value| -> Vec<u16> {
            v.as_array()
                .expect("array")
                .iter()
                .map(|n| n.as_u64().expect("number") as u16)
                .collect()
        };
        let pairs = |v: &serde_json::Value| -> Vec<(u16, u16)> {
            v.as_array()
                .expect("array")
                .iter()
                .map(|p| {
                    let p = p.as_array().expect("pair");
                    (
                        p[0].as_u64().expect("vid") as u16,
                        p[1].as_u64().expect("pid") as u16,
                    )
                })
                .collect()
        };
        assert_eq!(HE_VIDS.to_vec(), nums(&fx["he"]["vids"]));
        assert_eq!(HE_PIDS.to_vec(), nums(&fx["he"]["pids"]));
        assert_eq!(
            HE_USAGE_PAGE,
            fx["he"]["usage_page"].as_u64().unwrap() as u16
        );
        assert_eq!(MOUSE_VID, fx["mouse"]["vid"].as_u64().unwrap() as u16);
        assert_eq!(MOUSE_PIDS.to_vec(), nums(&fx["mouse"]["pids"]));
        assert_eq!(
            MOUSE_USAGE_PAGE,
            fx["mouse"]["usage_page"].as_u64().unwrap() as u16
        );
        assert_eq!(KHUB916_WIRED, pairs(&fx["khub916"]["wired"]).as_slice());
        assert_eq!(
            KHUB916_WIRELESS,
            pairs(&fx["khub916"]["wireless"]).as_slice()
        );
        assert_eq!(KHUB916_SCREEN, pairs(&fx["khub916"]["screen"]).as_slice());
        assert_eq!(
            KHUB916_WIRED_USAGE_PAGE_MIN,
            fx["khub916"]["usage_page_min"].as_u64().unwrap() as u16
        );
    }
}
