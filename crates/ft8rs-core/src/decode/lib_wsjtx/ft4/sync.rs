//! sync4d, twkfreq1 and get_ft4_bitmetrics (WSJT-X and JTDX).
use super::{Native, C, COSTAS, GRAY};
use rustfft::FftPlanner;
use std::{f32::consts::TAU, sync::OnceLock};

type SyncRef = [[C; 64]; 4];
fn references() -> &'static [SyncRef] {
    static TABLE: OnceLock<Vec<SyncRef>> = OnceLock::new();
    TABLE.get_or_init(|| {
        (-16..=16)
            .map(|df| {
                let step = C::from_polar(1., df as f32 * (TAU / (12000. / 18. / 2.)));
                COSTAS.map(|tones| {
                    let mut phase = 0.;
                    let mut w = C::new(1., 0.);
                    std::array::from_fn(|j| {
                        w *= step;
                        let z = w * C::from_polar(1., phase);
                        phase = (phase + TAU * tones[j / 16] as f32 / 16.) % TAU;
                        z.conj()
                    })
                })
            })
            .collect()
    })
}

fn sync(data: &[C], start: i32, refs: &SyncRef) -> f32 {
    let mut score = 0.;
    for (block, r) in refs.iter().enumerate() {
        let k = start + block as i32 * 1056;
        let (offset, skip, count) = if k < 0 && block == 0 {
            let pairs = (k + 127) / 2;
            if pairs <= 16 {
                continue;
            }
            (0, 63 - pairs as usize, pairs as usize + 1)
        } else if k + 128 > data.len() as i32 && block == 3 {
            let pairs = (data.len() as i32 - k) / 2;
            if pairs <= 16 {
                continue;
            }
            (k as usize, 0, pairs as usize)
        } else if k >= 0 && k + 128 <= data.len() as i32 {
            (k as usize, 0, 64)
        } else {
            continue;
        };
        let mut z = C::default();
        let samples = &data[offset..offset + 2 * count - 1];
        for (&v, &w) in samples.iter().step_by(2).zip(&r[skip..]) {
            z += v * w;
        }
        score += z.norm() / 64.;
    }
    score
}

pub(super) fn search(data: &[C], (lo, hi): (i32, i32)) -> (f32, i32, i32) {
    let table = references();
    let mut best = (-99., 0, 0);
    for step in [4, 1] {
        let (freq, times) = if step == 4 {
            ((-12..=12).step_by(3), lo..=hi)
        } else {
            (
                (best.1 - 4..=best.1 + 4).step_by(1),
                best.2 - 5..=best.2 + 5,
            )
        };
        best = (-99., 0, 0);
        for df in freq {
            for start in times.clone().step_by(step) {
                let score = sync(data, start, &table[(df + 16) as usize]);
                if score > best.0 {
                    best = (score, df, start);
                }
            }
        }
    }
    best
}

pub(super) fn metrics<D: Native>(
    data: &[C],
    start: i32,
    planner: &mut FftPlanner<f32>,
) -> Option<[[f32; 174]; 3]> {
    let fft = planner.plan_fft_forward(32);
    let mut symbols = [[C::default(); 4]; 103];
    let mut good = 0;
    for (k, sym) in symbols.iter_mut().enumerate() {
        let mut x: [C; 32] = std::array::from_fn(|i| {
            let j = (32 * k + i) as i32;
            // Upstream crops both ends when the signal starts before the buffer.
            if start < 0 && j >= 3296 + start {
                return C::default();
            }
            data.get((j + start) as usize).copied().unwrap_or_default()
        });
        D::weight_edges(&mut x);
        fft.process(&mut x);
        sym.copy_from_slice(&x[..4]);
        if k % 33 < 4 {
            let mut strongest = 0;
            for i in 1..4 {
                if sym[i].norm_sqr() > sym[strongest].norm_sqr() {
                    strongest = i;
                }
            }
            good += usize::from(strongest == COSTAS[k / 33][k % 33]);
        }
    }
    if good < 8 {
        return None;
    }
    let mut raw = [[0f32; 206]; 3];
    for (index, size) in [1, 2, 4].into_iter().enumerate() {
        for (group, chunk) in symbols.chunks_exact(size).enumerate() {
            let mut maxima = [[0f32; 2]; 8];
            for word in 0..1usize << (size * 2) {
                let mut z = C::default();
                for (k, row) in chunk.iter().enumerate() {
                    z += row[GRAY[(word >> (2 * (size - 1 - k))) & 3]];
                }
                let value = z.norm();
                for (j, m) in maxima[..size * 2].iter_mut().enumerate() {
                    let bit = (word >> (2 * size - 1 - j)) & 1;
                    m[bit] = m[bit].max(value);
                }
            }
            for (j, m) in maxima[..size * 2].iter().enumerate() {
                raw[index][group * size * 2 + j] = m[1] - m[0];
            }
        }
    }
    let [single, pairs, quads] = &mut raw;
    pairs[204..].copy_from_slice(&single[204..]);
    quads[200..].copy_from_slice(&pairs[200..]);
    let mut correct = 0;
    for (b, tones) in COSTAS.iter().enumerate() {
        for (j, &tone) in tones.iter().enumerate() {
            for bit in 0..2 {
                correct += usize::from(
                    (raw[0][66 * b + 2 * j + bit] >= 0.) == ((GRAY[tone] >> (1 - bit)) & 1 == 1),
                );
            }
        }
    }
    if correct < 20 {
        return None;
    }
    Some(raw.map(|bits| {
        let mean_square = bits.iter().map(|v| v * v).sum::<f32>() / 206.;
        let scale = D::sigma(&bits, mean_square);
        std::array::from_fn(|i| 2.83 * (bits[8 + 66 * (i / 58) + i % 58] / scale))
    }))
}
