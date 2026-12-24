//! Remove a verified tone sequence using a local complex channel estimate.
//! Never modifies the recording or native decoder buffers.
use crate::decode::gen_ft8wave::gen_ft8wave;
use crate::stream::StreamDecodedMessage;
use rustfft::num_complex::Complex32 as C;

pub(super) fn wave(row: &StreamDecodedMessage) -> Vec<C> {
    let (re, im) = gen_ft8wave(&row.itone, row.freq);
    re.into_iter()
        .zip(im)
        .map(|(r, i)| C::new(r as f32, i as f32))
        .collect()
}
pub(super) fn subtract(x: &mut [f32], row: &StreamDecodedMessage, w: &[C]) {
    let start = ((row.dt + 0.5) * 12000.).round() as isize;
    let first = (-start).max(0) as usize;
    let last = w.len().min((x.len() as isize - start).max(0) as usize);
    if last <= first + 1920 {
        return;
    }
    let wave = &w[first..last];
    let audio = &mut x[(start + first as isize) as usize..(start + last as isize) as usize];
    let mut mix: Vec<_> = audio
        .iter()
        .zip(wave)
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
        *a -= 2. * (s * *phase).re
    }
}

// Up to 32 direct reference waves kept in a single slot (37 MiB max).
// dt affects insertion only. Wave generation uses tone sequence and exact f64 pitch.
#[derive(Default)]
pub(super) struct Waves(std::collections::HashMap<([i32; 79], u64), Vec<C>>);
impl Waves {
    pub(super) fn insert(&mut self, row: &StreamDecodedMessage, w: Vec<C>) {
        if self.0.len() < 32 {
            self.0.insert((row.itone, row.freq.to_bits()), w);
        }
    }
    pub(super) fn get(&self, row: &StreamDecodedMessage) -> std::borrow::Cow<'_, [C]> {
        match self.0.get(&(row.itone, row.freq.to_bits())) {
            Some(w) => std::borrow::Cow::Borrowed(w),
            None => std::borrow::Cow::Owned(wave(row)),
        }
    }
}
