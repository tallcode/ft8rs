//! B12 v5 soft demodulator. Private child of the experimental gate adapter.
//! Source ft8rs 7271a73 neural/gate/{mod,signal}.rs, Slot::process and
//! Search::extract. The standalone constructor loads only weights and the
//! inference pool. No channel decoder, AP, SIC or prior slot is needed.
use super::super::{infer, model, read_model, screener, Peak, Search, FEATURES};
use super::Capture;
use crate::{
    decode::experiment::receiver::route_b::graph::Frame,
    pool::{Burst, Mapper, Mapping, Models, NeuralPort, Node, Source, Weights},
};
use std::{sync::Arc, time::Instant};

impl super::super::super::Receiver {
    pub(crate) fn collect_first_pass(&mut self, tx: NeuralPort) {
        let capture = Capture {
            port: Some(tx),
            ..Capture::default()
        };
        if let Some(g) = self.gate.as_mut() {
            g.capture = Some(Box::new(capture));
        }
    }
}
impl Capture {
    pub(in super::super) fn publishing(&self) -> bool {
        self.port.is_some()
    }

    pub(in super::super) fn observe(&mut self, stage: &str, peaks: &[Peak]) {
        if self.port.is_none() {
            return;
        }
        let src = match stage {
            "single" => Source::Single,
            "wide" => {
                self.wide_start = self.nodes.len();
                Source::Wide
            }
            _ => return,
        };
        self.nodes
            .extend(peaks.iter().enumerate().map(|(index, p)| Node {
                src,
                index,
                view: 0,
                f: p.f.into(),
                dt: p.dt.into(),
                score: p.score.into(),
                value: None,
            }));
    }
    pub(in super::super) fn finish(
        &mut self,
        search: Search,
        spectrum: Vec<Vec<f32>>,
        net: &super::super::Receiver,
    ) {
        if let Some(port) = self.port.take() {
            // Move the original pass-zero bank exactly once, after its last
            // use by the native producer. Do not borrow the receiver's memory.
            if net.model.is_none() {
                let _ = port.try_send(Burst {
                    nodes: std::mem::take(&mut self.nodes),
                    mapper: None,
                });
                return;
            }
            let (model, screen) = net.graphs();
            let weights = Weights {
                model,
                screen,
                options: net.options.clone(),
            };
            let _ = port.try_send(Burst {
                nodes: std::mem::take(&mut self.nodes),
                mapper: Some(Box::new(V5 {
                    inference: net.recipe.ports.infer,
                    search,
                    weights,
                    spectrum,
                })),
            });
        } else {
            self.raw = Some((search, spectrum));
        }
    }
}

struct V5 {
    inference: super::super::super::kit::Infer,
    search: Search,
    weights: Weights,
    spectrum: Vec<Vec<f32>>,
}
impl Models {
    pub(crate) fn weights(&self, threads: usize) -> Result<&Weights, String> {
        // A transient model read error does not poison future slots.
        if self.0.get().is_none() {
            let path = crate::new_hybrid::model_path();
            let raw = read_model(&path).map_err(str::to_owned)?;
            let model = rten::ModelOptions::default()
                .prepack_weights(true)
                .load(model::expand(&raw, 6, 32)?)
                .map_err(|e| e.to_string())?;
            let screen = screener(&path).ok_or("v5 screener unavailable")?;
            let _ = self.0.set(Weights {
                model: Arc::new(model),
                screen: Some(Arc::new(screen)),
                options: rten::RunOptions::default()
                    .with_thread_pool(Some(Arc::new(rten::ThreadPool::with_num_threads(threads)))),
            });
        }
        self.0.get().ok_or_else(|| "v5 unavailable".into())
    }
    pub(crate) fn independent(
        &self,
        frame: &Frame<'_>,
        threads: usize,
    ) -> Result<Box<dyn Mapper>, String> {
        let w = self.weights(threads)?;
        let weights = Weights {
            model: w.model.clone(),
            screen: w.screen.clone(),
            options: w.options.clone(),
        };
        Ok(Box::new(V5 {
            inference: infer,
            search: Search::new(frame.pcm),
            spectrum: super::super::signal::spectra(frame.pcm),
            weights,
        }))
    }
}
impl Mapper for V5 {
    fn map(&self, nodes: &[&Node], reuse: bool, deadline: Instant) -> Result<Vec<Mapping>, String> {
        if nodes.len() > 16 {
            return Err("expected one v5 batch".into());
        }
        let mut result = Vec::with_capacity(nodes.len());
        let mut aligned = Vec::new();
        let mut features = Vec::with_capacity(nodes.len() * FEATURES);
        for (local, &n) in nodes.iter().enumerate() {
            if Instant::now() >= deadline {
                break;
            }
            if !n.valid() {
                continue;
            }
            let raw = matches!(n.src, Source::Single | Source::Wide);
            if raw && n.view != 0 {
                return Err("NN coordinates require raw input".into());
            }
            if raw && reuse {
                if let Some(v) = &n.value {
                    result.push(Mapping {
                        local,
                        f: n.f,
                        dt: n.dt,
                        values: **v,
                        reused: true,
                    });
                    continue;
                }
            }
            let mut p = Peak {
                f: n.f as f32,
                dt: n.dt as f32,
                score: n.score as f32,
                origin: 0.,
            };
            if !raw {
                // A coordinate on clean/AGC data is only a hint. Align and
                // re-screen on this slot's unmodified audio, never the donor.
                let Some(seed) = super::support(&self.spectrum, n.f, n.dt) else {
                    continue;
                };
                p = self.search.align(seed)[0];
                if !(200.0..=3000.).contains(&p.f)
                    || !(-3.0..=3.5).contains(&p.dt)
                    || (p.score.is_nan() || p.score <= 0.)
                {
                    continue;
                }
            }
            self.search
                .extract(p, &mut features, n.src != Source::Single);
            aligned.push((local, p, raw));
        }
        if !aligned.is_empty() && Instant::now() < deadline {
            // Only graph observations require screening. Raw NN nodes were
            // already admitted by the actual single/wide producer.
            let mut screen_inputs = Vec::new();
            for ((_, _, raw), x) in aligned.iter().zip(features.as_chunks::<FEATURES>().0) {
                if !raw {
                    screen_inputs.extend_from_slice(x)
                }
            }
            let mut scores = if screen_inputs.is_empty() {
                vec![]
            } else {
                let screen = self
                    .weights
                    .screen
                    .as_ref()
                    .ok_or("v5 screener unavailable")?;
                (self.inference)(screen, &self.weights.options, &screen_inputs, 1)?
            }
            .into_iter();
            let mut kept = Vec::new();
            let mut inputs = Vec::new();
            for ((index, p, raw), x) in aligned.into_iter().zip(features.as_chunks::<FEATURES>().0)
            {
                if !raw && scores.next().ok_or("missing screen score")? >= 69. && p.score < 16. {
                    continue;
                }
                kept.push((index, p));
                inputs.extend_from_slice(x);
            }
            if !kept.is_empty() && Instant::now() < deadline {
                let y = (self.inference)(&self.weights.model, &self.weights.options, &inputs, 174)?;
                if y.len() != 174 * kept.len() {
                    return Err("v5 shape".into());
                }
                for ((local, p), row) in kept.into_iter().zip(y.as_chunks::<174>().0) {
                    result.push(Mapping {
                        local,
                        f: p.f.into(),
                        dt: p.dt.into(),
                        values: *row,
                        reused: false,
                    });
                }
            }
        }
        result.sort_by_key(|r| r.local);
        Ok(result)
    }
}
