//! The 05 classifier only consumes 21 sync symbols and the first eight data
//! symbols. Sample these from its original 79×8 power lattice, bilinearly,
//! without generating the unused amplitude LLR rows from frontend.py.
use super::*;

fn peak(l: f32, center: f32, r: f32) -> (f32, f32) {
    let c = l + r - 2. * center;
    ((0.5 * (l - r) / c.min(-1e-6)).clamp(-0.5, 0.5), c)
}

fn tones(p: &[f32], time: f64, bin: f64) -> [f32; 8] {
    // scipy.ndimage.map_coordinates(order=1, mode="nearest") samples the
    // source in f64 and narrows the result to the input dtype.
    let t = time.floor() as usize;
    let (a, b) = (t * BINS, (t + 1).min(FRAMES - 1) * BINS);
    let y = time - t as f64;
    let low = bin.floor() as usize;
    let x = bin - low as f64;
    std::array::from_fn(|tone| {
        let j = low + tone * 4;
        (f64::from(p[a + j]) * (1. - y) * (1. - x)
            + f64::from(p[a + j + 1]) * (1. - y) * x
            + f64::from(p[b + j]) * y * (1. - x)
            + f64::from(p[b + j + 1]) * y * x) as f32
    })
}

// NumPy pairwise sum along the contiguous length-eight tone axis.
fn sum8([a, b, c, d, e, f, g, h]: [f32; 8]) -> f32 {
    ((a + b) + (c + d)) + ((e + f) + (g + h))
}

#[derive(Default, Clone, Copy)]
struct Score {
    count: f32,
    signal: f32,
    other: f32,
}
impl Score {
    fn observe(&mut self, w: f32, r: f32) {
        if w > r {
            self.count += 1.;
            self.signal += w;
            self.other += r;
        }
    }
    fn ratio(self) -> f32 {
        self.signal / self.other.max(1e-6)
    }
}

pub(super) fn extract(p: &[f32], q: &[f32], t: usize, b: usize) -> Candidate {
    let center = q[t * WIDTH + b];
    let (df, fc) = peak(q[t * WIDTH + b - 1], center, q[t * WIDTH + b + 1]);
    let (dt, tc) = peak(
        q[t.saturating_sub(1) * WIDTH + b],
        center,
        q[(t + 1).min(GRID - 1) * WIDTH + b],
    );
    let tf = (t as f64 + f64::from(dt)).clamp(0., (GRID - 1) as f64);
    let bf = (LOW + b) as f64 + f64::from(df);
    let dt = tf * 0.04 - 0.5;
    let f = bf * (12_000. / FFT as f64);
    let mut hist = [0_f32; 8];
    let mut scores = [Score::default(); 4];
    let mut wild = [0_f32; 7];
    let mut sum_wins = 0.;
    for (block, start) in START.into_iter().enumerate() {
        for (k, tone) in COSTAS.into_iter().enumerate() {
            let bins = tones(p, tf + ((start + k) * 4) as f64, bf);
            let win = bins[tone];
            let other = ((sum8(bins) - win) / 7.).max(1e-6);
            let rank = bins.iter().filter(|&&v| v > win).count();
            hist[rank] += 1.;
            wild[k] += win - other;
            scores[0].observe(win, other);
            scores[block + 1].observe(win, other);
            sum_wins += win;
        }
    }
    let snr = 10. * (((sum_wins / 21. - 1.).max(0.05)) / 400.).log10();
    let mut top = 0;
    let mut zeros = [0_f32; 8];
    let mut side = 0.;
    for (i, zero) in zeros.iter_mut().enumerate() {
        let e = tones(p, tf + ((7 + i) * 4) as f64, bf);
        // np.argmax resolves ties in favor of the first index.
        top += usize::from(e[1..].iter().all(|&v| v <= e[0]));
        *zero = e[0];
        side += e[1..].iter().sum::<f32>();
    }
    let rscq = if top >= 3 {
        (sum8(zeros) / 8.) / (side / 56.).max(1e-6)
    } else {
        0.
    };
    let skip = hist[0] < 6. && hist[7] + hist[6] > hist[0];
    let features = [
        snr,
        dt.abs() as f32,
        f as f32,
        hist[0],
        hist[1],
        center,
        scores[0].count,
        scores[1].count,
        scores[2].count,
        scores[3].count,
        wild.into_iter().filter(|&v| v > 0.).count() as f32,
        scores[0].ratio(),
        scores[1].ratio(),
        scores[2].ratio(),
        scores[3].ratio(),
        rscq,
        dt as f32,
        (f - 1500.) as f32,
        fc,
        tc,
        hist[0],
        hist[1],
        hist[2],
        hist[3],
        hist[4],
        hist[5],
        hist[6],
        hist[7],
        u8::from(skip) as f32,
    ];
    Candidate {
        point: Point::new(f, dt, f64::from(center)),
        features,
    }
}
