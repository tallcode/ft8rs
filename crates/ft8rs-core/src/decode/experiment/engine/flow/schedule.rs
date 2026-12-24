//! B23. Exact per-slot stage scheduler for B15 flow::routes.
//! No location bucket, group representative or previous answer is a cache key.
//! Candidate/rank provenance stays with each subscriber in routes.rs. Reusing
//! an immutable result never creates another independent measurement.
use super::*;
use crate::{graph::radio::route_iq, learning::ldpc::Omit};
use serde_json::{json, Value};
use std::{collections::HashMap, hash::Hash, sync::Arc};

pub(super) type Position = [u64; 4];
pub(super) fn position(p: Point) -> Position {
    [p.origin, p.f, p.dt, p.score].map(f64::to_bits)
}

#[derive(Clone)]
pub(super) struct Row<T> {
    pub task: usize,
    pub reused: bool,
    pub result: Option<T>,
}

struct Table<K, T> {
    index: HashMap<(usize, K), usize>,
    values: Vec<Option<T>>,
}
impl<K, T> Default for Table<K, T> {
    fn default() -> Self {
        Self {
            index: HashMap::new(),
            values: vec![],
        }
    }
}

impl<K: Hash + Eq + Copy, T: Clone> Table<K, T> {
    /// First occurrence determines the exact DSP batch order. Reserve no
    /// table entries until the complete batch has passed the shape check.
    /// A computed rejection is a value, a failed batch is not.
    fn rows(
        &mut self,
        keys: impl IntoIterator<Item = K>,
        work: impl FnOnce(&[usize]) -> Result<Vec<Option<T>>, String>,
    ) -> Result<Vec<Row<T>>, String> {
        let mut pending = HashMap::new();
        let mut unique = vec![];
        let mut order = vec![];
        let space = crate::foundation::namespace();
        for (i, key) in keys.into_iter().enumerate() {
            let key = (space, key);
            if let Some(&task) = self.index.get(&key).or_else(|| pending.get(&key)) {
                order.push((task, true));
            } else {
                let task = self.values.len() + unique.len();
                pending.insert(key, task);
                order.push((task, false));
                unique.push(i);
            }
        }
        if !unique.is_empty() {
            let values = work(&unique)?;
            if values.len() != unique.len() {
                return Err("stage lost row identity".into());
            }
            self.values.extend(values);
            self.index.extend(pending);
        }
        Ok(order
            .into_iter()
            .map(|(task, reused)| Row {
                task,
                reused,
                result: self.values[task].clone(),
            })
            .collect())
    }
}

type Candidate = (Word, &'static str);
type Band = Arc<public::IQFrame>;
#[cfg(any(test, feature = "receiver-lab"))]
use public::IQFrame as Envelope;
#[derive(Clone, Copy)]
pub(super) struct Trial {
    pub candidate: Option<Candidate>,
    pub reason: &'static str,
}
fn attempt(k: Fec, soft: &Llr, omit: Option<Omit>) -> Trial {
    match solve_raw(k, soft, omit) {
        Some(v) if message(&v.0).is_some() => Trial {
            candidate: Some(v),
            reason: "candidate_word",
        },
        Some(_) => Trial {
            candidate: None,
            reason: "protocol_rejected",
        },
        None => Trial {
            candidate: None,
            reason: "no_usable_word",
        },
    }
}

/// Exactly one immutable audio version per instance. Pass-zero routes
/// share a slot instance per target. Each private SIC owner allocates its own instance.
/// Checks always see raw PCM, including those proposed on a residual.
#[derive(Default)]
pub(super) struct Tasks {
    pub(super) stop: Option<&'static str>,
    loaded: bool,
    imported: [usize; 2],
    gains: Option<(f64, f64)>,
    thawed: bool,
    align: Table<(Kernel, Position), Point>,
    down: Table<(Kernel, bool, Position), Band>,
    soft: Table<(Kernel, Option<crate::data::Map>, bool, usize), SoftFrame>,
    fec: Table<(Fec, Option<u8>, [u32; 174]), Trial>,
    check: Table<(u64, u64, Word), VerifiedHit>,
}

fn complete<T>(input: Input<'_>, rows: Vec<Option<T>>) -> Result<Vec<Option<T>>, String> {
    if Instant::now() >= input.deadline {
        Err("incomplete task batch at deadline".into())
    } else {
        Ok(rows)
    }
}
fn pick<T: Clone>(items: &[T], ids: &[usize]) -> Vec<T> {
    ids.iter().map(|&i| items[i].clone()).collect()
}
fn down_key(front: Kernel, mapper: Kernel, p: Point) -> (Kernel, bool, Position) {
    let mix = MixSpec::new(front, mapper);
    (front, mix.reference_origin, position(mix.dependency(p)))
}
impl Tasks {
    // Retire only a completed transform family. Never renumber tasks, since
    // the soft table and execution records refer to the original indices.
    pub(super) fn retire_iq(&mut self, family: (Kernel, bool)) {
        self.down.index.retain(|(_, (front, origin, _)), id| {
            if (*front, *origin) == family {
                self.down.values[*id].take();
                false
            } else {
                true
            }
        });
    }
    pub(super) fn imported_task(&self, stage: usize, id: usize) -> bool {
        id < self.imported[stage]
    }
    pub fn capture_gains(&mut self, input: Input<'_>) -> (f64, f64) {
        *self.gains.get_or_insert_with(|| reference::gains(input))
    }
    pub fn align(
        &mut self,
        k: Kernel,
        input: Input<'_>,
        seeds: &[Point],
    ) -> Result<Vec<Row<Point>>, String> {
        #[cfg(any(test, feature = "receiver-lab"))]
        if !self.loaded {
            self.loaded = true;
            if !crate::foundation::scoped_routes() {
                archive::apply(self, input)?;
            }
        }
        let rows = self
            .align
            .rows(seeds.iter().map(|&p| (k, position(p))), |ids| {
                complete(input, align(k, input, &pick(seeds, ids)))
            })?;
        #[cfg(any(test, feature = "receiver-lab"))]
        archive::count(&rows, 0, self.imported[0]);
        Ok(rows)
    }
    pub fn down(
        &mut self,
        front: Kernel,
        mapper: Kernel,
        input: Input<'_>,
        peaks: &[Point],
    ) -> Result<Vec<Row<Band>>, String> {
        let key = |&p: &Point| down_key(front, mapper, p);
        let rows = self.down.rows(peaks.iter().map(key), |ids| {
            complete(
                input,
                route_iq::down_for(front, mapper, input, &pick(peaks, ids)),
            )
        })?;
        #[cfg(any(test, feature = "receiver-lab"))]
        archive::count(&rows, 1, self.imported[1]);
        Ok(rows)
    }
    #[expect(
        clippy::too_many_arguments,
        reason = "keep borrowed inputs and mutable receiver state separate"
    )]
    pub fn soft(
        &mut self,
        frozen: bool,
        metric: Option<crate::data::Map>,
        k: Kernel,
        input: Input<'_>,
        bands: &[Row<Band>],
        model: Option<&rten::Model>,
        options: &rten::RunOptions,
    ) -> Result<Vec<Row<SoftFrame>>, String> {
        let use_gains = frozen || (self.thawed && k == Kernel::Reference);
        let stored = &mut self.gains;
        self.soft.rows(
            bands.iter().map(|row| (k, metric, frozen, row.task)),
            |ids| {
                let gains =
                    use_gains.then(|| *stored.get_or_insert_with(|| reference::gains(input)));
                let mut selected = vec![];
                let mut live = vec![];
                for (i, &id) in ids.iter().enumerate() {
                    if let Some(band) = &bands[id].result {
                        selected.push(band.clone());
                        live.push(i);
                    }
                }
                let values = if k.neural() {
                    let features = if let Some((scale, norm)) = gains {
                        selected
                            .iter()
                            .map(|b| b.replay_features(k, scale, norm))
                            .collect()
                    } else {
                        route_iq::features(k, input, &selected)
                    };
                    infer_rows(
                        kit::infer,
                        input,
                        selected.len(),
                        &features,
                        model.ok_or("v5 has no model")?,
                        options,
                    )?
                } else if let Some((scale, _)) = gains {
                    selected
                        .iter()
                        .map(|b| b.read_metric(k, metric, scale))
                        .collect()
                } else {
                    route_iq::soft_named(k, metric, input, &selected)
                };
                if values.len() != live.len() {
                    return Err("mapper changed lane count".into());
                }
                let mut out = vec![None; ids.len()];
                for (i, v) in live.into_iter().zip(values) {
                    out[i] = v.map(|values| SoftFrame {
                        mapper: k,
                        metric,
                        values,
                    });
                }
                complete(input, out)
            },
        )
    }
    pub fn fec(&mut self, k: Fec, soft: &Llr, omit: Option<Omit>) -> Result<Row<Trial>, String> {
        let mask = if k == Fec::Ft8Ldpc {
            omit.map(|v| v as u8)
        } else {
            None
        };
        let key = (k, mask, soft.map(f32::to_bits));
        self.fec
            .rows([key], |_| Ok(vec![Some(attempt(k, soft, omit))]))
            .map(|mut rows| rows.remove(0))
    }
    pub fn check(
        &mut self,
        raw: Input<'_>,
        words: &[(Point, Word)],
    ) -> Result<Vec<Row<VerifiedHit>>, String> {
        self.check.rows(
            words
                .iter()
                .map(|(p, w)| (p.f.to_bits(), p.dt.to_bits(), *w)),
            |ids| complete(raw, radio::verify(raw, &pick(words, ids))),
        )
    }
}

pub(super) fn outcome(fec: Fec, hit: Option<Candidate>) -> Value {
    match hit {
        Some((word, method)) => {
            json!({"fec":fec,"method":method,"word":word.as_slice(),"msg":message(&word).unwrap().0})
        }
        None => json!({"fec":fec,"method":null,"word":null,"msg":null}),
    }
}

/// Replay the submitted LLR only. A re-decoded proposal still needs a
/// separate verifier and cannot feed live sessions or a delivery channel.
#[cfg(any(test, feature = "receiver-lab"))]
pub(crate) fn replay_route_fec(value: &Value, fec: Fec) -> Result<Value, String> {
    let _scope = value["route"]
        .as_u64()
        .map(|n| crate::foundation::enter(format!("route.{n}")));
    if value.get("contract").is_some() && value["contract"] != "blind-llr174-f32/1" {
        return Err("prior or posterior cannot enter blind FEC".into());
    }
    let data = value.get("llr_bits").ok_or("missing route soft vector")?;
    if data.is_null() {
        return Ok(outcome(fec, None));
    }
    let bits: [u32; 174] = serde_json::from_value::<Vec<u32>>(data.clone())
        .map_err(|e| e.to_string())?
        .try_into()
        .map_err(|_| "wrong LLR length")?;
    let llr = bits.map(f32::from_bits);
    if !llr.iter().all(|v| v.is_finite()) {
        return Err("nonfinite route LLR".into());
    }
    Ok(outcome(fec, decision(fec, &llr)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn b32_retire_does_not_reassign_iq_ids_or_cross_reference_origins() {
        let mut x = Tasks::default();
        let a = (Kernel::Reference, false, [0; 4]);
        let b = (Kernel::Reference, true, [0; 4]);
        x.down.rows([a, b], |_| Ok(vec![None, None])).unwrap();
        x.retire_iq((Kernel::Reference, false));
        let rows = x
            .down
            .rows([a, b], |ids| {
                assert_eq!(ids, &[0]);
                Ok(vec![None])
            })
            .unwrap();
        assert_eq!((rows[0].task, rows[0].reused), (2, false));
        assert_eq!((rows[1].task, rows[1].reused), (1, true));
    }
    #[test]
    fn b23_failed_rows_reuse_but_incomplete_batches_do_not() {
        let mut cache = Table::default();
        let rows = cache
            .rows([10, 20, 10, 20], |ids| {
                assert_eq!(ids, &[0, 1]);
                Ok(vec![None, Some(9)])
            })
            .unwrap();
        assert!(rows[2].reused && rows[2].result.is_none());
        assert!(rows[3].reused && rows[3].result == Some(9));
        assert!(cache.rows([20, 30], |_| Ok(vec![])).is_err());
        let rows = cache
            .rows([30, 10, 20], |ids| {
                assert_eq!(ids, &[0]);
                Ok(vec![Some(4)])
            })
            .unwrap();
        assert!(rows[1].reused && rows[2].reused && !rows[0].reused);
    }

    #[test]
    fn b23_full_llr_and_decoder_identity_and_private_sic() {
        let mut raw = Tasks::default();
        let mut private = Tasks::default();
        let llr = [0.; 174];
        assert!(!raw.fec(Fec::Bp, &llr, None).unwrap().reused);
        assert!(raw.fec(Fec::Bp, &llr, None).unwrap().reused);
        assert!(!raw.fec(Fec::Osd, &llr, None).unwrap().reused);
        assert!(!private.fec(Fec::Bp, &llr, None).unwrap().reused);
        let mut other = llr;
        other[173] = -0.0;
        assert!(!raw.fec(Fec::Bp, &other, None).unwrap().reused);
    }

    #[test]
    fn b23_frozen_soft_replay_is_stateless() {
        let word: Word = encode174_91(&crate::decode::packjt77::pack77("CQ K1ABC FN20"))
            .try_into()
            .unwrap();
        let llr = word.map(|b| if b == 1 { 6.0f32 } else { -6.0f32 });
        let value = json!({"llr_bits":llr.map(f32::to_bits).as_slice()});
        for k in [Fec::Bp, Fec::Plus] {
            let v = replay_route_fec(&value, k).unwrap();
            assert_eq!(v["word"], json!(word.as_slice()));
            assert_eq!(v["fec"], json!(k));
        }
        assert!(replay_route_fec(&json!({"llr_bits":[1]}), Fec::Bp).is_err());
        assert!(
            replay_route_fec(&json!({"llr_bits":vec![f32::NAN.to_bits();174]}), Fec::Bp).is_err()
        );
    }
}

/// Replay the original IQ using either the same mapper or a replacement.
/// No RTEN model is loaded on a purely traditional replay.
#[cfg(any(test, feature = "receiver-lab"))]
pub(crate) fn replay_route_iq(
    value: &Value,
    input: &[f64],
    soft: Kernel,
    metric: Option<crate::data::Map>,
) -> Result<Value, String> {
    let _scope = value["route"]
        .as_u64()
        .map(|n| crate::foundation::enter(format!("route.{n}")));
    let metric = public::metric(soft, metric)?;
    let (band, scale, norm) = Envelope::thaw(value, input)?;
    let result = if soft.neural() {
        type Model = (Arc<rten::Model>, rten::RunOptions);
        static MODEL: std::sync::OnceLock<Result<Model, String>> = std::sync::OnceLock::new();
        let (model, options) = MODEL
            .get_or_init(|| {
                let path = crate::new_hybrid::model_path();
                let n = kit::Resources::load(&path, 3)?;
                let options = rten::RunOptions::default().with_thread_pool(Some(Arc::new(
                    rten::ThreadPool::with_num_threads(n.workers),
                )));
                Ok((n.model.ok_or("missing replay weights")?, options))
            })
            .as_ref()
            .map_err(|e| e.clone())?;
        let features = band.replay_features(soft, scale, norm);
        if features.len() != 79 * 48 || !features.iter().all(|v| v.is_finite()) {
            return Err("invalid IQ replay features".into());
        }
        let values = kit::infer(model, options, &features, 174)?;
        if !values.iter().all(|v| v.is_finite()) {
            return Err("nonfinite IQ replay LLR".into());
        }
        Some(
            values
                .try_into()
                .map_err(|_| "wrong IQ replay LLR length")?,
        )
    } else {
        band.read_metric(soft, metric, scale)
    };
    Ok(match result {
        Some(llr) => json!({"soft":soft,"llr_bits":llr.map(f32::to_bits).as_slice()}),
        None => json!({"soft":soft,"llr_bits":null}),
    })
}

#[path = "resume.rs"]
#[cfg(any(test, feature = "receiver-lab"))]
mod continuation;
#[cfg(any(test, feature = "receiver-lab"))]
pub(crate) use continuation::resume;
#[path = "archive.rs"]
#[cfg(any(test, feature = "receiver-lab"))]
mod archive;

#[cfg(test)]
mod deadline_tests {
    use super::*;
    #[test]
    fn b25_cutoff_never_commits_a_negative_result() {
        let mut table = Table::<u8, usize>::default();
        let input = Input {
            pcm: &[],
            lo: 200.,
            hi: 3000.,
            deadline: Instant::now(),
        };
        assert!(table.rows([2], |_| complete(input, vec![None])).is_err());
        let rows = table.rows([2], |_| Ok(vec![Some(3)])).unwrap();
        assert!(!rows[0].reused);
        assert_eq!(rows[0].result, Some(3));
    }
}

#[test]
fn b27_blind_contract_rejects_posterior() {
    assert!(replay_route_fec(&json!({"contract":"posterior","llr_bits":null}), Fec::Plus).is_err())
}
