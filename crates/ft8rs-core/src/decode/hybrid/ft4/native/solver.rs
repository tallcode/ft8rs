//! A request contains all numerical solver inputs. Mutable sessions,
//! admission rights, AP sequences and callbacks are not cacheable.
use super::{ap::Priors, radio::Metrics, Config, Native, RefinedPeak};
use std::collections::HashMap;

pub(super) struct Attempts<'a> {
    peak: RefinedPeak,
    metrics: &'a Metrics,
    passes: std::iter::Enumerate<std::vec::IntoIter<usize>>,
    magnitude: f32,
    fallback: usize,
    contest: usize,
    deep: bool,
    near: bool,
}

impl<'a> Attempts<'a> {
    pub fn new<D: Native>(
        peak: RefinedPeak,
        metrics: &'a Metrics,
        priors: &Priors,
        cfg: &Config,
    ) -> Self {
        Self {
            peak,
            metrics,
            passes: priors.passes::<D>(cfg, peak.hz).into_iter().enumerate(),
            magnitude: metrics[0].values.iter().fold(0f32, |m, v| m.max(v.abs())) * 1.1,
            fallback: if D::JTDX { 0 } else { 2 },
            contest: if D::JTDX { 0 } else { cfg.ncontest },
            deep: cfg.ndepth >= 3,
            near: (peak.hz - cfg.nfqso as f32).abs() <= 50.,
        }
    }

    pub fn next(&mut self, priors: &Priors) -> Option<Request> {
        let (pass, ap) = self.passes.next()?;
        let mut llr = self
            .metrics
            .get(pass)
            .unwrap_or(&self.metrics[self.fallback])
            .values;
        let mut mask = [0; 174];
        if ap != 0 {
            priors.apply(ap, self.contest, self.magnitude, &mut llr, &mut mask);
        }
        Some(Request {
            peak: self.peak,
            llr,
            mask,
            ap,
            deep: self.deep,
            near: self.near,
        })
    }
}

pub(super) struct Request {
    peak: RefinedPeak,
    llr: [f32; 174],
    mask: [i8; 174],
    ap: usize,
    deep: bool,
    near: bool,
}

pub(super) struct FecResult {
    pub peak: RefinedPeak,
    pub code: [u8; 174],
    pub ap: usize,
}

#[derive(PartialEq, Eq, Hash)]
struct Key {
    jtdx: bool,
    deep: bool,
    near: bool,
    llr: [u32; 174],
    mask: [i8; 174],
}

#[derive(Default)]
pub(super) struct Solver {
    cache: HashMap<Key, Option<[u8; 174]>>,
    #[cfg(test)]
    pub requests: usize,
    #[cfg(test)]
    pub reused: usize,
    #[cfg(test)]
    pub bypass: bool,
}

impl Solver {
    pub fn solve<D: Native>(&mut self, r: Request) -> Option<FecResult> {
        #[cfg(test)]
        {
            self.requests += 1;
        }
        let run = || D::fec(&r.llr, &r.mask, r.deep, r.near);
        let key = Key {
            jtdx: D::JTDX,
            deep: r.deep,
            near: r.near,
            llr: r.llr.map(f32::to_bits),
            mask: r.mask,
        };
        #[cfg(test)]
        if self.bypass {
            self.cache.clear();
        }
        let decoded = if let Some(word) = self.cache.get(&key) {
            #[cfg(test)]
            {
                self.reused += 1;
            }
            *word
        } else {
            let word = run();
            if self.cache.len() == 1024 {
                self.cache.clear();
            }
            self.cache.insert(key, word);
            word
        };
        let code = decoded?;
        if code[..77].iter().all(|&b| b == 0) {
            return None;
        }
        Some(FecResult {
            code,
            peak: r.peak,
            ap: r.ap,
        })
    }
}

impl Request {
    pub(super) fn mixed(peak: RefinedPeak, llr: [f32; 174], mask: [i8; 174], cfg: &Config) -> Self {
        Self {
            peak,
            llr,
            mask,
            ap: 0,
            deep: cfg.ndepth >= 3,
            near: (peak.hz - cfg.nfqso as f32).abs() <= 50.,
        }
    }
}
