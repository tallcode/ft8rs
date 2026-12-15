//! Single-slot synchronization and frozen phase-channel likelihoods.
use super::*;
pub(super) const BP_SWEEPS: usize = 12;
// Soft-constraint engine, not a modified copy of a native decoder.
// Positive LLR means bit 1. Only check-to-bit (extrinsic) information is returned.
pub(in crate::decode::experiment::receiver) fn code_extrinsic(channel: &[f64]) -> Vec<f64> {
    use crate::decode::ldpc_174_91_c_parity::nm;
    let mut messages = [[0.0f64; 7]; 83];
    let mut total = [0.0; 174];
    for _ in 0..BP_SWEEPS {
        total.copy_from_slice(channel);
        for (check, incoming) in messages.iter().enumerate() {
            for (edge, &bit) in nm(check).iter().enumerate() {
                total[bit] += incoming[edge];
            }
        }
        let mut updated = [[0.0; 7]; 83];
        for (check, incoming) in messages.iter().enumerate() {
            let bits = nm(check);
            let mut values = [0.; 7];
            for (edge, &bit) in bits.iter().enumerate() {
                values[edge] = (-0.5 * (total[bit] - incoming[edge])).tanh();
            }
            let tangent = &values[..bits.len()];
            for edge in 0..bits.len() {
                let product: f64 = tangent
                    .iter()
                    .enumerate()
                    .filter(|&(other, _)| other != edge)
                    .map(|(_, value)| value)
                    .product();
                let check_llr = -2.0 * product.clamp(-0.999_999, 0.999_999).atanh();
                updated[check][edge] = 0.5 * incoming[edge] + 0.5 * check_llr;
            }
        }
        messages = updated;
    }
    let mut extrinsic = vec![0.0; 174];
    for (check, incoming) in messages.iter().enumerate() {
        for (edge, &bit) in nm(check).iter().enumerate() {
            extrinsic[bit] += incoming[edge];
        }
    }
    extrinsic
}

pub(in crate::decode::experiment::receiver) fn data_index(k: usize) -> Option<usize> {
    match k {
        7..=35 => Some((k - 7) * 3),
        43..=71 => Some((k - 43 + 29) * 3),
        _ => None,
    }
}

pub(super) const NPH: usize = 16;
pub(super) const LIMIT: usize = 128;
pub(super) const M: usize = 256;
pub(in crate::decode::experiment::receiver) type Phase = [f64; NPH];
pub(super) type Tones = [f64; 8];
pub(super) const SYNC_GROUPS: [usize; 3] = [0, 36, 72];

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::decode::experiment::receiver) struct Peak {
    pub(in crate::decode::experiment::receiver) f: f64,
    pub(in crate::decode::experiment::receiver) dt: f64,
    pub(in crate::decode::experiment::receiver) score: f64,
    pub(in crate::decode::experiment::receiver) band: usize,
}

// At a 40 ms stride, 0.78125 Hz spacing. The Costas tone offset in
// FFT bins is 8. Undo the carrier progression between symbols, but let
// each of the three sync groups have a different phase.
pub(super) fn acquire_phase(
    bands: &[Band],
    range: &std::ops::RangeInclusive<f64>,
    deadline: Instant,
) -> Vec<Peak> {
    let mut planner = FftPlanner::<f64>::new();
    let fft = planner.plan_fft_forward(M);

    let mut picks = Vec::new();
    let mut buf = [C::default(); M];
    let mut scratch = vec![C::default(); fft.get_inplace_scratch_len()];
    let mut z = vec![[C::default(); M]; 372];
    let mut mag = vec![[0.; M]; 372];
    let rot: [[C; 7]; 8] = std::array::from_fn(|i| {
        std::array::from_fn(|k| C::from_polar(1., -TAU * (k * i) as f64 / 8.))
    });
    for (bi, band) in bands.iter().enumerate() {
        if Instant::now() >= deadline {
            return Vec::new();
        }
        for (j, row) in z.iter_mut().enumerate() {
            if j * 8 + 32 > band.observed_end {
                row.fill(C::default());
                continue;
            }
            buf.fill(C::default());
            buf[..32].copy_from_slice(&band.samples[j * 8..j * 8 + 32]);
            fft.process_with_scratch(&mut buf, &mut scratch);
            *row = buf;
        }
        let levels: [f64; M] = std::array::from_fn(|i| {
            median(
                z.iter()
                    .skip(18)
                    .take(326)
                    .map(|r| r[i].norm_sqr())
                    .collect(),
            ) / LN_2
        });
        let floor = median(levels.to_vec()).max(1e-17) * 0.06;
        for i in 0..M {
            let scale = levels[i].max(floor).sqrt().recip();
            for (r, p) in z.iter_mut().zip(&mut mag) {
                r[i] *= scale;
                let e = r[i].norm_sqr();
                if e > 16. {
                    r[i] *= 4. / e.sqrt();
                }
                p[i] = e.min(12.);
            }
        }
        for ix in -64i32..64 {
            let f = band.center + ix as f64 * 200. / M as f64;
            if !range.contains(&f) {
                continue;
            }
            let q = ix.rem_euclid(M as i32) as usize;
            let phases = &rot[q % 8];
            let mut grid = [0.; 60];
            for (lag, value) in grid.iter_mut().enumerate() {
                let mut group = [0.; 3];
                for (b, base) in SYNC_GROUPS.iter().enumerate() {
                    let mut v = C::default();
                    let mut p = 0.;
                    for k in 0..7 {
                        let j = lag + 4 * (base + k);
                        let i = (q + 8 * COSTAS[k]) % M;
                        v += z[j][i] * phases[k];
                        p += mag[j][i];
                    }
                    group[b] = 0.64 * v.norm_sqr() / 7. + 0.36 * p;
                }
                let best = group.into_iter().fold(0., f64::max);
                *value = group.iter().sum::<f64>() - 0.35 * best;
            }
            for (lag, &score) in grid.iter().enumerate() {
                if lag * 8 + 79 * 32 <= band.observed_end
                    && score > 11.
                    && (lag == 0 || score > grid[lag - 1])
                    && (lag == 59 || score >= grid[lag + 1])
                {
                    picks.push(Peak {
                        f,
                        dt: lag as f64 * 0.04 - 0.5,
                        score,
                        band: bi,
                    });
                }
            }
        }
    }
    picks.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut kept: Vec<Peak> = Vec::new();
    for p in picks {
        if kept
            .iter()
            .any(|other| (other.f - p.f).abs() < 2.1 && (other.dt - p.dt).abs() < 0.116)
        {
            continue;
        }
        kept.push(p);
        if kept.len() == LIMIT {
            break;
        }
    }
    kept
}

pub(in crate::decode::experiment::receiver) fn refine_peak(band: &Band, p: Peak) -> Peak {
    let raw = band.spectra(p.f, p.dt, 0.);
    let var = variance(&raw);
    let weight = tone_variance(&raw, var).map(|v| v.max(1e-16).sqrt().recip());
    let mut best = Peak { score: -1., ..p };
    for (fw, tw, df, dt) in [(5, 3, 0.125, 0.01), (3, 2, 0.03125, 0.005)] {
        let around = best;
        for i in -fw..=fw {
            let f = around.f + df * i as f64;
            let mut osc = band.sync_oscillators(f);
            for (k, wave) in osc.iter_mut().enumerate() {
                for (a, &b) in wave.iter_mut().zip(&basis()[COSTAS[k % 7]]) {
                    *a *= b;
                }
            }
            for j in -tw..=tw {
                let t = around.dt + dt * j as f64;
                let first = ((t + 0.5) * 200.).round() as isize;
                if first < 0 || first as usize + 79 * 32 > band.observed_end {
                    continue;
                }
                let mut score = 0.;
                for (b, base) in SYNC_GROUPS.iter().enumerate() {
                    let mut sum = C::default();
                    let mut power = 0.;
                    for k in 0..7 {
                        let a = first as usize + 32 * (base + k);
                        let corr: C = band.samples[a..a + 32]
                            .iter()
                            .zip(osc[7 * b + k])
                            .map(|(&y, v)| y * v)
                            .sum();
                        let v = corr * weight[COSTAS[k]];
                        let e = v.norm_sqr();
                        sum += v * (4.0 / e.max(16.).sqrt());
                        power += e.min(12.);
                    }
                    score += 0.74 * sum.norm_sqr() / 7. + 0.26 * power;
                }
                if score > best.score {
                    best = Peak {
                        f,
                        dt: t,
                        score,
                        ..p
                    };
                }
            }
        }
    }
    best
}

// The observation in each symbol is a bank of complex tone correlations.
// Use a per-tone scale and a trimmed instantaneous scale to limit local
// interference. Retain the energy penalty for each distinct tone variance.
#[derive(Clone)]
pub(in crate::decode::experiment::receiver) struct Channel {
    pub(in crate::decode::experiment::receiver) obs: Vec<[Phase; 8]>,
    pub(in crate::decode::experiment::receiver) pilot: f64,
    pub(in crate::decode::experiment::receiver) pilot_blocks: [f64; 3],
    pub(in crate::decode::experiment::receiver) rho: f64,
}

pub(in crate::decode::experiment::receiver) fn channel(s: &Spectrum, robust: bool) -> Channel {
    let floor = variance(s).max(1e-16);
    let per = tone_variance(s, floor);
    let var = per.map(|v| 0.30 * floor + 0.70 * v);
    let mut blocks = [0.; 3];
    let mut pilot = Vec::new();
    let mut observed_power = Vec::with_capacity(21);
    for (b, base) in SYNC_GROUPS.iter().enumerate() {
        for (k, &q) in COSTAS.iter().enumerate() {
            let power = s[base + k][q].norm_sqr() / var[q];
            blocks[b] += power.min(10.);
            pilot.push(power.min(12.));
            observed_power.push(power);
        }
    }
    let rho =
        (0.5 * median(pilot.clone()) + 0.5 * pilot.iter().sum::<f64>() / 21. - 0.9).clamp(0.65, 5.);
    let ph: [C; NPH] = std::array::from_fn(|i| C::from_polar(1., -TAU * i as f64 / NPH as f64));
    let amp = (rho * median(var.to_vec())).sqrt();
    let obs = s
        .iter()
        .map(|r| {
            let mut powers: Tones = std::array::from_fn(|q| r[q].norm_sqr() / var[q]);
            powers.sort_by(f64::total_cmp);
            let broadband = ((powers[2] + powers[3]) / 1.18).clamp(0.75, 6.);
            std::array::from_fn(|q| {
                let n = var[q] * (0.6 + 0.4 * broadband);
                let z = r[q] * (2. * amp / n);
                let penalty = amp * amp / n;
                let limiter = (10. / z.norm().max(10.)).min(1.);
                if robust {
                    // A two-variance complex Gaussian mixture. A large observation
                    // can be an impulsive neighbor rather than a reliable bit.
                    let e = (r[q].norm_sqr() / n).min(400.);
                    let envelope = (-e).exp() + 0.01 * (-e / 12.).exp();
                    ph.map(|u| {
                        let residual = (e + penalty - (z * u).re).max(0.);
                        (((-residual).exp() + 0.01 * (-residual / 12.).exp()) / envelope)
                            .clamp(1e-8, 1e5)
                    })
                } else {
                    ph.map(|u| ((z * u).re * limiter - penalty).clamp(-24., 12.).exp())
                }
            })
        })
        .collect();
    Channel {
        obs,
        pilot: blocks.iter().sum(),
        pilot_blocks: blocks,
        // The demapper caps its internal amplitude. Keep the displayed
        // pilot SNR independent of this cap, limiting impulsive outliers.
        rho: {
            let cap = 4. * median(observed_power.clone()).max(1.);
            (observed_power.iter().map(|v| v.min(cap)).sum::<f64>() / 21. - 1.).max(0.1)
        },
    }
}

pub(in crate::decode::experiment::receiver) fn transition(width: f64) -> Phase {
    let mut p: Phase = std::array::from_fn(|i| {
        let d = TAU * i.min(NPH - i) as f64 / NPH as f64;
        (-0.5 * (d / width).powi(2)).exp()
    });
    let denom = p.iter().sum::<f64>();
    for x in &mut p {
        *x /= denom;
    }
    p
}
pub(super) fn advance(a: &Phase, tr: &Phase) -> Phase {
    let mut b = [0.; NPH];
    for (i, &mass) in a.iter().enumerate() {
        for (j, bj) in b.iter_mut().enumerate() {
            *bj += mass * tr[(j + NPH - i) % NPH];
        }
    }
    b
}
pub(super) fn pilot_tone(k: usize) -> usize {
    COSTAS[k % 36]
}
pub(super) fn multiply(a: &Phase, b: &Phase) -> (Phase, f64) {
    let mut v: Phase = std::array::from_fn(|i| a[i] * b[i]);
    let sum = v.iter().sum::<f64>();
    v.iter_mut().for_each(|x| *x /= sum);
    (v, sum.ln())
}
pub(super) const UNIFORM: Phase = [1. / NPH as f64; NPH];

// Forward-backward on a circular Markov chain. Pilot tones are fixed.
// For each data symbol, its own observation is excluded from the forward
// and backward phase prediction, then used once in the bit likelihoods.
pub(in crate::decode::experiment::receiver) fn demap(
    ch: &Channel,
    tr: &Phase,
    prior: &[f64],
) -> (Vec<f64>, f64) {
    let mut before = Vec::with_capacity(79);
    let mut branch = Vec::with_capacity(79);
    let mut tone_prior = Vec::with_capacity(79);
    let mut current = UNIFORM;
    let mut evidence = 0.;
    for (k, bank) in ch.obs.iter().enumerate() {
        let mut w = [0.; 8];
        if let Some(i) = data_index(k) {
            for (word, &q) in GRAY.iter().enumerate() {
                w[q] = (0..3)
                    .filter(|&b| word & (4 >> b) != 0)
                    .map(|b| prior[i + b])
                    .sum::<f64>()
                    .exp();
            }
            let z = w.iter().sum::<f64>();
            w.iter_mut().for_each(|x| *x /= z);
        } else {
            w[pilot_tone(k)] = 1.;
        }
        let likelihood: Phase = std::array::from_fn(|j| (0..8).map(|q| w[q] * bank[q][j]).sum());
        before.push(current);
        branch.push(likelihood);
        tone_prior.push(w);
        let (v, e) = multiply(&current, &likelihood);
        current = advance(&v, tr);
        evidence += e;
    }
    let mut after = UNIFORM;
    let mut bits = vec![0.; 174];
    for k in (0..79).rev() {
        if let Some(i) = data_index(k) {
            let joint: Phase = std::array::from_fn(|j| before[k][j] * after[j]);
            let mass: Tones = std::array::from_fn(|q| {
                tone_prior[k][q]
                    * joint
                        .iter()
                        .zip(ch.obs[k][q])
                        .map(|(a, b)| a * b)
                        .sum::<f64>()
            });
            for b in 0..3 {
                let mut sum = [0.; 2];
                for (word, &q) in GRAY.iter().enumerate() {
                    sum[(word >> (2 - b)) & 1] += mass[q];
                }
                bits[i + b] = ((sum[1] / sum[0]).ln() - prior[i + b]).clamp(-16., 16.);
            }
        }
        after = advance(&multiply(&after, &branch[k]).0, tr);
    }
    (bits, evidence)
}

// Frame score against a uniform mixture of 8^58 data sequences with
// the same public pilots and propagation process. Never use code feedback
// for this confidence check. The fitted soft score isn't a p-value.
pub(in crate::decode::experiment::receiver) fn score(
    ch: &Channel,
    tones: &[i32; 79],
    tr: &Phase,
    unrestricted: f64,
) -> (f64, [f64; 2], usize) {
    let mut current = UNIFORM;
    let mut exact = 0.;
    let mut halves = [0.; 2];
    let mut wins = 0;
    for (k, bank) in ch.obs.iter().enumerate() {
        let q = tones[k] as usize;
        let (posterior, e) = multiply(&current, &bank[q]);
        current = advance(&posterior, tr);
        exact += e;
        if let Some(i) = data_index(k) {
            let mag = bank.map(|row| row.iter().sum::<f64>());
            let local = (8. * mag[q] / mag.iter().sum::<f64>()).log2();
            halves[i / 87] += local;
            wins += usize::from(mag.iter().all(|&x| x <= mag[q]));
        }
    }
    ((exact - unrestricted) / LN_2, halves, wins)
}

pub(super) const STEP: usize = 4;
pub(super) const GRID: usize = 128;
pub(super) const TIMES: usize = 743;
pub(super) const EXTRA: usize = 96;
pub(super) const FEEDBACK_RANKS: usize = 48;
// Three likelihood models, one initial attempt and up to two refinements.
pub(super) const MAX_ADDITIONAL_FEC: usize = 3 * (EXTRA + 2 * FEEDBACK_RANKS);

pub(super) fn taper(n: usize) -> f64 {
    let edge = (n.min(31 - n) as f64 + 0.5) / 6.;
    if edge >= 1. {
        1.
    } else {
        (0.25 * TAU * edge).sin().powi(2)
    }
}

// Temporal whitening followed by an eight-tone competition score. The
// bounded contributions keep one very strong pilot from winning a whole slot.
pub(super) fn contrast_search(
    bands: &[Band],
    range: &std::ops::RangeInclusive<f64>,
    deadline: Instant,
) -> Vec<Peak> {
    let mut peaks = Vec::new();
    let fft = FftPlanner::<f64>::new().plan_fft_forward(GRID);
    let mut scratch = vec![C::default(); fft.get_inplace_scratch_len()];
    let mut energy = vec![[0.; GRID]; TIMES];
    let window: [f64; 32] = std::array::from_fn(taper);
    for (bi, band) in bands.iter().enumerate() {
        if Instant::now() >= deadline {
            return Vec::new();
        }
        for (i, v) in energy.iter_mut().enumerate() {
            if i * STEP + 32 > band.observed_end {
                v.fill(0.);
                continue;
            }
            let mut z = [C::default(); GRID];
            for n in 0..32 {
                z[n] = band.samples[i * STEP + n] * window[n];
            }
            fft.process_with_scratch(&mut z, &mut scratch);
            for (s, x) in v.iter_mut().zip(z) {
                *s = x.norm_sqr();
            }
        }
        let power: [f64; GRID] = std::array::from_fn(|j| {
            median(
                energy
                    .iter()
                    .skip(40)
                    .take(650)
                    .step_by(3)
                    .map(|v| v[j])
                    .collect(),
            ) / LN_2
        });
        let low = (median(power.to_vec()) * 0.03).max(1e-18);
        let w = power.map(|p| 1. / p.max(low));
        for row in &mut energy {
            for j in 0..GRID {
                row[j] *= w[j];
            }
        }
        for bin in -32i32..32 {
            let f = band.center + bin as f64 * 200. / GRID as f64;
            if !range.contains(&f) {
                continue;
            }
            let ix: [usize; 8] =
                std::array::from_fn(|k| (bin + 4 * k as i32).rem_euclid(GRID as i32) as usize);
            let mut heat = [0.; TIMES];
            for (t, row) in energy.iter().enumerate() {
                let v = ix.map(|j| row[j].min(14.));
                // A difference relative to the other seven possible tones,
                // normalized by this symbol's total received energy.
                let total = v.iter().sum::<f64>();
                let scale = 1. / (3.0 + total * 0.33);
                for (k, &tone) in COSTAS.iter().enumerate() {
                    let d = 8 * k;
                    if t >= d {
                        heat[t - d] += (v[tone] * 8. - total) * scale;
                    }
                }
            }
            let mut curve = [0.; 119];
            for (lag, x) in curve.iter_mut().enumerate() {
                let groups = [heat[lag], heat[lag + 288], heat[lag + 576]];
                *x = groups.iter().sum::<f64>() - 0.30 * groups.into_iter().fold(0., f64::max);
            }
            for (lag, &value) in curve.iter().enumerate() {
                if lag * STEP + 79 * 32 <= band.observed_end
                    && value > 5.
                    && (lag == 0 || value > curve[lag - 1])
                    && (lag == 118 || value >= curve[lag + 1])
                {
                    peaks.push(Peak {
                        f,
                        dt: 0.02 * lag as f64 - 0.5,
                        band: bi,
                        score: value,
                    });
                }
            }
        }
    }
    peaks.sort_unstable_by(|a, b| b.score.total_cmp(&a.score));
    let mut kept: Vec<Peak> = Vec::new();
    for p in peaks {
        if kept
            .iter()
            .any(|q| (p.f - q.f).abs() < 3.2 && (p.dt - q.dt).abs() < 0.105)
        {
            continue;
        }
        kept.push(p);
        if kept.len() == EXTRA {
            break;
        }
    }
    kept
}

// Analyze the middle of each symbol and smoothly downweight its GFSK
// transitions. The phase origin remains the start of the original symbol.
pub(super) fn smooth(b: &Band, p: Peak) -> Spectrum {
    let mut values = [[C::default(); 8]; 79];
    let start = ((p.dt + 0.5) * 200.).round() as usize;
    assert!(start + 79 * 32 <= b.observed_end);
    let rotation = C::from_polar(1., -TAU * (p.f - b.center) / 200.);
    let window: [f64; 32] = std::array::from_fn(taper);
    let mut osc = C::new(1., 0.);
    for (k, row) in values.iter_mut().enumerate() {
        for (j, weight) in window.iter().enumerate() {
            let y = b.samples[start + 32 * k + j] * osc * *weight;
            osc *= rotation;
            for (q, tone) in row.iter_mut().enumerate() {
                *tone += y * basis()[q][j];
            }
        }
    }
    Spectrum {
        values,
        observed: [32; 79],
    }
}

// Noncoherent pilot refinement provides a second set of coordinates on
// fading recordings where the coherent optimum may lock to a neighbor.
pub(super) fn contrast_peak(b: &Band, p: Peak) -> Peak {
    let raw = b.spectra(p.f, p.dt, 0.);
    let n = variance(&raw);
    let w = tone_variance(&raw, n).map(|z| 1. / (z + 0.25 * n).max(1e-16));
    let mut best = Peak {
        score: f64::NEG_INFINITY,
        ..p
    };
    for step in -5..=5 {
        let f = p.f + step as f64 * 0.25;
        let mut wave = b.sync_oscillators(f);
        for (k, s) in wave.iter_mut().enumerate() {
            for (i, a) in s.iter_mut().enumerate() {
                *a *= basis()[COSTAS[k % 7]][i] * taper(i);
            }
        }
        for offset in -5..=5 {
            let dt = p.dt + offset as f64 * 0.005;
            let t = ((dt + 0.5) * 200.).round() as isize;
            if t < 0 || t as usize + 79 * 32 > b.observed_end {
                continue;
            }
            let mut score = 0.;
            for (g, &base) in SYNC_GROUPS.iter().enumerate() {
                let mut sum = C::default();
                for (k, &q) in COSTAS.iter().enumerate() {
                    let a = t as usize + 32 * (base + k);
                    let v: C = b.samples[a..a + 32]
                        .iter()
                        .zip(wave[7 * g + k])
                        .map(|(&x, r)| x * r)
                        .sum();
                    let e = w[q] * v.norm_sqr();
                    sum += v * (w[q] / (1. + e / 6.)).sqrt();
                    score += e / (1. + e / 6.);
                }
                score += 0.10 * sum.norm_sqr();
            }
            if score > best.score {
                best = Peak { f, dt, score, ..p };
            }
        }
    }
    best
}
// Robust time-varying noise scale over a seven-symbol window. An erasure
// component limits the impact of an unexpectedly weak observation.
pub(super) fn adaptive(s: &Spectrum) -> Channel {
    let mut ch = channel(s, false);
    let levels: Vec<_> = s
        .iter()
        .map(|r| {
            let mut e = r.map(|x| x.norm_sqr());
            e.sort_by(f64::total_cmp);
            (e[2] + e[3]) / 1.24
        })
        .collect();
    let floor = median(levels.clone()).max(1e-15);
    let per = tone_variance(s, floor);
    let ph: [C; NPH] = std::array::from_fn(|i| C::from_polar(1., -TAU * i as f64 / NPH as f64));
    for (k, bank) in ch.obs.iter_mut().enumerate() {
        let scale = median(levels[k.saturating_sub(3)..(k + 4).min(79)].to_vec())
            .clamp(0.12 * floor, 10. * floor);
        for (q, obs) in bank.iter_mut().enumerate() {
            let n = scale * (0.70 + 0.30 * (per[q] / floor).clamp(0.6, 6.));
            let z = s[k][q] / n.sqrt();
            let limiter = 6. / z.norm().max(6.);
            *obs = ph.map(|u| {
                let ll = (2. * 2f64.sqrt() * (z * u).re - 2.) * limiter;
                0.12 + 0.88 * ll.clamp(-20., 12.).exp()
            });
        }
    }
    ch
}

// Normalize by the total power in each symbol so that a single dominant
// tone cannot account for a large fraction of either cross-check.
pub(in crate::decode::experiment::receiver) fn support(
    s: &Spectrum,
    tones: &[i32; 79],
) -> (f64, f64) {
    let noise = variance(s);
    let z: [C; 79] = std::array::from_fn(|k| {
        let q = tones[k] as usize;
        s[k][q] / (s[k].iter().map(|x| x.norm_sqr()).sum::<f64>() + 2. * noise).sqrt()
    });
    let strongest = SYNC_GROUPS
        .map(|k| z[k..k + 7].iter().map(|x| x.norm_sqr()).sum::<f64>())
        .into_iter()
        .fold(0., f64::max);
    let mut pairs = 0.;
    for start in [7, 43] {
        for lag in 1..=2 {
            for k in start + lag..start + 29 {
                pairs += (z[k] * z[k - lag].conj()).re;
            }
        }
    }
    (strongest, pairs)
}

// Cancel one accepted neighbor on a private 200 Hz band copy. Reconstruct
// its tone sequence and fit complex gains in overlapping two-symbol blocks.
pub(super) fn project_neighbor(b: &Band, neighbor: &Hit) -> Band {
    let f = neighbor.row.freq;
    let dt = neighbor.row.dt;
    let tones = &neighbor.row.itone;
    let t0 = ((dt + 0.5) * 200.).round() as usize;
    let rot = C::from_polar(1., TAU * (f - b.center) / 200.);
    let mut u = C::new(1., 0.);
    let mut v = vec![C::default(); 79 * 32];
    for (k, tone) in tones.iter().enumerate() {
        let q = *tone as usize;
        for j in 0..32 {
            v[32 * k + j] = u * basis()[q][j].conj();
            u *= rot;
        }
    }
    let mut z = b.samples.clone();
    let mut sum = vec![C::default(); v.len()];
    let mut w = vec![0.; v.len()];
    let len = 2 * 32;
    for start in (0..v.len()).step_by(len / 2) {
        let end = (start + len).min(v.len());
        let h: C = (start..end)
            .map(|i| v[i].conj() * b.samples[t0 + i])
            .sum::<C>()
            / ((end - start) as f64 + 0.5);
        for i in start..end {
            sum[i] += h;
            w[i] += 1.;
        }
    }
    for i in 0..v.len() {
        z[t0 + i] -= v[i] * sum[i] / w[i];
    }
    Band {
        samples: z,
        center: b.center,
        observed_end: b.observed_end,
    }
}
