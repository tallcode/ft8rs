//! Reference-waveform fit, data-symbol admission and regularized cancellation.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct WaveformFit {
    pub f: f64,
    pub dt: f64,
    pub score: f64,
    pub data_score: f64,
    pub minimum_block: f64,
}
impl WaveformFit {
    pub fn data_supported(self) -> bool {
        self.data_score.is_finite()
            && self.data_score >= 100.0
            && self.minimum_block.is_finite()
            && self.minimum_block >= 5.0
    }
    pub fn supported(self) -> bool {
        self.score.is_finite() && self.score > MIN_SCORE && self.data_supported()
    }
}

/// Interpolate the 12 kHz reference once per timing hypothesis. All frequency
/// trials at this delay see the same unrotated template and observation span.
pub(super) struct FitTemplate {
    pub(super) start: f64,
    pub(super) first: usize,
    pub(super) values: Vec<C>,
}

impl FitTemplate {
    pub(super) fn new(re: &[f64], im: &[f64], observed_end: usize, dt: f64) -> Self {
        let start = (dt + 0.5) * 200.0;
        let first = start.ceil().max(0.0) as usize;
        let last = (start + re.len() as f64 / 60.0)
            .floor()
            .min(observed_end as f64 - 1.0) as usize;
        let mut values = Vec::with_capacity((last + 1).saturating_sub(first));
        // Interpolating the observation would bias timing toward integer samples.
        for j in first..=last {
            let source = (j as f64 - start) * 60.0;
            let i = source.floor() as usize;
            let x = source - i as f64;
            if i + 1 >= re.len() {
                break;
            }
            values.push(C::new(
                re[i] * (1.0 - x) + re[i + 1] * x,
                im[i] * (1.0 - x) + im[i + 1] * x,
            ));
        }
        Self {
            start,
            first,
            values,
        }
    }

    pub(super) fn score(&self, band: &Band, f: f64) -> f64 {
        let rotation = C::from_polar(1.0, TAU * (f - band.center) / 200.0);
        let mut phase = C::from_polar(
            1.0,
            TAU * (f - band.center) * (self.first as f64 - self.start) / 200.0,
        );
        let mut z = C::new(0.0, 0.0);
        let mut en = 0.0;
        let observed = band.samples.get(self.first..).unwrap_or_default();
        for (&sample, &reference) in observed.iter().zip(&self.values) {
            let v = reference * phase;
            z += sample * v.conj();
            // Keep the energy after rotation, including the original rounding.
            en += v.norm_sqr();
            phase *= rotation;
        }
        z.norm_sqr() / en.max(1e-15)
    }
}

pub(super) fn fit_message(audio: &[f64], row: &Row, deadline: Instant) -> Option<WaveformFit> {
    let tones = row.tones?;
    if !valid_tones(&tones) || !row.f.is_finite() || !row.dt.is_finite() {
        return None;
    }
    let (re, im) = crate::decode::gen_ft8wave::gen_ft8wave(&tones, 0.0);
    let band = Band::new(audio, row.f + 22.0);
    let mut best = (0.0, row.f, row.dt);
    // Preserve the three anchors, frequency-major tie order and deadline checks.
    let grids = [
        (40, 4, 0.025, 0.005),
        (3, 2, 0.005, 0.001),
        (5, 2, 0.0005, 0.00025),
    ];
    for (level, (nf, nt, df, dt)) in grids.into_iter().enumerate() {
        let (_, anchor_f, anchor_t) = best;
        let mut templates = Vec::with_capacity(9);
        for fi in -nf..=nf {
            if level == 0 && Instant::now() >= deadline {
                return None;
            }
            if templates.is_empty() {
                templates.extend((-nt..=nt).map(|ti| {
                    let t = anchor_t + ti as f64 * dt;
                    (t, FitTemplate::new(&re, &im, band.observed_end, t))
                }));
            }
            let f = anchor_f + fi as f64 * df;
            for (t, template) in &templates {
                let score = template.score(&band, f);
                if score > best.0 {
                    best = (score, f, *t);
                }
            }
        }
    }
    let n0 = variance(&band.spectra(best.1, best.2, 0.0)) / 32.0;
    let start = (best.2 + 0.5) * 200.0;
    let mut z = [C::new(0.0, 0.0); 3];
    let mut energy = [0.0; 3];
    let mut counts = [0usize; 3];
    let first = start.ceil().max(0.0) as usize;
    let last = (start + re.len() as f64 / 60.0)
        .floor()
        .min(band.observed_end as f64 - 1.0) as usize;
    let rotation = C::from_polar(1.0, TAU * (best.1 - band.center) / 200.0);
    let mut phase = C::from_polar(
        1.0,
        TAU * (best.1 - band.center) * (first as f64 - start) / 200.0,
    );
    for j in first..=last {
        let source = (j as f64 - start) * 60.0;
        let i = source.floor() as usize;
        if i + 1 >= re.len() {
            break;
        }
        let symbol = i / 1920;
        let data_index = match symbol {
            7..=35 => Some(symbol - 7),
            43..=71 => Some(symbol - 43 + 29),
            _ => None,
        };
        if let Some(data) = data_index {
            let group = (data / 20).min(2);
            let x = source - i as f64;
            let v = C::new(
                re[i] * (1.0 - x) + re[i + 1] * x,
                im[i] * (1.0 - x) + im[i + 1] * x,
            ) * phase;
            z[group] += band.samples[j] * v.conj();
            energy[group] += v.norm_sqr();
            counts[group] += 1;
        }
        phase *= rotation;
    }
    let total = z.iter().sum::<C>();
    let data_score = total.norm_sqr() / energy.iter().sum::<f64>().max(1e-15) / n0;
    let direction = total / total.norm().max(1e-15);
    let minimum_block = (0..3)
        .map(|g| {
            let projection = (z[g] * direction.conj()).re;
            if counts[g] < 128 || projection <= 0.0 {
                return 0.0;
            }
            projection.powi(2) / energy[g].max(1e-15) / n0
        })
        .fold(f64::INFINITY, f64::min);
    Some(WaveformFit {
        f: best.1,
        dt: best.2,
        score: best.0 / n0,
        data_score,
        minimum_block,
    })
}

const CANCEL_RADIUS: isize = 1920;

fn cancellation_window() -> &'static [f64] {
    static WEIGHTS: OnceLock<Vec<f64>> = OnceLock::new();
    WEIGHTS.get_or_init(|| {
        (-CANCEL_RADIUS..=CANCEL_RADIUS)
            .map(|offset| {
                0.5 + 0.5 * (std::f64::consts::PI * offset as f64 / CANCEL_RADIUS as f64).cos()
            })
            .collect()
    })
}

pub(super) fn cancel_smooth(audio: &[f64], row: &Row, f: f64, dt: f64) -> Vec<f64> {
    let tones = row.tones.expect("validated original tones");
    let (re, im) = crate::decode::gen_ft8wave::gen_ft8wave(&tones, f);
    let start = ((dt + 0.5) * FS).round() as isize;
    let mut global = [0.0; 5];
    for i in 0..re.len() {
        let j = start + i as isize;
        if !(0..audio.len() as isize).contains(&j) {
            continue;
        }
        let a = re[i];
        let b = im[i];
        global[0] += a * a;
        global[1] += b * b;
        global[2] += a * b;
        global[3] += audio[j as usize] * a;
        global[4] += audio[j as usize] * b;
    }
    let det = (global[0] * global[1] - global[2] * global[2]).max(1e-15);
    let prior_a = (global[3] * global[1] - global[4] * global[2]) / det;
    let prior_b = (global[4] * global[0] - global[3] * global[2]) / det;
    let hop = 1920usize;
    let window = cancellation_window();
    let nodes = re.len().div_ceil(hop) + 1;
    let mut coeff = Vec::new();
    for node in 0..nodes {
        let center = (node * hop) as isize;
        let mut aa = 0.0;
        let mut bb = 0.0;
        let mut ab = 0.0;
        let mut ya = 0.0;
        let mut yb = 0.0;
        for (index, &w) in window.iter().enumerate() {
            let offset = index as isize - CANCEL_RADIUS;
            let i = center + offset;
            let j = start + i;
            if i < 0 || i >= re.len() as isize || j < 0 || j >= audio.len() as isize {
                continue;
            }
            let a = re[i as usize];
            let b = im[i as usize];
            let y = audio[j as usize];
            aa += w * a * a;
            bb += w * b * b;
            ab += w * a * b;
            ya += w * y * a;
            yb += w * y * b;
        }
        // One symbol of ridge support towards the whole-frame channel.
        // Suppresses rapid fitting of unrelated weak energy into this model.
        let ridge = 960.0;
        aa += ridge;
        bb += ridge;
        ya += ridge * prior_a;
        yb += ridge * prior_b;
        let det = (aa * bb - ab * ab).max(1e-15);
        coeff.push(((ya * bb - yb * ab) / det, (yb * aa - ya * ab) / det));
    }
    let mut out = audio.to_vec();
    for i in 0..re.len() {
        let j = start + i as isize;
        if j < 0 || j >= out.len() as isize {
            continue;
        }
        let node = i / hop;
        let x = (i % hop) as f64 / hop as f64;
        let a = coeff[node].0 * (1.0 - x) + coeff[node + 1].0 * x;
        let b = coeff[node].1 * (1.0 - x) + coeff[node + 1].1 * x;
        out[j as usize] -= a * re[i] + b * im[i];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_template_matches_direct_fit_at_fractional_and_clipped_delays() {
        let re: Vec<_> = (0..601).map(|i| (i as f64 * 0.17).cos()).collect();
        let im: Vec<_> = (0..601).map(|i| (i as f64 * 0.17).sin()).collect();
        let band = Band {
            samples: (0..23)
                .map(|i| C::from_polar(1.0, i as f64 * 0.31))
                .collect(),
            observed_end: 23,
            center: 1240.5,
        };
        for dt in [-0.56, -0.5125, -0.5, -0.49475, -0.415, -0.35] {
            let template = FitTemplate::new(&re, &im, band.observed_end, dt);
            for f in [1218.125, 1240.5, 1242.001] {
                let start = (dt + 0.5) * 200.0;
                let first = start.ceil().max(0.0) as usize;
                let last = (start + re.len() as f64 / 60.0)
                    .floor()
                    .min(band.observed_end as f64 - 1.0) as usize;
                let rotation = C::from_polar(1.0, TAU * (f - band.center) / 200.0);
                let mut phase = C::from_polar(
                    1.0,
                    TAU * (f - band.center) * (first as f64 - start) / 200.0,
                );
                let mut z = C::new(0.0, 0.0);
                let mut en = 0.0;
                for j in first..=last {
                    let source = (j as f64 - start) * 60.0;
                    let i = source.floor() as usize;
                    if i + 1 >= re.len() {
                        break;
                    }
                    let x = source - i as f64;
                    let v = C::new(
                        re[i] * (1.0 - x) + re[i + 1] * x,
                        im[i] * (1.0 - x) + im[i + 1] * x,
                    ) * phase;
                    z += band.samples[j] * v.conj();
                    en += v.norm_sqr();
                    phase *= rotation;
                }
                let direct = z.norm_sqr() / en.max(1e-15);
                assert_eq!(
                    template.score(&band, f).to_bits(),
                    direct.to_bits(),
                    "{dt} {f}"
                );
            }
        }
    }

    #[test]
    fn cancellation_window_matches_all_original_offsets() {
        let window = cancellation_window();
        assert_eq!(window.len(), 3841);
        for offset in -1920..=1920 {
            let weight = 0.5 + 0.5 * (std::f64::consts::PI * offset as f64 / 1920.0).cos();
            assert_eq!(window[(offset + 1920) as usize].to_bits(), weight.to_bits());
        }
    }
}
