//! Multi-pass FT8 receiver. Model, scratch audio and callsign context are
//! independent of every native session. Only Hybrid orders and publishes hits.
mod aligned;
mod cancel;
mod fec;
mod memory;
mod peak;
mod recover;
mod repeat;
mod sic;
mod signal;
mod supplement;
mod targeted;

use super::{channel, ghost, infer, model};
use crate::decode;
use crate::stream::{
    session::{StreamDecodeConfig, StreamDecodedMessage},
    SlotTimestamp,
};
use memory::{Memory, Observation};
use rayon::prelude::*;
use sha2::{Digest, Sha256};
use signal::{Peak, Search, FEATURES};
use std::{collections::HashSet, fs::File, io::Read, path::Path, sync::Arc, time::Instant};

// The graph lowering below is specific to this exact v5 export. Do not parse
// arbitrary user graphs, even if their file names or tensor shapes match.
const V5_BYTES: usize = 10_493_573;
const V5_SHA256: &str = "ef3ee35c731b57eb7a8dfdc87a29b7bdfb6737c0acc1a87cde6aaec469ad1b6a";
const INVALID: &str = "Expected the original ft8-nn v5 ft8nn.onnx.";
const UNREADABLE: &str = "Model file missing or unreadable.";
pub(crate) fn read_model(path: &Path) -> Result<Vec<u8>, &'static str> {
    let meta = path.metadata().map_err(|_| UNREADABLE)?;
    if !meta.is_file() || meta.len() != V5_BYTES as u64 {
        return Err(INVALID);
    }
    let mut bytes = Vec::with_capacity(V5_BYTES);
    File::open(path)
        .map_err(|_| UNREADABLE)?
        .take(V5_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| UNREADABLE)?;
    if format!("{:x}", Sha256::digest(&bytes)) != V5_SHA256 {
        return Err(INVALID);
    }
    Ok(bytes)
}

pub(super) struct Receiver {
    pub(super) dsp: Arc<rayon::ThreadPool>,
    model: Arc<rten::Model>,
    screen: Option<Arc<rten::Model>>,
    options: rten::RunOptions,
    memory: Memory,
}

fn screener(path: &Path) -> Option<rten::Model> {
    let file = path.with_file_name("screener.onnx");
    if !file.is_file() || file.metadata().ok()?.len() != 235979 {
        return None;
    }
    let mut bytes = Vec::new();
    File::open(file)
        .ok()?
        .take(235980)
        .read_to_end(&mut bytes)
        .ok()?;
    if format!("{:x}", Sha256::digest(&bytes))
        != "106dbe9da9b714ea1f4bf5d51cd4dabca86965c36f09e67e4dfdac66616e8e16"
    {
        return None;
    }
    rten::ModelOptions::default()
        .prepack_weights(true)
        .load(model::expand(&bytes, 4, 12).ok()?)
        .ok()
}
impl Receiver {
    pub(super) fn load(path: &Path) -> Result<Self, String> {
        let model = rten::ModelOptions::default()
            .prepack_weights(true)
            .load(model::expand(&read_model(path)?, 6, 32)?)
            .map_err(|e| e.to_string())?;
        let screen = screener(path);
        let options = rten::RunOptions::default()
            .with_thread_pool(Some(Arc::new(rten::ThreadPool::with_num_threads(3))));
        // Only submit parallel DSP work. Both receiver loops, all channel
        // waits and RTen inference stay off this private pool.
        let dsp = rayon::ThreadPoolBuilder::new()
            .num_threads(4)
            .thread_name(|i| format!("ft8rs-nn-dsp-{i}"))
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            dsp: Arc::new(dsp),
            model: Arc::new(model),
            options,
            screen: screen.map(Arc::new),
            memory: Memory::default(),
        })
    }

    pub(super) fn graphs(&self) -> (Arc<rten::Model>, Option<Arc<rten::Model>>) {
        (self.model.clone(), self.screen.clone())
    }
    pub(super) fn has_screener(&self) -> bool {
        self.screen.is_some()
    }
    pub(super) fn reload_screener(&mut self, path: &Path) {
        self.screen = screener(path).map(Arc::new);
    }
    pub(super) fn receive(
        &mut self,
        samples: &[f32],
        config: &StreamDecodeConfig,
        time: &SlotTimestamp,
        deadline: Instant,
        mut emit: impl FnMut(StreamDecodedMessage),
    ) -> Result<(), String> {
        let dsp = self.dsp.clone();
        let mut audio = vec![0.; 180000];
        let n = samples.len().min(audio.len());
        audio[..n].copy_from_slice(&samples[..n]);
        if !audio.iter().all(|a| a.is_finite()) {
            return Ok(());
        }
        let mut job = Slot {
            net: self,
            config,
            deadline,
            hits: Vec::new(),
            trials: vec![],
            weak: Vec::new(),
            time,
            emit: &mut emit,
        };
        let low = config.nfa as f32;
        let high = config.nfb as f32;

        let mut waves_saved = cancel::Waves::default();
        let mut visited = HashSet::new();
        let mut changed = Vec::new();
        let mut retries = Vec::new();
        let mut shift = 0.;
        let mut start = 0;
        for pass in 0..4 {
            if Instant::now() >= deadline {
                break;
            }
            let s = Search::new(&audio);
            let spectrum = signal::spectra(&audio);
            if pass == 0 {
                let v = dsp.install(|| {
                    signal::candidates(&spectrum, low, high, deadline)
                        .into_par_iter()
                        .map(|x| s.refine(x))
                        .collect()
                });
                job.process(&s, v, "single", false)?;
            }
            let coarse = dsp.install(|| signal::scan(&spectrum, low, high, shift, deadline));
            let mut first = vec![];
            let mut second = vec![];
            let mut seeds = vec![];
            for seed in coarse {
                if Instant::now() >= deadline {
                    break;
                }
                let key = (seed.f.to_bits(), (seed.dt * 25.).round() as i32);
                if !visited.insert(key) && !changed.iter().any(|f: &f32| (*f - seed.f).abs() < 62.5)
                {
                    continue;
                }
                seeds.push(seed);
            }
            for [a, b] in dsp.install(|| seeds.par_iter().map(|&p| s.align(p)).collect::<Vec<_>>())
            {
                first.push(a);
                if b.score > 0.7 * a.score && a.score > 1.65 {
                    second.push(b)
                }
            }

            job.process(&s, first, ["wide", "sic1", "sic2", "sic3"][pass], true)?;
            job.process(&s, second, "alternate", true)?;
            if job.hits.len() == start {
                break;
            }
            changed.clear();
            let mut times = job.hits.iter().map(|h| h.row.dt as f32).collect::<Vec<_>>();
            if times.len() >= 6 {
                times.sort_by(f32::total_cmp);
                let t = times[times.len() / 2];
                if t.abs() >= 0.8 {
                    shift = t.clamp(-2.5, 2.5)
                }
            }
            for group in job.hits[start..].chunks(6) {
                if Instant::now() >= deadline {
                    break;
                }
                let waves: Vec<_> = dsp.install(|| {
                    group
                        .par_iter()
                        .map(|h| h.direct.then(|| cancel::wave(&h.row)))
                        .collect()
                });
                for (hit, wave) in group.iter().zip(waves) {
                    if Instant::now() >= deadline {
                        break;
                    }
                    if hit.direct {
                        let w = wave.unwrap();
                        cancel::subtract(&mut audio, &hit.row, &w);
                        waves_saved.insert(&hit.row, w);

                        let f = hit.row.freq as f32;
                        changed.push(f);
                        retries.push(Peak {
                            origin: 0.,
                            f,
                            dt: hit.row.dt as f32,
                            score: 0.,
                        });
                    }
                }
            }
            start = job.hits.len();
            if changed.is_empty() {
                break;
            }
        }
        let frozen = std::sync::OnceLock::new();
        let stable = || frozen.get_or_init(|| Search::new(&audio));
        if Instant::now() < deadline {
            job.tail(stable(), retries)?;
        }
        // Freeze history before the supplemental recovery passes. These
        // passes can add rows without producing new AP or cancellation seeds.
        let hits = job.hits.clone();
        let weak = job.weak.clone();
        if Instant::now() < deadline {
            supplement::run(&mut job, stable())?;
        }
        if Instant::now() < deadline && job.has_history() {
            repeat::run(&mut job, stable())?;
        }
        if Instant::now() < deadline {
            targeted::focus(&mut job, samples, stable(), shift, &waves_saved)?;
        }
        let trials = std::mem::take(&mut job.trials);
        drop(job);
        self.memory.record(time, &hits, &weak);
        self.memory.save_trials(trials);
        Ok(())
    }
}

struct ReadOnly<'a> {
    memory: &'a Memory,
    time: &'a SlotTimestamp,
    config: &'a StreamDecodeConfig,
}
struct Slot<'a> {
    net: &'a Receiver,
    config: &'a StreamDecodeConfig,
    deadline: Instant,
    hits: Vec<Observation>,
    trials: Vec<StreamDecodedMessage>,
    weak: Vec<Weak>,
    time: &'a SlotTimestamp,
    emit: &'a mut dyn FnMut(StreamDecodedMessage),
}
#[derive(Clone)]
struct Weak {
    p: Peak,
    soft: Vec<f32>,
    ee: f32,
}
impl Slot<'_> {
    fn has_history(&self) -> bool {
        self.config.lft8apon
            && !self.config.lapcqonly
            && self.net.memory.trials(self.time).next().is_some()
    }

    fn process(
        &mut self,
        s: &Search,
        peaks: Vec<Peak>,
        stage: &str,
        filter: bool,
    ) -> Result<(), String> {
        // Bounded FIFO. The producer never touches mutable slot state.
        // Decode and publish on the caller as soon as each batch is ready.
        if peaks.is_empty() {
            return Ok(());
        }
        let (net, config, deadline) = (self.net, self.config, self.deadline);
        std::thread::scope(|scope| {
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            let producer = scope.spawn(move || -> Result<(), String> {
                let submit = |p: &[Peak], x: &[f32], ids: &[usize]| -> Result<bool, String> {
                    let y = infer(&net.model, &net.options, x, 174)?;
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
                                s.extract(p, &mut x, !orig);
                                x
                            })
                            .collect::<Vec<_>>()
                    }) {
                        features.extend(row);
                    }
                    let scores = if filter {
                        net.screen
                            .as_ref()
                            .and_then(|screen| infer(screen, &net.options, &features, 1).ok())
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
                self.consume(&p, &x, stage, &y, &ids, &mut winners)?;
            }
            producer
                .join()
                .map_err(|_| "inference worker failed".to_string())?
        })
    }
    fn consume(
        &mut self,
        peaks: &[Peak],
        xs: &[f32],
        stage: &str,
        values: &[f32],
        ids: &[usize],
        winners: &mut peak::Winners,
    ) -> Result<(), String> {
        let view = ReadOnly {
            memory: &self.net.memory,
            time: self.time,
            config: self.config,
        };

        // Every trial reads the same frozen context. Preserve the original
        // commit order for duplicate suppression, callback delivery and SIC.
        let answers: Vec<_> = self.net.dsp.install(|| {
            peaks
                .par_iter()
                .zip(values.par_chunks_exact(174))
                .zip(xs.par_chunks_exact(FEATURES))
                .map(|((&p, y), x)| {
                    let ee = fec::errors(y);

                    let hit = if stage == "single" {
                        decide(y, view.config.lft8apon).map(|(m, t)| (m, t, "single", false))
                    } else {
                        fec::decode(p, y, ee, &view, stage)
                            .or_else(|| fec::coherent(x, ee).map(|(m, t)| (m, t, "coherent", true)))
                    };
                    (ee, hit)
                })
                .collect()
        });
        for (original, (((&p, y), x), (ee, hit))) in ids.iter().copied().zip(
            peaks
                .iter()
                .zip(values.chunks_exact(174))
                .zip(xs.chunks_exact(FEATURES))
                .zip(answers),
        ) {
            if Instant::now() >= self.deadline {
                break;
            }
            if let Some((msg, itone, method, direct)) = hit {
                if matches!(method, "chase" | "context" | "repeat")
                    && self
                        .hits
                        .iter()
                        .any(|h| memory::same_sender(&itone, &h.row.itone))
                {
                    continue;
                }
                let row = StreamDecodedMessage {
                    freq: p.f.into(),
                    dt: p.dt.into(),
                    sync: p.score.into(),
                    snr: estimate_snr(x, &itone),
                    msg,
                    itone,
                };
                if let Some(old) = self.hits.iter_mut().find(|o| {
                    o.row.itone == itone
                        && (o.row.freq - row.freq).abs() <= 5.
                        && (o.row.dt - row.dt).abs() <= 0.3
                }) {
                    if direct && !old.direct {
                        old.row = row;
                        old.direct = true;
                    }
                    continue;
                }
                if stage != "single"
                    && self
                        .hits
                        .iter()
                        .any(|h| h.row.itone == itone && (h.row.freq - row.freq).abs() < 50.)
                {
                    continue;
                }
                if stage == "cochannel" && !winners.accept(original) {
                    continue;
                }
                if method == "cq" {
                    self.trials.push(row.clone());
                }
                (self.emit)(row.clone());
                self.hits.push(Observation { row, direct });
            } else if stage != "single" && ee < 68. {
                self.weak.push(Weak {
                    p,
                    ee,
                    soft: y.to_vec(),
                });
            }
        }
        Ok(())
    }
    fn tail(&mut self, s: &Search, mut peaks: Vec<Peak>) -> Result<(), String> {
        self.weak.sort_by(|a, b| a.ee.total_cmp(&b.ee));
        let mut cc = Vec::new();
        for vv in self.net.dsp.install(|| {
            peaks
                .par_iter()
                .map(|&p| s.cochannel(p))
                .collect::<Vec<_>>()
        }) {
            if Instant::now() >= self.deadline {
                break;
            }
            for v in vv {
                for df in [0., -0.4, 0.4] {
                    for dt in [0., -0.005, 0.005] {
                        cc.push(Peak {
                            origin: 0.,
                            f: v.f + df,
                            dt: v.dt + dt,
                            ..v
                        })
                    }
                }
            }
        }
        debug_assert_eq!(cc.len() % peak::WIDTH, 0);
        self.process(s, cc, "cochannel", true)?;
        let mut centers: Vec<Peak> = vec![];
        for w in &self.weak {
            if w.ee > 46. || centers.len() >= 24 {
                break;
            }
            if !centers
                .iter()
                .any(|p| (w.p.f - p.f).abs() < 0.6 && (w.p.dt - p.dt).abs() < 0.02)
            {
                centers.push(w.p);
            }
        }
        for p in centers {
            for df in [-0.4, 0., 0.4] {
                for dt in [-0.005, 0., 0.005] {
                    if df != 0. || dt != 0. {
                        peaks.push(Peak {
                            origin: 0.,
                            f: p.f + df,
                            dt: p.dt + dt,
                            ..p
                        });
                    }
                }
            }
        }
        self.process(s, peaks, "refine", true)?;
        if self.config.lft8apon && !self.config.lapcqonly {
            let mut revisit = vec![];
            for r in self.net.memory.prior(self.time) {
                if revisit.len() >= 96 || Instant::now() >= self.deadline {
                    break;
                }
                if self.hits.iter().any(|h| {
                    (h.row.freq - r.p.f as f64).abs() < 2. && (h.row.dt - r.p.dt as f64).abs() < 0.1
                }) {
                    continue;
                }
                if revisit
                    .iter()
                    .any(|p: &Peak| (p.f - r.p.f).abs() < 1. && (p.dt - r.p.dt).abs() < 0.05)
                {
                    continue;
                }
                let mut seed = r.p;
                seed.f = (seed.f * 16.).round() / 16.;
                revisit.push(seed);
                revisit.extend(s.align(seed));
            }
            self.process(s, revisit, "revisit", false)?;
        }
        Ok(())
    }
}
// The feature normalization sets median bin power to one. Estimate mean
// noise power for exponential FFT-bin power and refer a tone to 2500 Hz.
fn estimate_snr(features: &[f32], tones: &[i32; 79]) -> f64 {
    let power = features
        .chunks_exact(48)
        .zip(tones)
        .map(|(s, t)| {
            let k = 4 + 2 * (*t as usize);
            f64::from(s[k]).powi(2) + f64::from(s[k + 24]).powi(2)
        })
        .sum::<f64>()
        / 79.;
    10. * ((power * std::f64::consts::LN_2 - 1.).max(0.01) * 6.25 / 2500.).log10()
}
fn decide(llr: &[f32], allow_cq: bool) -> Option<(String, [i32; 79])> {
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
        let Some(hit) = decode::decode174_91::decode174_91(&channel, &mask, 2) else {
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
        let support = |lo: usize, hi: usize| -> f32 {
            (lo..hi)
                .map(|i| {
                    let s = if hit.cw[i] == 1 { llr[i] } else { -llr[i] };
                    1. - (-s).exp().ln_1p() / std::f32::consts::LN_2
                })
                .sum()
        };
        if support(from, 87) < 6.
            || support(87, 174) < 10.
            || support(from, 174) < (if cq { 54. } else { 68. })
        {
            continue;
        }
        return Some((msg, decode::genft8::get_ft8_tones_from_codeword(&hit.cw)));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_absent_truncated_and_wrong_weights_before_parsing() {
        let path = std::env::temp_dir().join(format!("ft8rs-invalid-model-{}", std::process::id()));
        let file = File::create_new(&path).unwrap();
        assert_eq!(read_model(&path).unwrap_err(), INVALID);
        file.set_len(V5_BYTES as u64).unwrap();
        drop(file);
        assert_eq!(read_model(&path).unwrap_err(), INVALID);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(read_model(&path).unwrap_err(), UNREADABLE);
    }

    #[test]
    fn noise_and_invalid_soft_values_do_not_decode() {
        for value in [0., f32::NAN] {
            assert!(decide(&[value; 174], true).is_none());
        }
    }

    #[test]
    fn full_audio_band_edges_have_finite_features() {
        let search = Search::new(&[0.; 100]);
        for f in [0., 5000.] {
            let mut features = Vec::new();
            search.extract(
                signal::Peak {
                    origin: 0.,
                    f,
                    dt: -0.9,
                    score: 0.,
                },
                &mut features,
                true,
            );
            assert_eq!(features.len(), FEATURES);
            assert!(features.iter().all(|v| v.is_finite()));
        }
    }
}
