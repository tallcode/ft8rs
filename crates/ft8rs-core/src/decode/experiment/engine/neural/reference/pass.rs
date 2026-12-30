//! Source: ft8rs 7271a73 neural/reference/mod.rs via B13 detail.
//! Keep each seed's candidate identity through the screened alternate round.
use super::*;
use crate::flow::Kernel;
pub(super) type Seed = (Cell, Peak);
// After FEC only a decoded word needs its power matrix for SNR. Failures
// keep all soft values used by alternate selection, weak retries and SIC.
pub(super) struct Outcome {
    pub p: Peak,
    pub screened: bool,
    pub ee: f64,
    pub soft: Vec<f32>,
}
pub(super) type Pair = (Outcome, Option<(fec::Decision, Box<Features>)>);
pub(super) type Indexed = (usize, Pair);
type Align = fn(&Search, Peak) -> [Peak; 2];
type Scheduler = fn(&rayon::ThreadPool, &Search, &[Seed], Align) -> Vec<[Peak; 2]>;
type Alternate = fn(Peak, Peak, &Outcome) -> Option<Peak>;

pub(super) struct Front {
    pub(super) normalize: fn(&[f32]) -> (Vec<f64>, f64),
    pub(super) spectrum: fn(&[f64], f64, f64) -> Search,
    pub(super) scan: fn(&[f64], f64, f64, f64, Instant) -> Vec<Peak>,
    pub(super) align: Align,
    pub(super) dense: fn(&Search, Peak) -> Vec<Peak>,
    pub(super) extract: fn(&Search, Peak) -> Features,
    alternate: Option<Alternate>,
    schedule: Scheduler,
}

impl Front {
    pub(super) fn bind(ports: &Ports) -> Self {
        Self {
            normalize: frame::normalize,
            spectrum: Search::new,
            scan: signal::scan,
            align: Search::align,
            dense: Search::dense_channel,
            extract: Search::extract,
            alternate: ports
                .enabled("reference.alternate")
                .then_some(alternate as Alternate),
            schedule: if ports.parallel { parallel } else { serial },
        }
    }
}

fn parallel(dsp: &rayon::ThreadPool, s: &Search, seeds: &[Seed], align: Align) -> Vec<[Peak; 2]> {
    dsp.install(|| seeds.par_iter().map(|(_, p)| align(s, *p)).collect())
}
fn serial(_: &rayon::ThreadPool, s: &Search, seeds: &[Seed], align: Align) -> Vec<[Peak; 2]> {
    seeds.iter().map(|(_, p)| align(s, *p)).collect()
}
fn alternate(a: Peak, mut b: Peak, t: &Outcome) -> Option<Peak> {
    if b.score > 0. && (t.ee < 72. || (a.score >= 1.70 && b.score >= 0.70 * a.score)) {
        b.score = a.score;
        return Some(b);
    }
    None
}

pub(super) fn run(f: &mut Frame<'_>, pass: usize, post: &[f64]) -> Result<(), String> {
    #[cfg(any(test, feature = "receiver-lab"))]
    if crate::capture::enabled() {
        crate::capture::f64s(
            "reference_pass",
            f.samples(),
            serde_json::json!({"pass":pass,"post":post,"sic":f.sic_calls,"scale_bits":f.scale_bits()}),
        );
    }
    let seeds = {
        let _scan = f.net.recipe.ports.span("reference.scan");
        f.select(pass, post)
    };
    let net = f.net;
    let front = &net.recipe.front;
    let search = f.spectrum();
    if pass == 0 {
        f.dx_priority(&search);
    }
    let (seeds, pairs) = {
        let _align = f.net.recipe.ports.span("reference.align");
        if f.net.recipe.ports.flow.align == Kernel::Reference {
            let aligned = (front.schedule)(&f.net.dsp, &search, &seeds, front.align);
            (seeds, aligned)
        } else {
            let points = seeds.iter().map(|&(_, p)| p).collect::<Vec<_>>();
            let aligned = f.foreign_align(&points)?;
            // Other adapters return one primary per seed. A rejected point
            // is removed together with its original cell, never re-indexed
            // against the unfiltered observations. No fabricated secondary.
            seeds
                .into_iter()
                .zip(aligned)
                .filter_map(|(seed, primary)| primary.map(|a| (seed, [a, Peak { score: 0., ..a }])))
                .unzip()
        }
    };
    let first: Vec<_> = pairs.iter().map(|p| p[0]).collect();
    let primary = f.decode(&search, &seeds, &first, |i| i)?;
    let secondary = if let Some(pick) = front.alternate {
        let _phase = f.net.recipe.ports.span("reference.alternate");
        let (indexes, peaks): (Vec<_>, Vec<_>) = pairs
            .into_iter()
            .enumerate()
            .filter_map(|(i, [a, b])| {
                let (trial, hit) = &primary[i];
                if hit.is_some() {
                    return None;
                }
                pick(a, b, trial).map(|peak| (i, peak))
            })
            .unzip();
        let other = f.decode(&search, &seeds, &peaks, |i| indexes[i])?;
        for (&i, (b, _)) in indexes.iter().zip(&other) {
            let a = &primary[i].0;
            if !seeds[i].0 .2
                && !a.screened
                && b.screened
                && !b.soft.is_empty()
                && retry::adjacent(a.p, b.p)
            {
                f.deferred.push(b.p);
            }
        }
        indexes.into_iter().zip(other).collect()
    } else {
        vec![]
    };
    (f.net.recipe.accept)(f, pass, &seeds, primary, secondary);
    Ok(())
}

impl Frame<'_> {
    fn dx_priority(&self, s: &Search) {
        let Some(dx) = &self.dx else { return };
        let net = self.net;
        dx.priority(self.sic_calls, |batch| {
            let points: Vec<_> = batch
                .iter()
                .map(|&(f, dt)| Peak {
                    origin: 0.,
                    f,
                    dt,
                    score: 0.,
                })
                .collect();
            // The Reference front end retains its own normalization and
            // phase interpolation. Only the ordinary screener is bypassed.
            let trials = net.evaluate(s, &points, false)?;
            Ok(trials.into_iter().flat_map(|r| r.soft).collect())
        });
    }

    pub(super) fn foreign_align(&self, points: &[Peak]) -> Result<Vec<Option<Peak>>, String> {
        if points.is_empty() {
            return Ok(vec![]);
        }
        let ports = &self.net.recipe.ports;
        let _span = ports.span("reference.foreign_align");
        let aligned = self
            .net
            .dsp
            .install(|| crate::flow::align(ports.flow.align, self.input(), points));
        if aligned.len() != points.len() {
            return Err("Reference align provider changed row count".into());
        }
        Ok(aligned)
    }

    fn decode(
        &mut self,
        s: &Search,
        seeds: &[Seed],
        peaks: &[Peak],
        index: impl Fn(usize) -> usize + Sync + Send,
    ) -> Result<Vec<Pair>, String> {
        // Keep model boundaries and seed order. Foreign providers retain
        // their own batch contract. A recording keeps the original spans.
        let flow = self.net.recipe.ports.flow;
        let tiled = crate::live::stage() >= 3
            && flow.soft == Kernel::Reference
            && flow.spec.down.is_none_or(|k| k == Kernel::Reference);
        let width = if tiled {
            demod::BATCH
        } else {
            peaks.len().max(1)
        };
        let mut result = Vec::with_capacity(peaks.len());
        let mut offset = 0;
        loop {
            let end = (offset + width).min(peaks.len());
            let trials = self.evaluate(s, &peaks[offset..end], true)?;
            if trials.len() != end - offset {
                return Err("Reference missing demodulation row".into());
            }
            if flow.soft == Kernel::Reference
                && flow.spec.down.is_none_or(|k| k == Kernel::Reference)
            {
                if let Some(dx) = &mut self.dx {
                    // Screened placeholders carry no model measurement.
                    dx.ordinary(
                        self.sic_calls,
                        trials
                            .iter()
                            .filter(|r| !r.screened)
                            .map(|r| (r.p.f, r.p.dt, r.soft.as_slice())),
                    );
                }
            }
            let _fec = self.net.recipe.ports.span("reference.fec");
            let rows=self.net.dsp.install(|| {
                trials
                .into_par_iter()
                .enumerate()
                .map(|(i, t)| {
                    let i=offset+i;
                    let early = seeds[index(i)].0 .2;
                    let answer = self.net.recipe.decode.main(&t, early, &self.prior, self.ap);
                    if crate::capture::enabled(){
#[cfg(any(test, feature = "receiver-lab"))]
                        crate::capture::pcm("reference_soft",&t.soft,serde_json::json!({"peak":t.p,"seed":seeds[index(i)].1,"early":early,"screened":t.screened,"ee":t.ee,"decision":answer.as_ref().map(|a|a.1),"sic":self.sic_calls}));
                    }
                    let outcome=Outcome{p:t.p,screened:t.screened,ee:t.ee,soft:t.soft};
                    (outcome,answer.map(|d|(d,Box::new(t.features))))
                }).collect::<Vec<_>>()
            });
            result.extend(rows);
            offset = end;
            if offset == peaks.len() {
                break;
            }
        }
        Ok(result)
    }
}
