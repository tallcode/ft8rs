//! Private comparison of a *proposed* FT8 word to received audio.
//! All the scores reuse the same observation. They never establish separate
//! confirmations. No AP bit, decoded call or truth label enters the fitter.
use crate::decode::{gen_ft8wave::gen_ft8wave, lib_wsjtx_plus::subtractft8::subtract_ft8};
use rustfft::num_complex::Complex64 as C;
use std::{
    f64::consts::{LN_2, TAU},
    sync::OnceLock,
};

const FS: f64 = 12_000.;
const M: usize = 79;
const STRIDE: usize = 30;
const RATE: f64 = FS / STRIDE as f64;
const S: usize = 1920 / STRIDE;
const N: usize = S * M;
const T: f64 = N as f64 / RATE;
const MID: f64 = 3.5 * 6.25;
const PAD: usize = 10; // 25 ms each side
const SEGMENTS: usize = 8;
const DF: f64 = 0.65 / 17.;
const DD: f64 = 1.5 / 8.;

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Fit {
    pub f: f64,
    pub dt: f64,
    pub drift: f64,
    // Unpenalized energy in units of local noise, *including* pilot support.
    // Fixed-position white noise means approximately 1 and 8 respectively.
    // Position search and optimizing extra model parameters raise that floor.
    pub coherent: f64,
    pub parity: f64,
    pub segmented: f64,
    #[cfg(test)]
    pub incoherent: f64,
    // Total scores under separate extensions of the same linear track.
    // Compare to coherent with a complexity penalty. Never sum the scores.
    pub fade: f64,
    pub echo: f64,
    pub nonlinear: f64,
}

fn valid(tones: &[i32; M], f: f64, dt: f64) -> bool {
    (0.0..=5950.).contains(&f)
        && (-15.0..=15.).contains(&dt)
        && tones.iter().all(|t| (0..=7).contains(t))
}

/// Caller owns the scratch buffer and selects only eligible native seeds.
/// The Plus routine takes time from the first PCM sample, not display DT.
pub(super) fn subtract(audio: &mut [f32], tones: &[i32; M], f: f64, dt: f64) {
    if !valid(tones, f, dt) || audio.is_empty() {
        return;
    }
    let mut work: Vec<_> = audio.iter().take(180_000).map(|&v| f64::from(v)).collect();
    subtract_ft8(&mut work, tones, f, dt + 0.5);
    for (out, x) in audio.iter_mut().zip(work) {
        *out = x as f32;
    }
}

fn cis(cycles: f64) -> C {
    C::from_polar(1., TAU * cycles)
}

// Measure the pulse response with the unmodified reference generator.
// One isolated impulse of each of the eight tones fits in a single call.
// A complete tone contributes an integer number of cycles. Up to a common
// phase, each sample therefore depends on the previous/current/next tones.
// Keep the native BT=2 pulse and edge extension, including transient phase.
fn basis() -> &'static [[C; S]] {
    static TABLE: OnceLock<Vec<[C; S]>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut impulses = [0; M];
        for k in 0..8 {
            impulses[4 + 5 * k] = k as i32;
        }
        let (r, q) = gen_ft8wave(&impulses, 0.);
        let response = |tone: usize, relative: usize, i: usize| {
            let center = 4 + 5 * tone;
            let at = ((center + relative - 1) * S + i) * STRIDE + STRIDE / 2;
            C::new(r[at], q[at])
        };
        (0..512)
            .map(|id| {
                std::array::from_fn(|i| {
                    response(id / 64, 2, i)
                        * response(id / 8 % 8, 1, i)
                        * response(id % 8, 0, i)
                        * cis(-MID * (i as f64 + 0.5) / RATE)
                })
            })
            .collect()
    })
}

fn reference(tones: &[i32; M]) -> Vec<C> {
    let table = basis();
    let mut out = Vec::with_capacity(N);
    for k in 0..M {
        let t = |j: usize| tones[j] as usize;
        let id = 64 * t(k.saturating_sub(1)) + 8 * t(k) + t((k + 1).min(M - 1));
        let sign = if k % 2 == 0 { 1. } else { -1. }; // 3.5 center cycles/symbol
        out.extend(table[id].iter().map(|z| *z * sign));
    }
    // Match the native 1/8-symbol raised-cosine edges.
    for i in 0..S / 8 {
        let a = (i as f64 + 0.5) / (S / 8) as f64;
        let gain = 0.5 - 0.5 * (TAU * 0.5 * a).cos();
        out[i] *= gain;
        out[N - 1 - i] *= gain;
    }
    out
}

struct Band {
    x: Vec<C>,
    first: usize,
    end: usize,
    dt: f64,
}

// Integrate 30 complex samples per 400 Hz baseband point. The oscillator
// uses the center of the eight tones, limiting passband droop across FT8.
fn mix(audio: &[f32], f: f64, dt: f64) -> Option<Band> {
    let at = ((dt + 0.5) * FS).round() as isize;
    let base = at - (PAD * STRIDE) as isize;
    let mut x = vec![C::ZERO; N + 2 * PAD];
    let first = ((-base).max(0) as usize).div_ceil(STRIDE);
    let end = x
        .len()
        .min((audio.len() as isize - base).max(0) as usize / STRIDE);
    if end < first + N / 2 {
        return None;
    }
    let freq = f + MID;
    let kernel: [C; STRIDE] = std::array::from_fn(|j| cis(-freq * j as f64 / FS));
    let step = cis(-freq / RATE);
    let mut phase = C::new(1., 0.);
    let start = (base + (first * STRIDE) as isize) as usize;
    for (dst, input) in x[first..end]
        .iter_mut()
        .zip(audio[start..].as_chunks::<STRIDE>().0)
    {
        let mut sum = C::ZERO;
        for (&v, w) in input.iter().zip(&kernel) {
            sum += *w * f64::from(v);
        }
        *dst = sum * phase;
        if !dst.re.is_finite() || !dst.im.is_finite() {
            return None;
        }
        phase *= step;
    }
    // Four guard bins on either side, away from the eight payload tones.
    // These are half-integer bins because the LO is 3.5 tone steps up.
    static GUARDS: OnceLock<[[C; S]; 8]> = OnceLock::new();
    let guards = GUARDS.get_or_init(|| {
        [8.5, 10.5, 12.5, 14.5, -8.5, -10.5, -12.5, -14.5]
            .map(|bin| std::array::from_fn(|i| cis(-bin * i as f64 / S as f64)))
    });
    let mut noise = Vec::with_capacity(M * guards.len());
    for k in 0..M {
        let lo = PAD + k * S;
        if lo < first || lo + S > end {
            continue;
        }
        for w in guards {
            let sum = x[lo..lo + S].iter().zip(w).map(|(a, b)| *a * *b).sum::<C>();
            noise.push(sum.norm_sqr());
        }
    }
    let mid = noise.len() / 2;
    let power = *noise.select_nth_unstable_by(mid, f64::total_cmp).1 / LN_2;
    if !power.is_finite() || power <= f64::MIN_POSITIVE {
        return None;
    }
    let scale = power.sqrt().recip();
    for z in &mut x[first..end] {
        *z *= scale;
    }
    Some(Band {
        x,
        first,
        end,
        dt: at as f64 / FS - 0.5,
    })
}

// The drift argument is end minus start in Hz. Instantaneous frequency is
// f + drift*t/T with t relative to the middle of the 12.64 s frame.
fn phase(t: f64, df: f64, drift: f64) -> C {
    cis(-t * (df + 0.5 * drift * t / T))
}

fn time(i: usize) -> f64 {
    (i as f64 + 0.5) / RATE - T / 2.
}

fn sym_time(k: usize) -> f64 {
    (k as f64 + 0.5) * 0.16 - T / 2.
}

struct Rotation {
    df: f64,
    dd: f64,
    turns: [C; M],
}

impl Rotation {
    fn new(df: f64, dd: f64) -> Self {
        Self {
            df,
            dd,
            turns: std::array::from_fn(|i| phase(sym_time(i), df, dd)),
        }
    }
}

fn grid() -> &'static [Rotation] {
    static CACHE: OnceLock<Vec<Rotation>> = OnceLock::new();
    CACHE.get_or_init(|| {
        (-17..=17)
            .flat_map(|i| (-8..=8).map(move |j| Rotation::new(DF * i as f64, DD * j as f64)))
            .collect()
    })
}

struct Projection {
    z: [C; M],
    weights: [f64; M],
    inv_segment: [f64; SEGMENTS],
    energy: f64,
}

fn overlap(b: &Band, shift: usize) -> std::ops::Range<usize> {
    b.first.saturating_sub(shift)..b.end.saturating_sub(shift).min(N)
}

// Project per symbol at an exact carrier, retaining fractional-frame weights.
fn project(b: &Band, shift: usize, matched: &[C]) -> Projection {
    let mut z = [C::ZERO; M];
    let mut weights = [0.; M];
    for j in overlap(b, shift) {
        let u = matched[j];
        z[j / S] += b.x[j + shift] * u;
        weights[j / S] += u.norm_sqr() / S as f64;
    }
    let mut segments = [0.0_f64; SEGMENTS];
    for (k, e) in weights.iter().enumerate() {
        segments[k / 10] += *e;
    }
    Projection {
        z,
        weights,
        inv_segment: segments.map(|e| if e > 0. { e.recip() } else { 0. }),
        energy: segments.iter().sum(),
    }
}

// Approximate *residual* phase at the center of each short symbol only in
// the grid search. Recompute the winning linear track on the 400 Hz samples.
fn scores(p: &Projection, rot: &[C; M]) -> (f64, f64) {
    let mut all = C::ZERO;
    let mut segmented = 0.;
    for ((symbols, oscillators), inv) in p.z.chunks(10).zip(rot.chunks(10)).zip(p.inv_segment) {
        let mut sum = C::ZERO;
        for (&z, &w) in symbols.iter().zip(oscillators) {
            sum += z * w;
        }
        segmented += sum.norm_sqr() * inv;
        all += sum;
    }
    (all.norm_sqr() / p.energy, segmented)
}

fn objective(p: &Projection, turns: &[C; M]) -> f64 {
    let (coherent, segmented) = scores(p, turns);
    coherent.max(segmented - 12.)
}

// One real sinusoidal gain multiplying the carrier. Remove the constant
// term and solve the 2x2 weighted least squares problem on the in-phase axis.
fn fading(p: &Projection, coherent: f64) -> f64 {
    let z = p.z.iter().copied().sum::<C>();
    if z.norm_sqr() < 1e-20 {
        return coherent;
    }
    let direction = z.conj() / z.norm();
    let mut best = coherent;
    for cycles in [1., 2., 3., 4., 6., 8., 12., 16., 20.] {
        let mut c = 0.;
        let mut s = 0.;
        let (mut cc, mut ss, mut cross) = (0., 0., 0.);
        let (mut rc, mut rs) = (0., 0.);
        for k in 0..M {
            let v = cis(cycles * k as f64 / M as f64);
            let e = p.weights[k];
            let r = (p.z[k] * direction).re - z.norm() * e / p.energy;
            c += v.re * e;
            s += v.im * e;
            cc += v.re * v.re * e;
            ss += v.im * v.im * e;
            cross += v.re * v.im * e;
            rc += r * v.re;
            rs += r * v.im;
        }
        cc -= c * c / p.energy;
        ss -= s * s / p.energy;
        cross -= c * s / p.energy;
        let det = cc * ss - cross * cross;
        if det > 1e-8 {
            best = best.max(coherent + (ss * rc * rc + cc * rs * rs - 2. * cross * rc * rs) / det);
        }
    }
    best
}

// Add a delayed copy of this same GFSK waveform with its own complex gain.
// The stronger component can arrive later, hence both signs of delay.
// Orthogonalize before projecting so a duplicate path cannot rescore the
// direct ray. At 400 Hz the tested delays are 2.5, 5, 10, 15 and 20 ms.
fn echo(b: &Band, shift: usize, matched: &[C], p: &Projection, coherent: f64) -> f64 {
    let z = p.z.iter().copied().sum::<C>();
    let mut best = coherent;
    for lag in [-8isize, -6, -4, -2, -1, 1, 2, 4, 6, 8] {
        let mut corr = C::ZERO;
        let mut cross = C::ZERO;
        let mut energy = 0.;
        let range = overlap(b, shift);
        let lo = range.start.max(lag.max(0) as usize);
        let end = range.end.min((N as isize + lag) as usize);
        for i in lo..end {
            let v = matched[(i as isize - lag) as usize];
            corr += b.x[shift + i] * v;
            cross += v * matched[i].conj();
            energy += v.norm_sqr();
        }
        cross /= S as f64;
        let residual = energy / S as f64 - cross.norm_sqr() / p.energy;
        if residual > 0.005 * p.energy {
            best = best.max(coherent + (corr - z * cross / p.energy).norm_sqr() / residual);
        }
    }
    best
}

// Quadratic residual instantaneous frequency, zero mean over the frame.
// Its integral is cubic. Use symbol centers for the extra residual phase
// only, and permit a small intercept adjustment on this track.
fn curved(p: &Projection, coherent: f64) -> f64 {
    let mut best = coherent;
    for j in -10..=10 {
        let curve = 0.04 * j as f64;
        for i in -2..=2 {
            let freq = 0.02 * i as f64;
            let mut dot = C::ZERO;
            for (k, &z) in p.z.iter().enumerate() {
                let t = sym_time(k);
                dot += z * cis(-t * (freq + curve * ((2. * t / T).powi(2) - 1.) / 3.));
            }
            best = best.max(dot.norm_sqr() / p.energy);
        }
    }
    best
}

fn matched_filter(wave: &[C], df: f64, drift: f64) -> Vec<C> {
    wave.iter()
        .enumerate()
        .map(|(i, u)| u.conj() * phase(time(i), df, drift))
        .collect()
}

/// f is the tone-zero frequency at mid-frame, DT is relative to +0.5 s,
/// and drift is the total frequency change in Hz, not Hz/s. Return the
/// best linear track and three alternative channel scores on that track.
pub(super) fn fit(audio: &[f32], tones: &[i32; M], f: f64, dt: f64, drift: f64) -> Fit {
    if !valid(tones, f, dt) || !drift.is_finite() {
        return Fit::default();
    }
    let Some(b) = mix(audio, f, dt) else {
        return Fit {
            f,
            dt,
            drift,
            ..Fit::default()
        };
    };
    let wave = reference(tones);
    let filter = matched_filter(&wave, 0., drift);
    let mut best = f64::NEG_INFINITY;
    let mut chosen = (PAD, 0., 0.);
    let coarse = grid();
    for shift in 0..=2 * PAD {
        let p = project(&b, shift, &filter);
        for r in coarse {
            let value = objective(&p, &r.turns);
            if value > best {
                best = value;
                chosen = (shift, r.df, r.dd);
            }
        }
    }
    let (shift, df, dd) = chosen;
    let adjusted = matched_filter(&wave, df, drift + dd);
    let p = project(&b, shift, &adjusted);
    let mut value = f64::NEG_INFINITY;
    let mut corr = (0., 0.);
    for i in -4..=4 {
        for j in -4..=4 {
            let r = Rotation::new(DF * i as f64 / 4., DD * j as f64 / 4.);
            if (df + r.df).abs() > 0.650001 || (dd + r.dd).abs() > 1.500001 {
                continue;
            }
            let score = objective(&p, &r.turns);
            if score > value {
                value = score;
                corr = (r.df, r.dd);
            }
        }
    }
    let df = df + corr.0;
    let drift = drift + dd + corr.1;
    let matched = matched_filter(&wave, df, drift);
    let p = project(&b, shift, &matched);
    let (coherent, segmented) = scores(&p, &[C::new(1., 0.); M]);
    #[cfg(test)]
    let incoherent =
        p.z.iter()
            .zip(p.weights)
            .filter(|(_, e)| *e > 1e-8)
            .map(|(z, e)| z.norm_sqr() / e)
            .sum();
    // Out-of-prefix coherent support. These 29 symbols include the CRC
    // tail and LDPC parity, never any call or Costas tone. Scale by their
    // actual energy to resist a single strong coincident symbol.
    let train = p.z[..43].iter().chain(p.z[72..].iter()).sum::<C>();
    let data = &p.z[43..72];
    let tail = data.iter().sum::<C>();
    let parity = (tail * train.conj()).re
        / (train.norm() * f64::sqrt(0.5 * data.iter().map(C::norm_sqr).sum::<f64>())).max(1e-16);
    Fit {
        parity,
        f: f + df,
        dt: b.dt + (shift as f64 - PAD as f64) / RATE,
        drift,
        coherent,
        segmented,
        #[cfg(test)]
        incoherent,
        fade: fading(&p, coherent),
        echo: echo(&b, shift, &matched, &p, coherent),
        nonlinear: curved(&p, coherent),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::{genft8::get_ft8_tones_from_77bits, packjt77::pack77};

    fn tones() -> [i32; M] {
        get_ft8_tones_from_77bits(&pack77("K1ABC W9XYZ -14"))
    }

    #[test]
    fn dx_wave_matches_native_phase_including_all_transitions() {
        let t = tones();
        let sparse = reference(&t);
        let (r, q) = gen_ft8wave(&t, 0.);
        let mut dot = C::ZERO;
        let mut e = 0.;
        let mut norm = 0.;
        for (i, z) in sparse.iter().enumerate() {
            let j = i * STRIDE + STRIDE / 2;
            let native = C::new(r[j], q[j]) * cis(-MID * j as f64 / FS);
            dot += z.conj() * native;
            e += z.norm_sqr();
            norm += native.norm_sqr();
        }
        // Quantized native phase tables permit tiny differences. The common
        // phase is arbitrary and is always fitted on the received signal.
        let normalized = dot.norm_sqr() / (e * norm);
        assert!(normalized > 0.99999, "{normalized}");
    }

    #[test]
    fn dx_wave_refines_the_midpoint_frequency_timing_and_total_drift() {
        let t = tones();
        let mut x = vec![0f32; 180_000];
        let (r, q) = gen_ft8wave(&t, 1210.31);
        let mut seed = 91872u32;
        for v in &mut x {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            *v = (seed as f64 / u32::MAX as f64 - 0.5) as f32 * 0.4;
        }
        for (j, (&a, &b)) in r.iter().zip(&q).enumerate() {
            let s = j as f64 / FS - T / 2.;
            let u = cis(0.85 * s * s / (2. * T));
            x[6150 + j] += (a * u.re - b * u.im) as f32;
        }
        let good = fit(&x, &t, 1210., 0., 0.);
        assert!((good.f - 1210.31).abs() < 0.025, "{good:?}");
        assert!((good.dt - 0.0125).abs() < 0.004, "{good:?}");
        assert!((good.drift - 0.85).abs() < 0.08, "{good:?}");
        assert!(good.coherent > 1000.);
        assert!(good.segmented + 1e-6 >= good.coherent);
        assert!(good.incoherent + 1e-6 >= good.segmented);
        assert!(good.fade >= good.coherent);
        assert!(good.echo >= good.coherent);
        assert!(good.nonlinear >= good.coherent);
        let mut wrong = t;
        for j in (7..36).chain(43..72) {
            wrong[j] = (wrong[j] + 3) % 8;
        }
        let rival = fit(&x, &wrong, 1210., 0., 0.);
        assert!(good.coherent > 3. * rival.coherent);
    }

    #[test]
    fn dx_wave_extra_channel_scores_fit_their_own_known_distortion() {
        // Test each model on a fixed, known track, without optimizing
        // carrier position first. No independence is inferred across fits.
        let wave = reference(&tones());
        let matched = matched_filter(&wave, 0., 0.);
        let mut band = Band {
            x: wave.clone(),
            first: 0,
            end: N,
            dt: 0.,
        };
        let total = |p: &Projection| p.z.iter().copied().sum::<C>().norm_sqr() / p.energy;
        for (i, y) in band.x.iter_mut().enumerate() {
            *y = wave[i] * (1. + 0.8 * cis(3. * (i / S) as f64 / M as f64).re);
        }
        let p = project(&band, 0, &matched);
        assert!(fading(&p, total(&p)) > 1.2 * total(&p));
        for (i, y) in band.x.iter_mut().enumerate() {
            let t = sym_time(i / S);
            *y = wave[i] * cis(0.24 * t * ((2. * t / T).powi(2) - 1.) / 3.);
        }
        let p = project(&band, 0, &matched);
        assert!(curved(&p, total(&p)) > 1.2 * total(&p));
        for (i, y) in band.x.iter_mut().enumerate() {
            *y = wave[i]
                + if i >= 8 {
                    C::new(0., 0.7) * wave[i - 8]
                } else {
                    C::ZERO
                };
        }
        let p = project(&band, 0, &matched);
        assert!(echo(&band, 0, &matched, &p, total(&p)) > 1.1 * total(&p));
    }

    #[test]
    fn dx_wave_empty_input_and_subtraction_on_private_copy() {
        let t = tones();
        assert_eq!(fit(&[], &t, 1000., 0., 0.).coherent, 0.);
        let mut x = vec![0.; 180_000];
        assert_eq!(fit(&x, &t, 1000., 0., 0.).coherent, 0.);
        let (r, _) = gen_ft8wave(&t, 1000.);
        for (v, a) in x[7500..].iter_mut().zip(r) {
            *v = a as f32;
        }
        let mut residual = x.clone();
        subtract(&mut residual, &t, 1000., 0.125);
        let power = |y: &[f32]| y.iter().map(|a| a * a).sum::<f32>();
        assert!(power(&residual) < 0.01 * power(&x));
    }
}
