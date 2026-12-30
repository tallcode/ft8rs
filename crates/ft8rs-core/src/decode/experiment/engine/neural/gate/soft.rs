// B14. Adapted from ft8rs 7271a73 decode/experiment/neural/gate/mod.rs
//! One bounded FIFO per search stage. Producer and consumer share only
//! immutable model resources, batch data and the installed recipe.
use super::*;
impl Receiver {
    pub(super) fn evaluate(
        &self,
        model: &rten::Model,
        x: &[f32],
        width: usize,
    ) -> Result<Vec<f32>, String> {
        let span = if width == 1 {
            "gate.screen"
        } else {
            "gate.infer"
        };
        let _span = self.recipe.ports.span(span);
        (self.recipe.ports.infer)(model, &self.options, x, width)
    }
}
impl Slot<'_> {
    pub(super) fn dx_priority(&self, s: &Search) {
        let net = self.net;
        let (Some(dx), Some(model)) = (&self.dx, net.model.as_deref()) else {
            return;
        };
        dx.priority(self.sic_calls, |batch| {
            let mut x = Vec::with_capacity(batch.len() * FEATURES);
            for &(f, dt) in batch {
                let p = Peak {
                    origin: 0.,
                    f: f as f32,
                    dt: dt as f32,
                    score: 0.,
                };
                (net.recipe.front.extract)(s, p, &mut x, true);
            }
            net.evaluate(model, &x, 174)
        });
    }

    pub(super) fn process(
        &mut self,
        s: &Search,
        peaks: Vec<Peak>,
        stage: &'static str,
        filter: bool,
    ) -> Result<(), String> {
        // Bounded FIFO. The producer never touches mutable slot state.
        // Decode and publish on the caller as soon as each batch is ready.
        if let Some(tap) = &mut self.capture {
            tap.observe(stage, &peaks);
        }
        // B33: offer the genuine aligned single/wide input without running
        // the neural classifier or publishing synthetic soft information.
        if self.net.model.is_none() {
            let _span = self.net.recipe.ports.span("gate.b34_search_only");
            return Ok(());
        }
        if peaks.is_empty() {
            return Ok(());
        }
        let (net, config, deadline) = (self.net, self.config, self.deadline);
        let recipe = &net.recipe;
        std::thread::scope(|scope| {
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            let producer = scope.spawn(move || -> Result<(), String> {
                let submit = |p: &[Peak], x: &[f32], ids: &[usize]| -> Result<bool, String> {
                    let y = net.evaluate(
                        net.model.as_deref().ok_or("Gate inference disabled")?,
                        x,
                        174,
                    )?;
                    Ok(tx.send((p.to_vec(), x.to_vec(), y, ids.to_vec())).is_ok())
                };
                let mut kept = Vec::new();
                let mut ids = Vec::new();
                let mut inputs = Vec::new();
                let orig = stage == "single";
                for (block, group) in peaks.chunks(32).enumerate() {
                    if Instant::now() >= deadline {
                        return Ok(());
                    }
                    let mut all = vec![];
                    let mut features = vec![];
                    for (index, &p) in group.iter().enumerate() {
                        if !(config.nfa..=config.nfb).contains(&f64::from(p.f)) {
                            continue;
                        }
                        all.push((block * 32 + index, p));
                    }
                    if all.is_empty() {
                        continue;
                    }
                    for row in net.dsp.install(|| {
                        all.par_iter()
                            .map(|&(_, p)| {
                                let mut x = Vec::with_capacity(FEATURES);
                                (recipe.front.extract)(s, p, &mut x, !orig);
                                x
                            })
                            .collect::<Vec<_>>()
                    }) {
                        features.extend(row);
                    }
                    let scores = if filter && recipe.ports.enabled("gate.screener") {
                        net.screen
                            .as_ref()
                            .and_then(|screen| net.evaluate(screen, &features, 1).ok())
                    } else {
                        None
                    };
                    for (i, (index, p)) in all.into_iter().enumerate() {
                        if scores.as_ref().is_some_and(|v| v[i] >= 69.) && p.score < 16. {
                            continue;
                        }
                        kept.push(p);
                        ids.push(index);
                        inputs.extend_from_slice(&features[i * FEATURES..(i + 1) * FEATURES]);
                    }
                    while kept.len() >= 16 {
                        if !submit(&kept[..16], &inputs[..16 * FEATURES], &ids[..16])? {
                            return Ok(());
                        }
                        kept.drain(..16);
                        ids.drain(..16);
                        inputs.drain(..16 * FEATURES);
                        if Instant::now() >= deadline {
                            return Ok(());
                        }
                    }
                }
                if !kept.is_empty() {
                    submit(&kept, &inputs, &ids)?;
                }
                Ok(())
            });
            let mut winners = peak::Winners::default();
            // Consume rx by value so a timeout drops it and releases a
            // producer blocked on the bounded send before we join.
            for (p, x, y, ids) in rx {
                if Instant::now() >= self.deadline {
                    break;
                }
                // Ordinary values precede all FEC decisions, including
                // history-dependent sender suppression. No AP values leak.
                if let Some(dx) = &mut self.dx {
                    dx.ordinary(
                        self.sic_calls,
                        p.iter()
                            .zip(y.as_chunks::<174>().0)
                            .map(|(peak, row)| (peak.f.into(), peak.dt.into(), row.as_slice())),
                    );
                }
                self.consume(&p, &x, stage, &y, &ids, &mut winners)?;
                if let Some(tap) = &mut self.capture {
                    tap.record(stage, &p, &y, &ids);
                }
            }
            producer
                .join()
                .map_err(|_| "inference worker failed".to_string())?
        })
    }

    pub(super) fn consume(
        &mut self,
        peaks: &[Peak],
        xs: &[f32],
        stage: &'static str,
        values: &[f32],
        ids: &[usize],
        winners: &mut peak::Winners,
    ) -> Result<(), String> {
        let recipe = &self.net.recipe;
        let view = ReadOnly {
            memory: &self.net.memory,
            time: self.time,
            config: self.config,
        };

        // Every trial reads the same frozen context. Preserve the original
        // commit order for duplicate suppression, callback delivery and SIC.
        let _span = recipe.ports.span("gate.fec");
        let answers: Vec<_> = self.net.dsp.install(|| {
            peaks
                .par_iter()
                .zip(values.par_chunks_exact(174))
                .zip(xs.par_chunks_exact(FEATURES))
                .map(|((&p, y), x)| {
                    let ee = fec::errors(y);

                    let mut public_cq = false;
                    let hit = if stage == "single"
                        && recipe.ports.flow.fec == crate::flow::Fec::Gate
                    {
                        (recipe.decide)(y, recipe.cq && view.config.lft8apon).map(|(m, t, cq)| {
                            public_cq = cq;
                            (m, t, "single", false)
                        })
                    } else {
                        recipe
                            .primary
                            .decode(&recipe.ports, p, y, ee, &view, stage)
                            .or_else(|| {
                                recipe
                                    .coherent
                                    .and_then(|decode| decode(x, ee))
                                    .map(|(m, t)| (m, t, "coherent", true))
                            })
                    };
                    (ee, hit, public_cq)
                })
                .collect()
        });
        #[cfg(any(test, feature = "receiver-lab"))]
        drop(_span);
        for (original, (((&p, y), x), (ee, hit, public_cq))) in ids.iter().copied().zip(
            peaks
                .iter()
                .zip(values.as_chunks::<174>().0)
                .zip(xs.as_chunks::<FEATURES>().0)
                .zip(answers),
        ) {
            if Instant::now() >= self.deadline {
                break;
            }

            (recipe.commit)(
                self,
                winners,
                admission::Candidate {
                    original,
                    p,
                    x,
                    y,
                    ee,
                    hit,
                    public_cq,
                    stage,
                },
            );
        }
        Ok(())
    }
}
pub(super) fn decide(llr: &[f32], allow_cq: bool) -> Option<(String, [i32; 79], bool)> {
    // Use only the model outputs and the optional public CQ prefix.
    let errors: f32 = llr.iter().map(|x| 1. / (1. + x.abs().exp())).sum();
    if !errors.is_finite() || errors > 45. {
        return None;
    }
    for cq in [false, true] {
        if cq && !allow_cq {
            break;
        }
        let mut channel: Vec<f64> = llr.iter().map(|&x| f64::from(x)).collect();
        let mut mask = [0i8; 174];
        if cq {
            for i in 0..29 {
                mask[i] = 1;
                channel[i] = if i == 26 { 16. } else { -16. };
            }
        }
        let Some(hit) = crate::native::fec::classic(&channel, &mask, 2) else {
            continue;
        };
        let h = &hit.message91[..77];
        if hit.cw.iter().all(|&x| x == 0) || decode::encode174_91::encode174_91(h) != hit.cw {
            continue;
        }
        let Some(msg) = decode::packjt77::unpack77(h, None) else {
            continue;
        };
        if msg.is_empty() || (cq && !msg.starts_with("CQ ")) {
            continue;
        }
        let hard = llr
            .iter()
            .zip(&hit.cw)
            .filter(|(a, b)| (**a > 0.) != (**b != 0))
            .count();
        if hard > 37 {
            continue;
        }
        let from = if cq { 30 } else { 0 };
        if !supported(llr, &hit.cw, from) {
            continue;
        }
        return Some((
            msg,
            decode::genft8::get_ft8_tones_from_codeword(&hit.cw),
            cq,
        ));
    }
    None
}

pub(super) fn supported(llr: &[f32], cw: &[u8], from: usize) -> bool {
    let support = |lo: usize, hi: usize| -> f32 {
        (lo..hi)
            .map(|i| {
                let s = if cw[i] == 1 { llr[i] } else { -llr[i] };
                1. - (-s).exp().ln_1p() / std::f32::consts::LN_2
            })
            .sum()
    };

    support(from, 87) >= 6.
        && support(87, 174) >= 10.
        && support(from, 174) >= if from != 0 { 54. } else { 68. }
}
