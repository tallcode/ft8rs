//! Source: ft8rs 7271a73 decode/experiment/neural/reference/mod.rs via B13 detail.
//! The f64 waveform and its derivative are owned together. No stage gets
//! mutable PCM. Every subtraction goes through the invalidation point.
use super::*;
use crate::flow::{Input, Kernel};
use std::sync::OnceLock;

pub(super) struct Frame<'a> {
    pub(super) dx: Option<super::super::dx::Capture<'a>>,
    audio: Vec<f64>,
    // B15. Traditional and Gate ports expect the input PCM amplitude. Rebuild
    // from the current residual, never from a stale copy of the initial PCM.
    pcm_scale: f64,
    pcm_cache: OnceLock<Vec<f32>>,
    spectrum_cache: OnceLock<Arc<Search>>,
    pub(super) sic_calls: usize,
    pub(super) deferred: Vec<Peak>,
    pub(super) net: &'a Engine,
    pub(super) lo: f64,
    pub(super) hi: f64,
    pub(super) ap: bool,
    pub(super) prior: Vec<Hit>,
    pub(super) previous: Vec<&'a [Weak]>,
    pub(super) hits: Vec<Hit>,
    pub(super) tried: HashMap<Cell, usize>,
    pub(super) fail: HashMap<CandidateKey, Weak>,
    pub(super) deadline: Instant,
}

pub(super) fn normalize(samples: &[f32]) -> (Vec<f64>, f64) {
    super::NORMALIZE.run_shared(samples.to_vec(), 1)
}
pub(super) fn kernel(samples: &[f32]) -> (Vec<f64>, f64) {
    let mean = samples.iter().map(|&v| v as f64).sum::<f64>() / samples.len() as f64;
    let sd = (samples
        .iter()
        .map(|&v| (v as f64 - mean).powi(2))
        .sum::<f64>()
        / samples.len() as f64)
        .sqrt();
    let scale = sd + 1e-9;
    (samples.iter().map(|&v| v as f64 / scale).collect(), scale)
}

pub(super) type Cancel = fn(&mut [f64], &StreamDecodedMessage, &rayon::ThreadPool);
impl<'a> Frame<'a> {
    pub(super) fn open(
        net: &'a Engine,
        history: &'a [History],
        input: super::super::lanes::Frame<'a>,
    ) -> Self {
        let super::super::lanes::Frame {
            samples,
            config,
            time,
            deadline,
            ..
        } = input;
        let _phase = net.recipe.ports.span("reference.prepare");
        let (audio, pcm_scale) = (net.recipe.front.normalize)(samples);
        let (prior, previous) = net
            .recipe
            .history
            .filter(|_| config.lft8apon && !config.lapcqonly)
            .map(|memory| (memory.read)(history, time))
            .unwrap_or_default();
        Self {
            dx: super::super::dx::Capture::new(super::super::mux::Source::Reference, input),
            sic_calls: 0,
            spectrum_cache: OnceLock::new(),
            deferred: vec![],
            deadline,
            net,
            lo: config.nfa,
            hi: config.nfb,
            ap: config.lft8apon,
            audio,
            pcm_scale,
            pcm_cache: OnceLock::new(),
            prior,
            previous,
            hits: vec![],
            tried: HashMap::new(),
            fail: HashMap::new(),
        }
    }
    #[cfg(any(test, feature = "receiver-lab"))]
    pub(super) fn scale_bits(&self) -> u64 {
        self.pcm_scale.to_bits()
    }
    pub(super) fn samples(&self) -> &[f64] {
        &self.audio
    }
    pub(super) fn pcm(&self) -> &[f32] {
        self.pcm_cache.get_or_init(|| {
            self.audio
                .iter()
                .map(|v| (v * self.pcm_scale) as f32)
                .collect()
        })
    }
    pub(super) fn input(&self) -> Input<'_> {
        Input {
            pcm: self.pcm(),
            lo: self.lo,
            hi: self.hi,
            deadline: self.deadline,
        }
    }
    pub(super) fn spectrum(&self) -> Arc<Search> {
        self.spectrum_cache
            .get_or_init(|| {
                Arc::new((self.net.recipe.front.spectrum)(
                    &self.audio,
                    self.lo,
                    self.hi,
                ))
            })
            .clone()
    }
    pub(super) fn subtract(&mut self, from: usize) {
        let Some(remove) = self.net.recipe.cancel else {
            return;
        };
        if from >= self.hits.len() {
            return;
        }
        let _phase = self.net.recipe.ports.span("reference.sic");
        self.spectrum_cache.take();
        let provider = self.net.recipe.ports.flow.cancel;
        let mut pcm = self.pcm_cache.take();
        if provider != Kernel::Reference {
            let _foreign = self.net.recipe.ports.span("reference.foreign_cancel");
            let mut residual = pcm.take().unwrap_or_else(|| {
                self.audio
                    .iter()
                    .map(|v| (v * self.pcm_scale) as f32)
                    .collect()
            });
            for h in &self.hits[from..] {
                if Instant::now() >= self.deadline {
                    break;
                }
                crate::flow::cancel(provider, &mut residual, &h.row, &self.net.dsp);
                self.sic_calls += 1;
            }
            for (scaled, &v) in self.audio.iter_mut().zip(&residual) {
                *scaled = v as f64 / self.pcm_scale;
            }
            self.pcm_cache
                .set(residual)
                .expect("residual was invalidated");
            return;
        }
        for h in &self.hits[from..] {
            if Instant::now() >= self.deadline {
                break;
            }
            remove(&mut self.audio, &h.row, &self.net.dsp);
            self.sic_calls += 1;
        }
    }
}
