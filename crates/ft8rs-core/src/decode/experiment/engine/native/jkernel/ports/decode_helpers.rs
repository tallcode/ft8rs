//! Dispatch typed calls from ft8b/regular.rs to unchanged kernels in
//! lib_jtdx/ft8b/decode_helpers.rs. Preserve references to the original
//! soft vectors, AP order, and exact message acceptance semantics.
#[cfg(any(test, feature = "receiver-lab"))]
use super::super::attempt;
use super::state::{
    BitMetrics, CsMatrix, DecodeSource, Ft8bCandidateContext, Ft8bDecodeResult, MetricSource,
    SignalClassifier, SymbolMetrics,
};
use crate::decode::lib_jtdx::{
    ft8b::decode_helpers as kernel,
    ft8v2::{
        bpdecode174_91::{BpDecodeResult, N},
        packjt77::HashCallBook,
    },
};
use crate::native::{current, Stage};
use crate::stream::session::StreamDecodeConfig;
pub(super) use kernel::{is_nonstandard_call, normalized_config_call};

#[cfg(any(test, feature = "receiver-lab"))]
fn mark_metric(source: MetricSource) {
    #[cfg(any(test, feature = "receiver-lab"))]
    attempt::metric(match source {
        MetricSource::Cs => "cs",
        MetricSource::Csr => "csr",
        MetricSource::CscsCsrPower => "cscs_csr_power",
        MetricSource::CsCsoldPower => "cs_csold_power",
        MetricSource::CsCsoldSum => "cs_csold_sum",
    });
}

pub(super) fn build_bit_metrics(metrics: &SymbolMetrics, source: MetricSource) -> BitMetrics {
    #[cfg(any(test, feature = "receiver-lab"))]
    mark_metric(source);
    current().run(Stage::Soft, || map(metrics, source, None))
}

pub(super) fn build_bit_metrics_with_csold(
    metrics: &SymbolMetrics,
    source: MetricSource,
    memory: &CsMatrix,
) -> BitMetrics {
    #[cfg(any(test, feature = "receiver-lab"))]
    mark_metric(source);
    current().run(Stage::Soft, || map(metrics, source, Some(memory)))
}

pub(super) fn regular_llr_source<'a>(
    cfg: &StreamDecodeConfig,
    ctx: Ft8bCandidateContext,
    isubp1: usize,
    isubp2: usize,
    metrics: &'a BitMetrics,
) -> &'a [f32; N] {
    #[cfg(any(test, feature = "receiver-lab"))]
    attempt::mark(Some(isubp1), isubp2, 0);
    current().run(Stage::Soft, || {
        kernel::regular_llr_source(cfg, ctx, isubp1, isubp2, metrics)
    })
}

pub(super) fn plan_ap_subpasses(cfg: &StreamDecodeConfig) -> Vec<(usize, i32)> {
    current().run(Stage::Ap, || kernel::plan_ap_subpasses(cfg))
}

pub(super) fn ap_llr_source<'a>(
    isubp2: usize,
    iaptype: i32,
    a: &'a [f32; N],
    b: &'a [f32; N],
    c: &'a [f32; N],
) -> &'a [f32; N] {
    #[cfg(any(test, feature = "receiver-lab"))]
    attempt::mark(None, isubp2, iaptype);
    let source = current().run(Stage::Ap, || {
        kernel::ap_llr_source(isubp2, iaptype, a, b, c)
    });
    #[cfg(any(test, feature = "receiver-lab"))]
    attempt::bare(source, a, b, c);
    source
}

pub(super) fn ap_ndeep(
    cfg: &StreamDecodeConfig,
    ctx: Ft8bCandidateContext,
    classifier: SignalClassifier,
    freq: f64,
    iaptype: i32,
) -> usize {
    current().run(Stage::Ap, || {
        kernel::ap_ndeep(cfg, ctx, classifier, freq, iaptype)
    })
}

pub(super) fn decoded_all_zero(decoded: &BpDecodeResult) -> bool {
    let reject = current().run(Stage::Admit, || kernel::decoded_all_zero(decoded));
    if reject {
        #[cfg(any(test, feature = "receiver-lab"))]
        attempt::decision("all_zero");
    }
    reject
}

pub(super) fn decoded_quality_rejected(decoded: &BpDecodeResult, isubp2: usize) -> bool {
    let reject = current().run(Stage::Admit, || QUALITY.run((decoded.clone(), isubp2)));
    if reject {
        #[cfg(any(test, feature = "receiver-lab"))]
        attempt::decision("quality_rejected");
    }
    reject
}

#[allow(clippy::too_many_arguments)]
pub(super) fn decoded_to_result(
    symbols: &SymbolMetrics,
    freq: f64,
    dt: f64,
    decoded: BpDecodeResult,
    cfg: &StreamDecodeConfig,
    book: &HashCallBook,
    iaptype: i32,
    isubp2: usize,
) -> Option<Ft8bDecodeResult> {
    let result = current().run(Stage::Admit, || {
        kernel::decoded_to_result(symbols, freq, dt, decoded, cfg, book, iaptype, isubp2)
    });
    #[cfg(any(test, feature = "receiver-lab"))]
    attempt::decision(if result.is_some() {
        "codeword_selected"
    } else {
        "native_result_rejected"
    });
    result
}

#[allow(clippy::too_many_arguments)]
pub(super) fn decoded_bits_to_result(
    symbols: &SymbolMetrics,
    freq: f64,
    dt: f64,
    msg: String,
    bits: [u8; 77],
    tones: [i32; 79],
    cfg: &StreamDecodeConfig,
    book: &HashCallBook,
    source: DecodeSource,
) -> Option<Ft8bDecodeResult> {
    current().run(Stage::Admit, || {
        kernel::decoded_bits_to_result(symbols, freq, dt, msg, bits, tones, cfg, book, source)
    })
}

use crate::foundation::{Port, Registry};
crate::foundation::wire::fields!(
    SymbolMetrics,
    s8,
    cs_re,
    cs_im,
    csr_re,
    csr_im,
    cscs_re,
    cscs_im,
    s256,
    syncavemax,
    nsync,
    nsync2
);
crate::foundation::wire::fields!(CsMatrix, re, im);
crate::foundation::wire::fields!(BitMetrics, bmeta, bmetb, bmetc, bmetd);
crate::foundation::wire::fields!(BpDecodeResult, message77, cw, nharderror, dmin);
const SOFT: Port<(SymbolMetrics, usize, Option<CsMatrix>), BitMetrics> = Port::new("soft.jtdx");
const QUALITY: Port<(BpDecodeResult, usize), bool> = Port::new("accept.jtdx.quality");
pub(crate) fn map(m: &SymbolMetrics, s: MetricSource, old: Option<&CsMatrix>) -> BitMetrics {
    use MetricSource::*;
    let index = match s {
        Cs => 0,
        Csr => 1,
        CscsCsrPower => 2,
        CsCsoldPower => 3,
        CsCsoldSum => 4,
    };
    SOFT.run((m.clone(), index, old.cloned()))
}
pub(crate) fn register(r: &mut Registry) {
    r.add(&SOFT, "jtdx.bit_metrics.v1", |(m, i, memory)| {
        use MetricSource::*;
        let s = [Cs, Csr, CscsCsrPower, CsCsoldPower, CsCsoldSum][*i];
        match memory {
            Some(x) => kernel::build_bit_metrics_with_csold(m, s, x),
            None => kernel::build_bit_metrics(m, s),
        }
    });
    r.add(&QUALITY, "jtdx.quality.v1", |(d, n)| {
        kernel::decoded_quality_rejected(d, *n)
    });
}
