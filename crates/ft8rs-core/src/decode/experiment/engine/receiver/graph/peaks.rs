//! B4.2 / B4.3. Association does not rewrite the source rank or add
//! uncalibrated scores. Every member retains its source and audio version.
//! Plus uses batch 16's private sync8 wrapper. JTDX uses unchanged sync8.
//! exp is the actual conditioned first search from exp::prepare_shared.
use super::{
    super::{plus, Candidate},
    jtdx, CleanBank, Frame, RawBank,
};
use serde::Serialize;
use std::collections::BTreeMap;
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub(crate) enum Source {
    B,
    Plus,
    Jtdx,
    Agc,
    Exp,
}
use Source::*;
#[derive(Clone, Copy, Serialize)]
pub(super) struct Peak {
    pub src: Source,
    pub version: u8,
    pub index: usize,
    pub f: f64,
    pub dt: f64,
    pub score: f64,
    pub rank: f64,
    pub cq: bool,
}
impl Peak {
    pub fn candidate(self) -> Candidate {
        Candidate {
            f: self.f,
            dt: self.dt,
            score: self.score,
            band: (((self.f - 250.) / 100.).round() as usize).min(27),
        }
    }
}
#[derive(Default, Serialize)]
pub(super) struct Pool {
    pub all: Vec<Peak>,
    pub groups: Vec<Vec<usize>>,
    pub counts: BTreeMap<Source, usize>,
    pub cross: usize,
}
// B6.5. Reuse the five B4.2/B4.3 sources from batch 22 peaks.rs.
// A provider emits only native measurements. Provenance, version, rank
// position and common eligibility are supplied by the collector.
pub(super) struct SyncInput<'a> {
    raw: Option<&'a RawBank>,
    pcm: &'a [f32],
    plus: Option<&'a plus::View>,
    version: u8,
    clean: Option<&'a CleanBank>,
    agc: Option<&'a [f32]>,
}
impl<'a> SyncInput<'a> {
    #[cfg(test)]
    fn complete(
        raw: &'a RawBank,
        pcm: &'a [f32],
        plus: &'a plus::View,
        version: u8,
        other: Option<(&'a CleanBank, &'a [f32], bool)>,
    ) -> Self {
        Self {
            raw: Some(raw),
            pcm,
            plus: Some(plus),
            version,
            clean: other.map(|(clean, _, _)| clean),
            agc: other.and_then(|(_, pcm, active)| active.then_some(pcm)),
        }
    }
}

pub(super) struct Collector<'a> {
    pool: &'a mut Pool,
    src: Source,
    version: u8,
    index: usize,
}
impl Collector<'_> {
    pub fn push(&mut self, f: f64, dt: f64, score: f64, rank: f64, cq: bool) {
        let index = self.index;
        self.index += 1;
        if (200.0..=3000.).contains(&f)
            && dt.is_finite()
            && dt.abs() < 3.0
            && score.is_finite()
            && rank.is_finite()
        {
            *self.pool.counts.entry(self.src).or_default() += 1;
            self.pool.all.push(Peak {
                src: self.src,
                version: self.version,
                index,
                f,
                dt,
                score,
                rank,
                cq,
            });
        }
    }
}
#[derive(Copy, Clone)]
pub(super) struct Provider {
    pub source: Source,
    pub scan: fn(&SyncInput<'_>, &mut Collector<'_>),
}

fn multi_peak(i: &SyncInput<'_>, out: &mut Collector<'_>) {
    let raw = i.raw.expect("B requires its raw bank");
    let [late, second] = raw.extra();
    for c in raw.main.iter().chain(late).chain(second) {
        out.push(c.f, c.dt, c.score, c.score, false);
    }
}
// ft8rs 7271a73 lib_wsjtx_plus/ft8/sync8.rs via plus/scan.rs.
fn plus_sync(i: &SyncInput<'_>, out: &mut Collector<'_>) {
    for (f, dt, score) in i.plus.expect("Plus requires its own FFT").scan() {
        out.push(f, dt, score, score, false);
    }
}
// JTDX 2a0e2bea lib/sync8.f90 through the unchanged ft8rs port.
// AGC samples come from this slot's private view and are never compensated twice.
fn jtdx_sync(pcm: &[f32], agc: bool, out: &mut Collector<'_>) {
    for p in jtdx::scan(pcm, agc) {
        out.push(p.f, p.dt, p.score, p.rank, p.lcq);
    }
}
fn line_cleaned(i: &SyncInput<'_>, out: &mut Collector<'_>) {
    if let Some(clean) = i.clean {
        for p in &clean.peaks {
            out.push(p.f, p.dt, p.score, p.score, false);
        }
    }
}
fn compensated(i: &SyncInput<'_>, out: &mut Collector<'_>) {
    if let Some(audio) = i.agc {
        jtdx_sync(audio, true, out)
    }
}
pub(super) const REGISTERED: [Provider; 5] = [
    Provider {
        source: B,
        scan: multi_peak,
    },
    Provider {
        source: Plus,
        scan: plus_sync,
    },
    Provider {
        source: Jtdx,
        scan: |i, out| jtdx_sync(i.pcm, false, out),
    },
    Provider {
        source: Agc,
        scan: compensated,
    },
    Provider {
        source: Exp,
        scan: line_cleaned,
    },
];

impl Provider {
    pub(super) fn name(self) -> &'static str {
        match self.source {
            B => "b",
            Plus => "plus",
            Jtdx => "jtdx",
            Agc => "agc",
            Exp => "exp",
        }
    }
}

// B8.5. Validate before creating the first workspace. A residual is already
// the result of a particular private subtraction. It may not import peaks
// measured on a differently conditioned copy of the parent.
pub(super) fn providers(version: u8, sources: &[&str]) -> Result<Vec<Provider>, String> {
    if !matches!(version, 0 | 3 | 4) {
        return Err(format!("invalid synchronization parent version {version}"));
    }
    let mut out = Vec::with_capacity(sources.len());
    for (index, &name) in sources.iter().enumerate() {
        let p = REGISTERED
            .into_iter()
            .find(|p| p.name() == name)
            .ok_or_else(|| format!("unknown synchronizer {name}"))?;
        if sources[..index].contains(&name) {
            return Err(format!("duplicate synchronizer {name}"));
        }
        if version != 0 && matches!(p.source, Agc | Exp) {
            return Err(format!("{name} is unavailable on residual {version}"));
        }
        out.push(p);
    }
    Ok(out)
}

impl Pool {
    pub(super) fn configured(
        frame: &Frame<'_>,
        version: u8,
        plus: Option<&plus::View>,
        sources: &[&str],
    ) -> Result<Self, String> {
        let selection = providers(version, sources)?;
        Ok(Self::assembled(frame, version, plus, &selection))
    }

    pub(super) fn assembled(
        frame: &Frame<'_>,
        version: u8,
        plus: Option<&plus::View>,
        providers: &[Provider],
    ) -> Self {
        let wants = |src| providers.iter().any(|p| p.source == src);
        assert!(matches!(version, 0 | 3 | 4));
        assert!(version == 0 || !(wants(Agc) || wants(Exp)));
        let local = (wants(Plus) && plus.is_none()).then(|| plus::View::new(frame.pcm, false));
        let input = SyncInput {
            raw: wants(B).then(|| frame.raw()),
            pcm: frame.pcm,
            plus: plus.or(local.as_ref()),
            version,
            clean: wants(Exp).then(|| frame.clean()),
            agc: if wants(Agc) {
                let (pcm, active) = frame.agc();
                (active && pcm != frame.pcm).then_some(pcm)
            } else {
                None
            },
        };
        Self::scan_with(&input, providers)
    }

    fn sink(&mut self, src: Source, version: u8) -> Collector<'_> {
        Collector {
            pool: self,
            src,
            version: match src {
                Agc => 1,
                Exp => 2,
                _ => version,
            },
            index: 0,
        }
    }
    // Static B5.6 call sequence. The registered path can instead choose or
    // replace individual providers while retaining the same eligibility gate.
    #[cfg(test)]
    pub fn scan(
        raw: &RawBank,
        pcm: &[f32],
        v: &plus::View,
        version: u8,
        other: Option<(&CleanBank, &[f32], bool)>,
    ) -> Self {
        let mut pool = Self::default();
        let i = SyncInput::complete(raw, pcm, v, version, other);
        multi_peak(&i, &mut pool.sink(B, version));
        plus_sync(&i, &mut pool.sink(Plus, version));
        jtdx_sync(pcm, false, &mut pool.sink(Jtdx, version));
        compensated(&i, &mut pool.sink(Agc, version));
        line_cleaned(&i, &mut pool.sink(Exp, version));
        pool
    }
    #[cfg(test)]
    pub fn scan_registered(
        raw: &RawBank,
        pcm: &[f32],
        v: &plus::View,
        version: u8,
        other: Option<(&CleanBank, &[f32], bool)>,
    ) -> Self {
        Self::scan_with(
            &SyncInput::complete(raw, pcm, v, version, other),
            &REGISTERED,
        )
    }
    pub(super) fn scan_with(input: &SyncInput<'_>, providers: &[Provider]) -> Self {
        let mut pool = Self::default();
        for (k, p) in providers.iter().enumerate() {
            assert!(
                !providers[..k].iter().any(|prev| prev.source == p.source),
                "duplicate sync provider"
            );
            if (p.source == Exp && input.clean.is_none())
                || (p.source == Agc && input.agc.is_none())
            {
                continue;
            }
            (p.scan)(input, &mut pool.sink(p.source, input.version));
        }
        pool
    }
    pub fn compile(&self, limit: usize) -> crate::pool::Front {
        let nodes = self
            .all
            .iter()
            .map(|p| crate::pool::Node::graph(p.src, p.version, p.index, p.f, p.dt, p.score))
            .collect();
        crate::pool::Front::prepare(nodes, &self.groups, limit)
    }
    pub fn associate(&mut self) {
        // A cluster is bounded by its first representative, never a transitive
        // chain. The next pass may choose a different member as its seed.
        self.groups = crate::pool::associate(
            self.all.len(),
            |i| (self.all[i].index, self.all[i].src),
            |i| (self.all[i].f, self.all[i].dt),
        );
        self.cross = self
            .groups
            .iter()
            .filter(|a| a.iter().any(|&i| self.all[i].src != self.all[a[0]].src))
            .count();
        debug_assert_eq!(
            self.groups.iter().map(Vec::len).sum::<usize>(),
            self.all.len()
        );
    }
}

// Test-only fixture shared with the admission-policy tests. No labels or DB.
