//! Coarse target search, private narrowband IQ, and sparse synchronization.
//! Frequencies are tone zero in Hz. DT is relative to the nominal 0.5 s start.
use super::protocol::*;
use rustfft::{num_complex::Complex32 as C, FftPlanner};
use std::sync::Arc;
pub(super) type Power = [[f32; 8]; 79];
#[derive(Clone, Debug, Default)]
pub(crate) struct Peak {
    pub f: f64,
    pub dt: f64,
    pub drift: f64,
    pub score: f32,
    pub pilot: f32,
    pub known: f32,
    pub tag: &'static str,
    pub anchor: usize,
    pub lock: bool,
}
impl Peak {
    pub fn near(&self, b: &Self) -> bool {
        (self.f - b.f).abs() < 4.1 && (self.dt - b.dt).abs() < 0.135
    }
}
fn pick(points: &mut Vec<Peak>, mut add: Vec<Peak>, n: usize) {
    add.sort_unstable_by(|a, b| b.score.total_cmp(&a.score));
    let before = points.len();
    for p in add {
        if points.len() >= before + n {
            break;
        }
        if !points.iter().any(|x| x.near(&p)) {
            points.push(p);
        }
    }
}
const N: usize = 3840;
const WIDTH: usize = 1000;
struct Spectra {
    p: Vec<[f32; WIDTH]>,
    inv: Vec<[f32; WIDTH]>,
}
impl Spectra {
    fn new(audio: &[f32]) -> Self {
        let fft = FftPlanner::<f32>::new().plan_fft_forward(N);
        let mut buf = vec![C::default(); N];
        let mut scratch = vec![C::default(); fft.get_inplace_scratch_len()];
        let mut p = Vec::new();
        let mut inv = Vec::new();
        for x in audio.windows(1920).step_by(480) {
            for (v, a) in buf.iter_mut().zip(x) {
                *v = C::new(*a, 0.);
            }
            buf[1920..].fill(C::default());
            fft.process_with_scratch(&mut buf, &mut scratch);
            let a: [f32; WIDTH] = std::array::from_fn(|i| buf[i].norm_sqr());
            let mut b = [0.; WIDTH];
            for i in 55..970 {
                b[i] = 8.
                    / (1e-18
                        + a[i]
                        + a[i + 2]
                        + a[i + 4]
                        + a[i + 6]
                        + a[i + 8]
                        + a[i + 10]
                        + a[i + 12]
                        + a[i + 14]);
            }
            p.push(a);
            inv.push(b);
        }
        Self { p, inv }
    }
    fn peaks(
        &self,
        idx: usize,
        label: &'static str,
        pilot: &[(usize, usize)],
        locks: &[(f64, f64, f64)],
        fox: bool,
    ) -> Vec<Peak> {
        let mut out = vec![];
        for t in 0..=58 {
            let dt = t as f64 * 0.04 - 0.5;
            let mut score = [0f32; WIDTH];
            let mut count = 0;
            for &(j, k) in pilot {
                let a = t + j * 4;
                if a >= self.p.len() {
                    continue;
                }
                count += 1;
                let p = &self.p[a][2 * k..];
                let inv = &self.inv[a];
                for i in 64..=960 {
                    score[i] += p[i] * inv[i];
                }
            }
            let norm = (count as f32 * 0.78).sqrt().max(1.);
            for i in 64..=960 {
                let z = (score[i] - count as f32) / norm;
                if z < 2.0 || score[i] < score[i - 1] || score[i] < score[i + 1] {
                    continue;
                }
                let f = i as f64 * 3.125;
                let lock = locks
                    .iter()
                    .any(|&(a, b, r)| (a - f).abs() <= r && (b.is_nan() || (dt - b).abs() < 0.26));
                let bonus = if lock {
                    1.65
                } else if fox && f <= 1000. {
                    0.2
                } else {
                    0.
                };
                if z + bonus >= 3.6 {
                    out.push(Peak {
                        f,
                        dt,
                        score: z + bonus,
                        pilot: z,
                        anchor: idx,
                        tag: label,
                        lock,
                        ..Default::default()
                    });
                }
            }
        }
        out
    }
}
#[derive(Default)]
pub(super) struct Search {
    pub peaks: Vec<Peak>,
    pub anchors: Vec<Vec<(usize, usize)>>,
}
pub(super) fn search(
    audio: &[f32],
    masks: &[Mask],
    full: &[&Word],
    locks: &[(f64, f64, f64)],
    fox: bool,
    residual: bool,
) -> Search {
    let s = Spectra::new(audio);
    let mut anchors: Vec<_> = masks.iter().map(|m| m.pilot.clone()).collect();
    let mut all = vec![];
    let mut reserved = vec![];
    for (i, m) in masks.iter().enumerate() {
        if m.name == "hash12" || (!fox && m.name == "fox") {
            continue;
        }
        let a = s.peaks(i, m.name, &m.pilot, locks, fox);
        pick(
            &mut reserved,
            a.clone(),
            if m.name == "sender" { 3 } else { 1 },
        );
        all.extend(a);
    }
    for &w in full.iter().take(6) {
        let pilot: Vec<_> =
            w.t.iter()
                .enumerate()
                .map(|(j, &k)| (j, k as usize))
                .collect();
        let a = s.peaks(anchors.len(), "wave-bank", &pilot, locks, fox);
        anchors.push(pilot);
        pick(&mut reserved, a.clone(), 1);
        all.extend(a);
    }
    pick(&mut reserved, all, if residual { 5 } else { 15 });
    // Never discard a prior merely because a different signal has a good peak.
    for &(f, dt, _) in locks.iter().take(10) {
        if !dt.is_finite() {
            continue;
        }
        let p = Peak {
            f,
            dt,
            anchor: 0,
            tag: "predicted",
            score: 4.,
            lock: true,
            ..Default::default()
        };
        if !reserved.iter().any(|a| a.near(&p)) {
            reserved.push(p)
        }
    }
    reserved.sort_by(|a, b| b.score.total_cmp(&a.score));
    Search {
        peaks: reserved,
        anchors,
    }
}
// One wideband transform. Each trial extracts a private 300 Hz analytic band.
pub(super) struct IQ {
    bins: Vec<C>,
    ifft: Arc<dyn rustfft::Fft<f32>>,
    fft: Arc<dyn rustfft::Fft<f32>>,
}
impl IQ {
    pub fn new(audio: &[f32]) -> Self {
        let mut pl = FftPlanner::new();
        let mut bins = vec![C::default(); 180000];
        for (v, &x) in bins.iter_mut().zip(audio) {
            v.re = x;
        }
        pl.plan_fft_forward(bins.len()).process(&mut bins);
        Self {
            bins,
            ifft: pl.plan_fft_inverse(4500),
            fft: pl.plan_fft_forward(48),
        }
    }
    fn band(&self, f: f64) -> (Vec<C>, f64) {
        // Near DC, the lower guard bins wrap around the DFT.
        let k = (15. * f).round() as i64;
        let mut b = vec![C::default(); 4500];
        for i in -975i32..1650 {
            b[i.rem_euclid(4500) as usize] =
                self.bins[(k + i64::from(i)).rem_euclid(self.bins.len() as i64) as usize];
        }
        self.ifft.process(&mut b);
        (b, k as f64 / 15.)
    }
    pub fn sample(&self, p: &Peak) -> Power {
        let (b, f) = self.band(p.f);
        self.power(&b, p.f - f, p.dt, p.drift)
    }
    fn power(&self, b: &[C], df: f64, dt: f64, d: f64) -> Power {
        let t = ((dt + 0.5) * 300.).round() as i32;
        let mut pw = [[0.; 8]; 79];
        let mut values = [C::default(); 48];
        let mut scratch = [C::default(); 144];
        for (j, row) in pw.iter_mut().enumerate() {
            let base = t + j as i32 * 48;
            if base < 0 || base + 48 > b.len() as i32 {
                continue;
            }
            let offset = df + d * (j as f64 / 78. - 0.5);
            let step = C::from_polar(1., (-std::f64::consts::TAU * offset / 300.) as f32);
            let mut q = C::new(1., 0.);
            for (v, x) in values.iter_mut().zip(&b[base as usize..]) {
                *v = q * x;
                q *= step;
            }
            self.fft.process_with_scratch(&mut values, &mut scratch);
            for (v, y) in row.iter_mut().zip(values) {
                *v = y.norm_sqr();
            }
        }
        pw
    }
    pub fn refine(&self, p: &mut Peak, anchors: &[(usize, usize)]) {
        let (b, ref_f) = self.band(p.f);
        let mut best = f32::NEG_INFINITY;
        let orig = p.clone();
        let mut trial = |f, dt, d| {
            let pw = self.power(&b, f - ref_f, dt, d);
            let mut known = 0.;
            let mut sync = 0.;
            let mut n = 0.;
            for &(j, k) in anchors {
                let a = &pw[j];
                let sum = a.iter().sum::<f32>();
                if sum < 1e-18 {
                    continue;
                }
                let y = 8. * a[k] / sum - 1.;
                if !(7..36).contains(&j) && !(43..72).contains(&j) {
                    sync += y;
                } else {
                    known += y;
                }
                n += 1.;
            }
            let score = (sync + known) / f32::sqrt(0.78 * n + 0.01);
            if score > best {
                best = score;
                p.f = f;
                p.dt = dt;
                p.drift = d;
                p.pilot = sync / 4.05;
                p.known = known / ((anchors.len().saturating_sub(21) as f32 * 0.78).max(1.)).sqrt();
                p.score = score;
            }
        };
        for df in [-1.25, 0., 1.25] {
            for dt in [-0.02, 0., 0.02] {
                for d in [0., -3., 3.] {
                    trial(orig.f + df, orig.dt + dt, d);
                }
            }
        }
    }
}
pub(super) fn metrics(p: &Power) -> (Power, [f32; 174], [f32; 174]) {
    let mut all = [0f32; 79];
    for (x, row) in all.iter_mut().zip(p) {
        *x = row.iter().sum::<f32>() / 8.;
    }
    all.sort_unstable_by(f32::total_cmp);
    let floor = all[39].max(1e-18);
    let levels: Power = std::array::from_fn(|j| {
        let avg = (p[j].iter().sum::<f32>() / 8.).max(0.65 * floor);
        p[j].map(|v| (v / (0.4 * floor + 0.6 * avg)).min(10.))
    });
    let mut a = [0f32; 174];
    let mut b = a;
    for i in 0..174 {
        let mut mx = [0f32; 2];
        let mut sum = [0f32; 2];
        for (bits, &k) in GRAY.iter().enumerate() {
            let idx = (bits >> (2 - i % 3)) & 1;
            let v = levels[sym(i / 3)][k];
            mx[idx] = mx[idx].max(v);
            sum[idx] += v.exp();
        }
        a[i] = 2.2 * (mx[1] - mx[0]);
        b[i] = 2.7 * (sum[1] / sum[0]).ln();
    }
    (levels, a, b)
}
pub(super) fn energy(power: &Power, t: &[i32; 79]) -> f32 {
    power
        .iter()
        .zip(t)
        .map(|(s, &k)| s[k as usize] - s.iter().sum::<f32>() / 8.)
        .sum::<f32>()
        / 7.85
}
impl IQ {
    // No entrance peak. Despread a complete hypothesis at each time offset.
    // Collapse six analytic samples into one and keep a guarded +/-18 Hz passband.
    pub fn coherent(&self, locks: &[(f64, f64, f64)], full: &[&Word]) -> Vec<Peak> {
        let fft = FftPlanner::new().plan_fft_forward(1024);
        let mut scratch = vec![C::default(); fft.get_inplace_scratch_len()];
        let mut a = vec![C::default(); 1024];
        let mut found = vec![];
        let phase: [[C; 48]; 8] = std::array::from_fn(|k| {
            std::array::from_fn(|i| {
                C::from_polar(1., -std::f32::consts::TAU * (i * k) as f32 / 48.)
            })
        });
        let mut bases: Vec<f64> = vec![];
        for &(f, dt0, _) in locks.iter().take(6) {
            if bases.iter().any(|v| (*v - f).abs() < 9.) {
                continue;
            }
            bases.push(f);
            let (b, center) = self.band(f);
            for w in full.iter().take(6) {
                let mut best = Peak::default();
                for t in (0..=708).step_by(6) {
                    let dt = t as f64 / 300. - 0.5;
                    if dt0.is_finite() && (dt - dt0).abs() > 0.25 {
                        continue;
                    }
                    let mut power = 1e-12f32;
                    for j in 0..79 {
                        let k = w.t[j] as usize;
                        for u in 0..8 {
                            let mut v = C::default();
                            for n in 0..6 {
                                v += b[t + j * 48 + u * 6 + n] * phase[k][u * 6 + n];
                            }
                            a[j * 8 + u] = v;
                            power += v.norm_sqr();
                        }
                    }
                    a[632..].fill(C::default());
                    fft.process_with_scratch(&mut a, &mut scratch);
                    for bin in -368i32..=368 {
                        let z = a[bin.rem_euclid(1024) as usize].norm_sqr() / power;
                        if z > best.score {
                            best = Peak {
                                f: center + bin as f64 * 50. / 1024.,
                                dt,
                                score: z,
                                tag: "coherent",
                                lock: true,
                                ..Default::default()
                            };
                        }
                    }
                }
                if best.score > 14. {
                    let e = metrics(&self.sample(&best)).0;
                    best.known = energy(&e, &w.t);
                    best.pilot = [0, 36, 72]
                        .into_iter()
                        .flat_map(|j| j..j + 7)
                        .map(|j| e[j][w.t[j] as usize] - 1.)
                        .sum::<f32>()
                        / 4.05;
                    best.score = best.score.sqrt() + 2.;
                    found.push(best);
                }
            }
        }
        let mut out = vec![];
        pick(&mut out, found, 6);
        out
    }
}

// Lock phase on actually known symbols, never on hard decisions for the
// unknown partner. Offset FFT on the sparse pilot train resolves fractional Hz.
pub(super) struct Aligned {
    pub p: Peak,
    pub soft: [f32; 174],
    pub snr: f32,
    pub sender: f32,
    pub residual: f32,
}
impl IQ {
    pub fn align(&self, p: &Peak, m: &Mask) -> Aligned {
        let (b, f0) = self.band(p.f);
        let ts = ((p.dt + 0.5) * 300.).round() as i32;
        let fft = FftPlanner::<f32>::new().plan_fft_forward(256);
        let mut best = 0.;
        let mut df = 0.;
        let mut slope = 0.;
        let mut timing = ts;
        let mut bins = [C::default(); 256];
        let mut scratch = [C::default(); 512];
        let tones: [[C; 48]; 8] = std::array::from_fn(|k| {
            std::array::from_fn(|n| {
                C::from_polar(1., -std::f32::consts::TAU * (k * n) as f32 / 48.)
            })
        });
        let turn = |k: usize, d: f64| {
            let t = (k as f64 - 39.) * 0.16;
            C::from_polar(1., (-std::f64::consts::TAU * t * t * d / 25.28) as f32)
        };
        let mut dd = vec![0.];
        if p.drift.abs() > 0.25 {
            dd.extend([p.drift - 0.375, p.drift, p.drift + 0.375]);
        }
        for shift in -12..=12 {
            let at = ts + shift;
            let mut sparse = [C::default(); 79];
            for &(k, t) in &m.pilot {
                let a = at + k as i32 * 48;
                if a < 0 || a + 48 > 4500 {
                    continue;
                }
                let mut z = C::default();
                for i in 2..46 {
                    z += b[a as usize + i] * tones[t][i];
                }
                sparse[k] = z;
            }
            for &d in &dd {
                bins.fill(C::default());
                for &(k, _) in &m.pilot {
                    bins[k] = sparse[k] * turn(k, d);
                }
                fft.process_with_scratch(&mut bins, &mut scratch);
                for v in -88i32..=88 {
                    let s = bins[v.rem_euclid(256) as usize].norm_sqr();
                    if s > best {
                        best = s;
                        timing = at;
                        df = v as f64 * 6.25 / 256.;
                        slope = d;
                    }
                }
            }
        }
        let mut z = [[C::default(); 8]; 79];
        let mut floor = Vec::with_capacity(632);
        for (k, bins) in z.iter_mut().enumerate() {
            let a = timing + k as i32 * 48;
            if !(0..=4452).contains(&a) {
                continue;
            }
            let mut v = [C::default(); 48];
            let offset = df + slope * (k as f64 - 39.) / 79.;
            let step = C::from_polar(1., (-std::f64::consts::TAU * offset / 300.) as f32);
            let mut q = turn(k, slope)
                * C::from_polar(
                    1.,
                    (-std::f64::consts::TAU * (k as f64 * 0.16 * df - 0.08 * offset)) as f32,
                );
            for i in 0..48 {
                v[i] = b[a as usize + i] * q;
                q *= step;
            }
            self.fft.process_with_scratch(&mut v, &mut scratch);
            bins.copy_from_slice(&v[..8]);
            floor.extend(v[..8].iter().map(C::norm_sqr));
        }
        floor.sort_unstable_by(f32::total_cmp);
        let noise =
            floor.get(floor.len() / 2).copied().unwrap_or(0.).max(1e-14) / std::f32::consts::LN_2;
        let mut pilot = C::default();
        let mut sender = C::default();
        for (j, &(k, t)) in m.pilot.iter().enumerate() {
            if j < 21 {
                pilot += z[k][t];
            } else {
                sender += z[k][t];
            }
        }
        let ph = (pilot + sender) / (pilot + sender).norm().max(1e-15);
        let chan = |x: C| (x * ph.conj()).re / noise.sqrt();
        let snr = (pilot + sender).norm_sqr() / noise / (m.pilot.len() as f32);
        let known = chan(sender) / ((m.pilot.len() - 21).max(1) as f32 * 0.5).sqrt();
        let mut power = 0.;
        let mut soft = [0f32; 174];
        for i in 0..174 {
            let mut sum = [0f32; 2];
            for (j, k) in GRAY.into_iter().enumerate() {
                let val = chan(z[sym(i / 3)][k]).clamp(-4., 4.);
                if i % 3 == 0 {
                    power += val * val;
                }
                sum[(j >> (2 - i % 3)) & 1] += (2.35 * val).exp();
            }
            soft[i] = (sum[1] / sum[0]).ln();
        }
        Aligned {
            p: Peak {
                f: f0 + df,
                dt: timing as f64 / 300. - 0.5,
                drift: slope,
                ..p.clone()
            },
            soft,
            snr,
            sender: known,
            residual: power / (58. * 8.),
        }
    }
}

// Blind, full-band sparse matched filter. Only the common sync and known
// sender symbols enter it. Keep independent locations for subsequent FEC.
impl IQ {
    pub fn blind(&self, mask: &Mask, lo: f64, hi: f64) -> Vec<Peak> {
        let mut fft = FftPlanner::new();
        let mut b = vec![C::default(); 60000];
        b[2200..48000].copy_from_slice(&self.bins[2200..48000]);
        fft.plan_fft_inverse(60000).process(&mut b);
        let forward = fft.plan_fft_forward(60000);
        let mut work = vec![C::default(); forward.get_inplace_scratch_len()];
        let mut z = vec![C::default(); 60000];
        let mut power = vec![0f32; 60000];
        let mut prefix = vec![0f64; 60001];
        let table: Vec<_> = (0..8)
            .map(|k| {
                (0..640)
                    .map(|t| C::from_polar(1., -std::f32::consts::TAU * (t * k) as f32 / 640.))
                    .collect::<Vec<_>>()
            })
            .collect();
        let mut peaks = vec![];
        for offset in (0..=9440).step_by(48) {
            z.fill(C::default());
            for &(k, t) in &mask.pilot {
                let begin = 640 * k;
                for ((v, &x), &q) in z[begin..begin + 640]
                    .iter_mut()
                    .zip(&b[begin + offset..])
                    .zip(&table[t])
                {
                    *v = x * q;
                }
            }
            forward.process_with_scratch(&mut z, &mut work);
            for (i, v) in z.iter().enumerate() {
                power[i] = v.norm_sqr();
                prefix[i + 1] = prefix[i] + power[i] as f64;
            }
            for k in ((lo * 15.) as usize).max(1700)..=((hi * 15.) as usize).min(47000) {
                if power[k] < power[k - 1] || power[k] < power[k + 1] {
                    continue;
                }
                let floor = (prefix[k + 700] - prefix[k - 700]) / 1400.;
                let z = power[k] / (floor as f32).max(1e-14);
                if z > 14.0 {
                    peaks.push(Peak {
                        f: k as f64 / 15.,
                        dt: offset as f64 / 4000. - 0.5,
                        score: z,
                        tag: "sparse",
                        ..Peak::default()
                    });
                }
            }
        }
        let mut out = vec![];
        pick(&mut out, peaks, 16);
        for p in &mut out {
            let a = self.align(p, mask);
            p.f = a.p.f;
            p.dt = a.p.dt;
            p.known = a.sender;
            p.pilot = (a.snr.sqrt() - 0.4 * a.sender).max(0.);
            p.score = a.snr.sqrt() + 0.35 * a.sender;
        }
        out.retain(|q| q.known > 0.5);
        out.sort_by(|a, b| b.score.total_cmp(&a.score));
        out.truncate(8);
        out
    }
}

// Guard isolated analytic lines and short outliers. A single three-bin core
// must contain most of a nine-Hz neighbourhood, unlike hopping FT8 tones.
pub(super) fn condition(mut audio: Vec<f32>) -> Vec<f32> {
    if audio.is_empty() {
        return audio;
    }
    audio.truncate(180_000);
    let mut levels: Vec<_> = audio.iter().step_by(5).map(|x| x.abs()).collect();
    let mid = levels.len() / 2;
    let limit = levels
        .select_nth_unstable_by(mid, f32::total_cmp)
        .1
        .to_owned()
        * 7.6;
    if limit > 1e-12 {
        for x in &mut audio {
            if x.abs() > limit {
                *x = 0.;
            }
        }
    }
    let mut freq = vec![C::default(); 180000];
    for (v, &x) in freq.iter_mut().zip(&audio) {
        v.re = x;
    }
    let mut pl = FftPlanner::<f32>::new();
    pl.plan_fft_forward(180000).process(&mut freq);
    let pw: Vec<_> = freq[..50000].iter().map(C::norm_sqr).collect();
    let mut lines = vec![];
    for i in 2700..46000 {
        if pw[i] <= pw[i - 1] || pw[i] <= pw[i + 1] {
            continue;
        }
        let core = pw[i] + pw[i - 1] + pw[i + 1];
        let total = pw[i - 68..=i + 68].iter().sum::<f32>();
        if core > 0.61 * total && core > 0.36 * pw[i - 480..=i + 480].iter().sum::<f32>() {
            lines.push(i);
        }
    }
    if !lines.is_empty() {
        for &k in &lines {
            for i in k - 9..=k + 9 {
                freq[i] = C::default();
                freq[180000 - i] = C::default();
            }
        }
        pl.plan_fft_inverse(180000).process(&mut freq);
        for (x, v) in audio.iter_mut().zip(freq) {
            *x = v.re / 180000.;
        }
    }
    audio
}
