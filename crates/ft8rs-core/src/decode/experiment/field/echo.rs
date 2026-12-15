//! Blind two-ray receiver. Fitting uses only the current slot and public
//! Costas pattern. Optional interference projection uses direct zero-AP
//! decodes from the same slot on isolated copies of the input bands.
use super::*;

const DIRECT: usize = 8;
const TRIES: usize = 2;
const CLEAN_LIMIT: usize = 12;
use super::track::{coords, normalize_tones, patterns, soft_bits, weights, BINS, HZ};
const WIDTH: usize = 12;
type Tile = [[C; 8]; 79];
type Matrix = [Tones; 79];

#[derive(Clone, Copy, Debug, Default)]
struct Ray {
    gain: C,
    hz: f64,
    delay: f64,
}
type Echo = [Ray; 2];

struct Samples {
    z: Tile,
    precision: Matrix,
}
fn observe(s: &Spectrum) -> Samples {
    let floor = variance(s);
    let noise = tone_variance(s, floor).map(|x| 0.6 + 0.4 * (x / floor).clamp(0.6, 9.));
    let z: Tile = std::array::from_fn(|k| {
        s[k].map(|x| {
            let u = x / floor.sqrt();
            u * (4.5 / u.norm().max(4.5))
        })
    });
    let precision = std::array::from_fn(|k| {
        let mut scale: Tones = std::array::from_fn(|q| z[k][q].norm_sqr() / noise[q]);
        scale.sort_by(f64::total_cmp);
        let burst = 0.8 + 0.2 * ((scale[2] + scale[3]) / 1.18).clamp(0.6, 6.);
        noise.map(|x| 1. / (burst * x))
    });
    Samples { z, precision }
}

fn idx(i: i32) -> usize {
    i.rem_euclid(BINS as i32) as usize
}

// Unknown symbols contribute their mean complex correlation with 1/8
// weight per tone. A joint fit to two peaks compensates for the spectral
// sidelobes of the three separated pilot blocks.
fn acquire_pair(x: &Samples, fft: &dyn rustfft::Fft<f64>) -> Vec<Echo> {
    let mut y = [C::default(); BINS];
    let mut w = y;
    for k in 0..79 {
        if data_index(k).is_none() {
            let q = pilot_tone(k);
            w[k].re = x.precision[k][q];
            y[k] = x.z[k][q] * w[k].re;
        } else {
            y[k] = (0..8).map(|q| x.z[k][q] * x.precision[k][q]).sum::<C>() / 8.;
            w[k].re = x.precision[k].iter().sum::<f64>() / 64.;
        }
    }
    fft.process(&mut y);
    fft.process(&mut w);
    let power = |i| y[idx(i)].norm_sqr();
    let mut peaks: Vec<i32> = (-150..=150)
        .filter(|&i| power(i) > power(i - 1) && power(i) >= power(i + 1))
        .collect();
    peaks.sort_unstable_by(|&a, &b| power(b).total_cmp(&power(a)));
    peaks.truncate(WIDTH);
    let mut options = Vec::new();
    let mass = w[0].re + 0.65;
    for (j, &a) in peaks.iter().enumerate() {
        let ya = y[idx(a)];
        for &b in &peaks[j + 1..] {
            let span = (a - b).abs() as f64 * HZ;
            if !(0.085..=1.65).contains(&span) {
                continue;
            }
            let yb = y[idx(b)];
            let cross = w[idx(a - b)];
            let det = mass * mass - cross.norm_sqr();
            let u = (mass * ya - cross * yb) / det;
            let v = (mass * yb - cross.conj() * ya) / det;
            let explained = (u.conj() * ya + v.conj() * yb).re;
            if explained - power(a) / mass < 2.0 {
                continue;
            }
            let r = |gain: C, bin: i32| Ray {
                gain,
                hz: bin as f64 * HZ,
                delay: 0.,
            };
            options.push((explained, [r(u, a), r(v, b)]));
        }
    }
    options.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
    options.into_iter().take(6).map(|item| item.1).collect()
}

fn field(r: Ray) -> Tile {
    // Delay is relative to the common sampling origin. The average tone
    // frequency is absorbed into the complex gain.
    let phases: [C; 8] =
        std::array::from_fn(|q| C::from_polar(1., -TAU * 6.25 * (q as f64 - 3.5) * r.delay));
    let mut h = r.gain;
    let step = C::from_polar(1., TAU * 0.16 * r.hz);
    std::array::from_fn(|_| {
        let row = phases.map(|v| v * h);
        h *= step;
        row
    })
}

struct Fit {
    rays: Echo,
    likelihood: Matrix,
    free: f64,
}
fn evaluate(x: &Samples, paths: &[Tile; 2]) -> (Matrix, f64) {
    let mut free = 0.;
    let table = std::array::from_fn(|k| {
        let mut row: Tones = std::array::from_fn(|q| {
            let z = paths[0][k][q] + paths[1][k][q];
            let ll = x.precision[k][q] * ((x.z[k][q] * z.conj()).re * 2. - z.norm_sqr());
            0.015 + 0.985 * ll.clamp(-18., 14.).exp()
        });
        if data_index(k).is_some() {
            free += normalize_tones(&mut row) - 8_f64.ln();
        } else {
            free += row[pilot_tone(k)].ln();
            row = [0.; 8];
            row[pilot_tone(k)] = 1.;
        }
        row
    });
    (table, free)
}

// One damped least-squares update of both rays, using the posterior over
// tones with uniform data. Centering time decouples frequency from phase.
fn correct(x: &Samples, rays: &mut Echo, paths: &[Tile; 2], weights: &Matrix) {
    for i in 0..2 {
        let mut phase = C::default();
        let mut denom = 0.1;
        let (mut f, mut t, mut ff, mut tt) = (0., 0., 1., 1.);
        for (k, row) in weights.iter().enumerate() {
            let u = TAU * 0.16 * (k as f64 - 39.);
            for (q, pr) in row.iter().enumerate() {
                let v = -TAU * 6.25 * (q as f64 - 3.5);
                let w = pr * x.precision[k][q];
                let h = paths[i][k][q];
                let residual = x.z[k][q] - h - paths[1 - i][k][q];
                let grad = h.conj() * residual * w;
                let d = w * h.norm_sqr();
                phase += grad;
                denom += d;
                f += grad.im * u;
                ff += d * u * u;
                t += grad.im * v;
                tt += d * v * v;
            }
        }
        let r = &mut rays[i];
        let df = (0.85 * f / ff).clamp(-0.016, 0.016);
        r.hz += df;
        r.delay = (r.delay + (0.8 * t / tt).clamp(-0.004, 0.004)).clamp(-0.014, 0.014);
        r.gain *= C::new(1., 0.) + phase * (0.8 / denom);
        r.gain *= C::from_polar(1., -TAU * 0.16 * 39. * df);
    }
}
fn fit(x: &Samples, mut rays: Echo) -> Fit {
    for _ in 0..5 {
        let paths = rays.map(field);
        let (w, _) = evaluate(x, &paths);
        correct(x, &mut rays, &paths, &w);
    }
    let (likelihood, free) = evaluate(x, &rays.map(field));
    Fit {
        rays,
        likelihood,
        free,
    }
}

impl Fit {
    fn llr(&self, prior: &[f64]) -> Vec<f64> {
        let mut bits = vec![0.; 174];
        for (k, row) in self.likelihood.iter().enumerate() {
            if let Some(i) = data_index(k) {
                let w = weights(k, prior);
                soft_bits(&mut bits, prior, i, std::array::from_fn(|q| row[q] * w[q]));
            }
        }
        bits
    }
    fn evidence(&self, tones: &[i32; 79]) -> f64 {
        self.likelihood
            .iter()
            .enumerate()
            .filter(|(k, _)| data_index(*k).is_some())
            .map(|(k, row)| (8. * row[tones[k] as usize]).log2())
            .sum()
    }
    fn center(&self) -> f64 {
        let [a, b] = self.rays;
        let (u, v) = (a.gain.norm_sqr(), b.gain.norm_sqr());
        (u * a.hz + v * b.hz) / (u + v).max(1e-12)
    }
}

// Fit an accepted in-slot interferer locally as two delayed copies of
// its continuous-phase waveform. Interpolate complex tap weights between
// window centers. Never decode a subtracted signal to seed another fit.
fn cancel_echo(b: &Band, anchor: &Hit) -> Band {
    let f = anchor.row.freq;
    let dt = anchor.row.dt;
    let (start, offset) = coords(dt);
    let tones = &anchor.row.itone;
    let mut wave = vec![C::default(); 32 * 79];
    let step = C::from_polar(1., TAU * (f - b.center) / 200.);
    let mut osc = C::new(1., 0.);
    for (k, q) in tones.windows(2).enumerate() {
        let pair = (q[0] * 8 + q[1]) as usize;
        for (j, tap) in patterns()[offset][pair].iter().enumerate() {
            wave[16 + k * 32 + j] = tap.conj() * osc;
            osc *= step;
        }
    }
    // Edge symbols have only one neighbor. Continue phase for the
    // remaining half-symbol using the public first/last tones.
    let n = wave.len();
    for i in 1..=16 {
        wave[16 - i] = wave[16 - i + 1] * step.conj() * basis()[COSTAS[0]][1];
        wave[n - 17 + i] = wave[n - 18 + i] * step * basis()[COSTAS[6]][1].conj();
    }
    let mut z = b.samples.clone();
    let col = |i: usize| {
        [
            wave[i],
            (wave[(i + 1).min(n - 1)] - wave[i.saturating_sub(1)]) * 0.5,
        ]
    };
    let gains: Vec<_> = (0..=n)
        .step_by(32)
        .map(|c| {
            let (mut a, mut d, mut h, mut u, mut v) =
                (0.7, 4., C::default(), C::default(), C::default());
            for i in c.saturating_sub(48)..(c + 48).min(n) {
                let [x, y] = col(i);
                let w = (1. - i.abs_diff(c) as f64 / 49.).sqrt();
                a += w * x.norm_sqr();
                d += w * y.norm_sqr();
                h += w * x.conj() * y;
                u += w * x.conj() * b.samples[start + i];
                v += w * y.conj() * b.samples[start + i];
            }
            let det = a * d - h.norm_sqr();
            [(u * d - h * v) / det, (v * a - h.conj() * u) / det]
        })
        .collect();
    for i in 0..n {
        let [x, y] = col(i);
        let t = (i % 32) as f64 / 32.;
        let mix = |j: usize| gains[i / 32][j] * (1. - t) + gains[i / 32 + 1][j] * t;
        z[start + i] -= mix(0) * x + mix(1) * y;
    }
    Band {
        center: b.center,
        observed_end: b.observed_end,
        samples: z,
    }
}

fn tracker(x: &Samples, fit: &Fit) -> Channel {
    let paths = fit.rays.map(field);
    let phases: [C; NPH] = std::array::from_fn(|k| C::from_polar(1., TAU * k as f64 / NPH as f64));
    let obs = (0..79)
        .map(|k| {
            std::array::from_fn(|q| {
                let h = paths[0][k][q] + paths[1][k][q];
                let scale = x.precision[k][q];
                let corr = x.z[k][q].conj() * h * (2. * scale);
                let penalty = h.norm_sqr() * scale;
                phases.map(|w| 0.03 + 0.97 * ((corr * w).re - penalty).clamp(-16., 12.).exp())
            })
        })
        .collect();
    Channel {
        obs,
        pilot_blocks: [0.; 3],
        pilot: 0.,
        rho: 1.,
    }
}

const FRAME: f64 = 79. * 0.16;
const SLOPES: i32 = 9;
const STEP: f64 = 0.10;
const BEAMS: usize = 26;
const FITS: usize = 7;
const NODES: usize = 6;
const RAW_LIMIT: usize = 4;
const RESIDUAL_LIMIT: usize = 8;
const SECOND_LIMIT: usize = 8;
const MODELS: usize = 1;
#[derive(Clone, Copy, Debug)]
struct Moving {
    // Complex amplitude and frequency at the middle of the frame.
    ray: Ray,
    // End-to-end frequency change, in Hz.
    span: f64,
    envelope: [f64; NODES],
}

fn time(k: usize) -> f64 {
    (k as f64 - 39.) * 0.16
}

fn chirp(k: usize, span: f64) -> C {
    let t = time(k);
    C::from_polar(1., TAU * 0.5 * t * t * span / FRAME)
}

fn segment(k: usize) -> (usize, f64) {
    let pos = k as f64 * (NODES - 1) as f64 / 78.;
    let j = (pos as usize).min(NODES - 2);
    (j, pos - j as f64)
}

impl Moving {
    fn new(hz: f64, span: f64, gain: C) -> Self {
        Self {
            ray: Ray {
                hz,
                gain,
                delay: 0.,
            },
            span,
            envelope: [1.; NODES],
        }
    }
    fn carrier(&self, k: usize) -> C {
        C::from_polar(1., TAU * self.ray.hz * time(k)) * chirp(k, self.span)
    }
    fn tile(&self) -> Tile {
        let phase: [C; 8] = std::array::from_fn(|q| {
            C::from_polar(1., -TAU * 6.25 * (q as f64 - 3.5) * self.ray.delay)
        });
        std::array::from_fn(|k| {
            let (j, w) = segment(k);
            let amp = self.envelope[j] * (1. - w) + self.envelope[j + 1] * w;
            let u = self.ray.gain * self.carrier(k) * amp;
            phase.map(|v| u * v)
        })
    }
}

struct Beam {
    hz: f64,
    span: f64,
    z: C,
    basis: [C; 79],
}

// Search a bank of dechirped spectra. Rank pairs by the joint reduction
// in squared error, including the cross term from nonorthogonal pilots.
fn acquire(x: &Samples, fft: &dyn rustfft::Fft<f64>) -> Vec<[Moving; 2]> {
    let mut y = [C::default(); 79];
    let mut w = [0.; 79];
    for k in 0..79 {
        if data_index(k).is_none() {
            let q = pilot_tone(k);
            w[k] = x.precision[k][q];
            y[k] = x.z[k][q] * w[k];
        } else {
            y[k] = (0..8).map(|q| x.z[k][q] * x.precision[k][q]).sum::<C>() / 8.;
            w[k] = x.precision[k].iter().sum::<f64>() / 64.;
        }
    }
    let mut peaks = Vec::new();
    let mass = w.iter().sum::<f64>() + 0.75;
    for j in -SLOPES..=SLOPES {
        let span = j as f64 * STEP;
        let mut grid = [C::default(); BINS];
        for k in 0..79 {
            grid[idx(k as i32 - 39)] = y[k] * chirp(k, span).conj();
        }
        fft.process(&mut grid);
        let p = |i| grid[idx(i)].norm_sqr();
        for i in -140..=140 {
            let score = p(i);
            if score > p(i - 1) && score >= p(i + 1) && score > mass * 2. {
                peaks.push((score, i as f64 * HZ, span, grid[idx(i)]));
            }
        }
    }
    peaks.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
    let mut bank: Vec<Beam> = Vec::new();
    for (_, hz, span, z) in peaks {
        if bank
            .iter()
            .any(|b| (b.hz - hz).abs() < 0.052 && (b.span - span).abs() < 0.16)
        {
            continue;
        }
        let m = Moving::new(hz, span, z);
        bank.push(Beam {
            hz,
            span,
            z,
            basis: std::array::from_fn(|k| m.carrier(k)),
        });
        if bank.len() == BEAMS {
            break;
        }
    }
    let mut pairs = Vec::new();
    for (i, a) in bank.iter().enumerate() {
        for b in &bank[i + 1..] {
            let df = (a.hz - b.hz).abs();
            if df > 1.65 || df < 0.075 && (a.span - b.span).abs() < 0.26 {
                continue;
            }
            let cross: C = (0..79).map(|k| a.basis[k].conj() * b.basis[k] * w[k]).sum();
            let det = mass * mass - cross.norm_sqr();
            let u = (mass * a.z - cross * b.z) / det;
            let v = (mass * b.z - cross.conj() * a.z) / det;
            let score = (u.conj() * a.z + v.conj() * b.z).re;
            if score - a.z.norm_sqr() / mass > 2. {
                pairs.push((
                    score,
                    [Moving::new(a.hz, a.span, u), Moving::new(b.hz, b.span, v)],
                ));
            }
        }
    }
    pairs.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
    pairs.into_iter().take(FITS).map(|x| x.1).collect()
}

// The phase derivatives are 1, time, integrated time and tone offset.
// Solve for all four at once so the phase origin does not bias drift.
fn solve(mut h: [[f64; 5]; 4]) -> [f64; 4] {
    for i in 0..4 {
        let div = h[i][i];
        let row = h[i].map(|v| v / div);
        h[i] = row;
        for (j, r) in h.iter_mut().enumerate() {
            if i == j {
                continue;
            }
            let scale = r[i];
            for k in i..=4 {
                r[k] -= row[k] * scale;
            }
        }
    }
    h.map(|r| r[4])
}

fn update(
    x: &Samples,
    pair: &mut [Moving; 2],
    tile: &[Tile; 2],
    post: &Matrix,
    drift: bool,
    fading: bool,
) {
    for i in 0..2 {
        let mut h = [[0.; 5]; 4];
        let mut grad = [0.; NODES];
        let mut norm = [0.; NODES];
        for (k, row) in post.iter().enumerate() {
            let t = time(k);
            let a = [
                1.,
                TAU * t,
                if drift { TAU * 0.5 * t * t / FRAME } else { 0. },
            ];
            let (j, b) = segment(k);
            let (mut s, mut d, mut g, mut ds, mut dd, mut d2) = (0., 0., 0., 0., 0., 0.);
            for (q, &pr) in row.iter().enumerate() {
                let w = x.precision[k][q] * pr;
                let u = tile[i][k][q];
                let v = x.z[k][q] - u - tile[1 - i][k][q];
                let z = u.conj() * v * w;
                let power = u.norm_sqr() * w;
                let delay = -TAU * 6.25 * (q as f64 - 3.5);
                g += z.re;
                d += power;
                s += z.im;
                ds += delay * z.im;
                dd += delay * power;
                d2 += delay * delay * power;
            }
            for l in 0..3 {
                for r in 0..3 {
                    h[l][r] += a[l] * a[r] * d;
                }
                h[l][3] += a[l] * dd;
                h[3][l] += a[l] * dd;
                h[l][4] += a[l] * s;
            }
            h[3][3] += d2;
            h[3][4] += ds;
            grad[j] += (1. - b) * g;
            grad[j + 1] += b * g;
            norm[j] += (1. - b) * d;
            norm[j + 1] += b * d;
        }
        for (j, v) in [0.5, 15., 7., 800.].into_iter().enumerate() {
            h[j][j] += v;
        }
        let [phase, f, rate, dt] = solve(h);
        let path = &mut pair[i];
        let scale = grad.iter().sum::<f64>() / (norm.iter().sum::<f64>() + 0.6);
        path.ray.gain *= C::from_polar(
            1. + (0.78 * scale).clamp(-0.38, 0.5),
            (0.84 * phase).clamp(-0.9, 0.9),
        );
        path.ray.hz += (0.84 * f).clamp(-0.019, 0.019);
        path.span = (path.span + (0.84 * rate).clamp(-0.08, 0.08)).clamp(-1.2, 1.2);
        path.ray.delay = (path.ray.delay + (0.78 * dt).clamp(-0.004, 0.004)).clamp(-0.014, 0.014);
        if fading {
            for j in 0..NODES {
                let e = path.envelope[j];
                let corr = (grad[j] - norm[j] * scale - 3. * (e - 1.)) / (norm[j] + 5.);
                path.envelope[j] = (e * (1. + 0.73 * corr.clamp(-0.45, 0.55))).clamp(0.25, 2.4);
            }
        }
    }
}

struct Estimate {
    fit: Fit,
    paths: [Moving; 2],
}

fn estimate(x: &Samples, mut paths: [Moving; 2], drift: bool, fading: bool) -> Estimate {
    for i in 0..6 {
        let tile = paths.map(|p| p.tile());
        let (post, _) = evaluate(x, &tile);
        update(x, &mut paths, &tile, &post, drift, fading && i > 0);
    }
    let (likelihood, free) = evaluate(x, &paths.map(|p| p.tile()));
    Estimate {
        fit: Fit {
            rays: paths.map(|p| p.ray),
            likelihood,
            free,
        },
        paths,
    }
}

// Marginalize residual common phase noise once the two trajectories
// have been estimated. Use the same phase transition as the v8 receiver.
fn drift_tracker(x: &Samples, estimate: &Estimate) -> Channel {
    let [a, b] = estimate.paths.map(|p| p.tile());
    let rot: [C; NPH] = std::array::from_fn(|j| C::from_polar(1., TAU * j as f64 / NPH as f64));
    let obs = (0..79)
        .map(|k| {
            std::array::from_fn(|q| {
                let model = a[k][q] + b[k][q];
                let precision = x.precision[k][q];
                let corr = x.z[k][q].conj() * model * (2. * precision);
                let penalty = precision * model.norm_sqr();
                rot.map(|phase| 0.03 + 0.97 * ((phase * corr).re - penalty).clamp(-16., 12.).exp())
            })
        })
        .collect();
    Channel {
        obs,
        pilot_blocks: [0.; 3],
        pilot: 0.,
        rho: 1.,
    }
}

fn check_fit(
    b: &Band,
    p: Peak,
    fit: &Fit,
    tracking: Option<&Channel>,
    out: &mut Session<'_>,
    moving: bool,
) {
    let p = Peak {
        f: p.f + fit.center(),
        ..p
    };
    if out.taken(p) || out.stopped() {
        return;
    }
    let s = b.spectra(p.f, p.dt, 0.);
    let ch = channel(&s, false);
    if ch.pilot < 31. {
        return;
    }
    let mut prior = [0.; 174];
    let tr = transition(0.32);
    let soft = |pr: &[f64]| match tracking {
        Some(m) => demap(m, &tr, pr),
        None => (fit.llr(pr), 0.),
    };
    let (mut llr, free) = soft(&prior);
    for iter in 0..3 {
        if iter > 0 {
            feedback(&mut prior, &llr);
            llr = soft(&prior).0;
        }
        let Some((msg, tones)) = out.decode(&llr) else {
            continue;
        };
        let bits = tracking.map_or_else(|| fit.evidence(&tones), |m| score(m, &tones, &tr, free).0);
        let (_, halves, wins) = score(&ch, &tones, &transition(0.4), 0.);
        if quality(bits, halves, wins) && supported(&s, &tones) {
            let method = match (moving, tracking.is_some()) {
                (true, true) => "moving-ray-track",
                (true, false) => "moving-rays",
                (false, true) => "ray-track",
                (false, false) => "rays",
            };
            let n = out.accepted.len();
            out.accept(message_row(p, msg, tones, bits, &ch), method, true);
            if out.accepted.len() > n {
                return;
            }
        }
    }
    if !out.projected {
        if let (Some(bank), Some(m)) = (&mut out.bank, tracking) {
            bank.push(p, &ch, 0.32, Some((m, &s)));
        }
    }
}

fn search_pair(
    b: &Band,
    p: Peak,
    fft: &dyn rustfft::Fft<f64>,
    out: &mut Session<'_>,
    moving: bool,
) {
    if out.stopped() || out.taken(p) || !complete(b, p.dt) {
        return;
    }
    let s = b.spectra(p.f, p.dt, 0.);
    if channel(&s, false).pilot < 29. {
        return;
    }
    let x = observe(&s);
    let n = out.accepted.len();
    if moving {
        let mut models: Vec<_> = acquire(&x, fft)
            .into_iter()
            .map(|paths| estimate(&x, paths, true, true))
            .filter(|a| a.fit.free > 24.)
            .collect();
        models.sort_unstable_by(|a, b| b.fit.free.total_cmp(&a.fit.free));
        for model in models.iter().take(MODELS) {
            check_fit(b, p, &model.fit, None, out, true);
            if n == out.accepted.len() && model.fit.free > 35. {
                check_fit(b, p, &model.fit, Some(&drift_tracker(&x, model)), out, true);
            }
        }
    } else {
        let mut fits: Vec<_> = acquire_pair(&x, fft)
            .into_iter()
            .map(|r| fit(&x, r))
            .filter(|a| a.free > 20.)
            .collect();
        fits.sort_unstable_by(|a, b| b.free.total_cmp(&a.free));
        for (i, fit) in fits.iter().take(TRIES).enumerate() {
            check_fit(b, p, fit, None, out, false);
            if i == 0 && n == out.accepted.len() && fit.free > 33. {
                check_fit(b, p, fit, Some(&tracker(&x, fit)), out, false);
            }
            if n != out.accepted.len() {
                break;
            }
        }
    }
}

// Simultaneous projection. Each tap fit sees the same unmodified band.
// Only earlier, direct zero-AP admissions can be used as templates.
fn residual(b: &Band, anchors: &[Hit], ids: &[usize]) -> Band {
    let mut z = b.samples.clone();
    for &index in ids {
        let sub = cancel_echo(b, &anchors[index]);
        for ((s, &u), v) in z.iter_mut().zip(&b.samples).zip(sub.samples) {
            *s -= 0.98 * (u - v);
        }
    }
    Band {
        samples: z,
        center: b.center,
        observed_end: b.observed_end,
    }
}

// Refit only the direct interferers. A second projection of the
// remaining energy captures faster time variations in their gains.
// Both passes use exactly the same set of in-slot templates.
fn further(b: &Band, anchors: &[Hit], ids: &[usize]) -> Band {
    let first = residual(b, anchors, ids);
    if ids.is_empty() {
        return first;
    }
    let mut second = residual(&first, anchors, ids);
    for (v, u) in second.samples.iter_mut().zip(first.samples) {
        *v = 0.86 * *v + 0.14 * u;
    }
    second
}

// Freeze direct, same-slot templates before each model family. Suppressed
// rows never enter a later subtraction, even on a second fit of the residual.
pub(super) fn run(bands: &[Band], queue: &[Peak], out: &mut Session<'_>) {
    let fft = FftPlanner::<f64>::new().plan_fft_forward(BINS);
    for moving in [false, true] {
        let limit = out.accepted.len();
        out.projected = false;
        for (index, &p) in queue
            .iter()
            .take(if moving { RAW_LIMIT } else { DIRECT })
            .enumerate()
        {
            if out.stopped() {
                return;
            }
            let b = &bands[p.band];
            search_pair(b, p, &*fft, out, moving);
            if moving && index == 0 && !out.taken(p) {
                for dt in [p.dt - 0.015, p.dt + 0.015] {
                    search_pair(b, Peak { dt, ..p }, &*fft, out, true);
                }
            }
        }
        out.projected = true;
        for pass in 0..=usize::from(moving) {
            if out.stopped() {
                return;
            }
            let anchors = &out.accepted[..limit];
            let mut clean = Vec::new();
            let mut info = Vec::new();
            for (bi, b) in bands.iter().enumerate() {
                if out.stopped() {
                    return;
                }
                let ids: Vec<_> = anchors
                    .iter()
                    .enumerate()
                    .filter_map(|(i, h)| {
                        (!h.projected
                            && (-89.0..=55.).contains(&(h.row.freq - b.center))
                            && complete(b, h.row.dt))
                        .then_some(i)
                    })
                    .collect();
                if !ids.is_empty() {
                    clean.push(if pass == 0 {
                        residual(b, anchors, &ids)
                    } else {
                        further(b, anchors, &ids)
                    });
                    info.push((bi, ids));
                }
            }
            if clean.is_empty() {
                break;
            }
            let cap = if !moving {
                CLEAN_LIMIT
            } else if pass == 0 {
                RESIDUAL_LIMIT
            } else {
                SECOND_LIMIT
            };
            let mut attempts = 0;
            for raw in contrast_search(&clean, &out.range, out.deadline) {
                if out.stopped() {
                    return;
                }
                let (bi, ids) = &info[raw.band];
                if out.taken(raw)
                    || !ids
                        .iter()
                        .any(|&i| (out.accepted[i].row.freq - raw.f).abs() <= 46.)
                {
                    continue;
                }
                let b = &clean[raw.band];
                let p = contrast_peak(b, Peak { band: *bi, ..raw });
                if out.taken(p) {
                    continue;
                }
                let n = out.accepted.len();
                search_pair(b, p, &*fft, out, moving);
                if !moving && out.accepted.len() == n {
                    track::examine(b, p, out, true);
                }
                attempts += 1;
                if attempts >= cap {
                    break;
                }
            }
        }
    }
    out.projected = false;
}
