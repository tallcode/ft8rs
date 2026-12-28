//! Score Gaussian-smoothed transitions between adjacent symbols.
//! The 103 symbol centers define 104 edges including both frame ends.

use super::super::Carrier;
use super::{frame_fit, subcode, tones, Instant, C, TAU};
use std::sync::OnceLock;
type Word = [u8; 174];
type Row = [C; 16];
const L: usize = 576;
const N: usize = 103;
fn kernel() -> &'static [Row] {
    static TABLE: OnceLock<Vec<Row>> = OnceLock::new();
    TABLE.get_or_init(|| {
        (0..L)
            .map(|i| {
                // Integrated Gaussian-smoothed step. The integer number of
                // cycles per tone makes all earlier boundary phases equivalent.
                let x = (i as f32 + 0.5) / L as f32 - 0.5;
                let c = std::f32::consts::PI * (2. / std::f32::consts::LN_2).sqrt();
                let h = 0.5
                    * (x * (1. + libm::erff(c * x))
                        + (-(c * x).powi(2)).exp() / (c * std::f32::consts::PI.sqrt()));
                std::array::from_fn(|k| {
                    C::from_polar(1., -TAU * ((k / 4) as f32 * (x - h) + (k % 4) as f32 * h))
                })
            })
            .collect()
    })
}

fn frames(
    audio: &[f32],
    t: i32,
    hz: f32,
    sigma: f32,
    lim: Option<Instant>,
) -> Option<Vec<Vec<Row>>> {
    make_frames(audio, t, hz, sigma, lim, false)
}

fn make_frames(
    audio: &[f32],
    t: i32,
    hz: f32,
    sigma: f32,
    lim: Option<Instant>,
    center: bool,
) -> Option<Vec<Vec<Row>>> {
    if lim.is_some_and(|end| Instant::now() >= end)
        || t < 336
        || !sigma.is_finite()
        || sigma <= f32::MIN_POSITIVE
    {
        return None;
    }
    let lo = t as usize - 336;
    let src = audio.get(lo..lo + 104 * L + 96)?;
    let mut data = Vec::with_capacity(src.len());
    let step = -std::f64::consts::TAU * hz as f64 / 12000.;
    for (j, chunk) in src.chunks(L).enumerate() {
        let mut ph = C::from_polar(
            1. / sigma,
            (step * (j * L) as f64 % std::f64::consts::TAU) as f32,
        );
        let rot = C::from_polar(1., step as f32);
        for &a in chunk {
            data.push(ph * a);
            ph *= rot
        }
    }
    let taps = kernel();
    let mut frames = vec![];
    for offset in (0..=96).step_by(24) {
        if lim.is_some_and(|d| Instant::now() >= d) {
            return None;
        }
        if center && offset != 48 {
            frames.push(vec![]);
            continue;
        }
        let mut rows = vec![[C::default(); 16]; 104];
        for (r, chunk) in rows.iter_mut().zip(data[offset..].as_chunks::<L>().0) {
            for (&a, z) in chunk.iter().zip(taps) {
                for i in 0..16 {
                    r[i] += z[i] * a
                }
            }
        }
        frames.push(rows)
    }
    Some(frames)
}

struct Fit {
    score: f32,
    idx: usize,
    bin: usize,
    phase: f32,
    gain: [f32; N],
}

fn fit(frames: &[Vec<Row>], w: &Word) -> Fit {
    let t = tones(w);
    let b = frame_fit::basis();
    let mut peak = 0.;
    let mut idx = 0;
    let mut bin = 0;
    let mut phase = 0.;
    let mut real = [0.; N];
    for (k, frame) in frames.iter().enumerate() {
        let v: [C; 104] = std::array::from_fn(|i| {
            let left = if i == 0 { 0 } else { t[i - 1] };
            let right = if i == N { 0 } else { t[i] };
            frame[i][left * 4 + right]
        });
        let z: [C; N] = std::array::from_fn(|i| (v[i] + v[i + 1]) * 0.5);
        for (j, rot) in b.rotation.iter().enumerate() {
            let p = z.iter().zip(rot).map(|(a, r)| *a * *r).sum::<C>();
            if p.norm_sqr() > peak {
                peak = p.norm_sqr();
                idx = k;
                bin = j;
                phase = p.arg();
                let dir = p.conj() / peak.sqrt();
                real = std::array::from_fn(|i| (z[i] * rot[i] * dir).re)
            }
        }
    }
    let mean = peak.sqrt() / N as f32;
    let mut gain = [mean; N];
    let mut extra = 0.;
    for basis in &b.envelope {
        let [p, q] = basis
            .each_ref()
            .map(|v| v.iter().zip(real).map(|(x, y)| x * y).sum::<f32>());
        let e = (p * p + q * q) * 0.5 - 5.;
        if e > extra {
            extra = e;
            gain = std::array::from_fn(|i| (mean + p * basis[0][i] + q * basis[1][i]).max(0.05));
        }
    }
    Fit {
        score: peak / 206. + extra,
        idx,
        bin,
        phase,
        gain,
    }
}

fn sum(v: [f32; 4]) -> f32 {
    let m = v.into_iter().fold(f32::NEG_INFINITY, f32::max);
    m + v.iter().map(|x| (x - m).exp()).sum::<f32>().ln()
}

// Forward/backward log likelihoods over the four tone states.
// Fix pilots on both sweeps. Loss is the cumulative gap between
// marginal evidence and the path prescribed by this codeword.
fn soft(frame: &[Row], f: &Fit, w: &Word) -> ([[f32; 4]; 87], f32) {
    let plane = observation(frame, f);
    (plane.d, plane.info(w))
}

struct Observation {
    cost: Vec<[f32; 16]>,
    y: [[f32; 4]; N],
    d: [[f32; 4]; 87],
}
impl Observation {
    // The pilots are the only fixed symbols. Changing the proposed
    // message changes the selected path but neither likelihood sweep.
    fn info(&self, w: &Word) -> f32 {
        let tones = tones(w);
        let mut loss = 0.;
        for i in 1..N {
            loss += self.y[i][tones[i]]
                - self.y[i - 1][tones[i - 1]]
                - self.cost[i][tones[i - 1] * 4 + tones[i]];
        }
        174. - loss / std::f32::consts::LN_2
    }
}
fn observation(frame: &[Row], f: &Fit) -> Observation {
    let tones = tones(&[0; 174]);
    let cost: Vec<[f32; 16]> = frame
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let amp = (f.gain[i.saturating_sub(1)] + f.gain[i.min(N - 1)]) * 0.5;
            let ph = C::from_polar(
                amp,
                -f.phase - TAU * 0.048 * 0.025 * (f.bin as f32 - 3.) * (i as f32 - 51.5),
            );
            r.map(|v| (v * ph).re)
        })
        .collect();
    let fix = |i: usize, k: usize| {
        if i % 33 < 4 && tones[i] != k {
            -1e4
        } else {
            0.
        }
    };
    let mut y = [[0.; 4]; N];
    let mut v = y;
    y[0] = std::array::from_fn(|j| cost[0][j]);
    v[102] = std::array::from_fn(|j| cost[103][4 * j]);
    for i in 1..N {
        y[i] = std::array::from_fn(|j| {
            sum(std::array::from_fn(|k| {
                y[i - 1][k] + fix(i - 1, k) + cost[i][k * 4 + j]
            }))
        });
        let h = N - i;
        v[h - 1] = std::array::from_fn(|j| {
            sum(std::array::from_fn(|k| {
                v[h][k] + fix(h, k) + cost[h][j * 4 + k]
            }))
        });
    }
    let d = std::array::from_fn(|i| {
        let j = i + 4 * (1 + i / 29);
        let row = std::array::from_fn::<_, 4, _>(|k| y[j][k] + v[j][k]);
        let mean = row.iter().sum::<f32>() * 0.25;
        row.map(|x| x - mean)
    });
    Observation { d, y, cost }
}

pub(super) fn reject(
    observation: &super::Observation<'_>,
    w: &Word,
    suffix: u16,
    require_lead: bool,
) -> bool {
    let super::Observation {
        audio,
        t,
        hz,
        sigma,
        deadline: lim,
    } = *observation;
    let Some(frames) = frames(audio, t, hz, sigma, lim) else {
        return false;
    };
    let f = fit(&frames, w);
    let (d, info) = soft(&frames[f.idx], &f, w);
    if !info.is_finite() {
        return false;
    }
    let mut pool = vec![];
    subcode::add_rivals(&d, w, suffix == 0, &mut pool, lim);
    let mut gap = f32::NEG_INFINITY;
    for word in pool {
        if lim.is_some_and(|limit| Instant::now() >= limit) {
            return false;
        }
        gap = gap.max(fit(&frames, &word).score - f.score)
    }
    if lim.is_some_and(|limit| Instant::now() >= limit) {
        return false;
    }

    // A report has up to 64 free bits. Below that floor the path
    // does not support its payload. Above 82 bits skip the expensive
    // list extension. CQ has a separate (smaller) information set.
    // On a weak local margin require the same three-unit advantage
    // in the other direction. An empty rival set proves no lead.
    suffix == 0 && info < 77. && crowded_cq(&frames, &d, w, f.score, lim)
        || gap > 3.
        || require_lead && (!gap.is_finite() || gap >= -3.)
        || (suffix != 0
            && (info < 64.
                || (info < 82.
                    && contest(
                        &frames,
                        &f,
                        &d,
                        suffix,
                        w,
                        lim,
                        info < 77.,
                        ReportCheck::Subcode(observation, info),
                    )
                    .rejects(false))))
}

// Two unresolved calls convey no identifying information. Keep even
// these messages unless the complete waveform supports a rival.
pub(super) fn unresolved(
    audio: &[f32],
    t: i32,
    hz: f32,
    sigma: f32,
    w: &Word,
    lim: Option<Instant>,
) -> bool {
    use subcode::{extend, standard};
    let Some(fs) = frames(audio, t, hz, sigma, lim) else {
        return false;
    };
    let f = fit(&fs, w);
    let (d, info) = soft(&fs[f.idx], &f, w);
    if !info.is_finite() || info >= 82. {
        return false;
    }
    let mut pool = vec![];
    for alt in 0..=1 {
        extend(&d, w, &mut pool, lim, alt, 0)
    }
    for other in &pool {
        if lim.is_some_and(|end| Instant::now() >= end) {
            return false;
        }
        if standard(other) && fit(&fs, other).score > f.score {
            return true;
        }
    }
    false
}

// Keep the existing search for all candidates. Only ambiguous numeric
// reports require a positive margin over the strongest legal alternative.
enum ReportCheck<'a> {
    Ordinary,
    Subcode(&'a super::Observation<'a>, f32),
    MarginalRetry,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Competition {
    Clear,
    CloseReport,
    Reject,
}

impl Competition {
    fn rejects(self, weak_retry: bool) -> bool {
        self == Self::Reject || weak_retry && self == Self::CloseReport
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "keep the calibrated DSP inputs explicit"
)]
fn contest(
    fs: &[Vec<Row>],
    f: &Fit,
    d: &[[f32; 4]; 87],
    field: u16,
    w: &Word,
    lim: Option<Instant>,
    weak: bool,
    report_check: ReportCheck<'_>,
) -> Competition {
    use subcode::{extend, standard, weight};
    let Some(p) = weight(w) else {
        return Competition::Clear;
    };

    let mut pool = vec![];
    let mut highest = f32::NEG_INFINITY;
    let mut close_waveform = false;
    let mut close_unperturbed = false;
    // Only extend the weak tail of the likelihood distribution.
    // Flat call-shape support alone never vetoes a result.
    let cautious = weak && p < 10.;
    let limit = if cautious {
        std::f32::consts::LN_2
    } else {
        std::f32::consts::LN_10
    };

    // Only extend near ties. Vary the order of the reliability
    // pivots deterministically, scoring every rival on the same data.
    for alt in 0..=10 {
        if alt >= 2 && highest < 0. && !(cautious && highest > -5. && alt <= 6) {
            break;
        }
        let start = pool.len();
        extend(d, w, &mut pool, lim, alt, field);
        for other in &pool[start..] {
            if lim.is_some_and(|end| Instant::now() >= end) {
                return Competition::Clear;
            }
            let Some(q) = weight(other) else { continue };
            if !standard(other) {
                continue;
            }
            let diff = fit(fs, other).score - f.score;
            // Bound the influence of call shapes. These scores are
            // relative evidence, not calibrated posterior odds.
            close_waveform |= diff >= -4.;
            let gain = diff + (q - p).clamp(-10., 10.);
            if gain > highest {
                highest = gain;
            }
        }
        if alt == 0 {
            close_unperturbed = highest >= -4.;
        }
        if highest > limit {
            break;
        }
    }

    if highest > limit {
        return Competition::Reject;
    }
    if highest < -4. || !subcode::numeric_report(w) || lim.is_some_and(|d| Instant::now() >= d) {
        return Competition::Clear;
    }
    // Only a near competitor warrants another consistency check.
    // Short acknowledgements and grids never reach this block.
    let reject = match report_check {
        ReportCheck::Ordinary => false,
        ReportCheck::Subcode(obs, info) if cautious => {
            if close_waveform && highest >= -std::f32::consts::LN_2 {
                true
            } else if info < 72. {
                // For a steady signal, verify the information again
                // without using the tentative word to fit the carrier.
                let c = super::rephase(obs.audio, obs.t, obs.hz, obs.sigma);
                let (mut ch, frac, _) = frozen(obs.audio, &c, obs.t);
                ch.gain.fill(1.4);
                frac < 0.12 && soft(&fs[2], &ch, w).1 < 70.
            } else {
                false
            }
        }
        ReportCheck::Subcode(..) => false,
        ReportCheck::MarginalRetry => true,
    };
    if lim.is_some_and(|end| Instant::now() >= end) {
        Competition::Clear
    } else if reject {
        Competition::Reject
    } else if p < 10. && close_unperturbed {
        // Only numeric reports reach this point. A weak call-shape prior
        // requires a legal competitor in the unperturbed waveform list.
        Competition::CloseReport
    } else {
        Competition::Clear
    }
}

// Estimate the envelope without assuming a transmitted payload. The four
// tones share phase at a boundary. Include differential tone energy to
// retain weaker symbols when the common-mode observation is noisy.
fn frozen(audio: &[f32], c: &Carrier, t: i32) -> (Fit, f32, [f32; N]) {
    let start = t as usize;
    let rot = C::from_polar(1., -std::f32::consts::TAU * c.freq / 12000.);
    let taps: Vec<[C; 4]> = (0..L)
        .map(|i| {
            std::array::from_fn(|k| C::from_polar(1. / c.sigma, -TAU * (i * k) as f32 / L as f32))
        })
        .collect();
    let mut level = [0.; N];
    let phase = |i: usize| {
        (c.phase as f64 + std::f64::consts::TAU * c.freq as f64 * i as f64 / 12000.)
            % std::f64::consts::TAU
    };
    for (i, v) in level.iter_mut().enumerate() {
        let j = start + i * L;
        let mut r = C::from_polar(1., -phase(j) as f32);
        let mut z = [0.; 4];
        for (&x, tt) in audio[j..j + L].iter().zip(&taps) {
            let a = r * x;
            r *= rot;
            for k in 0..4 {
                z[k] += (a * tt[k]).re
            }
        }
        let mean = z.iter().sum::<f32>() * 0.25;
        let power = z.map(|x| (x - mean).powi(2)).iter().sum::<f32>();
        *v = mean * 2. + 0.22 * (power - 3.);
    }
    let mut best = 0.;
    let mut env = [0.; N];
    for b in &frame_fit::basis().envelope {
        let [p, q] = b
            .each_ref()
            .map(|v| v.iter().zip(level).map(|(x, y)| x * y).sum::<f32>());
        let e = p * p + q * q;
        if e > best {
            best = e;
            env = std::array::from_fn(|i| p * b[0][i] + q * b[1][i]);
        }
    }
    let avg = level.iter().sum::<f32>() / N as f32;
    let fraction = best / level.iter().map(|x| (x - avg).powi(2)).sum::<f32>();
    let gain = (8. * c.score / N as f32).sqrt().clamp(0.9, 2.5);
    let depth = (fraction * 2.).sqrt().min(0.97) / env.iter().fold(1e-6f32, |m, x| m.max(x.abs()));
    (
        Fit {
            score: 0.,
            idx: 2,
            bin: 3,
            phase: phase(start - 336) as f32,
            gain: env.map(|x| gain * (1. + depth * x)),
        },
        fraction,
        level,
    )
}

// Called only after ordinary coherent trials fail. Keep the best sync
// position and share the same deadline across all channel models.
pub(in super::super) fn attempt(
    audio: &[f32],
    t: i32,
    c: &Carrier,
    q: f32,
    cq: bool,
    lim: Option<Instant>,
) -> Option<(String, f32)> {
    let now = Instant::now();
    if t < 336 || t as usize + 104 * L > audio.len() || lim.is_some_and(|l| now >= l) {
        return None;
    }
    let (mut channel, frac, level) = frozen(audio, c, t);
    let first = channel_copy(&channel);
    let flat = frac < 0.17;
    if flat {
        if q < 3.6 || c.score < 10. {
            return None;
        }
        channel
            .gain
            .fill((8. * c.score / N as f32).sqrt().clamp(1., 2.));
    }
    let mut fs = make_frames(audio, t, c.freq, c.sigma, lim, true)?;
    if !flat || q >= 4. && c.score >= 10.5 {
        if let Some(hit) = evaluate(
            audio,
            t,
            c,
            cq,
            lim,
            &mut fs,
            channel_copy(&channel),
            flat,
            0,
        ) {
            return hit.message();
        }
    }
    if lim.is_some_and(|d| Instant::now() >= d) {
        return None;
    }
    if frac >= 0.12 && q >= 3.35 {
        if let Some((extra, _)) = second(&level, &first) {
            if let Some(hit) = evaluate(audio, t, c, cq, lim, &mut fs, extra, false, 2) {
                return hit.message();
            }
            return polish(audio, t, c, cq, lim, &mut fs, &first, &level, frac, q);
        }
    }
    if flat && q >= 3.6 && c.score >= 10. {
        if let Some(hit) = evaluate(audio, t, c, cq, lim, &mut fs, channel, false, 1) {
            return hit.message();
        }
    }
    polish(audio, t, c, cq, lim, &mut fs, &first, &level, frac, q)
}

fn channel_copy(f: &Fit) -> Fit {
    Fit { ..*f }
}

// Mode 0 uses the initial envelope, 1 the uncompressed flat-channel
// metrics, and 2 the product of slow and fast fading envelopes.
// None from evaluate permits the next channel model. A supported but
// ambiguous report must end this carrier's retry, since fitting the same
// samples again can simply return the same disputed word.
enum Retry {
    Hit(String, f32),
    Ambiguous,
}

impl Retry {
    fn message(self) -> Option<(String, f32)> {
        match self {
            Self::Hit(msg, raw) => Some((msg, raw)),
            Self::Ambiguous => None,
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "keep the calibrated DSP inputs explicit"
)]
fn evaluate(
    audio: &[f32],
    t: i32,
    c: &Carrier,
    cq: bool,
    lim: Option<Instant>,
    fs: &mut Vec<Vec<Row>>,
    channel: Fit,
    flat: bool,
    mode: u8,
) -> Option<Retry> {
    let (raw_metrics, _) = soft(&fs[2], &channel, &[0; 174]);
    let d = if flat {
        raw_metrics.map(|row| {
            let hi = row.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            let p = row.map(|x| (x - hi).exp());
            let z = p.iter().sum::<f32>();
            p.map(|x| x / z - 0.25)
        })
    } else {
        raw_metrics
    };
    let mut ranked = vec![];
    for (word, field, score, margin, msg) in subcode::hypotheses(&d, cq, lim, mode != 0) {
        if score < 8.2 || margin < 0.14 {
            continue;
        }
        if fs[0].is_empty() {
            *fs = frames(audio, t, c.freq, c.sigma, lim)?;
        }
        let f = fit(fs, &word);
        let (_, info) = soft(&fs[f.idx], &f, &word);
        // A weak waveform fit and a near-tie in the initial list are
        // unsafe together. Keep the same margin as the flat branch
        // below the payload length, even for strongly varying channels.

        let (_, blind) = soft(&fs[2], &channel, &word);
        if if mode == 2 {
            f.score >= 110.
                && info >= 63.
                && blind >= 65.
                && (margin >= 0.35 || blind >= 68. && margin >= 0.20)
        } else if mode == 1 {
            f.score >= 82. && info >= 70. && blind >= 68. && margin >= 0.20 && score >= 8.5
        } else if !info.is_finite() || (info < 77. && margin < 0.45) {
            false
        } else if flat {
            info >= 70. && blind >= 60. && f.score >= 90. && score >= 9.3 && margin >= 0.45
        } else {
            info >= 70. && blind >= 60. && f.score >= 105.
        } {
            ranked.push((f.score, word, field, msg));
        }
    }
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
    let &(high, w, field, ref msg) = ranked.first()?;
    let f = fit(fs, &w);
    let (post, _) = soft(&fs[f.idx], &f, &w);
    let mut pool = vec![];
    subcode::add_rivals(&d, &w, field == 0, &mut pool, lim);
    subcode::add_rivals(&post, &w, field == 0, &mut pool, lim);
    let mut lead = f32::INFINITY;
    let mut advantage = f32::INFINITY;
    let frozen_score = |word: &Word| soft(&fs[2], &channel, word).1;
    let support = if mode != 0 { frozen_score(&w) } else { 0. };
    for rival in pool {
        lead = lead.min(high - fit(fs, &rival).score);
        if mode != 0 {
            advantage = advantage.min(support - frozen_score(&rival));
        }
    }
    if field == 0 && soft(&fs[f.idx], &f, &w).1 < 77. && crowded_cq(fs, &post, &w, high, lim)
        || lead < 4.
        || mode != 0
            && (!lead.is_finite() && field != 0 || advantage < 3. || mode == 1 && lead < 6.)
    {
        return None;
    }
    let competition = if field == 0 {
        Competition::Clear
    } else {
        contest(
            fs,
            &f,
            &post,
            field,
            &w,
            lim,
            mode != 0,
            ReportCheck::Ordinary,
        )
    };
    if competition == Competition::Reject || lim.is_some_and(|l| Instant::now() >= l) {
        return None;
    }
    // Match on the same unweighted symbol scale as the coherent receiver.
    let rows = super::super::projections(audio, c, t, false);
    let k = t as usize / L;
    let raw = super::super::code_score(&super::super::data(&rows[k..k + N]), &w);
    if raw < 6. {
        return None;
    }
    if mode == 0 && lead < 12. && competition == Competition::CloseReport {
        return Some(Retry::Ambiguous);
    }
    Some(Retry::Hit(msg.clone(), raw))
}

// Use the first envelope to demodulate the residual. A second fade
// modulates the entire signal, including the first fade's sidebands.
fn second(level: &[f32; N], slow: &Fit) -> Option<(Fit, f32)> {
    static HIGH: OnceLock<Vec<[[f32; N]; 2]>> = OnceLock::new();
    let waves = HIGH.get_or_init(|| {
        (25..=52)
            .map(|k| {
                let arc: [(f32, f32); N] =
                    std::array::from_fn(|i| (TAU * 0.048 * 0.05 * k as f32 * i as f32).sin_cos());
                [arc.map(|x| x.0), arc.map(|x| x.1)]
            })
            .collect()
    });
    let mean = slow.gain.iter().sum::<f32>() / N as f32;
    let a = slow.gain.map(|x| x / mean);
    let center = level.iter().sum::<f32>() / N as f32;
    let var = a.iter().map(|x| (x - 1.).powi(2)).sum::<f32>();
    let slope = a
        .iter()
        .zip(level)
        .map(|(x, y)| (x - 1.) * (y - center))
        .sum::<f32>()
        / var.max(1.);
    let r: [f32; N] = std::array::from_fn(|i| level[i] - center - slope * (a[i] - 1.));
    let energy = r.iter().map(|x| x * x).sum::<f32>();
    let mut peak = 0.;
    let mut pair = [0.; N];
    for b in waves {
        let (mut xx, mut xy, mut yy, mut p, mut q) = (0., 0., 0., 0., 0.);
        for i in 0..N {
            let x = a[i] * b[0][i];
            let y = a[i] * b[1][i];
            xx += x * x;
            xy += x * y;
            yy += y * y;
            p += x * r[i];
            q += y * r[i];
        }
        let det = xx * yy - xy * xy;
        let u = (p * yy - q * xy) / det;
        let v = (q * xx - p * xy) / det;
        let e = p * u + q * v;
        if e > peak {
            peak = e;
            let amp = (u * u + v * v).sqrt().max(0.001);
            pair = std::array::from_fn(|i| (u * b[0][i] + v * b[1][i]) / amp);
        }
    }
    let confidence = peak / energy;
    if !confidence.is_finite() || confidence < 0.065 {
        return None;
    }
    let depth = (confidence * 2.).sqrt().clamp(0.32, 0.68);
    let gain = std::array::from_fn(|i| slow.gain[i] * (1. + depth * pair[i]));
    Some((Fit { gain, ..*slow }, confidence))
}

// In a weak fit several valid calls/grids may be nearly tied. A single
// best_word() result hides the other candidates with the same CQ field.
fn crowded_cq(
    fs: &[Vec<Row>],
    d: &[[f32; 4]; 87],
    w: &Word,
    peak: f32,
    lim: Option<Instant>,
) -> bool {
    let mut close = 0;
    for rival in subcode::cq_alternatives(d, w, lim) {
        if lim.is_some_and(|t| Instant::now() >= t) {
            return false;
        }
        if subcode::standard(&rival) && fit(fs, &rival).score >= peak - 3f32.ln() {
            close += 1;
            if close >= 3 {
                return !lim.is_some_and(|t| Instant::now() >= t);
            }
        }
    }
    false
}

// Sum over unknown data tones, conditioning only on the sync blocks.
// The same envelope is held fixed during the timing and carrier search.
fn evidence(frame: &[Row], f: &Fit) -> f32 {
    let tones = tones(&[0; 174]);
    let mut a = [0.; 4];
    let mut power = 0.;
    for i in 0..=N {
        let amp = (f.gain[i.saturating_sub(1)] + f.gain[i.min(N - 1)]) * 0.5;
        power += amp * amp;
        let ph = C::from_polar(
            amp,
            -f.phase - TAU * 0.048 * 0.025 * (f.bin as f32 - 3.) * (i as f32 - 51.5),
        );
        let cost = frame[i].map(|z| (z * ph).re);
        if i == 0 {
            a = std::array::from_fn(|j| cost[j]);
            continue;
        }
        if (i - 1) % 33 < 4 {
            let left = tones[i - 1];
            a = std::array::from_fn(|j| a[left] + cost[4 * left + j]);
        } else {
            a = std::array::from_fn(|j| sum(std::array::from_fn(|k| a[k] + cost[4 * k + j])));
        }
    }
    a[0] - 174. * std::f32::consts::LN_2 - 0.5 * power
}

fn optimize(fs: &[Vec<Row>], f: &Fit) -> (Fit, f32) {
    let mut best = channel_copy(f);
    let mut e = f32::NEG_INFINITY;
    for step in 0..3 {
        let orig = channel_copy(&best);
        for j in -2i32..=2 {
            let mut test = channel_copy(&orig);
            match step {
                0 => {
                    test.idx = (j + 2) as usize;
                    test.phase += TAU * 1.5 * (24 * j) as f32 / L as f32;
                }
                1 => {
                    test.bin = (3 + j) as usize;
                }
                _ => test.phase += j as f32 * 0.14,
            }
            let v = evidence(&fs[test.idx], &test);
            if v > e {
                e = v;
                best = test;
            }
        }
    }
    (best, e)
}

#[expect(
    clippy::too_many_arguments,
    reason = "keep the calibrated DSP inputs explicit"
)]
fn polish(
    audio: &[f32],
    t: i32,
    c: &Carrier,
    cq: bool,
    lim: Option<Instant>,
    fs: &mut Vec<Vec<Row>>,
    slow: &Fit,
    level: &[f32; N],
    frac: f32,
    q: f32,
) -> Option<(String, f32)> {
    if q < 3.25 || c.score < 10. || lim.is_some_and(|t| Instant::now() >= t) {
        return None;
    }
    let mut f = channel_copy(slow);
    if frac < 0.12 {
        f.gain
            .fill((8. * c.score / N as f32).sqrt().clamp(1.1, 1.7));
    } else if let Some((h, _)) = second(level, slow) {
        f = h;
    }
    let rough = evidence(&fs[2], &f);
    if rough < 18. {
        return None;
    }
    if fs[0].is_empty() {
        *fs = frames(audio, t, c.freq, c.sigma, lim)?;
    }
    let (channel, ev) = optimize(fs, &f);
    if ev < 26. {
        return None;
    }
    let (d, _) = soft(&fs[channel.idx], &channel, &[0; 174]);
    let mut ranked = vec![];
    for (word, field, score, margin, msg) in subcode::hypotheses(&d, cq, lim, true) {
        let matched = fit(fs, &word);
        let (_, info) = soft(&fs[matched.idx], &matched, &word);
        let (_, blind) = soft(&fs[channel.idx], &channel, &word);
        let fading = frac >= 0.14 && matched.score >= 105. && ev >= 50.;
        if (if fading {
            blind < 64. || info < 61.
        } else {
            blind < 70. || info < 69.
        }) || matched.score < 78.
        {
            continue;
        }
        ranked.push((blind, word, field, score, margin, msg, info, matched.score))
    }
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
    let &(high, w, field, _, margin, ref msg, info, peak) = ranked.first()?;
    let matched = fit(fs, &w);
    let (post, _) = soft(&fs[matched.idx], &matched, &w);
    let mut pool = vec![];
    if field == 0 {
        pool = subcode::cq_alternatives(&d, &w, lim);
    } else {
        subcode::add_rivals(&d, &w, false, &mut pool, lim);
        subcode::add_rivals(&post, &w, false, &mut pool, lim);
    }
    let mut lead = f32::INFINITY;
    let mut gap = f32::INFINITY;
    for other in pool {
        let alt = fit(fs, &other);
        lead = lead.min(peak - alt.score);
        gap = gap.min(high - soft(&fs[channel.idx], &channel, &other).1);
    }
    if gap < 7.
        || !gap.is_finite()
        || lead < 4.
        || margin < 0.15 && lead < 10.
        || field != 0
            && contest(
                fs,
                &matched,
                &post,
                field,
                &w,
                lim,
                true,
                if margin < 0.20 && gap < 10. && info < 77. {
                    ReportCheck::MarginalRetry
                } else {
                    ReportCheck::Ordinary
                },
            )
            .rejects(gap < 10. && (margin < 0.20 || lead < 5.))
        || lim.is_some_and(|t| Instant::now() >= t)
    {
        return None;
    }
    let rows = super::super::projections(audio, c, t, false);
    let k = t as usize / L;
    let raw = super::super::code_score(&super::super::data(&rows[k..k + N]), &w);
    if raw < 6. {
        return None;
    }
    Some((msg.clone(), raw))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ft4_transition_metrics_follow_the_scrambled_word() {
        let w = std::array::from_fn(|i| ((i / 2 + i / 3) % 2) as u8);
        let symbols = tones(&w);
        let rows: Vec<Row> = (0..=N)
            .map(|i| {
                let left = if i == 0 { 0 } else { symbols[i - 1] };
                let right = symbols.get(i).copied().unwrap_or(0);
                let mut row = [C::default(); 16];
                row[4 * left + right] = C::new(4., 0.);
                row
            })
            .collect();
        let fit = fit(std::slice::from_ref(&rows), &w);
        let (d, info) = soft(&rows, &fit, &w);
        assert!(info > 170.);
        for (i, v) in d.iter().enumerate() {
            let k = (w[2 * i] * 2 + w[2 * i + 1]) as usize;
            assert_eq!(
                v[k ^ (k >> 1)],
                v.iter().copied().fold(f32::NEG_INFINITY, f32::max)
            );
        }
    }

    #[test]
    fn close_reports_only_block_weak_retries() {
        assert!(!Competition::Clear.rejects(true));
        assert!(!Competition::CloseReport.rejects(false));
        assert!(Competition::CloseReport.rejects(true));
        assert!(Competition::Reject.rejects(false));
        assert!(Retry::Ambiguous.message().is_none());
    }

    #[test]
    fn second_fade_requires_residual_modulation() {
        let slow = Fit {
            score: 0.,
            idx: 2,
            bin: 3,
            phase: 0.,
            gain: std::array::from_fn(|i| 1. + 0.45 * (TAU * 0.048 * 0.55 * i as f32).cos()),
        };
        assert!(second(&[0.; N], &slow).is_none());
        let observed = std::array::from_fn(|i| {
            slow.gain[i] * (1. + 0.55 * (TAU * 0.048 * 2. * i as f32).sin())
        });
        let (combined, _) = second(&observed, &slow).unwrap();
        let error = |f: &Fit| {
            f.gain
                .iter()
                .zip(observed)
                .map(|(a, b)| (a - b).powi(2))
                .sum::<f32>()
        };
        assert!(error(&combined) < error(&slow));
        assert!(combined.gain.iter().all(|x| x.is_finite() && *x > 0.));
    }

    #[test]
    fn weak_retry_respects_slot_edges_and_deadline() {
        let c = Carrier {
            freq: 1000.,
            score: 12.,
            primary: true,
            phase: 0.,
            offset: 0.,
            sigma: 1.,
        };
        let audio = vec![0.; 90000];
        for (t, limit) in [
            (335, None),
            (90000 - 104 * L as i32 + 1, None),
            (6000, Some(Instant::now())),
        ] {
            assert!(attempt(&audio, t, &c, 4., false, limit).is_none());
        }
        assert!(!crowded_cq(
            &[],
            &[[0.; 4]; 87],
            &[0; 174],
            0.,
            Some(Instant::now())
        ));
    }

    #[test]
    fn ft4_incomplete_verification_never_vetoes_a_word() {
        let short = vec![0.; 103 * 576];
        let w = [0; 174];
        let observation = super::super::Observation {
            audio: &short,
            t: 6000,
            hz: 1250.,
            sigma: 1.,
            deadline: None,
        };
        assert!(!reject(&observation, &w, 32403, false));
        assert!(!unresolved(&short, 6000, 1250., 1., &w, None));
        let slot = vec![0.; 90000];
        let expired = super::super::Observation {
            audio: &slot,
            deadline: Some(Instant::now()),
            ..observation
        };
        assert!(!reject(&expired, &w, 32403, true));
        let invalid = super::super::Observation {
            audio: &slot,
            sigma: 0.,
            ..observation
        };
        assert!(!reject(&invalid, &w, 32403, false));
    }
}

// One read-only port for the mixed terminal. No tentative payload is used
// in the envelope or transition reader. Only Costas symbols are fixed.
pub(in super::super) fn mixed_llr(
    audio: &[f32],
    c: &Carrier,
    t: i32,
    lim: Option<Instant>,
) -> Option<Vec<[[f32; 4]; 87]>> {
    if t < 336 || t as usize + 104 * L > audio.len() {
        return None;
    }
    let (mut channel, fraction, _) = frozen(audio, c, t);
    let bank = make_frames(audio, t, c.freq, c.sigma, lim, true)?;
    let mut out = vec![];
    if fraction < 0.12 {
        channel
            .gain
            .fill((8. * c.score / N as f32).sqrt().clamp(1., 3.));
    }
    out.push(soft(&bank[2], &channel, &[0; 174]).0);
    Some(out)
}

// Refit against the actual target waveform. Recompute even when a solver
// returns a cached word. Missing data or deadline expiration fail closed.
pub(in super::super) fn mixed_fit(
    audio: &[f32],
    t: i32,
    hz: f32,
    sigma: f32,
    w: &Word,
    lim: Option<Instant>,
) -> Option<(f32, f32, i32, f32)> {
    let rows = frames(audio, t, hz, sigma, lim)?;
    let f = fit(&rows, w);
    let (_, info) = soft(&rows[f.idx], &f, w);
    Some((
        f.score,
        info,
        t + (f.idx as i32 - 2) * 24,
        hz + (f.bin as f32 - 3.) * 0.025,
    ))
}

// Flat fading limit. Synchronization, frequency, phase, and gain are
// selected from marginal evidence without any tentative payload. Keep
// these estimates frozen when comparing a list of competing words.
fn steady_channel(fs: &[Vec<Row>], coarse: &Fit) -> (Fit, f32) {
    let (mut best, mut ev) = optimize(fs, coarse);
    for step in 0..4 {
        let anchor = channel_copy(&best);
        for j in -2i32..=2 {
            let mut trial = channel_copy(&anchor);
            match step {
                0 => trial
                    .gain
                    .fill((anchor.gain[0] + 0.14 * j as f32).clamp(1.05, 1.9)),
                1 => {
                    trial.idx = (anchor.idx as i32 + j).clamp(0, 4) as usize;
                    trial.phase +=
                        TAU * 1.5 * 24. * (trial.idx as f32 - anchor.idx as f32) / L as f32;
                }
                2 => trial.bin = (anchor.bin as i32 + j).clamp(0, 6) as usize,
                _ => trial.phase += 0.09 * j as f32,
            }
            let score = evidence(&fs[trial.idx], &trial);
            if score > ev {
                best = trial;
                ev = score
            }
        }
    }
    (best, ev)
}

// Conditional mean of the received signal at each Gaussian edge. The
// backwards sweep uses only synchronization and the forward path sums.
// No word, including the prospective winner, participates in the fit.
fn levels(p: &Observation, f: &Fit) -> [f32; N] {
    let pilot = tones(&[0; 174]);
    let mut prob = [0.; 4];
    prob[pilot[N - 1]] = 1.;
    let mut level = [0.; N + 1];
    level[N] = p.cost[N][4 * pilot[N - 1]];
    for i in (1..N).rev() {
        let mut prev = [0.; 4];
        for (j, &pj) in prob.iter().enumerate() {
            if pj == 0. {
                continue;
            }
            for (k, pk) in prev.iter_mut().enumerate() {
                if (i - 1) % 33 < 4 && k != pilot[i - 1] {
                    continue;
                }
                let cost = p.cost[i][4 * k + j];
                let weight = pj * (p.y[i - 1][k] + cost - p.y[i][j]).exp();
                *pk += weight;
                level[i] += cost * weight;
            }
        }
        prob = prev;
    }
    level[0] = p.cost[0][pilot[0]];
    for (i, x) in level.iter_mut().enumerate() {
        *x /= 0.5 * (f.gain[i.saturating_sub(1)] + f.gain[i.min(N - 1)]);
    }
    std::array::from_fn(|i| 0.5 * (level[i] + level[i + 1]))
}

fn envelope(fs: &[Vec<Row>], flat: &Fit, plane: &Observation, ev: f32) -> (Observation, f32) {
    let mut fit = channel_copy(flat);
    let mut best = ev;
    let mut current = None;
    for _ in 0..3 {
        let z = levels(current.as_ref().unwrap_or(plane), &fit);
        let mean = z.iter().sum::<f32>() / N as f32;
        let mut peak = 0.;
        let mut trial = channel_copy(&fit);
        for basis in &frame_fit::basis().envelope {
            let [a, b] = basis
                .each_ref()
                .map(|v| v.iter().zip(z).map(|(x, y)| x * y).sum::<f32>());
            if a * a + b * b > peak {
                peak = a * a + b * b;
                trial.gain =
                    std::array::from_fn(|i| (mean + a * basis[0][i] + b * basis[1][i]).max(0.05));
            }
        }
        let v = evidence(&fs[trial.idx], &trial);
        if !v.is_finite() || v <= best {
            break;
        }
        best = v;
        fit = trial;
        current = Some(observation(&fs[fit.idx], &fit));
    }
    (
        current.unwrap_or_else(|| observation(&fs[fit.idx], &fit)),
        best - ev,
    )
}

// Use the existing log-likelihood cost for scanning the envelope basis.
fn supports_relaxation(gain: f32, info: f32, floor: f32, gap: f32, required: f32) -> bool {
    gain.is_finite()
        && (gain <= 5. || (info.is_finite() && info >= floor && gap.is_finite() && gap >= required))
}

// Existing frozen distribution of prefix and suffix lengths only.
// Clip to a few bits. It can never compensate for missing signal energy.
fn shape(w: &Word) -> f32 {
    subcode::weight(w).map_or(0., |n| ((n - 6.) / std::f32::consts::LN_2).clamp(-4., 5.))
}
fn needed(cq: bool, msg: &str) -> f32 {
    if cq {
        55.
    } else if msg.ends_with(" RR73") || msg.ends_with(" RRR") || msg.ends_with(" 73") {
        68.
    } else {
        76.
    }
}

// CQ retries search both call and grid. Their lead on the unweighted
// observation must be at least as large as for a numeric report.
// Numeric reports have more free bits than acknowledgements. If the
// call-shape support is below the paired-retry threshold, require a
// clear payload margin or the full ten-bit lead over competitors.
fn clear_separation(
    retry: bool,
    cq: bool,
    report: bool,
    boost: f32,
    margin: f32,
    gap: f32,
    raw_gap: f32,
) -> bool {
    let raw_floor = if report || cq { 4. } else { 2. };
    let min_margin = if report && boost < 3. { 0.4 } else { 0.25 };
    (!retry || raw_gap >= raw_floor) && (margin >= min_margin || gap >= 10.)
}

type Choice = (f32, Word, u16, f32, String);
type Hit = (Word, f32, i32, f32);

pub(in super::super) struct SteadyTrial {
    pub(in super::super) ev: f32,
    pub(in super::super) hz: f32,
    t: i32,
    fs: Vec<Vec<Row>>,
    plane: Observation,
    flat: Fit,
    all: Vec<Choice>,
}
impl SteadyTrial {
    pub(in super::super) fn run(mut self, cq_only: bool, limit: Instant) -> Option<Hit> {
        if Instant::now() >= limit {
            return None;
        }
        let mut choices = if self.ev < 25. {
            subcode::hypotheses(&self.plane.d, cq_only, Some(limit), true)
        } else {
            vec![]
        };
        choices.extend(subcode::marginal(&self.plane.d, cq_only, limit));
        for (word, field, _, margin, msg) in choices {
            let fixed = self.plane.info(&word);
            if !fixed.is_finite() {
                continue;
            }
            if let Some(old) = self.all.iter_mut().find(|x| x.1 == word) {
                old.3 = old.3.max(margin);
            } else {
                self.all.push((fixed, word, field, margin, msg))
            }
        }
        if Instant::now() >= limit {
            return None;
        }
        self.check(limit, true)
    }
}
pub(in super::super) fn steady(
    audio: &[f32],
    t: i32,
    c: &Carrier,
    cq_only: bool,
    limit: Instant,
    retry: &mut Option<SteadyTrial>,
) -> Option<Hit> {
    let lim = Some(limit);
    let phase = (c.phase as f64
        + std::f64::consts::TAU * c.freq as f64 * (t - 336) as f64 / 12000.)
        % std::f64::consts::TAU;
    let initial = Fit {
        score: 0.,
        idx: 2,
        bin: 3,
        phase: phase as f32,
        gain: [1.36; N],
    };
    let center = make_frames(audio, t, c.freq, c.sigma, lim, true)?;
    let rough = evidence(&center[2], &initial);
    if !rough.is_finite() || rough < 11. {
        return None;
    }
    let fs = frames(audio, t, c.freq, c.sigma, lim)?;
    let (f, ev) = steady_channel(&fs, &initial);
    if ev < 18. || !ev.is_finite() || Instant::now() >= limit {
        return None;
    }
    let plane = observation(&fs[f.idx], &f);
    if ev < 25. {
        *retry = Some(SteadyTrial {
            ev,
            hz: c.freq,
            t,
            fs,
            plane,
            flat: f,
            all: vec![],
        });
        return None;
    }
    let blind = |w: &Word| plane.info(w);
    let d = plane.d;
    let mut all = Vec::new();
    // Marginal log costs and centered probabilities induce different
    // reliability orderings. They use one observation, not two votes.
    let posterior = d.map(|r| {
        let total = sum(r);
        r.map(|v| (v - total).exp() - 0.25)
    });
    for bank in [&d, &posterior] {
        for (word, field, _, margin, msg) in subcode::hypotheses(bank, cq_only, lim, true) {
            let fixed = blind(&word);
            if !fixed.is_finite() {
                continue;
            }
            if let Some(old) = all
                .iter_mut()
                .find(|x: &&mut (f32, Word, u16, f32, String)| x.1 == word)
            {
                old.3 = old.3.max(margin);
            } else {
                all.push((fixed, word, field, margin, msg));
            }
        }
        if all.iter().any(|x| x.0 >= 76.) || Instant::now() >= limit {
            break;
        }
    }
    let mut task = SteadyTrial {
        ev,
        hz: c.freq,
        t,
        fs,
        plane,
        flat: f,
        all,
    };
    let result = task.check(limit, false);
    if result.is_none() && Instant::now() < limit {
        *retry = Some(task);
    }
    result
}
impl SteadyTrial {
    fn check(&mut self, limit: Instant, extra: bool) -> Option<Hit> {
        let Self {
            hz,
            t,
            ev,
            fs,
            plane,
            flat,
            all,
        } = self;
        let (hz, t, ev) = (*hz, *t, *ev);
        let lim = Some(limit);
        let d = plane.d;
        let blind = |w: &Word| plane.info(w);
        let rank = |x: &(f32, Word, u16, f32, String)| x.0 + shape(&x.1) - needed(x.2 == 0, &x.4);
        all.sort_by(|a, b| rank(b).total_cmp(&rank(a)));
        let &(high, w, field, margin, ref msg) = all.first()?;
        let cq = field == 0;
        let boost = shape(&w);
        let common = extra && subcode::supported(&w, cq);
        let paired = common && !cq && boost >= 3. && margin >= 0.25;
        let original_floor = needed(cq, msg) - boost;
        let floor = original_floor - if paired { 4. } else { 0. };
        let report = !cq && subcode::numeric_report(&w);
        let numeric = extra && report;
        let matched = fit(fs, &w);
        let (post, info) = soft(&fs[matched.idx], &matched, &w);
        // More free report bits mean more competitors than a closing
        // field. If the frozen channel is marginal, the waveform refit
        // must clear the unrelaxed threshold by two full bits.
        if high < floor
            || (numeric && high < original_floor && info < original_floor + 2.)
            || !info.is_finite()
            || info < floor - 1.
            || matched.score < if cq { 66. } else { 77. }
            || !matched.score.is_finite()
            || margin < 0.10
            || Instant::now() >= limit
        {
            return None;
        }
        // Compare other message classes using their own number of free bits.
        if all
            .iter()
            .skip(1)
            .any(|x| rank(&all[0]) - rank(x) < 6. && (x.2 == 0) != cq)
        {
            return None;
        }
        let mut rivals = all
            .iter()
            .skip(1)
            .filter(|x| (x.2 == 0) == cq)
            .map(|x| x.1)
            .collect::<Vec<Word>>();
        if cq {
            rivals.extend(subcode::cq_alternatives(&d, &w, lim));
            rivals.extend(subcode::cq_alternatives(&post, &w, lim));
        } else {
            subcode::steady_lists(&d, &post, &w, &mut rivals, limit, field)?;
        }
        let mut gap = 150f32;
        let mut lead = 150f32;
        let mut raw_gap = 150f32;
        for &other in &rivals {
            if Instant::now() >= limit {
                return None;
            }
            if other == w {
                continue;
            }
            let alt = blind(&other);
            raw_gap = raw_gap.min(high - alt);
            if extra && !subcode::standard(&other) {
                continue;
            }
            gap = gap.min(high - alt + boost - shape(&other));
            if alt > high - 25. {
                lead = lead.min(matched.score - fit(fs, &other).score)
            }
        }
        let (min_gap, min_lead) = if paired {
            (5.5, 1.)
        } else if common && cq && margin >= 0.4 {
            (5.5, 2.)
        } else {
            (7.5, 2.)
        };
        if gap >= 150.
            || gap < min_gap
            || lead < min_lead
            || !clear_separation(extra, cq, report, boost, margin, gap, raw_gap)
            || (extra && !common && (gap < 12. || raw_gap < 5. || high < floor + 3.))
            || Instant::now() >= limit
        {
            return None;
        }
        // Only the paired retry may relax the usual two-unit lead over
        // a rival waveform. Under fading, require the same information
        // gap from the signal itself, without a call-shape bonus.
        if extra && paired && lead < 2. {
            let (fading, gain) = envelope(fs, flat, plane, ev);
            let alt = fading.info(&w);
            let mut separation = f32::INFINITY;
            if gain > 5. {
                for other in &rivals {
                    if *other != w && subcode::standard(other) {
                        separation = separation.min(alt - fading.info(other));
                    }
                }
            }
            let keep = supports_relaxation(gain, alt, floor, separation, min_gap);
            if !keep || Instant::now() >= limit {
                return None;
            }
        }
        Some((
            w,
            matched.score,
            t + 24 * (matched.idx as i32 - 2),
            hz + 0.025 * (matched.bin as f32 - 3.),
        ))
    }
}

#[cfg(test)]
mod observation_tests {
    use super::*;
    #[test]
    fn pilots_and_path_cost_do_not_depend_on_trial_order() {
        let frame: Vec<Row> = (0..104)
            .map(|i| {
                std::array::from_fn(|j| {
                    C::new(((i * 7 + j * 11) as f32).sin(), ((i * 5 + j) as f32).cos())
                })
            })
            .collect();
        let f = Fit {
            idx: 0,
            bin: 2,
            phase: 0.4,
            score: 0.,
            gain: [1.5; N],
        };
        let p = observation(&frame, &f);
        for w in [[0; 174], [1; 174], std::array::from_fn(|i| (i % 2) as u8)] {
            let a = tones(&w);
            for (i, &tone) in a.iter().enumerate() {
                if i % 33 < 4 {
                    assert_eq!(tone, tones(&[0; 174])[i]);
                }
            }
            let mut y = p.y[0];
            let mut loss = 0.;
            for i in 1..N {
                let next: [f32; 4] = std::array::from_fn(|j| {
                    sum(std::array::from_fn(|k| {
                        let penalty = if (i - 1) % 33 < 4 && a[i - 1] != k {
                            -1e4
                        } else {
                            0.
                        };
                        y[k] + penalty + p.cost[i][k * 4 + j]
                    }))
                });
                loss += next[a[i]] - y[a[i - 1]] - p.cost[i][a[i - 1] * 4 + a[i]];
                y = next;
            }
            assert_eq!(
                p.info(&w).to_bits(),
                (174. - loss / std::f32::consts::LN_2).to_bits()
            );
        }
    }
    #[test]
    fn blind_gain_resolves_modulation_but_not_constant_energy() {
        let f = Fit {
            idx: 0,
            bin: 3,
            phase: 0.,
            score: 0.,
            gain: [1.4; N],
        };
        for depth in [0., 1.] {
            // A common edge value makes all unknown tones equiprobable.
            let frame: Vec<Row> = (0..=N)
                .map(|i| [C::new(1.4 + depth * (TAU * 0.048 * 0.5 * i as f32).cos(), 0.); 16])
                .collect();
            let e = evidence(&frame, &f);
            let p = observation(&frame, &f);
            let z = levels(&p, &f);
            assert!((z[0] - 1.4 - depth).abs() < 0.01);
            let (_, increase) = envelope(&[frame], &f, &p, e);
            if depth == 0. {
                assert!(increase < 0.01)
            } else {
                assert!(increase > 5.)
            }
        }
    }
    #[test]
    fn weak_report_and_cq_require_signal_separation() {
        // Shape weighting cannot stand in for the unweighted retry gap.
        assert!(!clear_separation(true, true, false, 5., 0.6, 11., 3.5));
        assert!(clear_separation(true, true, false, 0., 0.6, 8., 4.));
        assert!(clear_separation(true, false, false, 0., 0.6, 8., 2.));
        assert!(!clear_separation(false, false, true, 1., 0.33, 8., 9.));
        assert!(clear_separation(false, false, true, 1., 0.4, 8., 9.));
        assert!(clear_separation(false, false, true, 1., 0.33, 10., 9.));
        assert!(clear_separation(false, false, true, 3., 0.33, 8., 9.));
    }

    #[test]
    fn no_prior_bonus_for_ambiguous_fading_rivals() {
        assert!(supports_relaxation(0., 68., 60., 1., 5.5));
        assert!(supports_relaxation(12., 68., 60., 6., 5.5));
        assert!(!supports_relaxation(12., 68., 60., 4., 5.5));
        assert!(!supports_relaxation(12., 59., 60., 6., 5.5));
        assert!(!supports_relaxation(12., 68., 60., f32::INFINITY, 5.5));
    }
}
