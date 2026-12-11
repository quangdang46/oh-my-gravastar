//! HID link abstraction plus GravaStar device identification.
//!
//! Safety contract (docs/plan.md §2): this crate is transport only. It never
//! sends protocol commands; writes happen exclusively inside the `proto-*`
//! crates under their own safety rules.

pub mod devices;
pub mod diagnose;
mod link;

pub use devices::{classify, find_devices, known_vid_pids, DeviceInfo, DeviceKind};
pub use diagnose::{
    assess_collection, assess_collections, diagnose_exit_code, list_all_collections,
    DiagnoseStatus, DiagnosedCollection, HidCollection,
};
pub use link::{
    flush_stale_input, transfer, transfer_exact, HidLink, Link, NoAnswer, MAX_STALE_FLUSH_REPORTS,
    STALE_FLUSH_BUDGET,
};
