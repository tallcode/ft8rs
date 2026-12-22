//! Comparable, receiver-independent signal strength for FT8 delivery only.
use crate::stream::session::StreamDecodedMessage;
use std::f64::consts::TAU;

/// Median energy at the expected data tone. Ignore the three common sync
/// sequences, clipped symbols, and transitions at both ends of each symbol.
/// Different receivers have different noise/SNR estimators, so compare both
/// candidates on the original, unmodified input at their own DT.
pub(crate) fn tone_power(samples: &[f32], row: &StreamDecodedMessage) -> Option<f64> {
    const N: usize = 1920;
    if !row.dt.is_finite() || row.dt.abs() > 15. || !row.freq.is_finite() {
        return None;
    }
    let start = ((row.dt + 0.5) * 12000.).round() as isize;
    let steps: [_; 8] = std::array::from_fn(|i| {
        let angle = TAU * (row.freq / 12000. + i as f64 / N as f64);
        2. * angle.cos()
    });
    let mut power = [0.; 58];
    let mut count = 0;
    for j in (7..36).chain(43..72) {
        let Ok(pos) = usize::try_from(start + (j * N) as isize) else {
            continue;
        };
        let Some(symbol) = samples.get(pos..pos + N) else {
            continue;
        };
        let step = steps[row.itone[j] as usize];
        let (mut a, mut b) = (0., 0.);
        for &x in &symbol[N / 8..N - N / 8] {
            (a, b) = (x as f64 + step * a - b, a);
        }
        power[count] = a * a + b * b - step * a * b;
        count += 1;
    }
    if count < 8 {
        return None;
    }
    let v = *power[..count]
        .select_nth_unstable_by(count / 2, f64::total_cmp)
        .1;
    v.is_finite().then_some(v)
}
