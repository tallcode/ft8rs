//! AP schedules and scrambled masks in ft4_decode.f90.
use super::{Native, RVEC};
use crate::StreamDecodeConfig;

pub(super) struct Priors {
    calls: Option<[u8; 77]>,
    both: bool,
    // On a cold start both native receivers set the saved calls to
    // blanks. If both inputs are also blank the initialization block
    // is skipped. GNU Fortran's saved apbits then contains zeros.
    blank_start: bool,
}

impl Priors {
    pub(super) fn new<D: Native>(cfg: &StreamDecodeConfig) -> Self {
        let own = cfg.mycall.as_deref().unwrap_or("").trim();
        let target = cfg.hiscall.as_deref().unwrap_or("").trim();
        let both = target.len() >= 3;
        let msg = format!("{own} {} RR73", if both { target } else { own });
        let calls = if own.len() >= 3 { D::pack(&msg) } else { None };
        Self {
            calls,
            both,
            blank_start: own.is_empty() && target.is_empty(),
        }
    }

    pub(super) fn passes<D: Native>(&self, cfg: &StreamDecodeConfig, freq: f32) -> Vec<usize> {
        let mut types = vec![0; 3];
        if cfg.ndepth == 1 || !cfg.lft8apon || (!D::JTDX && cfg.ncontest >= 6) {
            return types;
        }
        let cq_only = if D::JTDX { cfg.stophint } else { cfg.lapcqonly };
        let schedule: &[usize] = if cq_only {
            &[1]
        } else {
            match cfg.nQSOProgress {
                1 | 2 => &[2, 3],
                3 | 4 => &[3, 6],
                5 => &[3, 1, 2],
                _ => &[1, 2],
            }
        };
        for &ap in schedule {
            if ap >= 2 && self.calls.is_none() && !self.blank_start {
                continue;
            }
            if ap >= 3
                && ((!self.both && !self.blank_start) || (freq - cfg.nfqso as f32).abs() > 50.)
            {
                continue;
            }
            types.push(ap);
        }
        types
    }

    pub(super) fn apply(
        &self,
        ap: usize,
        contest: usize,
        mag: f32,
        llr: &mut [f32; 174],
        mask: &mut [i8; 174],
    ) {
        let mut set = |dest: usize, bit: Option<u8>| {
            mask[dest] = 1;
            // A blank initial state masks these coordinates as erasures.
            llr[dest] = match bit {
                Some(b) if b == RVEC[dest] => -mag,
                Some(_) => mag,
                None => 0.,
            };
        };
        if ap == 1 {
            let cq = match contest {
                1 | 2 => "00000000011000010101111110010",
                3 => "00000000000000000100100100010",
                4 => "00000000000000000101111001100",
                5 => "00000000000000000110011011110",
                _ => "00000000000000000000000000100",
            };
            for (i, b) in cq.bytes().enumerate() {
                set(i, Some(b - b'0'));
            }
        } else {
            let len = match (ap, contest) {
                (6, _) => 77,
                (3, 3 | 4) => 56,
                (3, _) => 58,
                (_, 2..=4) => 28,
                _ => 29,
            };
            for i in 0..len {
                let src = i + usize::from(i >= 28 && matches!(contest, 3 | 4) && ap == 3);
                let dest = i + usize::from(contest == 4 && ap != 6);
                set(dest, self.calls.as_ref().map(|bits| bits[src]));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::{ft4::Wsjtx, jtdx4::Jtdx};

    #[test]
    fn ft4_blank_start_matches_native_erasure_pass() {
        let cfg = StreamDecodeConfig {
            mode: crate::DecodeMode::Ft4,
            ..Default::default()
        };
        let w = Priors::new::<Wsjtx>(&cfg);
        let j = Priors::new::<Jtdx>(&cfg);
        assert_eq!(w.passes::<Wsjtx>(&cfg, 1200.), [0, 0, 0, 1, 2]);
        assert_eq!(j.passes::<Jtdx>(&cfg, 1200.), [0, 0, 0, 1, 2]);
        let mut llr = [1.; 174];
        let mut mask = [0; 174];
        w.apply(2, 0, 12., &mut llr, &mut mask);
        assert_eq!(llr[..29], [0.; 29]);
        assert_eq!(mask[..29], [1; 29]);
        assert_eq!(llr[29..], [1.; 145]);
        assert_eq!(mask[29..], [0; 145]);
        let disabled = StreamDecodeConfig {
            lft8apon: false,
            ..cfg.clone()
        };
        assert_eq!(w.passes::<Wsjtx>(&disabled, 1200.), [0, 0, 0]);
        let no_operator = StreamDecodeConfig {
            hiscall: Some("K1ABC".into()),
            ..cfg
        };
        assert_eq!(
            Priors::new::<Jtdx>(&no_operator).passes::<Jtdx>(&no_operator, 1200.),
            [0, 0, 0, 1]
        );
    }
}
