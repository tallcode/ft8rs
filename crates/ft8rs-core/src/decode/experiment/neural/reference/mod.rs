//! Full-slot FT8 search with an independent normalized f64 residual.
mod fec;
mod noise;
mod post;
mod retry;
mod sic;
mod signal;

use super::{channel, ghost, hypotheses as repeat, infer};
use crate::{
    decode::{genft8::get_ft8_tones_from_codeword, packjt77::unpack77},
    stream::{
        session::{StreamDecodeConfig, StreamDecodedMessage},
        SlotTimestamp,
    },
};
use channel::Word;
use rayon::prelude::*;
use signal::{Features, Peak, Search, FEATURES};
use std::{collections::HashMap, sync::Arc, time::Instant};

pub(super) struct Receiver {
    model: Arc<rten::Model>,
    screen: Arc<rten::Model>,
    options: rten::RunOptions,
    dsp: Arc<rayon::ThreadPool>,
    display: std::sync::Mutex<fec::Display>,
    history: Vec<History>,
    blocks: fec::Blocks,
}

impl Receiver {
    pub(super) fn from_gate(g: &super::gate::Receiver) -> Option<Self> {
        let (model, screen) = g.graphs();
        let screen = screen?;
        let options = rten::RunOptions::default()
            .with_thread_pool(Some(Arc::new(rten::ThreadPool::with_num_threads(3))));
        Some(Self {
            model,
            options,
            screen,
            dsp: g.dsp.clone(),
            display: Default::default(),
            history: vec![],
            blocks: fec::Blocks,
        })
    }
}

#[derive(Clone)]
struct Hit {
    p: Peak,
    bits: Word,
    row: StreamDecodedMessage,
    method: &'static str,
    pass: usize,
    sent: bool,
}
impl Hit {
    fn ctx(&self) -> bool {
        self.method.ends_with("_CTX")
    }
    fn prone(&self) -> bool {
        matches!(self.method, "OSD_BP" | "OSD_ERASE")
    }
    fn close(&self, p: Peak) -> bool {
        (self.p.f - p.f).abs() < 3. && (self.p.dt - p.dt).abs() < 0.05
    }
    fn make(p: Peak, x: &Features, d: fec::Decision, pass: usize) -> Self {
        let (bits, method) = d;
        let itone = get_ft8_tones_from_codeword(&bits);
        let msg = unpack77(&bits[..77], None).expect("validated message");
        let row = StreamDecodedMessage {
            msg,
            itone,
            snr: x.snr(&itone),
            freq: p.f,
            dt: p.dt,
            sync: p.score,
        };
        Self {
            p,
            bits,
            row,
            method,
            pass,
            sent: false,
        }
    }
}
type Cell = (i32, i32, bool);
type CandidateKey = (Cell, usize);
#[derive(Clone)]
struct Weak {
    key: CandidateKey,
    p: Peak,
    ee: f64,
    soft: Vec<f32>,
}
struct History {
    time: SlotTimestamp,
    hits: Vec<Hit>,
    failed: Vec<Weak>,
}
struct Trial {
    screened: bool,
    p: Peak,
    features: Features,
    soft: Vec<f32>,
    ee: f64,
}
struct Frame<'a> {
    spectrum_cache: std::sync::OnceLock<Arc<Search>>,
    deferred: Vec<Peak>,
    net: &'a Receiver,
    lo: f64,
    hi: f64,
    ap: bool,
    prior: Vec<Hit>,
    previous: Vec<&'a [Weak]>,
    audio: Vec<f64>,
    hits: Vec<Hit>,
    tried: HashMap<Cell, usize>,
    fail: HashMap<CandidateKey, Weak>,
    deadline: Instant,
}
fn retain_context(hits: &mut Vec<Hit>, from: usize) {
    let keep: Vec<_> = hits
        .iter()
        .enumerate()
        .map(|(i, h)| {
            i < from
                || !h.ctx()
                || !hits.iter().enumerate().any(|(j, k)| {
                    i != j && (!k.ctx() || (j >= from && j < i)) && repeat::same(&h.bits, &k.bits)
                })
        })
        .collect();
    let mut it = keep.into_iter();
    hits.retain(|_| it.next().unwrap());
}
impl Receiver {
    fn evaluate(&self, s: &Search, peaks: &[Peak], screen: bool) -> Result<Vec<Trial>, String> {
        let mut result = Vec::with_capacity(peaks.len());
        for part in peaks.chunks(64) {
            let xs: Vec<_> = self
                .dsp
                .install(|| part.par_iter().map(|&p| s.extract(p)).collect());
            let all: Vec<_> = xs.iter().flat_map(|x| x.input.iter().copied()).collect();
            let e = if screen {
                infer(&self.screen, &self.options, &all, 1)?
            } else {
                vec![0.; xs.len()]
            };
            let kept: Vec<_> = xs
                .iter()
                .zip(&e)
                .filter(|(_, v)| **v < 69.)
                .flat_map(|(x, _)| x.input.iter().copied())
                .collect();
            let mut soft = vec![];
            for batch in kept.chunks(16 * FEATURES) {
                soft.extend(infer(&self.model, &self.options, batch, 174)?)
            }
            let mut values = soft.chunks_exact(174);
            for ((&p, features), err) in part.iter().zip(xs).zip(e) {
                let y = if err < 69. {
                    values.next().unwrap().to_vec()
                } else {
                    vec![0.; 174]
                };
                result.push(Trial {
                    screened: err >= 69.,
                    p,
                    ee: fec::errors(&y),
                    soft: y,
                    features,
                });
            }
        }
        Ok(result)
    }
    pub(super) fn receive(
        &mut self,
        samples: &[f32],
        config: &StreamDecodeConfig,
        time: &SlotTimestamp,
        deadline: Instant,
        mut emit: impl FnMut(StreamDecodedMessage),
    ) -> Result<(), String> {
        let mean = samples.iter().map(|&v| v as f64).sum::<f64>() / samples.len() as f64;
        let sd = (samples
            .iter()
            .map(|&v| (v as f64 - mean).powi(2))
            .sum::<f64>()
            / samples.len() as f64)
            .sqrt();
        let audio = samples.iter().map(|&v| v as f64 / (sd + 1e-9)).collect();
        let mut prior = vec![];
        let mut previous = vec![];
        if config.lft8apon && !config.lapcqonly {
            for age in 1..=6 {
                if let Some(t) = self
                    .history
                    .iter()
                    .find(|h| h.time.add_seconds(30 * age) == *time)
                {
                    prior.extend(t.hits.iter().cloned());
                    if age <= 2 && !t.failed.is_empty() {
                        previous.push(t.failed.as_slice())
                    }
                }
            }
        }
        let mut f = Frame {
            spectrum_cache: Default::default(),
            deferred: vec![],
            deadline,
            net: self,
            lo: config.nfa,
            hi: config.nfb,
            ap: config.lft8apon,
            audio,
            prior,
            previous,
            hits: vec![],
            tried: HashMap::new(),
            fail: HashMap::new(),
        };
        for pass in 0..4 {
            if Instant::now() >= deadline {
                break;
            }
            let start = f.hits.len();
            f.pass(pass, &[])?;
            if start == f.hits.len() {
                break;
            }
            for h in &mut f.hits[start..] {
                if !h.ctx() {
                    let mut output = h.row.clone();
                    output.msg = self.display.lock().unwrap().text(&h.bits, &output.msg);
                    emit(output);
                    h.sent = true
                }
            }
            f.subtract(start);
        }
        let before = f.hits.len();
        if Instant::now() < deadline {
            f.post()?
        }
        let post: Vec<_> = f.hits[before..].iter().map(|h| h.p.f).collect();
        if !post.is_empty() && Instant::now() < deadline {
            f.pass(5, &post)?
        }
        retain_context(&mut f.hits, 0);
        for h in &f.hits {
            if !h.sent {
                let mut output = h.row.clone();
                output.msg = self.display.lock().unwrap().text(&h.bits, &output.msg);
                emit(output)
            }
        }
        let failed = f.failed();
        for h in f.retry()? {
            emit(h.row)
        }
        let hits = std::mem::take(&mut f.hits);
        drop(f);
        // Private receiver history is used to construct hypotheses only.
        // No observations feed native AP or callsign memory.
        self.history.retain(|h| h.time != *time);
        if self.history.len() == 12 {
            self.history.remove(0);
        }
        self.history.push(History {
            time: time.clone(),
            hits,
            failed,
        });
        Ok(())
    }
}
impl Frame<'_> {
    fn spectrum(&self) -> Arc<Search> {
        self.spectrum_cache
            .get_or_init(|| Arc::new(Search::new(&self.audio, self.lo, self.hi)))
            .clone()
    }
    fn subtract(&mut self, from: usize) {
        if from < self.hits.len() {
            self.spectrum_cache.take();
        }
        for h in &self.hits[from..] {
            if Instant::now() >= self.deadline {
                break;
            }
            sic::remove(&mut self.audio, &h.row, &self.net.dsp);
        }
    }
    fn shift(&self) -> f64 {
        let mut d: Vec<_> = self
            .hits
            .iter()
            .chain(&self.prior)
            .map(|h| h.p.dt)
            .collect();
        if d.len() < 6 {
            return 0.;
        }
        d.sort_by(f64::total_cmp);
        let x = ((d[(d.len() - 1) / 2] + d[d.len() / 2]) * 0.5).clamp(-2.5, 2.5);
        if x.abs() < 0.8 {
            0.
        } else {
            (x * 25.).round_ties_even() / 25.
        }
    }
    fn failed(&self) -> Vec<Weak> {
        let mut v: Vec<_> = self
            .fail
            .values()
            .filter(|w| !self.hits.iter().any(|h| h.close(w.p)))
            .cloned()
            .collect();
        v.sort_by(|a, b| {
            a.ee.total_cmp(&b.ee)
                .then(a.p.f.total_cmp(&b.p.f))
                .then(a.p.dt.total_cmp(&b.p.dt))
                .then(a.key.cmp(&b.key))
        });
        v.truncate(256);
        v
    }
    fn pass(&mut self, pass: usize, post: &[f64]) -> Result<(), String> {
        let shift = self.shift();
        let coarse = self
            .net
            .dsp
            .install(|| signal::scan(&self.audio, self.lo, self.hi, shift, self.deadline));
        let mut seeds = vec![];
        for p in coarse {
            let lag = (p.dt * 25.).round() as i32;
            let key = (
                (p.f / 3.125).round() as i32,
                lag,
                lag - ((shift * 25.).round() as i32) < -38,
            );
            if post.is_empty() {
                if let Some(&last) = self.tried.get(&key) {
                    if !self
                        .hits
                        .iter()
                        .any(|h| h.pass >= last && (h.p.f - p.f).abs() < 62.5)
                    {
                        continue;
                    }
                }
                self.tried.insert(key, pass);
            } else if !post.iter().any(|f| (f - p.f).abs() < 62.5) {
                continue;
            }
            if !key.2 {
                self.fail.remove(&(key, 0));
                self.fail.remove(&(key, 1));
            }
            seeds.push((key, p))
        }
        let s = self.spectrum();
        let pairs: Vec<_> = self
            .net
            .dsp
            .install(|| seeds.par_iter().map(|(_, p)| s.align(*p)).collect());
        let first: Vec<_> = pairs.iter().map(|p| p[0]).collect();
        let primary = self.net.evaluate(&s, &first, true)?;
        let evaluate = |t: &Trial, early: bool| {
            self.net.blocks.main(
                t.p,
                &t.soft,
                &t.features.input,
                t.ee,
                early,
                &self.prior,
                self.ap,
            )
        };
        let decisions: Vec<_> = self.net.dsp.install(|| {
            primary
                .par_iter()
                .enumerate()
                .map(|(i, t)| evaluate(t, seeds[i].0 .2))
                .collect()
        });
        let mut indexes = vec![];
        let mut alternatives = vec![];
        for (i, [a, mut b]) in pairs.into_iter().enumerate() {
            if decisions[i].is_none()
                && b.score > 0.
                && (primary[i].ee < 72. || (a.score >= 1.70 && b.score >= 0.70 * a.score))
            {
                b.score = a.score;
                indexes.push(i);
                alternatives.push(b)
            }
        }
        let other = self.net.evaluate(&s, &alternatives, true)?;
        for (&i, b) in indexes.iter().zip(&other) {
            let a = &primary[i];
            if !seeds[i].0 .2 && !a.screened && b.screened && retry::adjacent(a.p, b.p) {
                self.deferred.push(b.p)
            }
        }
        let other_decisions: Vec<_> = self.net.dsp.install(|| {
            other
                .par_iter()
                .enumerate()
                .map(|(i, t)| evaluate(t, seeds[indexes[i]].0 .2))
                .collect()
        });
        let mut secondary = indexes
            .into_iter()
            .zip(other.into_iter().zip(other_decisions))
            .peekable();
        let from = self.hits.len();
        for (i, (t, d)) in primary.into_iter().zip(decisions).enumerate() {
            let alt = secondary.next_if(|(j, _)| *j == i).map(|(_, v)| v);
            let key = seeds[i].0;
            for (q, (t, d)) in std::iter::once((t, d)).chain(alt).enumerate() {
                if self.hits[from..].iter().any(|h| h.close(t.p)) {
                    break;
                }
                if let Some(ans) = d {
                    if self.hits.len() < 512 && !self.hits.iter().any(|h| h.bits == ans.0) {
                        self.hits.push(Hit::make(t.p, &t.features, ans, pass));
                    }
                    break;
                }
                if !key.2 && t.ee < 68. {
                    self.fail.insert(
                        (key, q),
                        Weak {
                            key: (key, q),
                            p: t.p,
                            ee: t.ee,
                            soft: t.soft,
                        },
                    );
                }
            }
        }
        let mut good = vec![];
        for h in &self.hits[from..] {
            if h.prone()
                && self
                    .hits
                    .iter()
                    .enumerate()
                    .any(|(i, k)| (i < from || !k.prone()) && ghost(&h.row, &k.row))
            {
                continue;
            }
            good.push(h.clone())
        }
        self.hits.truncate(from);
        self.hits.extend(good);
        retain_context(&mut self.hits, from);
        Ok(())
    }
}
