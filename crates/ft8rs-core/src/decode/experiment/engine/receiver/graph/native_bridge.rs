// Local batch 21 only. Included beside the UNCHANGED ft8b/state.rs, so no
// algorithm is copied, patched or re-exported by the product. ft8rs 7271a73,
// JTDX 2a0e2bea lib/ft8b.f90, ft8b/{mod,decode_helpers,regular,qso}.rs.
// This boundary is a single cold general-listening candidate. Native gates,
// refinement, AP and quality checks all belong to the original iqso routine.
impl Ft8bWorkspace {
    #[allow(clippy::too_many_arguments)]
    #[cfg(test)]
    pub(crate) fn lab_single(
        &mut self,
        iq: &super::super::ft8_downsample::ComplexC,
        cfg: &super::StreamDecodeConfig,
        book: &super::HashCallBook,
        tone: &super::Tone8Tables,
        ap: &super::Ft8ApSet,
        candidate: super::SyncCandidate,
        ctx: Ft8bCandidateContext,
    ) -> Option<Ft8bDecodeResult> {
        let plan = super::jtdx_qso_plan(cfg, candidate, ctx);
        assert!(!ctx.lsubtract && plan.nqso == 1 && !plan.lvirtual2 && !plan.lvirtual3);
        assert_eq!(super::qso_attempts(plan, cfg.nft8rxfsens), [1]);
        assert!(plan.xdt0.abs() <= 4.9);
        super::try_ft8b_decode_for_iqso(
            iq,
            cfg,
            book,
            tone,
            ap,
            candidate,
            ctx,
            1,
            plan.xdt0,
            false,
            None,
            &mut self.signal_memory,
        )?
        .decoded
    }

    // Fixed-coordinate experiment. Call the original mapper and normalization.
    // Only expose the two history-free families, including all 4 metrics
    // each. Native regular/AP selection remains inside lab_single.
    pub(crate) fn lab_vectors(
        iq: &super::super::ft8_downsample::ComplexC,
        start: isize,
        cfg: &super::StreamDecodeConfig,
        ctx: Ft8bCandidateContext,
    ) -> [[[f64; N]; 4]; 2] {
        let m = super::extract_symbol_metrics(iq, start, cfg, ctx);
        [MetricSource::Cs, MetricSource::Csr].map(|source| {
            let bits = kernel_host::b24::ports::decode_helpers::map(&m, source, None);
            [bits.bmeta, bits.bmetb, bits.bmetc, bits.bmetd]
                .map(|v| v.map(|x| f64::from(2.83_f32 * x)))
        })
    }
}

// B15. ft8rs 7271a73 lib_jtdx/ft8b/mod.rs::refine_qso_sync,
// JTDX 2a0e2bea lib/ft8b.f90 and lib/sync8d.f90. Invoke only the
// original synchronizer. A foreign seed does not supply a JTDX CQ
// observation, QSO, call, AP memory, or pre-existing signal state.
impl Ft8bWorkspace {
    pub(crate) fn lab_refine(
        iq: &super::super::ft8_downsample::ComplexC,
        freq: f32,
        dt: f32,
    ) -> (f64, f64) {
        let candidate = super::SyncCandidate {
            freq,
            dt,
            ..Default::default()
        };
        let cold = super::Sync8dContext {
            ipass: 1,
            lastsync: false,
            iqso: 1,
            lcq: false,
            lcallsstd: false,
            lcqcand: false,
            tonesd: None,
            csynce: None,
        };
        let result = kernel_host::b24::aligned(iq, candidate, 1, dt, cold);
        (result.refined_freq, result.refined_dt - 0.5)
    }
}
