//! B2.4 local blind ranking. Energy normalized by the current observation.
//! No decisions depend on reference coordinates, callsigns, or previous slots.
use super::super::super::COSTAS;
// B6.4: same receiver-local confidence and ranking at a shared observation.
pub(in super::super) fn rank(
    s: &super::super::super::Spectrum,
    stats: &super::super::super::MetricStats,
    confidence: f64,
    score: f64,
) -> f64 {
    let floor = stats.var.max(1e-16);
    let groups = [0, 36, 72].map(|k| {
        COSTAS
            .iter()
            .enumerate()
            .map(|(i, &q)| (s[k + i][q].norm_sqr() / floor).min(10.))
            .sum::<f64>()
    });
    let evidence = groups.iter().sum::<f64>() - 0.35 * groups.into_iter().fold(0f64, f64::max);
    evidence + 20. * confidence + 4. * score.min(6.) + 3. * (stats.robust_power / floor).min(6.)
}

// How many of the first demapper's bits have a credible nonzero margin?
// Clip outliers so a single interferer cannot dominate the priority.
pub(in super::super) fn confidence(llr: &[f64; 174]) -> f64 {
    llr.iter().map(|v| (v.abs() / 3.).min(1.)).sum::<f64>() / 174.
}
