//! Lab-only gate observer for ft8rs 7271a73 neural/gate/mod.rs.
//! Slot::process consumes the original batches first. Capture only the
//! unmodified pass-zero inputs, never a verdict, payload, prior or residual.
//! The upstream single and wide searches stop at 80 and 660 respectively.
use super::{soft, Peak, Search};

#[derive(Default)]
pub(in super::super) struct Capture {
    pub(super) port: Option<crate::pool::NeuralPort>,
    pub(super) nodes: Vec<crate::pool::Node>,
    pub(super) wide_start: usize,
    pub(in super::super) raw: Option<(Search, Vec<Vec<f32>>)>,
    pub(super) single: Vec<soft::Observation>,
    pub(super) wide: Vec<soft::Observation>,
}
impl Capture {
    pub(in super::super) fn record(
        &mut self,
        stage: &str,
        peaks: &[Peak],
        y: &[f32],
        ids: &[usize],
    ) {
        if self.port.is_some() {
            let start = match stage {
                "single" => 0,
                "wide" => self.wide_start,
                _ => return,
            };
            for ((&i, p), values) in ids.iter().zip(peaks).zip(y.as_chunks::<174>().0) {
                if let Some(node) = self.nodes.get_mut(start + i) {
                    if node.index == i
                        && node.f.to_bits() == f64::from(p.f).to_bits()
                        && node.dt.to_bits() == f64::from(p.dt).to_bits()
                    {
                        node.value = Some(Box::new(*values));
                    }
                }
            }
            return;
        }
        let dst = match stage {
            "single" => &mut self.single,
            "wide" => &mut self.wide,
            _ => return,
        };
        debug_assert_eq!(peaks.len(), ids.len());
        debug_assert_eq!(peaks.len() * 174, y.len());
        for ((p, &hint), v) in peaks.iter().zip(ids).zip(y.as_chunks::<174>().0) {
            dst.push(soft::Observation {
                hint,
                seed_f: None,
                seed_dt: None,
                f: p.f.into(),
                dt: p.dt.into(),
                score: p.score,
                llr: *v,
            });
        }
    }
}
