//! Isolated complete-frame receiver for a stable signal over a flat floor.
//! This is the strict admission arm of the floor/frame study. In particular,
//! a legacy waveform-fit pass never bypasses the guards below. Only the raw
//! slot, its subbands and blind coarse search are inputs. No AP or subtraction.
use super::*;
use std::f64::consts::LN_2;

const SEEDS: usize = 8;
const PHASES: [f64; 5] = [0.0, -0.15, 0.15, -0.30, 0.30];
// Two integer-time hypotheses × three phases, six ranked fractional-time
// hypotheses and three code-feedback iterations at each of two noise scales.
const FEC_LIMIT: usize = SEEDS * (2 * 3 + 6 + 3 * 2);
const PILOT_BLOCKS: [usize; 3] = [0, 36, 72];
const STEPS: usize = 77;
type Triple = [C; 512];

struct Floor {
    power: f64,
    peak: f64,
    ratio: f64,
}

impl Floor {
    fn flat(&self) -> bool {
        self.power.is_finite() && self.peak < 28.0 && self.ratio < 1.35
    }
}

/// The periodogram of a shifted 200 Hz subband equals the corresponding
/// bins of the 15 s FFT after the normalization in Band::from_fft.
struct Periodogram {
    power: Vec<f64>,
}

impl Periodogram {
    fn new(fft: &[C]) -> Self {
        let power: Vec<_> = fft[..90_000]
            .iter()
            .map(|v| v.norm_sqr() * (3000.0 / 180_000.0f64.powi(2)))
            .collect();
        Self { power }
    }

    fn floor(&self, f: f64) -> Floor {
        let c = ((f + 22.0) * 15.0).round() as usize;
        // Sum locally so a very strong line below this band cannot
        // destroy the precision of the noise estimate by cancellation.
        let left: f64 = self.power[c - 1425..=c - 675].iter().rev().sum();
        let right: f64 = self.power[c + 675..=c + 1425].iter().sum();
        let power = ((left + right) / 1502.0).max(1e-12);
        let max = self.power[c - 1425..=c + 1425]
            .iter()
            .copied()
            .fold(0., f64::max);
        Floor {
            power,
            peak: max / power,
            ratio: left.max(right) / left.min(right).max(1e-12),
        }
    }

    // All raw coordinates refined from this seed stay within 4 Hz of it.
    // Reject only if even the lowest possible peak (common central bins)
    // exceeds 28 times the highest possible floor (union of side windows).
    fn possible(&self, f: f64) -> bool {
        let c = ((f + 22.0) * 15.0).round() as usize;
        let left: f64 = self.power[c - 1485..=c - 615].iter().sum();
        let right: f64 = self.power[c + 615..=c + 1485].iter().sum();
        let upper = ((left + right) / 1502.0).max(1e-12);
        self.power[c - 1365..=c + 1365]
            .iter()
            .all(|&p| p <= 28.01 * upper)
    }
}

// Each 3-tone window has a zero on either side. After a full symbol the
// nominal phase advances by an integer number of cycles, so separated
// windows can share a generator call. Always use the native reference.
const PAD: usize = 32;
struct References(Vec<Vec<C>>);

fn references() -> &'static References {
    static TABLE: OnceLock<References> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table = Vec::with_capacity(512);
        for start in (0..512).step_by(18) {
            let mut tones = [0; 79];
            tones[0] = 3;
            let count = (512 - start).min(18);
            for i in 0..count {
                let p = (start + i) as i32;
                tones[4 * i + 4..4 * i + 7].copy_from_slice(&[p / 64, p / 8 % 8, p % 8]);
            }
            let (re, im) = crate::decode::gen_ft8wave::gen_ft8wave(&tones, 0.);
            for i in 0..count {
                let at = (4 * i + 5) * 1920;
                table.push(
                    (at - PAD..=at + 1920 + PAD)
                        .map(|k| C::new(re[k], im[k]))
                        .collect(),
                );
            }
        }
        References(table)
    })
}

impl References {
    #[inline]
    fn at(&self, triple: usize, n: usize, fraction: f64) -> C {
        let pos = (PAD + n * 60) as f64 - fraction * FS;
        let i = pos.floor() as usize;
        let off = pos - i as f64;
        let table = &self.0[triple];
        table[i] * (1.0 - off) + table[i + 1] * off
    }
}

fn anchor(dt: f64, end: usize) -> Option<(usize, f64)> {
    let n = ((dt + 0.5) * 200.0).round();
    (n >= 0.0 && n + (79 * 32) as f64 <= end as f64).then_some((n as usize, dt + 0.5 - n / 200.0))
}

fn pilot_pattern(k: usize) -> usize {
    64 * COSTAS[k - 1] + 8 * COSTAS[k] + COSTAS[k + 1]
}

fn pilot_osc(band: &Band, f: f64) -> [C; 480] {
    std::array::from_fn(|j| {
        let k = PILOT_BLOCKS[j / 160] + j % 160 / 32 + 1;
        let t = (k * 32 + j % 32) as f64 / 200.;
        C::from_polar(1., -TAU * (f - band.center) * t)
    })
}

// Only the five interior symbols of each synchronization sequence are
// known to have known neighbors. Exclude all other symbols from the fit.
fn gain(band: &Band, dt: f64, osc: &[C; 480], integer: bool) -> Option<C> {
    let (start, fraction) = anchor(dt, band.observed_end)?;
    let refs = references();
    let mut z = C::default();
    let mut power = 0.0;
    for (i, base) in PILOT_BLOCKS.into_iter().enumerate() {
        for k in 1..6 {
            for n in 0..32 {
                let v = refs.at(pilot_pattern(k), n, if integer { 0. } else { fraction });
                let y = band.samples[start + 32 * (base + k) + n] * osc[i * 160 + (k - 1) * 32 + n];
                z += y * v.conj();
                power += v.norm_sqr();
            }
        }
    }
    Some(z / if integer { 480. } else { power })
}

fn positions(band: &Band, seed: &Candidate, integer: bool) -> Vec<Candidate> {
    let rough = refine(band, seed);
    let mut peaks = refine_coherent(band, &rough[0]);
    if integer {
        peaks.truncate(2);
    } else {
        peaks.truncate(1);
        peaks.extend(refine_coherent(band, seed).into_iter().take(1));
    }
    let mut grid = Vec::new();
    let mut chosen: Vec<Candidate> = Vec::new();
    let (alias_limit, df_limit, step, dt_limit, time_step) = if integer {
        (0, 8, 0.0025, 1, 0.005)
    } else {
        (2, 4, 0.005, 6, 0.001)
    };
    for peak in peaks {
        for alias in -alias_limit..=alias_limit {
            for df in -df_limit..=df_limit {
                let f = peak.f + alias as f64 / 5.76 + df as f64 * step;
                let osc = pilot_osc(band, f);
                for t in -dt_limit..=dt_limit {
                    let dt = peak.dt + t as f64 * time_step;
                    if let Some(h) = gain(band, dt, &osc, integer) {
                        grid.push(Candidate {
                            f,
                            dt,
                            band: seed.band,
                            score: h.norm_sqr(),
                        });
                    }
                }
            }
        }
        if integer {
            grid.sort_by(|a, b| b.score.total_cmp(&a.score));
            chosen.extend(grid.drain(..).take(1));
        }
    }
    grid.sort_by(|a, b| b.score.total_cmp(&a.score));
    for c in grid {
        if !chosen.iter().any(|p| (p.f - c.f).abs() < 0.05) {
            chosen.push(c);
            if chosen.len() == 6 {
                break;
            }
        }
    }
    chosen
}

fn allowed(k: usize, q: usize) -> bool {
    let i = k % 36;
    i >= 7 || q == COSTAS[i]
}

struct Kernel {
    f: f64,
    dt: f64,
    h: C,
    noise: f64,
    corr: Vec<Triple>,
}

fn kernel(band: &Band, f: f64, dt: f64, integer: bool) -> Option<Kernel> {
    let (start, fraction) = anchor(dt, band.observed_end)?;
    let h = gain(band, dt, &pilot_osc(band, f), integer)?;
    let noise = variance(&band.spectra(f, start as f64 / 200. - 0.5, 0.)) / 32.;
    let refs = references();
    let templates: Vec<[C; 32]> = (0..512)
        .map(|p| std::array::from_fn(|n| refs.at(p, n, if integer { 0. } else { fraction }).conj()))
        .collect();
    let corr = (1..=STEPS)
        .map(|k| {
            let y: [C; 32] = std::array::from_fn(|n| {
                let t = (k * 32 + n) as f64 / 200.;
                band.samples[start + k * 32 + n] * C::from_polar(1., -TAU * (f - band.center) * t)
            });
            std::array::from_fn(|p| {
                if allowed(k - 1, p / 64) && allowed(k, p / 8 % 8) && allowed(k + 1, p % 8) {
                    y.iter().zip(&templates[p]).map(|(u, v)| *u * *v).sum()
                } else {
                    C::default()
                }
            })
        })
        .collect();
    Some(Kernel {
        f,
        dt,
        h,
        noise,
        corr,
    })
}

// Scaled forward/backward BCJR. State (a,b) is the pair of preceding and
// current tones. Each edge consumes the prior of b exactly once. Normalizing
// every step avoids overflow while preserving the log normalizer for scoring.
fn trellis(k: &Kernel, h: C, noise: f64, prior: Option<&[f64]>) -> Option<(f64, Vec<f64>)> {
    let mut alpha = vec![[0.; 64]; STEPS + 1];
    alpha[0][8 * COSTAS[0] + COSTAS[1]] = 1.;
    let mut edges = Vec::with_capacity(if prior.is_some() { STEPS } else { 0 });
    let mut evidence = 0.;
    for (step, z) in k.corr.iter().enumerate() {
        let at = step + 1;
        let mut soft = [0.; 8];
        if let (Some(pr), Some(ix)) = (prior, field::data_index(at)) {
            for (word, &tone) in GRAY.iter().enumerate() {
                for bit in 0..3 {
                    if word & (4 >> bit) != 0 {
                        soft[tone] += pr[ix + bit];
                    }
                }
            }
        }
        let mut weights: [f64; 512] = std::array::from_fn(|p| {
            if allowed(at - 1, p / 64) && allowed(at, p / 8 % 8) && allowed(at + 1, p % 8) {
                2. * (z[p] * h.conj()).re / noise + soft[p / 8 % 8]
            } else {
                f64::NEG_INFINITY
            }
        });
        let max = weights.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let mut next = [0.; 64];
        for (p, w) in weights.iter_mut().enumerate() {
            *w = (*w - max).exp();
            next[p % 64] += alpha[step][p / 8] * *w;
        }
        let norm: f64 = next.iter().sum();
        if !(norm > 0.0 && norm.is_finite()) {
            return None;
        }
        alpha[step + 1] = next.map(|x| x / norm);
        evidence += max + norm.ln();
        if prior.is_some() {
            edges.push(weights);
        }
    }
    evidence -= STEPS as f64 * 32.0 * h.norm_sqr() / noise + 58.0 * 8.0f64.ln();
    let mut llr = Vec::new();
    if let Some(pr) = prior {
        llr.resize(174, 0.);
        let mut beta = [1.; 64];
        for step in (0..STEPS).rev() {
            let mut prev = [0.0; 64];
            let mut tones = [0.; 8];
            for (p, &w) in edges[step].iter().enumerate() {
                prev[p / 8] += w * beta[p % 64];
            }
            let norm: f64 = prev.iter().sum();
            if !(norm > 0.0 && norm.is_finite()) {
                return None;
            }
            if let Some(ix) = field::data_index(step + 1) {
                for (state, &v) in prev.iter().enumerate() {
                    tones[state % 8] += v * alpha[step][state];
                }
                for bit in 0..3 {
                    let mut sums = [0.; 2];
                    for (word, &tone) in GRAY.iter().enumerate() {
                        sums[word >> (2 - bit) & 1] += tones[tone];
                    }
                    if sums[0] + sums[1] <= 0.0 {
                        return None;
                    }
                    llr[ix + bit] = (sums[1].ln() - sums[0].ln() - pr[ix + bit]).clamp(-24., 24.);
                }
            }
            beta = prev.map(|x| x / norm);
        }
    }
    Some((evidence, llr))
}

// Joint ranking keeps the same legacy priority. A coarse time outside the
// observable slot by more than the entire ±91 ms refinement interval cannot
// yield a frame. Only these vacant slots may take a new full-frame seed.
fn reachable(dt: f64, end: usize) -> bool {
    let sample = (dt + 0.5) * 200.;
    (sample + 20.).ceil() >= 0. && (sample - 20.).floor() + (79 * 32) as f64 <= end as f64
}

fn complete_seeds(
    bands: &[Band],
    range: std::ops::RangeInclusive<f64>,
    deadline: Instant,
) -> Vec<Candidate> {
    let fft = FftPlanner::<f64>::new().plan_fft_forward(64);
    let mut scratch = vec![C::default(); fft.get_inplace_scratch_len()];
    let mut ranked = Vec::new();
    for (bi, band) in bands.iter().enumerate() {
        if Instant::now() >= deadline {
            return Vec::new();
        }
        let mut powers = vec![[0.; 64]; 372];
        for (step, row) in powers.iter_mut().enumerate() {
            let mut z = [C::default(); 64];
            if step * 8 + 32 > band.observed_end {
                continue;
            }
            z[..32].copy_from_slice(&band.samples[step * 8..step * 8 + 32]);
            fft.process_with_scratch(&mut z, &mut scratch);
            *row = z.map(|v| v.norm_sqr());
        }
        let levels: [f64; 64] =
            std::array::from_fn(|q| median(powers.iter().map(|r| r[q]).collect()));
        let floor = median(levels.to_vec()) * 0.6;
        for row in &mut powers {
            for (p, &level) in row.iter_mut().zip(&levels) {
                *p /= level.max(floor).max(1e-15);
            }
        }
        for fq in -16..=16 {
            let f = band.center + fq as f64 * 3.125;
            if !range.contains(&f) {
                continue;
            }
            let bins: [usize; 8] = std::array::from_fn(|q| (64 + fq + 2 * q as i32) as usize % 64);
            let mut peaks = Vec::new();
            for lag in 0..=(band.observed_end - 79 * 32) / 8 {
                let mut good = 0.;
                let mut off: f64 = 0.;
                for base in PILOT_BLOCKS {
                    for (k, &tone) in COSTAS.iter().enumerate() {
                        let p = &powers[lag + 4 * (base + k)];
                        good += p[bins[tone]];
                        for (q, &bin) in bins.iter().enumerate() {
                            if q != tone {
                                off += p[bin];
                            }
                        }
                    }
                }
                let score = 7. * good / off.max(1e-15);
                if score > 1.5 {
                    peaks.push((score, lag, good));
                }
            }
            peaks.sort_by(|a, b| b.0.total_cmp(&a.0));
            let mut first = None;
            for (_, lag, good) in peaks {
                if first.is_some_and(|old| lag.abs_diff(old) < 3) {
                    continue;
                }
                let mut data = 0.;
                for k in (7..36).chain(43..72) {
                    let values = bins.map(|b| (2. / 3.) * powers[lag + 4 * k][b] / (1. / LN_2));
                    data += lse(&values) - 8.0f64.ln() - 3.0f64.ln();
                }
                let score = (2. / 3.) * LN_2 * good - 21. * 3.0f64.ln() + data;
                let c = Candidate {
                    f,
                    dt: lag as f64 * 0.04 - 0.5,
                    band: bi,
                    score,
                };
                ranked.push((c, data));
                if first.replace(lag).is_some() {
                    break;
                }
            }
        }
    }
    ranked.sort_by(|a, b| b.0.score.total_cmp(&a.0.score));
    let mut chosen: Vec<Candidate> = Vec::new();
    let mut screened = Vec::new();
    for (c, data) in ranked {
        if chosen
            .iter()
            .any(|prev| (prev.f - c.f).abs() < 4. && (prev.dt - c.dt).abs() < 0.08)
        {
            continue;
        }
        let band = &bands[c.band];
        let mut best = c.clone();
        best.score = f64::NEG_INFINITY;
        for df in -6..=6 {
            let f = c.f + df as f64 * 0.5;
            let osc = band.sync_oscillators(f);
            for t in -2..=2 {
                let dt = c.dt + t as f64 * 0.02;
                let Some((start, _)) = anchor(dt, band.observed_end) else {
                    continue;
                };
                let mut sums = [C::default(); 3];
                let mut energy: f64 = 0.;
                let refs = references();
                for (g, base) in PILOT_BLOCKS.into_iter().enumerate() {
                    for k in 1..6 {
                        for (n, &rotation) in osc[g * 7 + k].iter().enumerate() {
                            let y = band.samples[start + (base + k) * 32 + n];
                            sums[g] += y * refs.at(pilot_pattern(k), n, 0.).conj() * rotation;
                            energy += y.norm_sqr();
                        }
                    }
                }
                let score =
                    3. * (sums.iter().map(C::norm_sqr).sum::<f64>() / energy.max(1e-15)) + data;
                if score > best.score {
                    best = Candidate {
                        f,
                        dt,
                        score,
                        band: c.band,
                    };
                }
            }
        }
        chosen.push(c);
        screened.push(best);
        if chosen.len() == 16 {
            break;
        }
    }
    screened.sort_by(|a, b| b.score.total_cmp(&a.score));
    screened
}

struct Receiver<'a> {
    audio: &'a [f64],
    fft: &'a [C],
    spectrum: Periodogram,
    deadline: Instant,
    calls: usize,
    tentative: Vec<Row>,
    accepted: Vec<Row>,
    emit: &'a mut dyn FnMut(Row, f64),
}

impl Receiver<'_> {
    fn done(&self) -> bool {
        self.calls >= FEC_LIMIT || Instant::now() >= self.deadline
    }

    // A 77-bit payload is compared to both uniform unknown symbols and
    // noise on data symbols alone. Neither comparison uses code feedback.
    fn assess(&self, row: &Row) -> Option<(Row, f64)> {
        let tones = row.tones?;
        let floor = self.spectrum.floor(row.f);
        if !floor.flat() {
            return None;
        }
        let fit = fit_message(self.audio, row, self.deadline)?;
        let band = Band::from_fft(self.fft, row.f + 22., self.audio.len());
        let k = kernel(&band, fit.f, fit.dt, false)?;
        let ratio = k.noise / floor.power;
        let wide = fit.score * ratio;
        let pilot = 480. * k.h.norm_sqr() / floor.power;
        if !(ratio < 1.60
            && pilot >= 12.
            && wide >= 115.
            && fit.data_score * ratio >= 78.
            && fit.minimum_block * ratio >= 7.)
        {
            return None;
        }

        let mut a = 0.;
        let mut p = 0.;
        let mut pilots = [C::default(); 3];
        for (step, z) in k.corr.iter().enumerate() {
            let ix = 64 * tones[step] + 8 * tones[step + 1] + tones[step + 2];
            let value = z[ix as usize];
            let term = (2. * (value * k.h.conj()).re - 32. * k.h.norm_sqr()) / floor.power;
            a += term;
            let at = step + 1;
            if (1..=5).contains(&(at % 36)) {
                pilots[at / 36] += value;
                p += term;
            }
        }
        let scatter: f64 = pilots
            .iter()
            .map(|z| (*z - 160. * k.h).norm_sqr() / (160. * floor.power))
            .sum();
        let (b, _) = trellis(&k, k.h, floor.power, None)?;
        let info = (a - b) / LN_2 - 77.;
        let data = (a - p) / LN_2 - 77.;
        if !(scatter <= 12. && (14.0..=97.0001).contains(&info) && data >= 14.) {
            return None;
        }
        let fitted = Row {
            f: fit.f,
            dt: fit.dt,
            ..row.clone()
        };
        Some((fitted, wide))
    }

    fn attempt(&mut self, k: &Kernel, llr: &[f64], method: &str) -> bool {
        if self.done() {
            return false;
        }
        self.calls += 1;
        let Some((msg, tones)) = decode_with_tones(llr) else {
            return false;
        };
        let row = Row {
            msg,
            f: k.f,
            dt: k.dt,
            tones: Some(tones),
            method: method.into(),
        };
        if self.tentative.iter().any(|old| row_identity(old, &row)) {
            return false;
        }
        let result = self.assess(&row);
        self.tentative.push(row);
        let Some((row, score)) = result else {
            return false;
        };
        if self
            .accepted
            .iter()
            .any(|old| (old.f - row.f).abs() < 5. && (old.dt - row.dt).abs() < 0.3)
        {
            return false;
        }
        if Instant::now() >= self.deadline {
            return false;
        }
        self.accepted.push(row.clone());
        (self.emit)(row, score);
        true
    }

    fn search(&mut self, band: &Band, c: &Candidate, integer: bool) {
        if !self.spectrum.possible(c.f) || self.done() {
            return;
        }
        let mut kernels = Vec::new();
        let mut ranked = Vec::new();
        let positions = positions(band, c, integer);
        // Fractional hypotheses compete for six ranks before the floor
        // gate. Skip ranking only if none of them can pass it.
        if !integer && !positions.iter().any(|p| self.spectrum.floor(p.f).flat()) {
            return;
        }
        for p in positions {
            if self.done() {
                return;
            }
            if integer && !self.spectrum.floor(p.f).flat() {
                continue;
            }
            let Some(k) = kernel(band, p.f, p.dt, integer) else {
                continue;
            };
            if integer {
                for phase in [0., -0.25, 0.25] {
                    let h = k.h * C::from_polar(1., phase);
                    if let Some((_, llr)) = trellis(&k, h, k.noise, Some(&[0.; 174])) {
                        if self.attempt(&k, &llr, "floor-stable") {
                            return;
                        }
                    }
                }
            } else {
                for phase in PHASES {
                    let h = k.h * C::from_polar(1., phase);
                    if let Some((score, _)) = trellis(&k, h, k.noise, None) {
                        ranked.push((score, kernels.len(), h));
                    }
                }
                kernels.push(k);
            }
        }
        ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
        for (ordinal, &(_, index, h)) in ranked.iter().take(6).enumerate() {
            let k = &kernels[index];
            let floor = self.spectrum.floor(k.f);
            if self.done() {
                return;
            }
            if !floor.flat() {
                continue;
            }
            let Some((_, llr)) = trellis(k, h, k.noise, Some(&[0.; 174])) else {
                continue;
            };
            if self.attempt(k, &llr, "floor-joint") {
                return;
            }
            if ordinal != 0 {
                continue;
            }
            // Only the best fit gets feedback. Reinitialize at each noise
            // scale and keep frequency, phase and timing fixed throughout.
            for (noise, method) in [(k.noise, "floor-feedback"), (floor.power, "floor-guard")] {
                let mut bits = if noise == k.noise {
                    llr.clone()
                } else if let Some((_, bits)) = trellis(k, h, noise, Some(&[0.; 174])) {
                    bits
                } else {
                    continue;
                };
                let mut prior = [0.; 174];
                for _ in 0..3 {
                    if self.done() {
                        return;
                    }
                    for (old, x) in prior.iter_mut().zip(field::code_extrinsic(&bits)) {
                        *old = (0.5 * *old + 0.5 * x).clamp(-4., 4.);
                    }
                    let Some((_, next)) = trellis(k, h, noise, Some(&prior)) else {
                        break;
                    };
                    bits = next;
                    if self.attempt(k, &bits, method) {
                        return;
                    }
                }
            }
        }
    }
}

/// Require a fully observed frame on the fixed 15 s FFT grid. The host applies its final passband and
/// output de-duplication. Returned count includes unsuccessful FEC attempts.
pub(super) fn recover(
    audio: &[f64],
    fft: &[C],
    bands: &[Band],
    candidates: &[Candidate],
    range: std::ops::RangeInclusive<f64>,
    deadline: Instant,
    emit: &mut dyn FnMut(Row, f64),
) -> usize {
    if Instant::now() >= deadline
        || !(172_800..=180_000).contains(&audio.len())
        || fft.len() != 180000
        || bands.len() != 28
        || bands
            .iter()
            .any(|b| b.observed_end != audio.len() / 60 || b.samples.len() != 3000)
    {
        return 0;
    }
    let mut spectrum = Periodogram::new(fft);
    if audio.len() < 180_000 {
        for v in &mut spectrum.power {
            *v *= 180_000. / audio.len() as f64;
        }
    }
    let mut rx = Receiver {
        audio,
        spectrum,
        fft,
        deadline,
        calls: 0,
        tentative: Vec::new(),
        accepted: Vec::new(),
        emit,
    };
    let mut selected = Vec::new();
    for seed in candidates.iter().take(SEEDS) {
        let band = &bands[seed.band];
        if reachable(seed.dt, band.observed_end) {
            rx.search(band, seed, true);
            selected.push(seed.clone());
        }
    }
    if selected.len() < SEEDS && !rx.done() {
        for seed in complete_seeds(bands, range, deadline) {
            if selected
                .iter()
                .any(|old| old.band == seed.band && old.f == seed.f && old.dt == seed.dt)
            {
                continue;
            }
            selected.push(seed);
            if selected.len() == SEEDS {
                break;
            }
        }
    }
    for seed in &selected {
        rx.search(&bands[seed.band], seed, false);
    }
    rx.calls
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_observations_do_not_recycle_code_feedback() {
        let k = Kernel {
            f: 800.,
            dt: 0.,
            h: C::default(),
            noise: 1.,
            corr: vec![[C::default(); 512]; STEPS],
        };
        let prior: [f64; 174] = std::array::from_fn(|i| (i % 9) as f64 - 4.);
        let (_, llr) = trellis(&k, k.h, k.noise, Some(&prior)).unwrap();
        assert!(llr.iter().all(|v| v.abs() < 1e-10));
        let (evidence, _) = trellis(&k, k.h, k.noise, None).unwrap();
        assert!(evidence.abs() < 1e-10);
    }

    #[test]
    fn guard_preserves_power_and_rejects_lines() {
        let mut fft = vec![C::new(1., -1.); 180_000];
        let f = 1500.;
        let base = Periodogram::new(&fft);
        let floor = base.floor(f);
        assert!(base.possible(f) && floor.flat());
        assert!((floor.power * 180_000.0f64.powi(2) - 6000.).abs() < 1e-8);
        fft[15 * 1522] *= 100.;
        let narrow = Periodogram::new(&fft);
        assert!(!narrow.possible(f));
        for df in -60..=60 {
            assert!(!narrow.floor(f + df as f64 / 15.).flat());
        }
    }

    #[test]
    fn guarded_complete_slot_is_blind_and_bounded() {
        let msg = "CQ K1ABC FN42";
        let tones =
            crate::decode::genft8::get_ft8_tones_from_77bits(&crate::decode::packjt77::pack77(msg));
        let f = 1236.2;
        let (wave, _) = crate::decode::gen_ft8wave::gen_ft8wave(&tones, f);
        let mut x = 0x64f7307b41c0f613u64;
        let mut y: Vec<_> = (0..180000)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x as f64 / u64::MAX as f64 - 0.5
            })
            .collect();
        for (sample, v) in y[6000..].iter_mut().zip(wave) {
            *sample += 0.028 * v;
        }
        let (bands, candidates) = discover(&y, 200., 3000.);
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut rows = Vec::new();
        let fft = slot_fft(&y);
        let calls = recover(
            &y,
            &fft,
            &bands,
            &candidates,
            200.0..=3000.,
            deadline,
            &mut |row, score| rows.push((row, score)),
        );
        assert!((1..=FEC_LIMIT).contains(&calls));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].0.msg, msg);
        assert_eq!(rows[0].0.tones, Some(tones));
        assert!((rows[0].0.f - f).abs() < 0.1 && rows[0].0.dt.abs() < 0.05 && rows[0].1 >= 115.);
        let mut no_output = |_: Row, _: f64| panic!("should not run");
        assert_eq!(
            recover(
                &y,
                &fft,
                &bands,
                &candidates,
                200.0..=3000.,
                Instant::now(),
                &mut no_output
            ),
            0
        );
        assert_eq!(
            recover(
                &y[..179999],
                &fft,
                &bands,
                &candidates,
                200.0..=3000.,
                deadline,
                &mut no_output
            ),
            0
        );
    }
}
