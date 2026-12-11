//! Property tests (issue #22): every khub916 decoder is total on
//! arbitrary bytes (no panic — `Ok`/`Err`/`None` only), and encoders
//! round-trip for representable values.

use proptest::prelude::*;

use crate::advkey;
use crate::light::{self, RgbTrip};
use crate::macro916::{self, MacroEntry, MacroStep, StepKind};
use crate::wireless;
use crate::{decode_key_value, keymap_arg, validate_profile_blob, KeyValue, Profile};

fn arb_bytes(max: usize) -> impl Strategy<Value = Vec<u8>> {
    prop::collection::vec(any::<u8>(), 0..=max)
}

fn arb_step() -> impl Strategy<Value = MacroStep> {
    (
        0u8..=1,
        0u32..=macro916::MAX_STEP_DURATION,
        any::<u8>(),
        prop_oneof![
            Just(StepKind::Key),
            Just(StepKind::Modifier),
            Just(StepKind::Mouse),
            (3u8..=15).prop_map(StepKind::Other),
        ],
    )
        .prop_map(|(action, delay_ms, usage, kind)| MacroStep {
            action,
            delay_ms,
            usage,
            kind,
        })
}

/// What decode does to an `Other(n)` step: nibble n is reclassified
/// (0/8→Key, 1/9→Modifier, 2/10→Mouse by base+action*8), and action
/// is recovered from the nibble's high bit. Normalize the expected
/// step the same way so round-trip compares the representable form.
fn normalized(step: &MacroStep) -> MacroStep {
    match step.kind {
        StepKind::Other(n) => {
            let (kind, action) = match n {
                0 => (StepKind::Key, 0),
                8 => (StepKind::Key, 1),
                1 => (StepKind::Modifier, 0),
                9 => (StepKind::Modifier, 1),
                2 => (StepKind::Mouse, 0),
                10 => (StepKind::Mouse, 1),
                _ => (StepKind::Other(n), 0), // vendor action map: only 8..=10 → 1
            };
            MacroStep {
                action,
                kind,
                ..*step
            }
        }
        _ => *step,
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// Keymap tag decoder + label: total on any u32.
    #[test]
    fn keymap_value_decode_total(v in any::<u32>()) {
        let kv = decode_key_value(v);
        let _ = kv.label();
        // Unknown/adv tags keep the raw value verbatim.
        match kv {
            KeyValue::Unknown { raw }
            | KeyValue::SecondaryLayer { raw }
            | KeyValue::Socd { raw }
            | KeyValue::Mt { raw }
            | KeyValue::Tgl { raw } => prop_assert_eq!(raw, v),
            KeyValue::Macro { macro_type, number, index } => {
                prop_assert_eq!(
                    macro916::macro_key_value(macro_type, number, index), v);
            }
            _ => {}
        }
        let _ = advkey::decode_adv_binding(v);
        let _ = advkey::value_label(v);
    }

    /// layer/system packing rejects out-of-range, never masks.
    #[test]
    fn keymap_arg_range(layer in any::<u8>(), system in any::<u8>()) {
        match keymap_arg(layer, system) {
            Ok(arg) => {
                prop_assert!(layer <= 3 && system <= 1);
                prop_assert_eq!(arg, layer | (system << 2));
            }
            Err(_) => prop_assert!(layer > 3 || system > 1),
        }
    }

    /// Macro region parser: total on arbitrary bytes; a successful
    /// parse rebuilds to a region that parses to the same entries.
    #[test]
    fn macro_region_parse_total(region in arb_bytes(600)) {
        if let Ok(entries) = macro916::parse_macro_region(&region) {
            let rebuilt = macro916::build_macro_region(&entries)
                .expect("parsed entries must rebuild");
            let again = macro916::parse_macro_region(&rebuilt)
                .expect("rebuilt region must parse");
            prop_assert_eq!(again, entries);
        }
        let _ = macro916::macro_free_space(&region);
        let _ = macro916::pad_macro_region(&region);
    }

    /// Macro encoder round-trip for generated valid entries.
    #[test]
    fn macro_region_roundtrip(
        entries in prop::collection::vec(
            (
                "[a-zA-Z0-9 _-]{0,12}",
                prop::collection::vec(arb_step(), 0..=8),
            ).prop_map(|(name, steps)| MacroEntry { name, steps }),
            0..=4,
        )
    ) {
        let region = macro916::build_macro_region(&entries).unwrap();
        // Empty table builds to zero bytes; on the wire it is the
        // zero-padded erased region.
        let region = macro916::pad_macro_region(&region).unwrap();
        let parsed = macro916::parse_macro_region(&region).unwrap();
        let expected: Vec<MacroEntry> = entries
            .iter()
            .map(|e| MacroEntry {
                name: e.name.clone(),
                steps: e.steps.iter().map(normalized).collect(),
            })
            .collect();
        prop_assert_eq!(parsed, expected);
    }

    /// Other(n>15) is rejected, never masked into the nibble.
    #[test]
    fn macro_other_out_of_range_rejected(n in 16u8..=255) {
        let entry = MacroEntry {
            name: "x".into(),
            steps: vec![MacroStep {
                action: 0,
                delay_ms: 0,
                usage: 4,
                kind: StepKind::Other(n),
            }],
        };
        prop_assert!(macro916::build_macro_region(&[entry]).is_err());
    }

    /// Advkey decoders: total on arbitrary blob + keymap.
    #[test]
    fn advkey_decode_total(
        blob in arb_bytes(600),
        keymap in prop::collection::vec(any::<u32>(), 0..=140),
    ) {
        let _ = advkey::normalize_blob(&blob);
        let _ = advkey::validate_blob_base(&blob);
        let _ = advkey::history_entries(&blob);
        for binding in advkey::scan_adv_bindings(&keymap) {
            let _ = advkey::binding_payload(&blob, &binding);
        }
        let _ = advkey::validate_keymap_base(&keymap, None);
        let _ = advkey::validate_keymap_base(&keymap, Some(128));
    }

    /// Light blob decoders: total; group colour round-trips on a
    /// complete table and preserves every other byte.
    #[test]
    fn light_blob_total(
        blob in arb_bytes(600),
        mode in any::<u16>(),
        r in any::<u8>(), g in any::<u8>(), b in any::<u8>(),
    ) {
        let info = light::decode_light_data(&blob);
        prop_assert_eq!(info.bytes, blob.len());
        prop_assert_eq!(info.groups.len(), blob.len() / light::LIGHT_GROUP_STRIDE);
        let _ = light::group_color(&blob, mode);
        let _ = light::validate_light_data_base(&blob);
        let _ = light::find_second_255_index(&blob);
        let _ = light::decode_light_state(&Profile { raw: blob.clone() });
        if let Some(out) = light::with_group_color(&blob, mode, RgbTrip { r, g, b }) {
            prop_assert_eq!(blob.len(), light::LIGHT_DATA_BYTES);
            prop_assert_eq!(
                light::group_color(&out, mode),
                Some(RgbTrip { r, g, b }));
            let off = mode as usize * light::LIGHT_GROUP_STRIDE;
            for (i, (a, c)) in blob.iter().zip(out.iter()).enumerate() {
                if !(off..off + 3).contains(&i) {
                    prop_assert_eq!(a, c, "byte {} changed", i);
                }
            }
        }
    }

    /// Profile blob: accessors/RMW helpers total on arbitrary bytes;
    /// a valid 128-byte marker blob round-trips sleep/light-mode
    /// preserving untouched bytes.
    #[test]
    fn profile_blob_total(
        raw in arb_bytes(200),
        seconds in any::<u8>(),
        mode in any::<u16>(),
        speed in any::<u8>(),
        bright in any::<u8>(),
    ) {
        let p = Profile { raw: raw.clone() };
        let _ = p.light_mode();
        let _ = p.sleep_seconds();
        let _ = validate_profile_blob(&raw);
        if let Ok(out) = p.with_sleep_seconds(seconds) {
            prop_assert_eq!(out.len(), crate::PROFILE_BLOB_BYTES);
            prop_assert_eq!(out[24], seconds);
            for (i, (a, c)) in raw.iter().zip(out.iter()).enumerate() {
                if i != 24 {
                    prop_assert_eq!(a, c, "byte {} changed", i);
                }
            }
        }
        let _ = p.with_light_mode(mode, speed, bright, 0);
    }

    #[test]
    fn profile_valid_blob_roundtrip(
        mut raw in prop::collection::vec(any::<u8>(), 128..=128),
        seconds in any::<u8>(),
    ) {
        raw[126] = 0x5A;
        raw[127] = 0xA5;
        let p = Profile { raw };
        prop_assert!(p.validate_for_write().is_ok());
        let out = p.with_sleep_seconds(seconds).unwrap();
        prop_assert_eq!(Profile { raw: out }.sleep_seconds(), Some(seconds));
    }

    /// Wireless report classifiers/checksum: total on arbitrary bytes.
    #[test]
    fn wireless_report_total(report in arb_bytes(64), id in any::<u8>()) {
        let _ = wireless::is_keepalive(&report);
        if let Some(st) = wireless::parse_status(&report) {
            prop_assert!(wireless::is_keepalive(&report));
            prop_assert_eq!(st.battery_remaining, report[5]);
        }
        let _ = wireless::checksum(id, &report);
    }
}
