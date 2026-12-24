//! B16: slot-private candidate observations. No prior, decoder results,
//! CALL database, or neighboring slot can affect the ranking.
pub(crate) mod front;
pub(crate) mod ldpc;
pub(crate) mod trees;

use crate::flow::Point;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{sync::OnceLock, time::Instant};

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Order {
    #[default]
    Native,
    Audit,
    Xgboost,
}

impl Order {
    pub(crate) fn native(&self) -> bool {
        *self == Self::Native
    }
}

/// One scan per physical input, including when comparing schedules. The
/// operational rank and the immutable index of a peak are different keys.
#[derive(Default)]
pub(crate) struct Frame {
    candidates: OnceLock<Result<Vec<front::Candidate>, String>>,
    scores: OnceLock<Result<Vec<f32>, String>>,
}
fn order(indices: &mut [usize], how: Order, scores: Option<&[f32]>) {
    if let (Order::Xgboost, Some(values)) = (how, scores) {
        // Stable sort preserves the upstream search order for tied scores.
        indices.sort_by(|&i, &j| values[j].total_cmp(&values[i]));
    }
}
impl Frame {
    pub(crate) fn select(
        &self,
        pcm: &[f32],
        how: Order,
        limit: usize,
        valid: impl Fn(Point) -> bool,
    ) -> (Vec<(usize, Point)>, Value) {
        let start = Instant::now();
        let cached = self.candidates.get().is_some();
        let rows = match self.candidates.get_or_init(|| front::search(pcm)) {
            Ok(rows) => rows,
            Err(error) => {
                return (
                    vec![],
                    json!({"status":"scan_error","error":error,"order":[]}),
                )
            }
        };
        let scan_ms = crate::ms(start);
        let mut diagnostic = None;
        // Do not touch the model or consume the scores of a previous route
        // when ranking is disabled.
        let probabilities = if how.native() {
            None
        } else {
            match self.scores.get_or_init(|| {
                let m = trees::model()?;
                let scores: Vec<_> = rows.iter().map(|r| m.score(&r.features)).collect();
                if scores.iter().any(|p| !(0.0..=1.0).contains(p)) {
                    return Err("invalid prediction".to_string());
                }
                Ok(scores)
            }) {
                Ok(scores) => Some(scores.as_slice()),
                Err(e) => {
                    diagnostic = Some(e);
                    None
                }
            }
        };
        let mut indices: Vec<_> = (0..rows.len()).filter(|&i| valid(rows[i].point)).collect();
        let eligible = indices.len();
        order(&mut indices, how, probabilities);
        indices.truncate(limit);
        let items = indices.iter().map(|&i| (i, rows[i].point)).collect();
        let rank_ms = crate::ms(start) - scan_ms;
        let trace:Vec<_> = rows.iter().enumerate().map(|(i,r)|
            json!({"point":r.point,"features":r.features,"score":probabilities.map(|s|s[i])})
        ).collect();
        (
            items,
            json!({"status": if diagnostic.is_some() {"fallback_native"} else {"ok"},
             "error": diagnostic, "order":indices,"eligible":eligible,"cached_scan":cached,
             "scan_ms":scan_ms,"rank_ms":rank_ms,"columns":front::FEATURES,"rows":trace,
             "model":probabilities.map(|_|json!({"sha256":trees::SHA256,"trees":trees::TREE_COUNT}))}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn b16_order_is_stable_and_never_discards_a_peak() {
        let mut ids = [0, 1, 2, 3];
        let scores = [0., 0.9, 0.001, 0.9];
        order(&mut ids, Order::Audit, Some(&scores));
        order(&mut ids, Order::Native, Some(&scores));
        order(&mut ids, Order::Xgboost, None);
        assert_eq!(ids, [0, 1, 2, 3]);
        order(&mut ids, Order::Xgboost, Some(&scores));
        assert_eq!(ids, [1, 3, 2, 0]);
    }
    #[test]
    fn b16_corrupt_model_cannot_disable_the_unranked_search() {
        let frame = Frame::default();
        frame
            .candidates
            .set(Ok((0..4)
                .map(|i| front::Candidate {
                    point: Point::new(600. + i as f64, 0., 1.),
                    features: [0.; 29],
                })
                .collect()))
            .unwrap();
        let (raw, _) = frame.select(&[], Order::Native, 64, |_| true);
        assert!(frame.scores.get().is_none());
        frame
            .scores
            .set(Err("simulated corruption".into()))
            .unwrap();
        let (fallback, log) = frame.select(&[], Order::Xgboost, 64, |_| true);
        assert_eq!(log["status"], "fallback_native");
        assert_eq!(fallback, raw);
        let (missing, err) = Frame::default().select(&[], Order::Xgboost, 64, |_| true);
        assert!(missing.is_empty());
        assert_eq!(err["status"], "scan_error");
    }
}
