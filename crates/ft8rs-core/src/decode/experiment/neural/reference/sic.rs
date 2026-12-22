use super::*;
// Local reference for estimating the channel, never emitted as audio.
// The Gaussian frequency pulse spans three symbols. Extend the two
// boundary tones when evaluating the convolution at the frame edges.
fn reference(row: &StreamDecodedMessage) -> (Vec<f64>, Vec<f64>) {
    use std::f64::consts::{LN_2, PI, TAU};
    const S: usize = 1920;
    const N: usize = 79 * S;
    static PULSE: OnceLock<Vec<[f64; 3]>> = OnceLock::new();
    let table = PULSE.get_or_init(|| {
        (0..S)
            .map(|sample| {
                let c = 2. * PI * (2. / LN_2).sqrt();
                std::array::from_fn(|i| {
                    let t = sample as f64 / S as f64 + 0.5 - i as f64;
                    (libm::erf(c * (t + 0.5)) - libm::erf(c * (t - 0.5))) * PI / S as f64
                })
            })
            .collect()
    });
    let mut phase = 0.;
    let mut re = Vec::with_capacity(N);
    let mut im = Vec::with_capacity(N);
    for j in 0usize..79 {
        let tones = [j.saturating_sub(1), j, (j + 1).min(78)].map(|k| row.itone[k] as f64);
        for (k, co) in table.iter().enumerate() {
            let i = j * S + k;
            let edge = i.min(N - 1 - i).min(S / 8);
            let gain = if edge == S / 8 {
                1.
            } else {
                0.5 - 0.5 * (PI * edge as f64 / (S / 8) as f64).cos()
            };
            let (q, r) = f64::sin_cos(phase);
            re.push(r * gain);
            im.push(q * gain);
            phase +=
                TAU * row.freq / 12000. + co[0] * tones[0] + co[1] * tones[1] + co[2] * tones[2];
        }
    }
    (re, im)
}
use std::sync::OnceLock;
pub(super) fn remove(audio: &mut [f64], row: &StreamDecodedMessage, dsp: &rayon::ThreadPool) {
    let (re, im) = reference(row);
    let origin = ((0.5 + row.dt) * 12000.).round_ties_even() as isize;
    let power = |delta: isize| {
        let offset = origin + delta;
        let mut energy = 0.;
        for j in (0..re.len() / 960).map(|i| 960 * i) {
            let lo = j.max((-offset).max(0) as usize);
            let hi = (j + 960).min((audio.len() as isize - offset).max(0) as usize);
            if hi <= lo {
                continue;
            }
            let x = &audio[(lo as isize + offset) as usize..(hi as isize + offset) as usize];
            let mut u = 0.;
            let mut v = 0.;
            for ((&a, &r), &t) in x.iter().zip(&re[lo..hi]).zip(&im[lo..hi]) {
                u += a as f64 * r;
                v += a as f64 * t;
            }
            energy += u * u + v * v;
        }
        energy
    };
    let choose = |c: isize, range: i32, step: isize| {
        dsp.install(|| {
            (-range..=range)
                .into_par_iter()
                .map(|k| {
                    let d = c + k as isize * step;
                    (d, power(d))
                })
                .max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)))
                .unwrap()
        })
        .0
    };
    let origin = origin + choose(choose(0, 12, 4), 3, 1);
    let first = (-origin).max(0) as usize;
    let last = ((audio.len() as isize - origin).max(0) as usize).min(re.len());
    if last <= first + 1920 {
        return;
    }
    static TABLE: OnceLock<Vec<(f64, f64)>> = OnceLock::new();
    let phase = TABLE.get_or_init(|| {
        (0..4000)
            .map(|i| (std::f64::consts::TAU * i as f64 / 4000.).sin_cos())
            .collect()
    });
    // Outside the input, zero pad the signal but keep the reference
    // energy so the partial-symbol edge has the correct denominator.
    let mut padded = vec![0.; re.len()];
    let segment = &mut audio[(first as isize + origin) as usize..(last as isize + origin) as usize];
    padded[first..last].copy_from_slice(segment);
    let x = &mut padded;
    let begin = first;
    let first = 0;
    // Six-tenths-second fades can change substantially over a frame. Fit a
    // complex gain per sample under a local Hann window (radius 2000 samples).
    let data: Vec<[f64; 3]> = x
        .iter()
        .enumerate()
        .map(|(i, &a)| {
            let j = i + first;
            [
                a as f64 * re[j],
                a as f64 * im[j],
                re[j] * re[j] + im[j] * im[j],
            ]
        })
        .collect();
    let mut moment = [[0f64; 3]; 3];
    let update = |m: &mut [[f64; 3]; 3], j: usize, sign: f64| {
        let (si, co) = phase[j % 4000];
        for k in 0..3 {
            let z = data[j][k] * sign;
            m[k][0] += z;
            m[k][1] += z * si;
            m[k][2] += z * co
        }
    };
    for j in 0..2000.min(x.len()) {
        update(&mut moment, j, 1.)
    }
    for i in 0..x.len() {
        if i + 2000 < x.len() {
            update(&mut moment, i + 2000, 1.)
        }
        if i > 2000 {
            update(&mut moment, i - 2001, -1.)
        }
        let (si, co) = phase[i % 4000];
        let [u, v, w] = moment.map(|r| r[0] + si * r[1] + co * r[2]);
        x[i] -= (2. * (re[i + first] * u + im[i + first] * v) / w.max(0.002)) as f64;
    }
    segment.copy_from_slice(&x[begin..last]);
}
