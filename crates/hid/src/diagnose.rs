//! Enumeration-only diagnostics for unsupported / unknown variants.
//!
//! Modelled on keylux's `diagnose` (SibteProf/keylux, MIT OR Apache-2.0;
//! idea ported, no code copied — see docs/research/keylux-lessons.md):
//! list *every* HID collection the OS exposes, not just the ones
//! [`classify`] accepts, annotate each with a supported / unsupported /
//! near-miss / unknown verdict, and never open a device handle or send
//! a protocol command. Identification by trying writes is exactly what
//! this exists to avoid.
//!
//! Privacy (AGENTS.md Safety §5): the report structs deliberately have
//! no `path` or `serial` field, and [`list_all_collections`] never reads
//! them from hidapi, so a diagnose report is safe to attach to a public
//! issue as-is.

use anyhow::{Context, Result};
use hidapi::HidApi;
use serde::Serialize;

use crate::devices::{
    classify, known_vid_pids, DeviceKind, HE_PIDS, HE_USAGE_PAGE, HE_VIDS, KHUB916_SCREEN,
    KHUB916_WIRED, KHUB916_WIRED_USAGE_PAGE_MIN, KHUB916_WIRELESS, MOUSE_PIDS, MOUSE_USAGE_PAGE,
    MOUSE_VID, SPARKPLAYJOY_USAGE, SPARKPLAYJOY_USAGE_PAGE,
};

/// One HID collection as enumerated by the OS. Enumeration metadata
/// only — no path, no serial, and nothing here required opening the
/// device.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct HidCollection {
    pub vid: u16,
    pub pid: u16,
    pub usage_page: u16,
    pub usage: u16,
    pub product: Option<String>,
    pub manufacturer: Option<String>,
    /// USB interface number (`-1` when the OS does not report one).
    pub interface_number: i32,
    /// USB `bcdDevice` release number.
    pub release_number: u16,
}

impl HidCollection {
    /// `VID:PID` in hex, e.g. `258A:010C`.
    pub fn vid_pid(&self) -> String {
        format!("{:04X}:{:04X}", self.vid, self.pid)
    }
}

/// Verdict for one collection in a diagnose report.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnoseStatus {
    /// [`classify`] accepts it and the CLI has a usable path for it.
    Supported,
    /// Known identity, but no usable CLI path yet (khub916 wireless /
    /// screen: hardware-unverified, see README "Limitations").
    Unsupported,
    /// Close to a known identity — known VID with unknown PID, known
    /// VID:PID on the wrong usage page, family usage page with an
    /// unknown identity. The interesting case for variant reports.
    NearMiss,
    /// No relation to any known GravaStar identity.
    Unknown,
}

/// A collection plus its diagnose verdict and human-readable notes.
#[derive(Clone, Debug, Serialize)]
pub struct DiagnosedCollection {
    pub vid: u16,
    pub pid: u16,
    pub vid_pid: String,
    pub usage_page: u16,
    pub usage: u16,
    pub product: Option<String>,
    pub manufacturer: Option<String>,
    pub interface_number: i32,
    pub release_number: u16,
    /// The [`classify`] verdict, when the identity is known at all.
    pub kind: Option<DeviceKind>,
    pub kind_label: Option<&'static str>,
    pub status: DiagnoseStatus,
    pub notes: Vec<String>,
}

/// Identities shared with non-GravaStar hardware, with sources. A match
/// here is a warning, not an unsupported-variant claim: VID:PID alone
/// cannot prove which brand's board this is, so writes must not be
/// identity-gated on it (see the unknown-UUID gate in
/// docs/research/keylux-lessons.md). Do not add entries without a
/// source citation.
const SHARED_IDENTITIES: &[(u16, u16, &str)] = &[
    (
        0x258a,
        0x010c,
        "shared identity: 258A:010C is also the AULA F75 wired keyboard \
         (keylux docs/PROTOCOL.md); VID:PID alone does not prove this is \
         a GravaStar board",
    ),
    (
        0x3554,
        0xfa09,
        "shared identity: 3554:FA09 is the Sinowealth/Compx 2.4 GHz \
         receiver also used by the AULA F75 (keylux docs/PROTOCOL.md)",
    ),
];

fn shared_identity_note(vid: u16, pid: u16) -> Option<&'static str> {
    SHARED_IDENTITIES
        .iter()
        .find(|&&(v, p, _)| v == vid && p == pid)
        .map(|&(_, _, note)| note)
}

/// Every vendor id appearing in the identity tables.
fn known_vid(vid: u16) -> bool {
    HE_VIDS.contains(&vid)
        || vid == MOUSE_VID
        || KHUB916_WIRED.iter().any(|&(v, _)| v == vid)
        || KHUB916_SCREEN.iter().any(|&(v, _)| v == vid)
        || KHUB916_WIRELESS.iter().any(|&(v, _)| v == vid)
}

/// Assess one enumerated collection. Pure: synthetic collections in
/// tests exercise every branch without hardware.
pub fn assess_collection(c: &HidCollection) -> DiagnosedCollection {
    let kind = classify(c.vid, c.pid, c.usage_page, c.usage);
    let mut notes: Vec<String> = Vec::new();
    if let Some(note) = shared_identity_note(c.vid, c.pid) {
        notes.push(note.to_string());
    }

    let status = match kind {
        Some(DeviceKind::Khub916Wireless) => {
            notes.push(
                "khub916 wireless transport is hardware-unverified and \
                 disabled in the CLI; use a wired connection"
                    .to_string(),
            );
            if (c.vid, c.pid) == (0x3554, 0xfa09) {
                // Keylux measured this receiver family exposing two
                // vendor collections: the real output channel on usage
                // page 0xFF02 and a trap feature collection on 0xFF04
                // that returns a constant status block (keylux
                // docs/PROTOCOL.md). Hypothesis for K1 dongles until
                // live-verified here.
                match c.usage_page {
                    0xff04 => notes.push(
                        "usage page 0xFF04: on the sibling AULA receiver \
                         this is a trap collection returning a constant \
                         status block, not the output channel (keylux \
                         docs/PROTOCOL.md; unverified on K1 dongles)"
                            .to_string(),
                    ),
                    0xff02 => notes.push(
                        "usage page 0xFF02 matches the output collection \
                         keylux measured on the sibling AULA receiver \
                         (unverified on K1 dongles)"
                            .to_string(),
                    ),
                    _ => notes.push(
                        "keylux measured the sibling receiver's output \
                         collection on usage page 0xFF02 and a trap \
                         collection on 0xFF04 (unverified on K1 dongles)"
                            .to_string(),
                    ),
                }
            }
            DiagnoseStatus::Unsupported
        }
        Some(DeviceKind::Khub916Screen) => {
            notes.push(
                "khub916 screen interface is write-only, hardware-\
                 unverified, and screen writes are not implemented"
                    .to_string(),
            );
            DiagnoseStatus::Unsupported
        }
        Some(DeviceKind::SparkPlayJoy) => {
            notes.push("SparkPlayJoy support is read-only".to_string());
            DiagnoseStatus::Supported
        }
        Some(_) => DiagnoseStatus::Supported,
        None => assess_unclassified(c, &mut notes),
    };

    DiagnosedCollection {
        vid: c.vid,
        pid: c.pid,
        vid_pid: c.vid_pid(),
        usage_page: c.usage_page,
        usage: c.usage,
        product: c.product.clone(),
        manufacturer: c.manufacturer.clone(),
        interface_number: c.interface_number,
        release_number: c.release_number,
        kind,
        kind_label: kind.map(DeviceKind::label),
        status,
        notes,
    }
}

/// Near-miss / unknown verdict for a collection [`classify`] rejected.
fn assess_unclassified(c: &HidCollection, notes: &mut Vec<String>) -> DiagnoseStatus {
    let (vid, pid, page) = (c.vid, c.pid, c.usage_page);
    let mut near_miss = false;

    if known_vid_pids().contains(&(vid, pid)) {
        // Known identity, wrong collection. Name the expected usage
        // page per family so the report is actionable.
        near_miss = true;
        if HE_VIDS.contains(&vid) && HE_PIDS.contains(&pid) {
            notes.push(format!(
                "known HE keyboard identity, but usage page 0x{page:04X} \
                 is not the HE vendor page 0x{HE_USAGE_PAGE:04X}"
            ));
        } else if vid == MOUSE_VID && MOUSE_PIDS.contains(&pid) {
            notes.push(format!(
                "known Compx mouse identity, but usage page 0x{page:04X} \
                 is not the mouse vendor page 0x{MOUSE_USAGE_PAGE:04X}"
            ));
        } else if KHUB916_WIRED.contains(&(vid, pid)) || KHUB916_SCREEN.contains(&(vid, pid)) {
            notes.push(format!(
                "known khub916 identity, but usage page 0x{page:04X} is \
                 below the vendor-collection minimum \
                 0x{KHUB916_WIRED_USAGE_PAGE_MIN:04X}; standard \
                 keyboard/consumer collections of the same board share \
                 this VID:PID and are expected to look like this — the \
                 vendor collection is a separate interface"
            ));
        } else {
            notes.push("known identity on an unexpected usage page".to_string());
        }
    } else if known_vid(vid) {
        near_miss = true;
        notes.push(format!(
            "known vendor id 0x{vid:04X} with unknown product id \
             0x{pid:04X}: possible unsupported variant — attach this \
             report to an issue (see README, reporting an unsupported \
             variant)"
        ));
    }

    // Family usage pages with an unknown identity are near misses even
    // when the vendor id is new (e.g. a rebadged HE board).
    if page == HE_USAGE_PAGE && !(HE_VIDS.contains(&vid) && HE_PIDS.contains(&pid)) {
        near_miss = true;
        notes.push(format!(
            "usage page 0x{HE_USAGE_PAGE:04X} is the HE keyboard vendor \
             page, but this VID:PID is not in the HE identity table"
        ));
    }
    if page == SPARKPLAYJOY_USAGE_PAGE && c.usage != SPARKPLAYJOY_USAGE {
        near_miss = true;
        notes.push(format!(
            "usage page 0x{SPARKPLAYJOY_USAGE_PAGE:04X} is the \
             SparkPlayJoy analog page, but usage 0x{:04X} is not the \
             expected 0x{SPARKPLAYJOY_USAGE:04X}",
            c.usage
        ));
    }
    if page == MOUSE_USAGE_PAGE && vid == MOUSE_VID && !MOUSE_PIDS.contains(&pid) {
        near_miss = true;
        notes.push(format!(
            "usage page 0x{MOUSE_USAGE_PAGE:04X} is the Compx mouse \
             vendor page, but this product id is not in the mouse \
             identity table"
        ));
    }

    if near_miss {
        DiagnoseStatus::NearMiss
    } else {
        DiagnoseStatus::Unknown
    }
}

/// Assess every collection, preserving enumeration order.
pub fn assess_collections(collections: &[HidCollection]) -> Vec<DiagnosedCollection> {
    collections.iter().map(assess_collection).collect()
}

/// Diagnose exit code (repo contract: 0 ok / 2 no device / 3
/// unsupported). Pure decision logic over assessed collections.
///
/// - With a VID:PID filter, only collections matching it count:
///   none matched → 2; a supported one matched → 0; matched only
///   unsupported / near-miss / unknown collections → 3 (the user
///   asked about that exact identity and it is not usable).
/// - Without a filter, unrelated unknown peripherals do not count:
///   any supported → 0; else any unsupported / near-miss (something
///   GravaStar-adjacent is present but unusable) → 3; else 2.
pub fn diagnose_exit_code(assessed: &[DiagnosedCollection], filter: Option<(u16, u16)>) -> u8 {
    let relevant: Vec<&DiagnosedCollection> = match filter {
        Some((vid, pid)) => assessed
            .iter()
            .filter(|d| d.vid == vid && d.pid == pid)
            .collect(),
        None => assessed
            .iter()
            .filter(|d| d.status != DiagnoseStatus::Unknown)
            .collect(),
    };
    if relevant.is_empty() {
        2
    } else if relevant
        .iter()
        .any(|d| d.status == DiagnoseStatus::Supported)
    {
        0
    } else {
        3
    }
}

/// Enumerate **all** HID collections the OS exposes. Enumeration only:
/// no device handle is opened, no protocol command is sent, and the
/// OS path / serial number are never read.
pub fn list_all_collections() -> Result<Vec<HidCollection>> {
    let mut api = HidApi::new().context("failed to initialise hidapi")?;
    api.refresh_devices()
        .context("failed to refresh HID device list")?;
    let mut out: Vec<HidCollection> = api
        .device_list()
        .map(|d| HidCollection {
            vid: d.vendor_id(),
            pid: d.product_id(),
            usage_page: d.usage_page(),
            usage: d.usage(),
            product: d.product_string().map(str::to_string),
            manufacturer: d.manufacturer_string().map(str::to_string),
            interface_number: d.interface_number(),
            release_number: d.release_number(),
        })
        .collect();
    // Deterministic report order regardless of OS enumeration order.
    out.sort_by_key(|c| {
        (
            c.vid,
            c.pid,
            c.usage_page,
            c.usage,
            c.interface_number,
            c.release_number,
        )
    });
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn coll(vid: u16, pid: u16, usage_page: u16, usage: u16) -> HidCollection {
        HidCollection {
            vid,
            pid,
            usage_page,
            usage,
            product: Some("Synthetic".to_string()),
            manufacturer: Some("Test".to_string()),
            interface_number: 0,
            release_number: 0x0100,
        }
    }

    #[test]
    fn supported_k1_vendor_collection_with_shared_identity_warning() {
        let d = assess_collection(&coll(0x258a, 0x010c, 0xff00, 0));
        assert_eq!(d.status, DiagnoseStatus::Supported);
        assert_eq!(d.kind, Some(DeviceKind::Khub916Wired));
        assert!(
            d.notes.iter().any(|n| n.contains("AULA F75")),
            "{:?}",
            d.notes
        );
    }

    #[test]
    fn standard_collection_of_known_board_is_near_miss() {
        // The K1's standard keyboard collection shares the VID:PID.
        let d = assess_collection(&coll(0x258a, 0x010c, 0x0001, 0x0006));
        assert_eq!(d.status, DiagnoseStatus::NearMiss);
        assert_eq!(d.kind, None);
        assert!(
            d.notes.iter().any(|n| n.contains("vendor")),
            "{:?}",
            d.notes
        );
    }

    #[test]
    fn known_vid_unknown_pid_is_near_miss_variant() {
        let d = assess_collection(&coll(0x258a, 0x9999, 0xff00, 0));
        assert_eq!(d.status, DiagnoseStatus::NearMiss);
        assert!(
            d.notes.iter().any(|n| n.contains("unsupported variant")),
            "{:?}",
            d.notes
        );
    }

    #[test]
    fn he_usage_page_with_unknown_identity_is_near_miss() {
        let d = assess_collection(&coll(0x1234, 0x5678, HE_USAGE_PAGE, 0));
        assert_eq!(d.status, DiagnoseStatus::NearMiss);
        assert!(d.notes.iter().any(|n| n.contains("HE")), "{:?}", d.notes);
    }

    #[test]
    fn wireless_receiver_is_unsupported_with_trap_note() {
        let trap = assess_collection(&coll(0x3554, 0xfa09, 0xff04, 0));
        assert_eq!(trap.status, DiagnoseStatus::Unsupported);
        assert_eq!(trap.kind, Some(DeviceKind::Khub916Wireless));
        assert!(
            trap.notes.iter().any(|n| n.contains("trap")),
            "{:?}",
            trap.notes
        );
        let out = assess_collection(&coll(0x3554, 0xfa09, 0xff02, 0));
        assert_eq!(out.status, DiagnoseStatus::Unsupported);
        assert!(
            out.notes.iter().any(|n| n.contains("0xFF02")),
            "{:?}",
            out.notes
        );
    }

    #[test]
    fn screen_interface_is_unsupported() {
        let d = assess_collection(&coll(0x258a, 0x01b4, 0xff00, 0));
        assert_eq!(d.status, DiagnoseStatus::Unsupported);
        assert_eq!(d.kind, Some(DeviceKind::Khub916Screen));
    }

    #[test]
    fn unrelated_peripheral_is_unknown() {
        let d = assess_collection(&coll(0x046d, 0xc52b, 0x0001, 0x0002));
        assert_eq!(d.status, DiagnoseStatus::Unknown);
        assert_eq!(d.kind, None);
        assert!(d.notes.is_empty(), "{:?}", d.notes);
    }

    #[test]
    fn serialized_report_has_no_path_or_serial() {
        let assessed = assess_collections(&[
            coll(0x258a, 0x010c, 0xff00, 0),
            coll(0x3554, 0xfa09, 0xff04, 0),
            coll(0x046d, 0xc52b, 0x0001, 0x0002),
        ]);
        let json = serde_json::to_string(&assessed).unwrap();
        assert!(!json.contains("\"path\""), "{json}");
        assert!(!json.contains("serial"), "{json}");
    }

    #[test]
    fn exit_code_decision_table() {
        let supported = assess_collections(&[coll(0x258a, 0x010c, 0xff00, 0)]);
        let near_miss = assess_collections(&[coll(0x258a, 0x9999, 0xff00, 0)]);
        let wireless = assess_collections(&[coll(0x3554, 0xfa09, 0xff02, 0)]);
        let unrelated = assess_collections(&[coll(0x046d, 0xc52b, 0x0001, 0x0002)]);

        // No filter.
        assert_eq!(diagnose_exit_code(&supported, None), 0);
        assert_eq!(diagnose_exit_code(&near_miss, None), 3);
        assert_eq!(diagnose_exit_code(&wireless, None), 3);
        assert_eq!(diagnose_exit_code(&unrelated, None), 2);
        assert_eq!(diagnose_exit_code(&[], None), 2);

        // Filtered: only the named identity counts.
        assert_eq!(diagnose_exit_code(&supported, Some((0x258a, 0x010c))), 0);
        assert_eq!(diagnose_exit_code(&supported, Some((0x258a, 0x9999))), 2);
        assert_eq!(diagnose_exit_code(&near_miss, Some((0x258a, 0x9999))), 3);
        // Explicitly asking about an unknown identity that is present
        // is "unsupported", not "no device".
        assert_eq!(diagnose_exit_code(&unrelated, Some((0x046d, 0xc52b))), 3);
        assert_eq!(diagnose_exit_code(&[], Some((0x258a, 0x010c))), 2);
    }
}
