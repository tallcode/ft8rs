//! Final recovery on the original bands. Fit the channel before trying FEC,
//! then hold it fixed for the blind and public-format hypotheses.
use super::*;

mod carrier;
mod dual;
mod envelope;
mod evidence;
#[cfg(test)]
mod tests;

const LEN: usize = 78; // One observation per adjacent pair of FT8 symbols.
type Envelope = [f64; LEN];
const MAX_CALLS: usize = 48;
const MAX_DUAL_CALLS: usize = 14;

struct CandidateFit {
    peak: Peak,
    model: Model,
    energy: f64,
    noise: f64,
    swing: f64,
}

// Never condition on station identity or on a particular report. The masks
// retain only CQ, suffix flags, common report prefix bits and message type.
fn public_hints(ap: bool, reports: bool) -> Vec<polar::Hint> {
    if !ap {
        return Vec::new();
    }
    let mut hints = vec![polar::cq_hint()];
    if reports {
        hints.push(
            polar::hint(
                "K1ABC W9XYZ -10",
                &[(28, 29), (57, 58), (59, 67), (74, 77)],
                "report",
            )
            .unwrap(),
        );
        hints.push(
            polar::hint("K1ABC W9XYZ AA00", &[(28, 29), (57, 59), (74, 77)], "type").unwrap(),
        );
    }
    hints
}

fn strongest_group(s: &Spectrum, noise: f64) -> f64 {
    SYNC_GROUPS
        .map(|k| {
            COSTAS
                .iter()
                .enumerate()
                .map(|(i, &q)| {
                    s[i + k][q].norm_sqr()
                        / (s[i + k].iter().map(|x| x.norm_sqr()).sum::<f64>() + 2. * noise)
                })
                .sum::<f64>()
        })
        .into_iter()
        .fold(0., f64::max)
}

fn pilots_supported(s: &Spectrum) -> bool {
    let sync = std::array::from_fn(|i| {
        if data_index(i).is_none() {
            pilot_tone(i) as i32
        } else {
            0
        }
    });
    support(s, &sync).0 >= 2.
}

fn shortlist(bands: &[Band], queue: &[Peak], out: &Session<'_>) -> Vec<CandidateFit> {
    let mut pool = Vec::new();
    let mut seen = 0;
    for &p in queue.iter().take(32) {
        if out.stopped() || seen >= 16 {
            break;
        }
        let b = &bands[p.band];
        if out.taken(p) || !complete(b, p.dt) || p.score < 34. {
            continue;
        }
        let s = b.spectra(p.f, p.dt, 0.);
        let noise = variance(&s).max(1e-16);
        if strongest_group(&s, noise) < 1.6 {
            continue;
        }
        seen += 1;
        let (df, swing, coherence) = carrier::ridge(&s, noise);
        let peak = Peak { f: p.f + df, ..p };
        if coherence < 9. || !out.range.contains(&peak.f) {
            continue;
        }
        let (model, energy) = envelope::estimate(b, peak, noise, swing);
        if energy > 48. {
            pool.push(CandidateFit {
                peak,
                model,
                energy,
                noise,
                swing,
            });
        }
    }
    pool.sort_by(|a, b| b.energy.total_cmp(&a.energy));
    pool.truncate(8);
    pool
}

fn refine(b: &Band, fit: &mut CandidateFit, out: &Session<'_>) {
    let center = fit.peak;
    for shift in [-0.004, 0.004] {
        let peak = Peak {
            dt: center.dt + shift,
            ..center
        };
        if !complete(b, peak.dt) || out.stopped() {
            continue;
        }
        let (model, energy) = envelope::estimate(b, peak, fit.noise, fit.swing);
        if energy > fit.energy {
            fit.peak = peak;
            fit.energy = energy;
            fit.model = model;
        }
    }
}

#[derive(Clone, Copy)]
struct Pass<'a> {
    dual: bool,
    hints: &'a [polar::Hint],
}

impl Pass<'_> {
    fn finished(&self, out: &Session<'_>) -> bool {
        out.stopped()
            || out.diag.fade_calls >= MAX_CALLS
            || (self.dual && out.diag.fade_dual_calls >= MAX_DUAL_CALLS)
    }

    fn trial(&self, peak: Peak, model: &Model, s: &Spectrum, out: &mut Session<'_>) -> bool {
        let mut prior = [0.; 174];
        let (mut llr, free, _) = model.decode(&prior);
        if !evidence::upper(model, free, None, false) {
            return false;
        }
        let mut tasks = vec![None];
        for h in self.hints {
            let support = (0..77)
                .filter(|&j| h.mask[j] != 0)
                .map(|j| llr[j] * (2. * h.bits[j] as f64 - 1.))
                .sum::<f64>();
            if support > 5.
                && evidence::upper(model, free, Some(h), false)
                && evidence::upper(model, free, Some(h), true)
            {
                tasks.push(Some(h));
            }
        }

        let ch = channel(s, false);
        for round in 0..3 {
            if self.finished(out) {
                return false;
            }
            if round > 0 {
                // Only unconditioned soft bits may feed the next blind pass.
                tasks.truncate(1);
                feedback(&mut prior, &llr);
                llr = model.decode(&prior).0;
            }
            for &hint in &tasks {
                if self.finished(out) {
                    return false;
                }
                out.diag.blind_calls += 1;
                out.diag.fade_calls += 1;
                out.diag.fade_dual_calls += usize::from(self.dual);
                out.diag.fade_hint_calls += usize::from(hint.is_some());
                let Some((msg, tones)) = polar::decode_hint(&llr, hint) else {
                    continue;
                };
                let bits = (model.exact(&tones) - free) / LN_2;
                let (_, half, wins) = score(&ch, &tones, &transition(0.4), 0.);
                if quality(bits, half, wins)
                    && supported(s, &tones)
                    && hint.is_none_or(|h| evidence::held(model, &tones, h, free))
                {
                    let method = if self.dual { "fade-dual" } else { "fade-end" };
                    out.accept(message_row(peak, msg, tones, bits, &ch), method, true);
                    return true;
                }
            }
        }
        false
    }
}

pub(in super::super) fn run(
    bands: &[Band],
    queue: &[Peak],
    out: &mut Session<'_>,
    ap: bool,
    reports: bool,
) {
    let hints = public_hints(ap, reports);
    let first = Pass {
        dual: false,
        hints: &hints[..hints.len().min(2)],
    };
    let mut tail = Vec::new();
    for mut fit in shortlist(bands, queue, out) {
        if first.finished(out) {
            break;
        }
        if out.taken(fit.peak) {
            continue;
        }
        let b = &bands[fit.peak.band];
        refine(b, &mut fit, out);
        if first.finished(out) {
            break;
        }
        let p = fit.peak;
        let s = b.spectra(p.f, p.dt, 0.);
        if pilots_supported(&s) && !first.trial(p, &fit.model, &s, out) {
            tail.push(fit);
        }
    }

    // Only failed, pilot-supported peaks can enter the dual-rate fit. It
    // shares the total budget and cannot preempt the simpler retries.
    let second = Pass {
        dual: true,
        hints: &hints,
    };
    let mut refined = 0;
    for fit in tail {
        if refined >= 3 || second.finished(out) {
            break;
        }
        let p = fit.peak;
        if out.taken(p) {
            continue;
        }
        let b = &bands[p.band];
        let estimate = |point| dual::fit(b, point, fit.noise, &fit.model, fit.swing, out.deadline);
        let Some(mut best) = estimate(p) else {
            continue;
        };
        if !best.can_refine() {
            continue;
        }
        refined += 1;
        let mut point = p;
        for shift in [-0.002, 0.002] {
            if second.finished(out) {
                break;
            }
            let other = Peak {
                dt: p.dt + shift,
                ..p
            };
            if complete(b, other.dt) {
                if let Some(alt) = estimate(other) {
                    if alt.energy > best.energy {
                        point = other;
                        best = alt;
                    }
                }
            }
        }
        if best.energy < 48. || second.finished(out) {
            continue;
        }
        let s = b.spectra(point.f, point.dt, 0.);
        if pilots_supported(&s) {
            second.trial(point, &best.model, &s, out);
        }
    }
}
