//! lib_jtdx/ft8b/classify.rs. Session initialization owns the prior-slot
//! history policy. Reads and failed-trial writes below are always local.
use super::state::{
    CsMatrix, Ft8bCandidateContext, SignalClassifier, SignalMemory, SymbolMetrics, ToneHints,
};
use crate::decode::lib_jtdx::ft8b::classify as kernel;
use crate::native::{current, Stage};
use crate::stream::session::StreamDecodeConfig;

pub(super) fn classify_signal(
    metrics: &SymbolMetrics,
    config: &StreamDecodeConfig,
    freq: f64,
    context: Ft8bCandidateContext,
    hints: &ToneHints,
) -> SignalClassifier {
    current().run(Stage::Context, || {
        kernel::classify_signal(metrics, config, freq, context, hints)
    })
}

pub(super) fn select_csold(
    memory: &SignalMemory,
    classifier: SignalClassifier,
    context: Ft8bCandidateContext,
    freq: f64,
    dt: f64,
) -> Option<CsMatrix> {
    let lane = current();
    let cs = lane.optional(Stage::SignalMemory, || {
        kernel::select_csold(memory, classifier, context, freq, dt)
    });
    #[cfg(any(test, feature = "receiver-lab"))]
    if crate::capture::enabled() {
        lane.note(
            Stage::SignalMemory,
            serde_json::json!({
                "lookup":"csold","hit":cs.is_some(),"freq":freq,"dt":dt,
                "weak":classifier.nweak,"qso":classifier.lqsocandave,
            }),
        );
    }
    cs
}

#[allow(clippy::too_many_arguments)]
pub(super) fn remember_failed_candidate_signal(
    memory: &mut SignalMemory,
    metrics: &SymbolMetrics,
    classifier: SignalClassifier,
    freq: f64,
    dt: f64,
    context: Ft8bCandidateContext,
    isubp1: usize,
    isubp2: usize,
    iaptype: i32,
) {
    // This is a request only. The native function decides whether to store it.
    if !current().enabled(Stage::SignalMemory) {
        return;
    }
    current().run(Stage::Write, || {
        kernel::remember_failed_candidate_signal(
            memory, metrics, classifier, freq, dt, context, isubp1, isubp2, iaptype,
        )
    })
}
