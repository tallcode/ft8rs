//! Time-varying gain, frequency and continuous phase across tone transitions.
use super::*;

pub(super) mod fade;

const AMP: [f64; 3] = [0.45, 1.45, 2.7];
const NA: usize = AMP.len();
const NF: usize = 7;
const NP: usize = NA * NPH;
type Marginal = [f64; NP];
type State = [Marginal; NF];
type Bank = [Marginal; 8];

fn initial() -> State {
    [[1. / (NF * NP) as f64; NP]; NF]
}

// Reflecting, symmetric one-step random walks on amplitude and frequency.
fn diffuse(x: &State) -> State {
    let mut y = [[0.; NP]; NF];
    const DF: f64 = 0.055;
    const DA: f64 = 0.046;
    for f in 0..NF {
        let w: Marginal = std::array::from_fn(|j| {
            (1. - 2. * DF) * x[f][j] + DF * (x[f.saturating_sub(1)][j] + x[(f + 1).min(NF - 1)][j])
        });
        for (a, row) in y[f].as_chunks_mut::<NPH>().0.iter_mut().enumerate() {
            let lo = a.saturating_sub(1) * NPH;
            let hi = (a + 1).min(NA - 1) * NPH;
            for (i, mass) in row.iter_mut().enumerate() {
                *mass = (1. - 2. * DA) * w[a * NPH + i] + DA * (w[lo + i] + w[hi + i]);
            }
        }
    }
    y
}

// Residual frequency is measured in 1/(16 * 0.16) Hz units. Integrate
// it into phase before the next observation, adding independent jitter.
fn rotate(x: &State, reverse: bool) -> State {
    const J: f64 = 0.16;
    let mut y = [[0.; NP]; NF];
    for (f, r) in y.iter_mut().enumerate() {
        let delta = if reverse {
            NPH + f - NF / 2
        } else {
            NPH + NF / 2 - f
        };
        for (dst, src) in r
            .as_chunks_mut::<NPH>()
            .0
            .iter_mut()
            .zip(x[f].as_chunks::<NPH>().0)
        {
            for (i, mass) in dst.iter_mut().enumerate() {
                let p = i + delta;
                *mass =
                    (1. - 2. * J) * src[p % NPH] + J * (src[(p - 1) % NPH] + src[(p + 1) % NPH]);
            }
        }
    }
    y
}

fn condition(x: &mut State, likelihood: &Marginal) -> f64 {
    let mut total = 0.;
    for r in x.iter_mut() {
        for (z, w) in r.iter_mut().zip(likelihood) {
            *z *= w;
            total += *z;
        }
    }
    let scale = total.recip();
    for z in x.iter_mut().flatten() {
        *z *= scale;
    }
    total.ln()
}

fn emissions(s: &Spectrum) -> Vec<Bank> {
    let floor = variance(s).max(1e-15);
    let noise = tone_variance(s, floor).map(|v| (0.5 * floor + 0.5 * v).sqrt());
    let ph: [C; NPH] = std::array::from_fn(|i| C::from_polar(1., -TAU * i as f64 / NPH as f64));
    s.iter()
        .map(|row| {
            let mut e: Tones = std::array::from_fn(|q| row[q].norm_sqr() / noise[q].powi(2));
            e.sort_by(f64::total_cmp);
            let wide = (0.72 + 0.28 * ((e[2] + e[3]) / 1.18).clamp(0.65, 6.)).sqrt();
            std::array::from_fn(|q| {
                let z = row[q] / (wide * noise[q]);
                let v = ph.map(|u| (z * u).re * 2.);
                std::array::from_fn(|j| {
                    let a = AMP[j / NPH];
                    0.03 + 0.97 * ((v[j % NPH] - a) * a).clamp(-20., 11.).exp()
                })
            })
        })
        .collect()
}

// Marginalize the frequency axis after combining the prediction at k
// with its future likelihood. Neither includes the local observation.
fn infer(obs: &[Bank], prior: &[f64; 174]) -> (Vec<f64>, f64) {
    let mut before = Vec::with_capacity(79);
    let mut local = Vec::with_capacity(79);
    let mut current = initial();
    let mut free = 0.;
    for (k, bank) in obs.iter().enumerate() {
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
        let like = std::array::from_fn(|j| (0..8).map(|q| w[q] * bank[q][j]).sum());
        before.push(current);
        local.push((w, like));
        free += condition(&mut current, &like);
        current = rotate(&diffuse(&current), false);
    }
    let mut bits = vec![0.; 174];
    let mut future = initial();
    for k in (0..obs.len()).rev() {
        let (w, like) = &local[k];
        if let Some(i) = data_index(k) {
            let mix: Marginal =
                std::array::from_fn(|j| (0..NF).map(|f| before[k][f][j] * future[f][j]).sum());
            let mut sums = [[0.; 2]; 3];
            for (word, &q) in GRAY.iter().enumerate() {
                let mass = w[q] * mix.iter().zip(&obs[k][q]).map(|(x, y)| x * y).sum::<f64>();
                for (b, row) in sums.iter_mut().enumerate() {
                    row[(word >> (2 - b)) & 1] += mass;
                }
            }
            for (b, row) in sums.iter().enumerate() {
                bits[i + b] = ((row[1] / row[0]).ln() - prior[i + b]).clamp(-16., 16.);
            }
        }
        condition(&mut future, like);
        future = diffuse(&rotate(&future, true));
    }
    (bits, free)
}

// Score each FEC proposal from scratch against uniform data, with exactly
// the same channel process on both sides and no parity feedback.
fn evidence(obs: &[Bank], tones: &[i32; 79], free: f64) -> f64 {
    let mut exact = 0.;
    let mut state = initial();
    for (bank, &tone) in obs.iter().zip(tones) {
        exact += condition(&mut state, &bank[tone as usize]);
        state = rotate(&diffuse(&state), false);
    }
    (exact - free) / LN_2
}

pub(super) const BINS: usize = 512;
pub(super) const HZ: f64 = 1.0 / (0.16 * BINS as f64);
const RES: usize = 5;
const TIME: f64 = 0.005 / RES as f64;
type Edges = [C; 64];
type Metric = [[f64; 8]; 8];

// One de Bruijn cycle covers all 64 ordered tone pairs. Reuse the unchanged
// reference generator, keeping one symbol centered on each transition. At
// half a symbol from a boundary the next transition has negligible weight.
pub(super) fn patterns() -> &'static Vec<Vec<[C; 32]>> {
    static REF: OnceLock<Vec<Vec<[C; 32]>>> = OnceLock::new();
    REF.get_or_init(|| {
        let mut symbols = [0; 79];
        symbols[0] = 3;
        let mut n = 4;
        for i in 0..8 {
            symbols[n] = i;
            n += 1;
            for j in i + 1..8 {
                symbols[n] = i;
                symbols[n + 1] = j;
                n += 2;
            }
        }
        let (re, im) = crate::decode::gen_ft8wave::gen_ft8wave(&symbols, 0.);
        let mut at = [0; 64];
        for k in 4..n {
            at[(8 * symbols[k] + symbols[k + 1]) as usize] = (k + 1) * 1920 - 960;
        }
        assert!(at.iter().all(|&x| x != 0));
        (0..RES)
            .map(|offset| {
                at.iter()
                    .map(|&start| {
                        std::array::from_fn(|j| {
                            let ix = start + j * 60 + 24 - offset * 12;
                            C::new(re[ix], -im[ix])
                        })
                    })
                    .collect()
            })
            .collect()
    })
}

pub(super) fn coords(dt: f64) -> (usize, usize) {
    let t = (dt + 0.5) * 200.;
    let n = t.round();
    (
        n as usize,
        (((t - n) * RES as f64).round() + 2.).clamp(0., 4.) as usize,
    )
}

fn costas_edges() -> impl Iterator<Item = (usize, usize)> {
    SYNC_GROUPS
        .into_iter()
        .flat_map(|base| (0..6).map(move |k| (base + k, COSTAS[k] * 8 + COSTAS[k + 1])))
}

fn mixed(b: &Band, p: Peak) -> Vec<C> {
    let mut osc = C::new(1., 0.);
    let step = C::from_polar(1., -TAU * (p.f - b.center) / 200.);
    b.samples
        .iter()
        .map(|x| {
            let z = x * osc;
            osc *= step;
            z
        })
        .collect()
}
fn dot(x: &[C], wave: &[C; 32]) -> C {
    x[..32].iter().zip(wave).map(|(a, b)| a * b).sum()
}

fn fine_peaks(b: &Band, p: Peak, fft: &dyn rustfft::Fft<f64>) -> Vec<Peak> {
    let y = mixed(b, p);
    let mut grid = Vec::new();
    let mut buf = [C::default(); BINS];
    let mut scratch = vec![C::default(); fft.get_inplace_scratch_len()];
    // At the center of the k -> k+1 transition the carrier has advanced
    // by (k+1) symbols. A sparse FFT keeps all Costas frequency aliases.
    for j in -4..=4 {
        let dt = p.dt + 0.005 * j as f64;
        if !complete(b, dt) {
            continue;
        }
        let (start, offset) = coords(dt);
        buf.fill(C::default());
        for (k, pair) in costas_edges() {
            buf[k + 1] = dot(&y[start + 16 + 32 * k..], &patterns()[offset][pair]);
        }
        fft.process_with_scratch(&mut buf, &mut scratch);
        let power = |i: i32| buf[i.rem_euclid(BINS as i32) as usize].norm_sqr();
        for bin in -96..=96 {
            let (a, c, d) = (power(bin - 1), power(bin), power(bin + 1));
            if c > a && c >= d {
                let frac = (d - a) * 0.5 / (2. * c - a - d);
                grid.push(Peak {
                    f: p.f + HZ * (bin as f64 + frac),
                    dt,
                    score: c,
                    ..p
                });
            }
        }
    }
    grid.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut peaks = Vec::<Peak>::new();
    for g in grid {
        if peaks.iter().any(|q| (g.f - q.f).abs() < 0.09) {
            continue;
        }
        let mixed = mixed(b, g);
        let mut best = Peak { score: 0., ..g };
        for shift in -4..=4 {
            let dt = g.dt + TIME * shift as f64;
            if !complete(b, dt) {
                continue;
            }
            let (start, offset) = coords(dt);
            let power = costas_edges()
                .map(|(k, pair)| dot(&mixed[start + 16 + 32 * k..], &patterns()[offset][pair]))
                .sum::<C>()
                .norm_sqr();
            if power > best.score {
                best = Peak {
                    dt,
                    score: power,
                    ..g
                };
            }
        }
        peaks.push(best);
        if peaks.len() == 2 {
            break;
        }
    }
    peaks
}

// Every sample between the first and last symbol centers enters once.
// Edge k represents tone k followed by tone k+1.
fn edges(b: &Band, p: Peak) -> Vec<Edges> {
    mixed_edges(&mixed(b, p), p.dt)
}

fn mixed_edges(y: &[C], dt: f64) -> Vec<Edges> {
    let (start, offset) = coords(dt);
    let refs = &patterns()[offset];
    (0..78)
        .map(|k| std::array::from_fn(|pair| dot(&y[start + 16 + 32 * k..], &refs[pair])))
        .collect()
}

fn gains(obs: &[Edges]) -> C {
    costas_edges().map(|(k, q)| obs[k][q]).sum::<C>() / 18.
}

fn metric(obs: &[Edges], h: C, noise: f64) -> Vec<Metric> {
    let rot = h.conj() * (2. / noise);
    obs.iter()
        .map(|edge| {
            std::array::from_fn(|a| {
                std::array::from_fn(|q| (edge[8 * a + q] * rot).re.clamp(-22., 22.).exp())
            })
        })
        .collect()
}

pub(super) fn normalize_tones(row: &mut Tones) -> f64 {
    let sum = row.iter().sum::<f64>();
    for x in row {
        *x /= sum;
    }
    sum.ln()
}

// Eight-state forward/backward recursion. Incoming parity information
// participates once in the marginal, then the bit's own prior is removed.
fn messages(m: &[Metric], prior: &[f64]) -> (Vec<f64>, f64) {
    let mut alpha = [[0.; 8]; 79];
    let mut prior_tone = [[0.; 8]; 79];
    alpha[0][COSTAS[0]] = 1.;
    let mut free = 0.;
    for (k, edge) in m.iter().enumerate() {
        let w = weights(k + 1, prior);
        prior_tone[k + 1] = w;
        alpha[k + 1] =
            std::array::from_fn(|q| w[q] * (0..8).map(|a| alpha[k][a] * edge[a][q]).sum::<f64>());
        free += normalize_tones(&mut alpha[k + 1]);
    }
    let mut beta = [1.; 8];
    let mut bits = vec![0.; 174];
    for (k, edge) in m.iter().enumerate().rev() {
        if let Some(i) = data_index(k + 1) {
            soft_bits(
                &mut bits,
                prior,
                i,
                std::array::from_fn(|q| alpha[k + 1][q] * beta[q]),
            );
        }
        beta = std::array::from_fn(|a| {
            (0..8)
                .map(|q| edge[a][q] * prior_tone[k + 1][q] * beta[q])
                .sum::<f64>()
        });
        normalize_tones(&mut beta);
    }
    (bits, free)
}

// At each symbol center the hidden frequency also determines how phase
// evolves inside that symbol. Use the average GFSK response over the
// unknown adjacent tones. Opposite halves are disjoint in time.
type Filters = [[[C; 32]; 8]; NF];
type Response = [State; 8];

fn filters() -> &'static Filters {
    static TAPS: OnceLock<Filters> = OnceLock::new();
    TAPS.get_or_init(|| {
        let refs = &patterns()[RES / 2];
        std::array::from_fn(|f| {
            std::array::from_fn(|q| {
                std::array::from_fn(|j| {
                    let h = (0..8)
                        .map(|a| {
                            if j < 16 {
                                refs[8 * a + q][j + 16]
                            } else {
                                refs[8 * q + a][j - 16]
                            }
                        })
                        .sum::<C>()
                        / 8.;
                    let df = (f as f64 - (NF / 2) as f64) / NPH as f64;
                    h * C::from_polar(1., -TAU * df * (j as f64 - 16.) / 32.)
                })
            })
        })
    })
}

fn observations(b: &Band, p: Peak, s: &Spectrum) -> Vec<Response> {
    let y = mixed(b, p);
    let (start, _) = coords(p.dt);
    let taps = filters();
    let floor = variance(s);
    let noise = tone_variance(s, floor).map(|v| (0.7 * floor + 0.3 * v).sqrt());
    let ph: [C; NPH] = std::array::from_fn(|i| C::from_polar(1., -TAU * i as f64 / NPH as f64));
    s.iter()
        .enumerate()
        .map(|(k, row)| {
            let mut e: Tones = std::array::from_fn(|q| (row[q] / noise[q]).norm_sqr());
            e.sort_by(f64::total_cmp);
            let wide = (0.8 + 0.2 * ((e[2] + e[3]) / 1.18).clamp(0.65, 6.)).sqrt();
            std::array::from_fn(|q| {
                std::array::from_fn(|f| {
                    let z = dot(&y[start + 32 * k..], &taps[f][q]) / (wide * noise[q]);
                    let v = ph.map(|u| (z * u).re * 2.);
                    std::array::from_fn(|j| {
                        let a = AMP[j / NPH];
                        0.02 + 0.98 * ((v[j % NPH] - a) * a).clamp(-20., 11.).exp()
                    })
                })
            })
        })
        .collect()
}

fn apply(x: &mut State, w: &State) -> f64 {
    let mut mass = 0.;
    for (z, &factor) in x.iter_mut().flatten().zip(w.iter().flatten()) {
        *z *= factor;
        mass += *z;
    }
    let scale = mass.recip();
    for z in x.iter_mut().flatten() {
        *z *= scale;
    }
    mass.ln()
}

fn moving(obs: &[Response], prior: &[f64]) -> (Vec<f64>, f64, f64) {
    let mut past = Vec::with_capacity(79);
    let mut current = initial();
    let mut free = 0.;
    for (k, row) in obs.iter().enumerate() {
        let w = weights(k, prior);
        let like = if data_index(k).is_none() {
            row[pilot_tone(k)]
        } else {
            std::array::from_fn(|f| {
                std::array::from_fn(|j| (0..8).map(|q| w[q] * row[q][f][j]).sum())
            })
        };
        past.push((current, w, like));
        free += apply(&mut current, &like);
        current = diffuse(&rotate(&current, false));
    }
    let mut bits = vec![0.; 174];
    let mut future = initial();
    let mut df = 0.;
    for (k, (prev, w, like)) in past.into_iter().enumerate().rev() {
        if let Some(i) = data_index(k) {
            let mut dist = [0.; 8];
            for f in 0..NF {
                let mix: Marginal = std::array::from_fn(|j| prev[f][j] * future[f][j]);
                for (q, d) in dist.iter_mut().enumerate() {
                    *d += mix
                        .iter()
                        .zip(obs[k][q][f])
                        .map(|(x, y)| x * y)
                        .sum::<f64>();
                }
            }
            soft_bits(&mut bits, prior, i, std::array::from_fn(|q| dist[q] * w[q]));
        }
        // Average the smoothed residual frequency. Only the first
        // uniform-data pass is allowed to suggest a new center.
        let mass: [f64; NF] = std::array::from_fn(|f| {
            (0..NP)
                .map(|j| prev[f][j] * like[f][j] * future[f][j])
                .sum()
        });
        df += mass
            .iter()
            .enumerate()
            .map(|(f, v)| (f as f64 - (NF / 2) as f64) * v)
            .sum::<f64>()
            / mass.iter().sum::<f64>();
        apply(&mut future, &like);
        future = rotate(&diffuse(&future), true);
    }
    (bits, free, df / (0.16 * NPH as f64 * obs.len() as f64))
}

pub(super) fn weights(k: usize, prior: &[f64]) -> Tones {
    let mut w = [0.; 8];
    if let Some(i) = data_index(k) {
        for (word, &tone) in GRAY.iter().enumerate() {
            w[tone] = (0..3)
                .filter(|&bit| word & (4 >> bit) != 0)
                .map(|bit| prior[i + bit])
                .sum::<f64>()
                .exp();
        }
        normalize_tones(&mut w);
    } else {
        w[pilot_tone(k)] = 1.;
    }
    w
}
pub(super) fn soft_bits(bits: &mut [f64], prior: &[f64], i: usize, dist: Tones) {
    let mut sums = [[0.; 2]; 3];
    for (word, &q) in GRAY.iter().enumerate() {
        for (j, v) in sums.iter_mut().enumerate() {
            v[(word >> (2 - j)) & 1] += dist[q];
        }
    }
    for (j, v) in sums.iter().enumerate() {
        bits[i + j] = ((v[1] / v[0]).ln() - prior[i + j]).clamp(-18., 18.);
    }
}

enum Model {
    Fixed(Vec<Metric>),
    Sweep(Vec<Response>),
}
impl Model {
    fn decode(&self, prior: &[f64]) -> (Vec<f64>, f64, f64) {
        match self {
            Self::Fixed(m) => {
                let (bits, free) = messages(m, prior);
                (bits, free, 0.)
            }
            Self::Sweep(obs) => moving(obs, prior),
        }
    }
    fn exact(&self, tones: &[i32; 79]) -> f64 {
        match self {
            Self::Fixed(m) => m
                .iter()
                .zip(tones.windows(2))
                .map(|(edge, r)| edge[r[0] as usize][r[1] as usize].ln())
                .sum(),
            Self::Sweep(obs) => {
                let mut current = initial();
                let mut total = 0.;
                for (row, &tone) in obs.iter().zip(tones) {
                    total += apply(&mut current, &row[tone as usize]);
                    current = diffuse(&rotate(&current, false));
                }
                total
            }
        }
    }
}

const RAW: usize = 32;
const OCCUPIED: usize = 8;

pub(super) fn examine(b: &Band, p: Peak, out: &mut Session<'_>, unique: bool) -> bool {
    if out.stopped() || out.taken(p) {
        return false;
    }
    let s = b.spectra(p.f, p.dt, 0.);
    let ch = channel(&s, false);
    if ch.pilot < 31. {
        return false;
    }
    let obs = emissions(&s);
    let mut prior = [0.; 174];
    let (mut llr, free) = infer(&obs, &prior);
    let mut near = false;
    for iter in 0..3 {
        if iter > 0 {
            feedback(&mut prior, &llr);
            llr = infer(&obs, &prior).0;
        }
        let Some((msg, tones)) = out.decode(&llr) else {
            continue;
        };
        let bits = evidence(&obs, &tones, free);
        let (_, halves, wins) = score(&ch, &tones, &transition(0.4), 0.);
        near |= bits >= 80. && wins >= 19;
        if quality(bits, halves, wins) && supported(&s, &tones) {
            out.accept(message_row(p, msg, tones, bits, &ch), "track", unique);
            return false;
        }
    }
    near
}
const OFFSETS: [(i32, i32); 8] = [
    (1, 0),
    (-1, 0),
    (1, -1),
    (1, 1),
    (-1, -1),
    (-1, 1),
    (0, -1),
    (0, 1),
];
// Only a position is retried. A new grid point gets a fresh, uniform
// prior and must pass the entire admission test in its own right.
fn position(b: &Band, p: Peak, shift: bool, budget: &mut usize, out: &mut Session<'_>) {
    let near = examine(b, p, out, false);
    if out.taken(p) {
        return;
    }
    let n = if near && *budget > 0 {
        *budget -= 1;
        OFFSETS.len()
    } else if shift {
        2
    } else {
        0
    };
    for &(delay, step) in &OFFSETS[..n] {
        let dt = p.dt + 0.005 * f64::from(delay);
        let f = p.f + f64::from(step) / (0.16 * NPH as f64);
        if !complete(b, dt) {
            continue;
        }
        examine(b, Peak { f, dt, ..p }, out, false);
        if out.taken(p) {
            break;
        }
    }
}

fn attempt(b: &Band, p: Peak, name: &str, out: &mut Session<'_>) -> Option<f64> {
    if out.stopped() || out.taken(p) || !complete(b, p.dt) {
        return None;
    }
    let s = b.spectra(p.f, p.dt, 0.);
    let noise = variance(&s);
    let ch = channel(&s, false);
    if ch.pilot < 31. {
        return None;
    }
    let model = if name == "edge" {
        let ratio = p.score / (18. * noise);
        if ratio < 17. {
            return None;
        }
        let obs = edges(b, p);
        let gain = gains(&obs);
        let power: f64 = costas_edges().map(|(k, q)| obs[k][q].norm_sqr()).sum();
        if p.score < 6. * power {
            return None;
        }
        let gain = gain / (gain.norm() / (2.5 * noise.sqrt())).max(1.);
        Model::Fixed(metric(&obs, gain, noise))
    } else {
        Model::Sweep(observations(b, p, &s))
    };

    let mut prior = [0.; 174];
    let (mut llr, free, df) = model.decode(&prior);
    for iter in 0..3 {
        if iter > 0 {
            feedback(&mut prior, &llr);
            llr = model.decode(&prior).0;
        }
        let Some((msg, tones)) = out.decode(&llr) else {
            continue;
        };
        let bits = (model.exact(&tones) - free) / LN_2;
        let (_, halves, wins) = score(&ch, &tones, &transition(0.4), 0.);
        if quality(bits, halves, wins) && supported(&s, &tones) {
            out.accept(message_row(p, msg, tones, bits, &ch), name, false);
            return None;
        }
    }
    Some(df)
}

pub(super) fn run(bands: &[Band], queue: &[Peak], probes: &[(usize, Peak)], out: &mut Session<'_>) {
    let fft = FftPlanner::<f64>::new().plan_fft_forward(BINS);
    let mut budget = 3;
    for edges in [false, true] {
        let mut test = |b: &Band, p: Peak, rank: usize, out: &mut Session<'_>| {
            if !edges {
                position(b, p, rank < 8, &mut budget, out);
                return;
            }
            for point in fine_peaks(b, p, &*fft) {
                attempt(b, point, "edge", out);
            }
            if rank < if out.projected { 6 } else { 8 } {
                if let Some(df) = attempt(b, p, "sweep", out) {
                    if rank < 3 && df.abs() >= 0.09 {
                        attempt(b, Peak { f: p.f + df, ..p }, "recenter", out);
                    }
                }
            }
        };
        out.projected = false;
        for (rank, &p) in queue.iter().take(RAW).enumerate() {
            if out.stopped() {
                return;
            }
            if !out.taken(p) {
                test(&bands[p.band], p, rank, out);
            }
        }
        out.projected = true;
        for (rank, &(index, p)) in probes.iter().take(OCCUPIED).enumerate() {
            if out.stopped() {
                return;
            }
            if !out.taken(p) {
                let b = project_neighbor(&bands[p.band], &out.accepted[index]);
                test(&b, p, rank, out);
            }
        }
    }
    out.projected = false;
}
