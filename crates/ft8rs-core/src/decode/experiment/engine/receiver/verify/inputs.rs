//! B10 P3. Slot-local immutable inputs for both waveform estimators. Sources:
//! ft8rs 7271a73 lib_wsjtx/ft8/gen_ft8wave.rs and experiment/receiver.rs
//! Band::from_fft. Use original algorithms. Reuse no prior or acceptance decision.
use super::super::AudioView;
use super::{Band, Row, WaveformFit};
use std::collections::{HashMap, VecDeque};
use std::time::Instant;

type Tones = [i32; 79];
type Reference = (Vec<f64>, Vec<f64>);

// Each generated 12 kHz complex reference costs 2.31 MiB. Bounded eviction
// keeps them below 28 MiB plus 48 short 200 Hz bands (2.2 MiB).
struct Recent<K, V> {
    items: VecDeque<(K, V)>,
    limit: usize,
    builds: usize,
    hits: usize,
}
impl<K: Eq, V> Recent<K, V> {
    fn new(limit: usize) -> Self {
        Self {
            items: VecDeque::new(),
            limit,
            builds: 0,
            hits: 0,
        }
    }
    fn get(&mut self, k: K, generate: impl FnOnce() -> V) -> &V {
        if let Some(i) = self.items.iter().position(|e| e.0 == k) {
            self.hits += 1;
            if i > 0 {
                let pair = self.items.remove(i).unwrap();
                self.items.push_front(pair);
            }
        } else {
            if self.items.len() == self.limit {
                self.items.pop_back();
            }
            self.items.push_front((k, generate()));
            self.builds += 1;
        }
        &self.items[0].1
    }
}
pub(in super::super) struct Inputs<'a> {
    raw: &'a AudioView,
    enabled: bool,
    references: Recent<Tones, Reference>,
    bands: Recent<u64, Band>,
    // Separate from Check::fitted: the second estimator uses a different
    // registration objective. The caller still reacquires and checks the fit.
    registrations: HashMap<(Tones, u64, u64), WaveformFit>,
    attempts: usize,
    hits: usize,
}
impl<'a> Inputs<'a> {
    pub(in super::super) fn new(raw: &'a AudioView, enabled: bool) -> Self {
        Self {
            raw,
            enabled,
            references: Recent::new(if crate::live::stage() >= 2 { 2 } else { 12 }),
            bands: Recent::new(48),
            registrations: HashMap::new(),
            attempts: 0,
            hits: 0,
        }
    }
    // One Inputs owns a permanent borrow of a single raw, immutable FFT.
    // Even equal tone and frequency keys can never cross slot boundaries.
    pub(super) fn with_band<T>(
        &mut self,
        tones: Tones,
        f: f64,
        use_inputs: impl FnOnce(&[f64], &[f64], &Band) -> T,
    ) -> T {
        let center = f + 22.;
        let generate = || crate::decode::gen_ft8wave::gen_ft8wave(&tones, 0.);
        let raw = self.raw;
        let extract = || Band::from_fft(&raw.spectrum, center, raw.observed);
        if !self.enabled {
            let (re, im) = generate();
            return use_inputs(&re, &im, &extract());
        }
        let (re, im) = self.references.get(tones, generate);
        let band = self.bands.get(center.to_bits(), extract);
        use_inputs(re, im, band)
    }
    pub(in super::super) fn refit(&mut self, row: &Row, deadline: Instant) -> Option<WaveformFit> {
        let key = (row.tones?, row.f.to_bits(), row.dt.to_bits());
        if self.enabled {
            if let Some(&saved) = self.registrations.get(&key) {
                self.hits += 1;
                return Some(saved);
            }
        }
        self.attempts += 1;
        let fit = super::reposition::reposition(self, row, deadline, true, false)?;
        if self.enabled {
            self.registrations.insert(key, fit);
        }
        Some(fit)
    }
    #[cfg(any(test, feature = "receiver-lab"))]
    pub(in super::super) fn counters(&self) -> serde_json::Value {
        serde_json::json!({
            "reference":{"calls":self.references.builds,"hits":self.references.hits},
            "band":{"calls":self.bands.builds,"hits":self.bands.hits},
            "register":{"calls":self.attempts,"hits":self.hits}
        })
    }
}

#[cfg(test)]
mod b10_inputs {
    use super::*;

    #[test]
    fn reference_and_band_keys_are_independent_and_exact() {
        let raw = AudioView::original(&vec![0.; 180000]);
        let mut inputs = Inputs::new(&raw, true);
        let first = [3; 79];
        let mut last = first;
        last[78] = 7;
        for (t, f) in [
            (first, 1000.),
            (last, 1000.),
            (last, 1000.5),
            (first, 1000.),
        ] {
            let (re, im) = crate::decode::gen_ft8wave::gen_ft8wave(&t, 0.);
            let expected = Band::from_fft(&raw.spectrum, f + 22., raw.observed);
            inputs.with_band(t, f, |a, b, x| {
                assert_eq!(a, re.as_slice());
                assert_eq!(b, im.as_slice());
                assert_eq!(x.samples, expected.samples);
                assert_eq!(x.center, expected.center);
            });
        }
        assert_eq!(inputs.references.hits, 2);
        assert_eq!(inputs.bands.hits, 2);
        let fresh = Inputs::new(&raw, true);
        assert!(fresh.bands.items.is_empty() && fresh.references.items.is_empty());
    }
}
