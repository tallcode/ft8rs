//! Remove a verified tone sequence using a local complex channel estimate.
//! Never modifies the recording or native decoder buffers.
use crate::decode::gen_ft8wave::gen_ft8wave;
use crate::stream::StreamDecodedMessage;
use rustfft::num_complex::Complex32 as C;

pub(super) fn subtract(x: &mut [f32], row: &StreamDecodedMessage) {
    let (re, im) = gen_ft8wave(&row.itone, row.freq);
    let start = ((row.dt + 0.5) * 12000.).round() as isize;
    let first = (-start).max(0) as usize;
    let last = re.len().min((x.len() as isize - start).max(0) as usize);
    if last <= first + 1920 {
        return;
    }
    let wave: Vec<_> = (first..last)
        .map(|i| C::new(re[i] as f32, im[i] as f32))
        .collect();
    let audio = &mut x[(start + first as isize) as usize..(start + last as isize) as usize];
    let mut mix: Vec<_> = audio
        .iter()
        .zip(&wave)
        .map(|(&a, &w)| w.conj() * a)
        .collect();
    // Two running means give a symmetric triangular 4001-sample kernel.
    for _ in 0..2 {
        let mut prefix = Vec::with_capacity(mix.len() + 1);
        prefix.push(C::default());
        for &v in &mix {
            prefix.push(prefix.last().unwrap() + v)
        }
        for (i, v) in mix.iter_mut().enumerate() {
            let left = i.saturating_sub(1000);
            let right = (i + 1001).min(prefix.len() - 1);
            *v = (prefix[right] - prefix[left]) / (right - left) as f32;
        }
    }
    for ((a, s), phase) in audio.iter_mut().zip(mix).zip(wave) {
        *a -= 2. * (s * phase).re
    }
}
