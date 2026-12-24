//! B12. A journal is private to one invocation of primary or residual search.
//! Remember only full graph rows successfully sent after protocol and raw
//! waveform verification. No candidate, decoder or live receiver gains a vote.
//! Sources: B11 scheduler and graph/fec.rs, ft8rs 7271a73
//! decode/experiment/waveform.rs::WaveformFit and B11 verify/waveform.rs.
use super::super::super::super::waveform::WaveformFit;
use super::super::{demod::Fix, StreamDecodedMessage};

pub(super) struct Sent {
    group: usize,
    tones: [i32; 79],
    f: f64,
    dt: f64,
}

impl Sent {
    pub(super) fn strong(
        group: usize,
        row: &StreamDecodedMessage,
        support: [f64; 3],
    ) -> Option<Self> {
        // Use the original estimator's support rule even at half power.
        // Marginal fits always keep the full retry and the refit fallback.
        let reserve = WaveformFit {
            f: row.freq,
            dt: row.dt,
            score: support[0] * 0.5,
            data_score: support[1] * 0.5,
            minimum_block: support[2] * 0.5,
        };
        reserve.supported().then_some(Self {
            group,
            tones: row.itone,
            f: row.freq,
            dt: row.dt,
        })
    }

    pub(super) fn covers(&self, group: usize, x: Fix, tones: &[i32; 79]) -> bool {
        // Half the first waveform-fit lattice's span in either direction.
        // No transitive matching through other peaks or other groups.
        self.group == group
            && self.tones == *tones
            && (x.f - self.f).abs() <= 0.5
            && (x.dt - self.dt).abs() <= 0.010
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::{
        encode174_91::encode174_91, genft8::get_ft8_tones_from_codeword, packjt77::pack77,
    };

    #[test]
    fn b12_repeats_require_identical_tones_same_group_close_fit_and_margin() {
        let tones = get_ft8_tones_from_codeword(&encode174_91(&pack77("CQ K1ABC FN42")));
        let row = StreamDecodedMessage {
            itone: tones,
            msg: "CQ K1ABC FN42".into(),
            freq: 930.,
            dt: 0.,
            snr: 0.,
            sync: 1.,
        };
        let x = Fix {
            f: 930.25,
            dt: 0.005,
            start: 101,
            band: 7,
        };
        let prior = Sent::strong(3, &row, [20000., 18000., 128.]).unwrap();
        assert!(prior.covers(3, x, &tones));
        assert!(!prior.covers(4, x, &tones));
        assert!(!prior.covers(3, Fix { f: 930.501, ..x }, &tones));
        assert!(!prior.covers(3, Fix { dt: 0.011, ..x }, &tones));
        assert!(!prior.covers(3, Fix { f: f64::NAN, ..x }, &tones));
        let mut other = tones;
        other[65] ^= 1;
        assert!(!prior.covers(3, x, &other));
        for weak in [
            [20000., 18000., 5.],
            [20000., 100., 128.],
            [0., 18000., 128.],
        ] {
            assert!(Sent::strong(3, &row, weak).is_none());
        }
    }
}
