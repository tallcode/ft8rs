// Source: ft8rs 7271a73 decode/experiment/neural/reference/signal.rs via B13 detail.
use super::*;
pub fn scan(audio: &[f64], low: f64, high: f64, shift: f64, deadline: Instant) -> Vec<Peak> {
    let first = (low / GRID).floor() as usize;
    let width = ((high / GRID).floor() as usize - first).max(1);
    if Instant::now() >= deadline {
        return vec![];
    }
    let spec = STFT.run((audio.to_vec(), first, width));
    if Instant::now() >= deadline {
        return vec![];
    }
    SCAN.run((spec, first, width, low, high, shift))
}
const STFT: Port<(Vec<f64>, usize, usize), Vec<Vec<f64>>> = Port::new("spectrum.reference.stft");
type SearchInput = (Vec<Vec<f64>>, usize, usize, f64, f64, f64);
const SCAN: Port<SearchInput, Vec<Peak>> = Port::new("search.reference");
pub(super) fn register(r: &mut Registry) {
    r.add(&STFT, "reference.stft.v1", |(audio, first, width)| {
        spectra(audio, *first, *width)
    });
    r.add(
        &SCAN,
        "reference.costas.v1",
        |(spec, first, width, a, b, d)| search(spec, *first, *width, *a, *b, *d),
    );
}
fn spectra(audio: &[f64], first: usize, width: usize) -> Vec<Vec<f64>> {
    let fft = FftPlanner::new().plan_fft_forward(2 * SYMBOL);
    let mut z = vec![C::default(); 2 * SYMBOL];
    let mut scratch = vec![C::default(); fft.get_inplace_scratch_len()];
    let mut spec = Vec::new();
    for window in audio.windows(SYMBOL).step_by(480) {
        z[SYMBOL..].fill(C::default());
        for (v, &a) in z.iter_mut().zip(window) {
            *v = C::new(a, 0.)
        }
        fft.process_with_scratch(&mut z, &mut scratch);
        spec.push(
            z[first..first + width + 14]
                .iter()
                .map(|x| x.norm_sqr() as f32 as f64)
                .collect::<Vec<_>>(),
        );
    }
    spec
}
fn search(
    spec: &[Vec<f64>],
    first: usize,
    width: usize,
    low: f64,
    high: f64,
    shift: f64,
) -> Vec<Peak> {
    let offset = (shift * 25.).round_ties_even() as i32;
    let med = super::super::super::shared::ranks64(
        &spec.iter().map(|x| &x[..]).collect::<Vec<_>>(),
        width,
    );
    let mut ratios = vec![0.; width * 127];
    ratios
        .par_chunks_exact_mut(width)
        .enumerate()
        .for_each(|(index, row)| {
            let mut noise = vec![0.; width];
            let lag = index as i32 - 51 + offset;
            noise.fill(0.);
            for base in BLOCKS {
                for (k, &tone) in SYNC.iter().enumerate() {
                    let Some(bins) = spec.get((lag + 4 * (base + k) as i32) as usize) else {
                        continue;
                    };
                    let rank = &med[(lag + 4 * (base + k) as i32) as usize];
                    for (i, v) in row.iter_mut().enumerate() {
                        let x = bins[i + 2 * tone];
                        *v += x;
                        let [lo, hi] = rank[i];
                        noise[i] += if x <= lo { hi } else { lo };
                    }
                }
            }
            for (r, v) in row.iter_mut().zip(&noise) {
                *r /= v.max(1e-12)
            }
        });

    let mut values = ratios[25 * width..].to_vec();
    let mid = values.len() / 2;
    let (lower, top, _) = values.select_nth_unstable_by(mid, f64::total_cmp);
    let scale = ((*top + lower.iter().copied().fold(0f64, f64::max)) * 0.885).max(1e-9);
    let mut peaks = vec![[(0usize, 0f64); 4]; width];
    for (i, p) in peaks.iter_mut().enumerate() {
        let best = |range: std::ops::Range<usize>, avoid: Option<usize>| {
            range
                .filter(|&k| avoid.is_none_or(|a| k.abs_diff(a) > 10))
                .map(|k| (k, ratios[k * width + i] / scale))
                .max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)))
                .unwrap()
        };
        p[0] = best(25..127, None);
        p[1] = best(25..127, Some(p[0].0));
        p[2] = best(48..94, None);
        p[3] = best(0..25, None);
    }
    let mut out = vec![];
    let mut early = vec![];
    for (i, p) in peaks.iter().enumerate() {
        let mut picked = [false; 127];
        for (track, &(index, score)) in p.iter().enumerate() {
            if score < 1.30
                || (track == 3 && (score < 3. || score <= p[0].1))
                || (i > 0 && peaks[i - 1][track].1 > score)
                || (i + 1 < width && peaks[i + 1][track].1 > score)
                || picked[index]
            {
                continue;
            }
            picked[index] = true;
            let list = if track == 3 { &mut early } else { &mut out };
            list.push(Peak {
                origin: 0.,
                f: (first + i) as f64 * GRID,
                dt: (index as i32 - 63 + offset) as f64 / 25.,
                score,
            });
        }
    }
    out.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then(b.f.total_cmp(&a.f))
            .then(b.dt.total_cmp(&a.dt))
    });
    out.truncate(((900. * (high - low) / 3850.).round_ties_even() as usize).clamp(600, 1200));
    early.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then(b.f.total_cmp(&a.f))
            .then(b.dt.total_cmp(&a.dt))
    });
    out.extend(early);
    out
}
