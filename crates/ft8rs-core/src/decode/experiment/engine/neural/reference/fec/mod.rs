//! Source: ft8rs 7271a73 neural/reference/fec.rs via B13 detail.
//! Stages consume an immutable observation and may return one validated
//! decision. No FEC kernel can publish or mutate the cross-slot memory.
pub(super) mod admit;
mod coherent;
mod erase;
mod pinned;
use super::{Hit, Ports, Trial, Word};
use crate::flow::Fec;
pub(super) use admit::digits;
use std::collections::HashSet;

pub(super) type Decision = (Word, &'static str);
type Bp = fn(&[f32], Option<&mut [[f32; 174]; 2]>) -> Option<Word>;
type Osd = fn(&[f32], usize) -> Option<(Word, f64)>;
type Step = fn(&Decoder, &Observation<'_>) -> Option<Decision>;

struct Observation<'a> {
    trial: &'a Trial,
    early: bool,
    prior: &'a [Hit],
    ap: bool,
}

pub(super) struct Decoder {
    provider: Fec,
    snapshots: bool,
    bp: Bp,
    osd: Osd,
    deep: bool,
    accept: fn(Word, &'static str) -> Option<Decision>,
    steps: Vec<Step>,
}

pub fn value(b: &[u8]) -> usize {
    b.iter().fold(0, |n, &v| n * 2 + v as usize)
}
pub fn errors(y: &[f32]) -> f64 {
    y.iter().map(|v| 1. / (1. + (*v as f64).abs().exp())).sum()
}
pub fn agreement(y: &[f32], w: &Word) -> f64 {
    let mut den = 1e-9;
    let mut num = 0.;
    for (&a, &b) in y.iter().zip(w) {
        let z = a.clamp(-2., 2.) as f64;
        den += z.abs();
        num += if b == 1 { z } else { -z };
    }
    num / den
}
pub fn distance(y: &[f32], w: &Word) -> usize {
    y.iter()
        .zip(w)
        .filter(|(a, b)| (**a > 0.) != (**b == 1))
        .count()
}

impl Decoder {
    pub(super) fn bind(ports: &Ports) -> Self {
        let mut steps: Vec<Step> = vec![Self::blind];
        for (name, kernel) in [
            ("reference.context", Self::context as Step),
            ("reference.cq", Self::cq as Step),
            ("reference.erase", Self::erasures as Step),
            ("reference.coherent", Self::classic as Step),
        ] {
            if ports.enabled(name) {
                steps.push(kernel);
            }
        }
        Self {
            provider: ports.flow.fec,
            snapshots: ports.enabled("reference.bp"),
            bp: ports.bp,
            osd: ports.osd,
            deep: ports.enabled("reference.deep"),
            accept: |word, method| admit::Blocks.accept(word, method),
            steps,
        }
    }
    pub(super) fn main(
        &self,
        trial: &Trial,
        early: bool,
        prior: &[Hit],
        ap: bool,
    ) -> Option<Decision> {
        // A missing soft row cannot promote a recovery, even via coherent
        // fallback. A deliberate FEC replacement has no hidden retry using
        // Reference's context, CQ, erasure or coherent decoders.
        if trial.soft.is_empty() {
            return None;
        }
        if self.provider != Fec::Reference {
            return self.direct(&trial.soft, trial.ee, false, false);
        }
        let observation = Observation {
            trial,
            early,
            prior,
            ap,
        };
        self.steps.iter().find_map(|step| step(self, &observation))
    }

    pub(super) fn retry(&self, y: &[f32], ee: f64) -> Option<Decision> {
        let hit = self.direct(y, ee, true, false)?;
        // The original retry accepted BP only. An explicitly configured
        // external blind provider has already passed its own admission.
        (hit.1 == "BP" || self.provider.external().is_some()).then_some(hit)
    }

    pub fn direct(&self, y: &[f32], ee: f64, snaps: bool, chase: bool) -> Option<Decision> {
        if ee >= 86.9 || y.len() != 174 {
            return None;
        }
        if self.provider != Fec::Reference {
            let (word, method) = crate::flow::decision(self.provider, y.try_into().ok()?)?;
            if distance(y, &word) > 40 {
                return None;
            }
            return (self.accept)(word, method);
        }
        let mut z = [[0.; 174]; 2];
        if let Some(hit) = self
            .run_bp(y, Some(&mut z))
            .and_then(|w| (self.accept)(w, "BP"))
        {
            return Some(hit);
        }
        if ee >= 40. {
            return None;
        }
        let try_order = |v: &[f32], depth, method| {
            let (w, _) = self.run_osd(v, depth)?;
            if distance(y, &w) > 40 {
                return None;
            }
            (self.accept)(w, method)
        };
        try_order(y, 2, "OSD")
            .or_else(|| {
                if snaps && self.snapshots {
                    z.iter().find_map(|v| try_order(v, 2, "OSD_BP"))
                } else {
                    None
                }
            })
            .or_else(|| {
                if self.deep && chase {
                    try_order(y, 3, "OSD").map(|(w, _)| (w, "OSD3"))
                } else {
                    None
                }
            })
    }

    fn blind(&self, o: &Observation<'_>) -> Option<Decision> {
        self.direct(&o.trial.soft, o.trial.ee, !o.early, false)
    }
    fn context(&self, o: &Observation<'_>) -> Option<Decision> {
        let (prior, p, ee, early, y) = (o.prior, o.trial.p, o.trial.ee, o.early, &o.trial.soft);
        if ee < 48. && !early {
            let mut tried = HashSet::new();
            for h in prior
                .iter()
                .filter(|h| (h.p.f - p.f).abs() <= 10. && (h.p.dt - p.dt).abs() <= 0.5)
            {
                let b = &h.bits;
                let ranges: &[(usize, usize)] = match value(&b[74..77]) {
                    1 | 2 => &[(0, 58), (29, 58)],
                    4 if b[73] == 0 => &[(0, 71), (12, 70)],
                    4 => &[(12, 70)],
                    _ => continue,
                };
                for &(lo, hi) in ranges {
                    if tried.len() == 256 || !tried.insert((lo, hi, &b[lo..hi], &b[74..77])) {
                        continue;
                    }
                    if let Some(r) = self.pin(y, b, lo, hi, true, false) {
                        return Some(r);
                    }
                }
            }
        }

        None
    }
    fn cq(&self, o: &Observation<'_>) -> Option<Decision> {
        if !o.ap || o.trial.ee >= 44. {
            return None;
        }
        let mut b = [0; 77];
        b[26] = 1;
        b[76] = 1;
        self.pin(&o.trial.soft, &b, 0, 29, false, o.early)
    }
    fn erasures(&self, o: &Observation<'_>) -> Option<Decision> {
        if o.early || o.trial.ee >= 30. {
            return None;
        }
        self.erase(&o.trial.soft, o.trial.ee)
    }
    fn classic(&self, o: &Observation<'_>) -> Option<Decision> {
        let t = o.trial;
        if t.ee < 69. || t.p.score >= 16. {
            return coherent::coherent(self.bp, &t.features.input, t.ee, t.p.score)
                .and_then(|w| (self.accept)(w, "BP_CLASSIC"));
        }
        None
    }
}

// Bind the executing owner even on a shared Rayon thread. Retain injected solvers.
impl Decoder {
    pub(crate) fn run_bp(&self, x: &[f32], h: Option<&mut [[f32; 174]; 2]>) -> Option<Word> {
        let _owner = crate::foundation::enter("reference".into());
        (self.bp)(x, h)
    }
    pub(crate) fn run_osd(&self, x: &[f32], depth: usize) -> Option<(Word, f64)> {
        let _owner = crate::foundation::enter("reference".into());
        (self.osd)(x, depth)
    }
}
