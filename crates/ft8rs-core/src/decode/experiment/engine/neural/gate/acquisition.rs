// B14. Adapted from ft8rs 7271a73 decode/experiment/neural/gate/mod.rs
//! Signal processing ports for any version of the private residual.
//! Both execution strategies return one ordered pair for every input seed.
use super::*;
use crate::flow::{self, Input, Kernel, Point};
type Scan = fn(&[Vec<f32>], f32, f32, f32, Instant) -> Vec<Peak>;
pub(super) struct Front {
    pub prepare: fn(&[f32]) -> Search,
    pub spectrum: fn(&[f32]) -> Vec<Vec<f32>>,
    pub scan: Scan,
    pub narrow: fn(&Search, Peak) -> Peak,
    pub align: fn(&Search, Peak) -> [Peak; 2],
    pub pairs: fn(&Front, &Search, &[Peak]) -> Vec<[Peak; 2]>,
    pub extract: fn(&Search, Peak, &mut Vec<f32>, bool),
    pub cochannel: fn(&Search, Peak) -> Vec<Peak>,
    pub dense: fn(&Search, Peak) -> Vec<Peak>,
    pub realign: fn(&aligned::Search<'_>, Peak) -> [Peak; 2],
    pub alternate: fn(&aligned::Search<'_>, Peak, &mut Vec<f32>, bool),
}
impl Front {
    pub fn bind(parallel: bool) -> Self {
        Self {
            prepare: Search::new,
            spectrum: signal::spectra,
            scan: signal::scan,
            narrow: Search::refine,
            align: Search::align,
            pairs: if parallel {
                ordered_parallel
            } else {
                ordered_serial
            },
            extract: Search::extract,
            cochannel: Search::cochannel,
            dense: Search::dense_channel,
            realign: |s, p| s.align(p),
            alternate: |s, p, x, wide| s.extract(p, x, wide),
        }
    }
}
fn ordered_parallel(front: &Front, s: &Search, seeds: &[Peak]) -> Vec<[Peak; 2]> {
    seeds.par_iter().map(|&p| (front.align)(s, p)).collect()
}
fn ordered_serial(front: &Front, s: &Search, seeds: &[Peak]) -> Vec<[Peak; 2]> {
    seeds.iter().map(|&p| (front.align)(s, p)).collect()
}

/// A revisit is only valid if a preceding SIC could have changed its neighbourhood.
#[derive(Default)]
pub(super) struct Visited(HashSet<(u32, i32)>);
impl Visited {
    fn eligible(&mut self, seed: Peak, changed: &[f32]) -> bool {
        let key = (seed.f.to_bits(), (seed.dt * 25.).round() as i32);
        self.0.insert(key) || changed.iter().any(|f| (*f - seed.f).abs() < 62.5)
    }
}
pub(super) fn search(
    job: &mut Slot<'_>,
    audio: &[f32],
    pass: usize,
    visited: &mut Visited,
    changed: &[f32],
    shift: f32,
) -> Result<(), String> {
    let net = job.net;
    let recipe = &net.recipe;
    let front = &recipe.front;
    let low = job.config.nfa as f32;
    let high = job.config.nfb as f32;
    let deadline = job.deadline;
    let input = job.input(audio);
    let program = &recipe.ports.flow;
    let s = (front.prepare)(audio);
    let bank = Bank { input, search: &s };
    if pass == 0 && job.dx.is_some() {
        job.dx_priority(&s);
    }
    let has_local = program.spec.search.items().contains(&Kernel::Gate);
    let spectrum = if has_local || (pass == 0 && job.capture.is_some()) {
        (front.spectrum)(audio)
    } else {
        Vec::new()
    };
    // The DSP pool executes only the local scan. Never wait on another
    // branch's raw candidate snapshot while occupying a shared worker.
    let local = || -> Vec<Point> {
        net.dsp
            .install(|| (front.scan)(&spectrum, low, high, shift, deadline))
            .into_iter()
            .map(bridge::point)
            .collect()
    };
    let gather = || {
        if pass == 0 && has_local && recipe.ports.exchange.is_some() {
            // Offer our unmerged observations before any wait, even when
            // another source is ranked first in the configured search.
            let points = local();
            recipe.ports.offer(Kernel::Gate, points.iter().copied());
            recipe.ports.gather(pass, input, || points)
        } else {
            recipe.ports.gather(pass, input, local)
        }
    };
    // Keep the small low-latency search first when the Gate source is
    // selected. For a foreign source the narrow pass uses its first 80
    // points; the wide pass reuses the same ordered list on this residual.
    let mut gathered = None;
    if pass == 0 {
        if let Some(narrow) = recipe.single {
            let _span = recipe.ports.span("gate.single");
            let seeds: Vec<_> = if program.native_only(Kernel::Gate) {
                net.dsp
                    .install(|| narrow(&spectrum, low, high, deadline))
                    .into_iter()
                    .map(bridge::point)
                    .collect()
            } else {
                let points = gathered.insert(gather());
                points.iter().copied().take(80).collect()
            };
            let v = if program.align == Kernel::Gate {
                net.dsp.install(|| {
                    seeds
                        .into_par_iter()
                        .map(|x| (front.narrow)(&s, bridge::peak(x)))
                        .collect()
                })
            } else {
                imported(net, input, &seeds)?
            };
            job.map_batch(bank, v, "single", false)?;
        }
    }
    let mut second = vec![];
    {
        let _span = recipe.ports.span("gate.wide");
        let seeds: Vec<_> = gathered
            .unwrap_or_else(gather)
            .into_iter()
            .take_while(|_| Instant::now() < deadline)
            .filter(|&p| visited.eligible(bridge::peak(p), changed))
            .collect();
        let first = {
            let _span = recipe.ports.span("gate.align");
            if program.align == Kernel::Gate {
                let local: Vec<_> = seeds.into_iter().map(bridge::peak).collect();
                let aligned = net.dsp.install(|| (front.pairs)(front, &s, &local));
                let mut primary = Vec::with_capacity(aligned.len());
                for [a, b] in aligned {
                    primary.push(a);
                    if recipe.alternate.is_some_and(|keep| keep(a, b)) {
                        second.push(b);
                    }
                }
                primary
            } else {
                imported(net, input, &seeds)?
            }
        };
        job.map_batch(bank, first, ["wide", "sic1", "sic2", "sic3"][pass], true)?;
    }
    if recipe.alternate.is_some() && program.align == Kernel::Gate {
        let _span = recipe.ports.span("gate.alternate");
        job.map_batch(bank, second, "alternate", true)?;
    }
    if pass == 0 {
        if let Some(tap) = &mut job.capture {
            // B25. The v5 port consumes the first-pass bank once. Only an
            // explicit soft audit retains a separate capture for the caller.
            let publisher = tap.publishing();
            tap.finish(s, spectrum, net);
            if publisher {
                job.capture = None;
            }
        }
    }
    Ok(())
}

// A foreign alignment port returns a single primary location per input.
// Drops keep the order of the remaining observations. Never invent an
// alternate peak or carry an unaligned seed into the soft demodulator.
pub(super) fn imported(
    net: &Receiver,
    input: Input<'_>,
    seeds: &[Point],
) -> Result<Vec<Peak>, String> {
    let _span = net.recipe.ports.span("gate.import_align");
    let points = net
        .dsp
        .install(|| flow::align(net.recipe.ports.flow.align, input, seeds));
    if points.len() != seeds.len() {
        return Err("Gate alignment returned a mismatched candidate count".into());
    }
    Ok(points.into_iter().flatten().map(bridge::peak).collect())
}
