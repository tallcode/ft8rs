//! Batch 18. Equivalent frequency-lane evaluation for ft8rs 7271a73
//! decode/experiment/waveform.rs::FitTemplate::score and batch 17
//! src/receiver/verify/reposition.rs::registration. Only the independent
//! frequencies are batched. Never split or reorder a sample reduction.
use super::{Band, FitTemplate, C};
use std::f64::consts::TAU;

pub(in super::super) const LANES: usize = 4;
type Lanes = [f64; LANES];

// Frequencies outside the final partial group are padding, never read.
pub(in super::super) fn frequencies(anchor: f64, fi: i32, nf: i32, df: f64) -> Lanes {
    std::array::from_fn(|i| anchor + (fi + i as i32).min(nf) as f64 * df)
}

struct Mixer {
    re: Lanes,
    im: Lanes,
    step_re: Lanes,
    step_im: Lanes,
}

impl Mixer {
    fn new(template: &FitTemplate, band: &Band, frequencies: Lanes) -> Self {
        let step = frequencies.map(|f| C::from_polar(1., TAU * (f - band.center) / 200.));
        let phase = frequencies.map(|f| {
            C::from_polar(
                1.,
                TAU * (f - band.center) * (template.first as f64 - template.start) / 200.,
            )
        });
        Self {
            re: phase.map(|z| z.re),
            im: phase.map(|z| z.im),
            step_re: step.map(|z| z.re),
            step_im: step.map(|z| z.im),
        }
    }

    // Same operations as reference * phase, sample * v.conj(), phase *= step.
    // Keep real and imaginary components contiguous for auto-vectorization.
    #[inline(always)]
    fn correlate<const ENERGY: bool>(&mut self, samples: &[C], refs: &[C]) -> ([C; LANES], Lanes) {
        let mut zr = [0.; LANES];
        let mut zi = [0.; LANES];
        let mut en = [0.; LANES];
        let mut pr = self.re;
        let mut pi = self.im;
        let dr = self.step_re;
        let di = self.step_im;
        for (&x, &r) in samples.iter().zip(refs) {
            for i in 0..LANES {
                let a = pr[i];
                let b = pi[i];
                let vr = r.re * a - r.im * b;
                let vi = r.re * b + r.im * a;
                zr[i] += x.re * vr - x.im * (-vi);
                zi[i] += x.re * (-vi) + x.im * vr;
                if ENERGY {
                    en[i] += vr * vr + vi * vi;
                }
                pr[i] = a * dr[i] - b * di[i];
                pi[i] = b * dr[i] + a * di[i];
            }
        }
        self.re = pr;
        self.im = pi;
        (std::array::from_fn(|i| C::new(zr[i], zi[i])), en)
    }
}

pub(in super::super) fn frame(template: &FitTemplate, band: &Band, f: Lanes) -> Lanes {
    let observed = band.samples.get(template.first..).unwrap_or_default();
    let (z, en) = Mixer::new(template, band, f).correlate::<true>(observed, &template.values);
    std::array::from_fn(|i| z[i].norm_sqr() / en[i].max(1e-15))
}

pub(in super::super) fn register(template: &FitTemplate, band: &Band, f: Lanes) -> Lanes {
    let mut mixer = Mixer::new(template, band, f);
    let mut blocks = [[C::new(0., 0.); LANES]; 4];
    let mut start = 0;
    // Phase is continuous across all seven intervals. Each interval starts
    // a new sum and contributes it to its original data/Costas block.
    for (end, group) in [(7, 3), (27, 0), (36, 1), (43, 3), (54, 1), (72, 2), (79, 3)] {
        let limit = ((template.start + end as f64 * 32.).ceil() as usize)
            .saturating_sub(template.first)
            .min(template.values.len());
        let (z, _) = mixer.correlate::<false>(
            &band.samples[template.first + start..template.first + limit],
            &template.values[start..limit],
        );
        for i in 0..LANES {
            blocks[group][i] += z[i];
        }
        start = limit;
    }
    std::array::from_fn(|i| {
        let data = blocks[0][i] + blocks[1][i] + blocks[2][i];
        let direction = data / data.norm().max(1e-15);
        let coherence = blocks[..3]
            .iter()
            .map(|z| (z[i] * direction.conj()).re.max(0.))
            .product::<f64>();
        (data + blocks[3][i]).norm_sqr() * coherence
    })
}
