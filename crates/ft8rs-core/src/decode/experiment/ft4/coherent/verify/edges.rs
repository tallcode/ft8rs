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
    let tones = tones(w);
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
    let mut loss = 0.;
    for i in 1..N {
        y[i] = std::array::from_fn(|j| {
            sum(std::array::from_fn(|k| {
                y[i - 1][k] + fix(i - 1, k) + cost[i][k * 4 + j]
            }))
        });
        loss += y[i][tones[i]] - y[i - 1][tones[i - 1]] - cost[i][tones[i - 1] * 4 + tones[i]];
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
    (d, 174. - loss / std::f32::consts::LN_2)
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
