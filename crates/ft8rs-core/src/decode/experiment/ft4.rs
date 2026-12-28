//! Drift compensation for the FT4 Hybrid branch. Estimate the analytic
//! signal and remove integrated linear or quadratic frequency offsets.
//! Report frequency at t=3 s, close to the middle of a nominal frame.
use rustfft::{num_complex::Complex32 as C, FftPlanner};
use std::{f32::consts::PI, time::Instant};

pub(crate) fn compensate_drift(
    samples: &[f32],
    curved: bool,
    deadline: Option<Instant>,
    mut consume: impl FnMut(&[f32]) -> Result<(), String>,
) -> Result<(), String> {
    const N: usize = 72_576;
    if samples.len() < 60_480 {
        return Ok(());
    }
    let mut fft = FftPlanner::new();
    let mut analytic = vec![C::default(); N];
    for (z, &v) in analytic.iter_mut().zip(samples) {
        z.re = v;
    }
    fft.plan_fft_forward(N).process(&mut analytic);
    analytic[N / 2..].fill(C::default());
    analytic[0] = C::default();
    fft.plan_fft_inverse(N).process(&mut analytic);
    // Frequency offset = rate*t + curve*t², relative to the middle
    // of the acquisition window. Integrate once to obtain phase.
    let trials: &[(f32, f32)] = if curved {
        &[
            (0., 1.),
            (0., -1.),
            (0., 2.),
            (0., -2.),
            (0., 3.),
            (0., -3.),
        ]
    } else {
        &[(8., 0.), (-8., 0.), (4., 0.), (-4., 0.)]
    };
    for &(rate, curve) in trials {
        if deadline.is_some_and(|t| Instant::now() >= t) {
            break;
        }
        let corrected: Vec<_> = analytic
            .iter()
            .enumerate()
            .map(|(i, z)| {
                let t = i as f32 / 12000. - 3.;
                let (sin, cos) = (PI * (rate + (2. / 3.) * curve * t) * t * t).sin_cos();
                (z.re * cos + z.im * sin) * (2. / N as f32)
            })
            .collect();
        consume(&corrected)?;
    }
    Ok(())
}

mod coherent;
pub(crate) mod pool;
pub(crate) use coherent::{SYNC, WHITE};

/// i3 and n3 in the systematic payload, before any display formatting.
pub(crate) fn message_type(code: &[u8; 174]) -> (u8, u8) {
    let field =
        |start: usize| (start..start + 3).fold(0, |n, i| n * 2 + (code[i] ^ (WHITE[i] - b'0')));
    (field(74), field(71))
}
mod cq;
pub(crate) use coherent::{recover, SearchInput};
mod subcode;
mod tracking;
pub(crate) use tracking::track;

// Constrain the supplemental searches to verifiable standard messages.
// Special formats, free text and unresolved hashes stay on existing paths.
pub(crate) fn standard_message(msg: &str) -> bool {
    !msg.contains(['<', '>'])
        && crate::decode::packjt77::pack77_strict(msg).is_some_and(|bits| bits[74..] == [0, 0, 1])
}

mod trial;
pub(crate) use trial::Trial;

// Map the scrambled codeword to the 87 Gray-coded data tones interleaved
// with four synchronization blocks. Keep the native codeword untouched.
fn tones(word: &[u8; 174]) -> [usize; 103] {
    std::array::from_fn(|i| {
        if i % 33 < 4 {
            return coherent::SYNC[i / 33][i % 33];
        }
        let j = 2 * (i - 4 * (1 + i / 33));
        let b = (2 * word[j] + word[j + 1]) as usize;
        b ^ (b >> 1)
    })
}

pub(crate) use coherent::mix;
