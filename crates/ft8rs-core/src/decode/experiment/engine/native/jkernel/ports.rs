//! Static dependency ports for JTDX 2a0e2be's regular trial controller,
//! as implemented in ft8rs 7271a73. Compile the repository file verbatim.
//! In particular its subpass loops, AP pruning, scaling, overlays and early
//! exits are indivisible. Only its imported function calls cross these ports.
//! No generated source, text rewriting, patched kernels or second decode.
use super::{Candidate, Ft8bDecodeResult, QsoRefinementState, SignalMemory, SymbolMetrics};
use crate::decode::lib_jtdx::ft8b::{state, sum_tones};
use state::SyncGate;

mod classify;
pub(crate) mod decode_helpers;
mod regular {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/decode/lib_jtdx/ft8b/regular.rs"
    ));
}

pub(super) fn regular_trial(
    peak: &Candidate<'_>,
    symbols: &SymbolMetrics,
    aligned: &QsoRefinementState,
    gate: SyncGate,
    memory: &mut SignalMemory,
) -> Option<Ft8bDecodeResult> {
    regular::regular_decode(
        symbols,
        peak.seed,
        aligned.refined_freq,
        aligned.refined_dt,
        peak.cfg,
        peak.book,
        peak.tables,
        &super::ft8apset::Ft8ApSet(peak.masks),
        peak.ctx,
        gate,
        memory,
    )
}

pub(super) fn hint_trial(
    peak: &Candidate<'_>,
    symbols: &SymbolMetrics,
    aligned: &QsoRefinementState,
    iqso: usize,
) -> Option<Ft8bDecodeResult> {
    let f = aligned.refined_freq;
    let dt = aligned.refined_dt;
    match iqso {
        2 | 3 => regular::try_ft8s_virtual(
            symbols,
            f,
            dt,
            peak.cfg,
            peak.book,
            peak.ctx,
            peak.plan.lvirtual2 || peak.plan.lvirtual3,
            peak.tables,
        ),
        4 => regular::try_ft8sd_iqso4(
            symbols,
            f,
            dt,
            peak.cfg,
            peak.book,
            peak.ctx,
            peak.deep_sync(),
        ),
        _ => unreachable!("hint trial requires a native QSO index of 2, 3 or 4"),
    }
}

#[cfg(test)]
mod tests {
    use super::super::ft8apset::Ft8ApSet;
    use super::decode_helpers as ports;
    use crate::decode::lib_jtdx::{
        ft8apset::ft8apset, ft8b::decode_helpers as kernel, ft8v2::bpdecode174_91::N,
    };
    use crate::native::{Lane, Slot, Stage};
    use crate::stream::session::StreamDecodeConfig;

    #[test]
    fn b24_jtdx_ap_order_masks_and_selected_vectors_match_native() {
        let lane = Lane::jtdx(false);
        let slot = Slot::default();
        let a = [1.0f32; N];
        let b = [2.0f32; N];
        let c = [3.0f32; N];
        slot.drive(lane, Stage::Candidate, || {
            for hound in [false, true] {
                let mut config = StreamDecodeConfig {
                    mycall: Some("K1ABC".into()),
                    hiscall: Some("W9XYZ".into()),
                    lhound: hound,
                    lft8apon: true,
                    ..StreamDecodeConfig::default()
                };
                let native_masks = ft8apset(&config);
                let masks = Ft8ApSet(&native_masks);
                for progress in 0..=5 {
                    config.nQSOProgress = progress;
                    let plan = ports::plan_ap_subpasses(&config);
                    assert_eq!(plan, kernel::plan_ap_subpasses(&config));
                    for (pass, ap) in plan {
                        let expected = native_masks.get(ap);
                        let actual = masks.get(ap);
                        assert_eq!(
                            actual.as_ref().map(|p| p.apmask),
                            expected.as_ref().map(|p| p.apmask)
                        );
                        assert_eq!(actual.map(|p| p.apsym), expected.map(|p| p.apsym));
                        assert!(std::ptr::eq(
                            ports::ap_llr_source(pass, ap, &a, &b, &c),
                            kernel::ap_llr_source(pass, ap, &a, &b, &c)
                        ));
                    }
                }
                config.lft8apon = false;
                assert!(ports::plan_ap_subpasses(&config).is_empty());
            }
        });
        let stats = slot.stats();
        let calls = &stats[lane.label()]["phases"][0]["calls"];
        assert!(calls["ap"].as_u64().is_some_and(|n| n > 14));
        assert!(calls.get("fec").is_none());
    }
}
