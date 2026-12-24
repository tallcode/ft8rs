//! Acceptance checks on the audio used for this carrier. None of the
//! alternatives can reach the output or change the receiver state.
use super::super::{subcode, tones};
use super::{data, projections, Carrier, Instant, C, SYNC, TAU};
pub(super) mod edges;
mod frame_fit;

pub(super) struct Observation<'a> {
    pub audio: &'a [f32],
    pub t: i32,
    pub hz: f32,
    pub sigma: f32,
    pub deadline: Option<Instant>,
}

impl Observation<'_> {
    pub(super) fn ambiguous_subcode(&self, hit: &subcode::Candidate) -> bool {
        let Self {
            audio,
            t,
            hz,
            sigma,
            deadline,
        } = *self;
        let w = &hit.word;
        // In a fade the symbol-center projections can have a small
        // margin even when the transitions strongly favor this word.
        let uncertain = hit.check_margin && !reliable(audio, t, hz, sigma, w, hit.suffix, deadline);
        if hit.suffix == 0 && uncertain {
            return true;
        }
        hit.suffix != 0 && conflict(audio, t, hz, sigma, w, deadline)
            || edges::reject(self, w, hit.suffix, uncertain)
    }
    pub(super) fn ambiguous_fec(&self, w: &[u8; 174], msg: &str, weak: bool) -> bool {
        let Self {
            audio,
            t,
            hz,
            sigma,
            deadline,
        } = *self;
        let unresolved = msg
            .split_ascii_whitespace()
            .filter(|s| *s == "<...>")
            .count()
            == 2;
        unresolved && edges::unresolved(audio, t, hz, sigma, w, deadline)
            || weak && slipped(audio, t, hz, sigma, deadline)
    }
}

fn rephase(audio: &[f32], t: i32, f: f32, sigma: f32) -> Carrier {
    let mut z = [C::default(); 4];
    for idx in t..t + 576 * 103 {
        let phase = -std::f64::consts::TAU * f as f64 * idx as f64 / 12000.;
        let mut x = C::from_polar(1., (phase % std::f64::consts::TAU) as f32) * audio[idx as usize];
        let step = C::from_polar(1., -TAU * ((idx - t) % 576) as f32 / 576.);
        for v in &mut z {
            *v += x;
            x *= step
        }
    }
    Carrier {
        freq: f,
        phase: z.iter().copied().sum::<C>().arg(),
        offset: 0.,
        primary: true,
        sigma,
        score: 0.,
    }
}

// Re-evaluate a weak full-rate hypothesis with an independently estimated
// carrier phase. These correlated alternatives test the local score gap only.
fn reliable(
    audio: &[f32],
    t0: i32,
    freq: f32,
    sigma: f32,
    word: &[u8; 174],
    suffix: u16,
    deadline: Option<Instant>,
) -> bool {
    let mut peak = 0f32;
    let mut gap = 0f32;
    let mut narrow = 0u32;
    let mut narrow_margin = 0f32;
    for df in [0., -0.025, 0.025] {
        let f = freq + df;
        for delta in [0, -24, 24] {
            if deadline.is_some_and(|d| Instant::now() >= d) {
                return true;
            }
            let t = t0 + delta;
            if t < 0 || t as usize + 576 * 103 > audio.len() {
                continue;
            }
            let c = rephase(audio, t, f, sigma);
            let mut matched = false;
            for fade in [false, true] {
                if deadline.is_some_and(|d| Instant::now() >= d) {
                    return true;
                }
                let pts = projections(audio, &c, t, fade);
                let start = t as usize / 576;
                let d = data(&pts[start..start + 103]);
                let (payload, broad, nested) = subcode::gap(&d, word, suffix);
                peak = peak.max(payload);
                gap = gap.max(broad);
                if gap >= 0.75 || gap >= 0.55 && (suffix == 0 || peak >= 8.9) {
                    return true;
                }
                if nested > 0. {
                    matched = true;
                    narrow_margin = narrow_margin.max(nested)
                }
            }
            if matched {
                narrow += 1
            }
            if peak >= 8.9 && narrow >= 3 && narrow_margin >= 0.37 {
                return true;
            }
        }
    }
    false
}

// Rival words are never emitted or fed to a second decode.
fn conflict(
    audio: &[f32],
    t0: i32,
    freq: f32,
    sigma: f32,
    word: &[u8; 174],
    deadline: Option<Instant>,
) -> bool {
    let mut pool = Vec::new();
    let mut accepted = 0f32;
    let mut rival = 0f32;
    for (delta, df) in [(0, 0.), (-24, 0.), (24, 0.), (0, 0.025), (0, -0.025)] {
        if deadline.is_some_and(|d| Instant::now() >= d) {
            return false;
        }
        let t = t0 + delta;
        let f = freq + df;
        if t < 0 || t as usize + 576 * 103 > audio.len() {
            continue;
        }
        let c = rephase(audio, t, f, sigma);
        for fade in [false, true] {
            let pts = projections(audio, &c, t, fade);
            let start = t as usize / 576;
            let d = data(&pts[start..start + 103]);
            let Some((a, b)) = subcode::opposition(&d, word, &mut pool, deadline) else {
                return false;
            };
            accepted = accepted.max(a);
            rival = rival.max(b);
        }
    }
    if rival > accepted + 0.20 {
        return true;
    }
    frame_fit::ambiguous(audio, t0, freq, word, &pool, deadline)
}

// Weak unassisted words only. Compare the common phasor on the proposed
// four tones with the two possible one-tone slips and distinct time origins.
fn slipped(audio: &[f32], t: i32, hz: f32, sigma: f32, lim: Option<Instant>) -> bool {
    let expired = || lim.is_some_and(|end| Instant::now() >= end);
    if expired() || t < 0 || !sigma.is_finite() || sigma <= f32::MIN_POSITIVE || audio.len() < 90000
    {
        return false;
    }
    let lo = t as usize % 576;
    let tap: Vec<[C; 6]> = (0..576)
        .map(|i| {
            std::array::from_fn(|k| {
                C::from_polar(
                    1. / sigma,
                    -TAU * (hz / 12000. + (k as f32 - 1.) / 576.) * i as f32,
                )
            })
        })
        .collect();
    let mut all = vec![];
    for (i, seg) in audio[lo..].as_chunks::<576>().0.iter().enumerate() {
        let mut z = [C::default(); 6];
        for (w, x) in tap.iter().zip(seg) {
            for j in 0..6 {
                z[j] += w[j] * *x
            }
        }
        let rot = C::from_polar(
            1.,
            (-std::f64::consts::TAU * hz as f64 * (lo + i * 576) as f64 / 12000.
                % std::f64::consts::TAU) as f32,
        );
        all.push(z.map(|x| x * rot))
    }
    let measure = |frame: &[[C; 6]], k: usize| {
        let mut common = C::default();
        let mut pilot = common;
        for (i, z) in frame.iter().enumerate() {
            let total = z[k..k + 4].iter().copied().sum::<C>();
            common += total;
            if i % 33 < 4 {
                pilot += z[k + SYNC[i / 33][i % 33]] - total * 0.25
            }
        }
        common /= 412f32.sqrt();
        let a = common.norm();
        let b = (common.conj() * pilot).re / (12f32.sqrt() * a.max(1e-6));
        (a * a + b.max(0.).powi(2), a, b)
    };
    let i = t as usize / 576;
    let Some(current) = all.get(i..i + 103) else {
        return false;
    };
    let (rank, amp, sync) = measure(current, 1);
    if !(amp < 4.5 && sync > 2.) {
        return false;
    }
    for (j, frame) in all.windows(103).enumerate() {
        if expired() {
            return false;
        }
        if i.abs_diff(j) < 4 {
            continue;
        }
        for k in [0, 2] {
            let (r, a, b) = measure(frame, k);
            if a > amp * 1.5 && b >= 2. && r > rank + 10. {
                return true;
            }
        }
    }
    false
}
